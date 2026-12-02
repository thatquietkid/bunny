use std::time::Duration;

use crate::session::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureControl {
    Start { session_id: SessionId },
    Stop { session_id: SessionId },
    Cancel { session_id: SessionId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureEvent {
    Started {
        session_id: SessionId,
    },
    Stopped {
        session_id: SessionId,
        captured_for: Duration,
    },
    Failed {
        session_id: SessionId,
        message: String,
    },
    /// Audio level (0.0 to 1.0 RMS) for visualization.
    AudioLevel {
        session_id: SessionId,
        level: u8, // 0-255 scaled RMS
    },
}

pub trait CapturePort: Send + Sync {
    fn send(&self, control: CaptureControl) -> Result<(), String>;
}
