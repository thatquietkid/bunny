//! The Laya decision boundary (PRD FR-4).
//!
//! Types and traits only, no implementation -- the same shape as
//! `capture_contract.rs` and `transcript_contract.rs` in src-tauri. The action
//! router depends on THIS module and never on `engine` or `ffi`.
//!
//! Input is the final transcript from `TranscriptEvent::Final` -- never a
//! partial (FR-3.3).

use std::fmt;

// ---------------------------------------------------------------------------
// Label set. These strings are the tool names; do not rename one here without
// renaming the tool.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    NotesCreate,
    NotesDelete,
    ClipboardSet,
    AppLaunch,
    TimerSet,
    TimerCancel,
    GeneralQuery,
    Draft,
    /// PRD UC-4 routes "summarize the last thing I copied" to the LLM. It is a
    /// distinct label from general_query because the router needs local context
    /// (clipboard / recent notes) attached before the call.
    Summarize,
    Clarify,
}

impl Intent {
    pub fn as_str(self) -> &'static str {
        match self {
            Intent::NotesCreate => "notes.create",
            Intent::NotesDelete => "notes.delete",
            Intent::ClipboardSet => "clipboard.set",
            Intent::AppLaunch => "app.launch",
            Intent::TimerSet => "timer.set",
            Intent::TimerCancel => "timer.cancel",
            Intent::GeneralQuery => "general_query",
            Intent::Draft => "draft",
            Intent::Summarize => "summarize",
            Intent::Clarify => "clarify",
        }
    }

    /// Parse a label coming back from the model artifact. An unknown label is an
    /// error, not a silent fallback -- label drift between the artifact and this
    /// enum is a bug we want loud.
    pub fn parse(s: &str) -> Result<Self, BackendError> {
        Ok(match s {
            "notes.create" => Intent::NotesCreate,
            "notes.delete" => Intent::NotesDelete,
            "clipboard.set" => Intent::ClipboardSet,
            "app.launch" => Intent::AppLaunch,
            "timer.set" => Intent::TimerSet,
            "timer.cancel" => Intent::TimerCancel,
            "general_query" => Intent::GeneralQuery,
            "draft" => Intent::Draft,
            "summarize" => Intent::Summarize,
            "clarify" => Intent::Clarify,
            other => return Err(BackendError::UnknownLabel(other.to_string())),
        })
    }

    pub const ALL: [Intent; 10] = [
        Intent::NotesCreate,
        Intent::NotesDelete,
        Intent::ClipboardSet,
        Intent::AppLaunch,
        Intent::TimerSet,
        Intent::TimerCancel,
        Intent::GeneralQuery,
        Intent::Draft,
        Intent::Summarize,
        Intent::Clarify,
    ];

    pub(crate) fn wants_slots(self) -> bool {
        matches!(
            self,
            Intent::TimerSet | Intent::AppLaunch | Intent::NotesCreate | Intent::ClipboardSet
        )
    }
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots {
    /// timer.set
    pub timer_minutes: Option<u32>,
    /// app.launch -- canonical name from the allowlist, never raw user text.
    pub app: Option<String>,
    /// notes.create and clipboard.set both put their payload here.
    pub text: Option<String>,
}

impl Slots {
    pub fn is_empty(&self) -> bool {
        self.timer_minutes.is_none() && self.app.is_none() && self.text.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    /// Correlates with TranscriptEvent::Final.session_id, so a decision can be
    /// traced back to the audio and hotkey session that produced it.
    pub session_id: u64,
    pub intent: Intent,
    pub confidence: f32,
    pub slots: Slots,
    /// Always the original transcript, verbatim. On Clarify this is what the
    /// LLM / clarify path needs; everywhere else it is what makes the decision
    /// log replayable.
    pub transcript: String,
}

// ---------------------------------------------------------------------------
// Errors.
//
// Deliberate split: a LOW-CONFIDENCE result is NOT an error, it is Ok(Clarify).
// Err means the classifier itself is broken (artifact missing, FFI failure,
// label drift) and belongs on the error surface, not in the clarify path.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    Load(String),
    Inference(String),
    UnknownLabel(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::Load(m) => write!(f, "laya artifact failed to load: {m}"),
            BackendError::Inference(m) => write!(f, "inference failed: {m}"),
            BackendError::UnknownLabel(m) => write!(f, "model returned unknown label: {m}"),
        }
    }
}
impl std::error::Error for BackendError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifyError {
    Backend(BackendError),
    /// FR-4.7: the FFI worker panicked and was caught.
    EnginePanic,
    /// FR-4.4: the engine did not answer inside the budget.
    Timeout(std::time::Duration),
    /// FR-4.8/4.9: the worker never started, or is no longer reachable.
    HealthCheck(String),
    WorkerGone(String),
}

impl From<BackendError> for ClassifyError {
    fn from(e: BackendError) -> Self {
        ClassifyError::Backend(e)
    }
}

impl fmt::Display for ClassifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClassifyError::Backend(e) => write!(f, "{e}"),
            ClassifyError::EnginePanic => write!(f, "laya worker panicked"),
            ClassifyError::Timeout(d) => write!(f, "laya exceeded its {d:?} budget"),
            ClassifyError::HealthCheck(m) => write!(f, "laya health check failed: {m}"),
            ClassifyError::WorkerGone(m) => write!(f, "laya worker unavailable: {m}"),
        }
    }
}
impl std::error::Error for ClassifyError {}

// ---------------------------------------------------------------------------
// The boundary the orchestrator sees
// ---------------------------------------------------------------------------

pub trait Classifier: Send + Sync {
    fn classify(&self, session_id: u64, transcript: &str) -> Result<Classification, ClassifyError>;
}

/// What a model artifact has to provide. Everything else is ours.
pub trait IntentBackend: Send + Sync {
    /// Name for the decision log, e.g. "laya-onnx-v1" or "stub".
    fn name(&self) -> &str;
    fn predict(&self, transcript: &str) -> Result<(Intent, f32), BackendError>;
}

