//! Conversation Mode (M1): session lifecycle, dual capture, shared clock, bounded queues.

pub mod capture;
pub mod clock;
pub mod controller;
pub mod queue;

pub use capture::{CaptureConfig, CpalProvider, SourceState};
pub use controller::{ConvState, ConversationController, ConversationStats};
pub use queue::{AudioBlock, BoundedAudioQueue, SourceId};
