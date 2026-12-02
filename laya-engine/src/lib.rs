//! Laya decision engine for Island.
//!
//! Standalone on purpose, in the same style as `audio-engine` and
//! `stt-protocol`: `src-tauri` depends on it by path, and `cargo test -p
//! laya-engine` runs in a second without building Tauri.
//!
//! Layout:
//!   contract.rs  -- types and traits the router depends on. Nothing else.
//!   engine.rs    -- threshold, slot extraction, decision log, worker thread.
//!   ffi.rs       -- the LibLayaX binding. The ONLY file blocked on the artifact.
//!   corpus.rs    -- the fixture corpus: what we expect, and how we measure it.

pub mod contract;
pub mod corpus;
pub mod engine;
pub mod ffi;

pub use contract::{
    BackendError, Classification, ClassifyError, Classifier, Intent, IntentBackend, Slots,
};
pub use engine::{
    IntentEngine, JsonlSink, LayaWorker, NullSink, StubBackend, DEFAULT_BUDGET, DEFAULT_THRESHOLD,
};
