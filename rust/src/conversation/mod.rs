//! Conversation Mode (M1): session lifecycle, dual capture, shared clock, bounded queues.

pub mod accumulator;
pub mod backend;
pub mod backend_inproc;
pub mod capture;
pub mod clock;
pub mod controller;
pub mod export;
pub mod merge;
pub mod parakeet_engine;
pub mod store;
#[cfg(test)]
mod gates;
pub mod queue;
pub mod resample;
pub mod sysmem;
pub mod watchdog;

pub use capture::{CaptureConfig, CpalProvider, SourceState};
pub use controller::{ConvState, ConversationController, ConversationStats};
pub use queue::{AudioBlock, BoundedAudioQueue, SourceId};
