//! Bounded post-resample audio queue (16 kHz mono f32) with exact drop accounting.

use super::clock::samples_to_ms;
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceId {
    Me,
    Others,
}

impl SourceId {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceId::Me => "me",
            SourceId::Others => "others",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioBlock {
    pub src: SourceId,
    pub session_ms: u64,
    pub samples: Box<[f32]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Accepted,
    /// Queue was full: the oldest block was dropped (and counted).
    DroppedOldest { at_ms: u64, dropped_ms: u64 },
}

#[derive(Debug, Clone, Default)]
pub struct QueueStats {
    pub pushed_blocks: u64,
    pub popped_blocks: u64,
    pub dropped_blocks: u64,
    pub dropped_samples: u64,
    /// Derived from dropped_samples, not a block multiplier.
    pub dropped_ms: u64,
    /// (session_ms of dropped block, length ms)
    pub gaps: Vec<(u64, u64)>,
    /// (session_ms, length ms) where the capture stream delivered nothing and was reopened.
    pub stalls: Vec<(u64, u64)>,
}

#[derive(Default)]
struct Inner {
    q: VecDeque<AudioBlock>,
    stats: QueueStats,
}

pub struct BoundedAudioQueue {
    capacity: usize,
    inner: Mutex<Inner>,
}

/// 30 s of 100 ms blocks.
pub const DEFAULT_CAPACITY_BLOCKS: usize = 300;

impl BoundedAudioQueue {
    pub fn new(capacity_blocks: usize) -> Self {
        Self { capacity: capacity_blocks.max(1), inner: Mutex::new(Inner::default()) }
    }

    pub fn push(&self, b: AudioBlock) -> PushOutcome {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.stats.pushed_blocks += 1;
        let mut outcome = PushOutcome::Accepted;
        if g.q.len() >= self.capacity {
            if let Some(old) = g.q.pop_front() {
                let n = old.samples.len() as u64;
                let ms = samples_to_ms(n);
                g.stats.dropped_blocks += 1;
                g.stats.dropped_samples += n;
                g.stats.dropped_ms = samples_to_ms(g.stats.dropped_samples);
                g.stats.gaps.push((old.session_ms, ms));
                outcome = PushOutcome::DroppedOldest { at_ms: old.session_ms, dropped_ms: ms };
            }
        }
        g.q.push_back(b);
        outcome
    }

    /// Record a capture stall (no audio delivered) so the transcript shows an explicit gap.
    pub fn note_stall(&self, at_ms: u64, len_ms: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.stats.stalls.push((at_ms, len_ms));
    }

    pub fn pop(&self) -> Option<AudioBlock> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let b = g.q.pop_front();
        if b.is_some() {
            g.stats.popped_blocks += 1;
        }
        b
    }

    pub fn depth_blocks(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).q.len()
    }

    pub fn stats(&self) -> QueueStats {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).stats.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn blk(ms: u64, n: usize) -> AudioBlock {
        AudioBlock { src: SourceId::Me, session_ms: ms, samples: vec![0.0; n].into_boxed_slice() }
    }

    #[test]
    fn full_queue_drops_oldest_and_counts() {
        let q = BoundedAudioQueue::new(3);
        for i in 0..5u64 {
            q.push(blk(i * 100, 1600));
        }
        let s = q.stats();
        assert_eq!(s.dropped_blocks, 2);
        assert_eq!(s.dropped_samples, 3200);
        assert_eq!(s.dropped_ms, 200);
        assert_eq!(s.gaps, vec![(0, 100), (100, 100)]);
        assert_eq!(q.depth_blocks(), 3);
        assert_eq!(q.pop().unwrap().session_ms, 200);
    }

    #[test]
    fn dropped_ms_comes_from_samples_not_block_count() {
        let q = BoundedAudioQueue::new(1);
        q.push(blk(0, 800)); // 50 ms
        q.push(blk(50, 800));
        q.push(blk(100, 1600));
        let s = q.stats();
        assert_eq!(s.dropped_blocks, 2);
        assert_eq!(s.dropped_samples, 1600);
        assert_eq!(s.dropped_ms, 100);
    }

    #[test]
    fn concurrent_push_pop_accounting_balances() {
        let q = Arc::new(BoundedAudioQueue::new(8));
        let qp = Arc::clone(&q);
        let prod = std::thread::spawn(move || {
            for i in 0..5000u64 {
                qp.push(blk(i, 1600));
            }
        });
        let qc = Arc::clone(&q);
        let cons = std::thread::spawn(move || {
            let mut n = 0u64;
            for _ in 0..3000 {
                if qc.pop().is_some() {
                    n += 1;
                }
                std::thread::yield_now();
            }
            n
        });
        prod.join().unwrap();
        let popped = cons.join().unwrap();
        let s = q.stats();
        assert_eq!(s.pushed_blocks, 5000);
        assert_eq!(s.popped_blocks, popped);
        assert_eq!(s.pushed_blocks, s.popped_blocks + s.dropped_blocks + q.depth_blocks() as u64);
        assert!(q.depth_blocks() <= 8);
    }
}
