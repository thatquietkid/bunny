//! Tools the assistant can run: notes, clipboard, app launcher, timers.
//!
//! Every tool returns `Result<ToolResult, ToolError>`. A tool never returns an
//! empty or half-filled result: either you get a `ToolResult` with a message
//! for the UI, or a typed `ToolError` that says what went wrong.

// Nothing calls these tools yet (the dispatcher will), so silence "never used"
// warnings for now. Remove this line once the tools are wired in.
#![allow(dead_code)]

pub mod app_catalog;
pub mod app_launch;
pub mod browser;
pub mod clipboard;
pub mod clock_timer;
pub mod excel;
pub mod keyboard;
pub mod notes;
pub mod screen;
pub mod timer;
pub mod windowing;

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

/// What a tool hands back when it worked.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    /// Always `true` here. Failures are returned as a `ToolError` instead.
    pub ok: bool,
    /// Short, human-readable line for the UI (never empty).
    pub display: String,
    /// Extra text the LLM may need (for example the clipboard contents). It is
    /// masked before it leaves the machine and is not shown in the pill.
    pub context: Option<String>,
    /// How to reverse this action, if it can be reversed.
    pub undo: Option<UndoToken>,
}

impl ToolResult {
    pub fn success(display: impl Into<String>, undo: Option<UndoToken>) -> Self {
        let display = display.into();
        debug_assert!(!display.is_empty(), "a ToolResult needs a display message");
        Self {
            ok: true,
            display,
            context: None,
            undo,
        }
    }

    /// Attach text the LLM should see (already safe to send).
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }
}

/// A receipt that can be used to reverse a tool's action (Task 4 stores these).
#[derive(Debug, Clone, PartialEq)]
pub struct UndoToken {
    /// Unique per token, so the UI can tell which undo pill was clicked.
    pub id: u64,
    /// The tool that produced it, e.g. "notes.create".
    pub tool: &'static str,
    /// The inverse action to run.
    pub action: UndoAction,
}

impl UndoToken {
    pub fn new(tool: &'static str, action: UndoAction) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            tool,
            action,
        }
    }
}

/// The inverse of each undoable tool.
#[derive(Debug, Clone, PartialEq)]
pub enum UndoAction {
    /// Undo `notes.create`: delete the note again.
    DeleteNote { id: i64 },
    /// Undo `notes.delete`: put the deleted note back, with the same id.
    RestoreNote { note: Note },
    /// Undo `clipboard.set`: put `previous` back, but only if the clipboard
    /// still holds `applied` (the text we set). `previous` is `None` when the
    /// clipboard had no text.
    RestoreClipboard {
        previous: Option<String>,
        applied: String,
    },
    /// Undo `timer.set`: cancel that timer.
    CancelTimer { id: u64 },
    /// Undo `timer.cancel`: start the timer again with the time it had left.
    ResumeTimer {
        label: Option<String>,
        remaining_secs: u64,
    },
    /// Undo `keyboard.type`: cannot truly undo typing, but we can note what
    /// was typed so the user knows. The action is to acknowledge.
    AcknowledgeTyping { text: String, app: String },
    /// Undo `app.launch`: close the app we just launched.
    CloseLaunchedApp { app: String },
    /// Undo `excel.write`: restore previous cell values. We store the range
    /// and the previous values (if any) so they can be restored.
    RestoreExcelCells {
        start_cell: String,
        sheet: Option<String>,
        previous_values: Vec<Vec<Option<String>>>,
    },
}

/// A saved note.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: i64,
    pub text: String,
    /// Seconds since 1970-01-01 UTC.
    pub created_at: i64,
}

/// Everything that can go wrong in a tool.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolError {
    /// An argument was missing, empty, too long or out of range.
    InvalidArgs { field: &'static str, reason: String },
    /// The note or timer asked for does not exist (any more).
    NotFound(String),
    /// `app.launch` was asked for something that is not on the allowlist.
    NotAllowed { app: String },
    /// The notes database failed.
    Storage(String),
    /// The system clipboard failed.
    Clipboard(String),
    /// Starting an app failed.
    Launch(String),
    /// Reading the screen failed (no window, no OCR language, no pixels).
    Screen(String),
    /// Microsoft Excel failed to start, or did not keep a written value.
    Excel(String),
}

impl ToolError {
    /// Short, stable code for the UI and for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            ToolError::InvalidArgs { .. } => "invalid_args",
            ToolError::NotFound(_) => "not_found",
            ToolError::NotAllowed { .. } => "not_allowed",
            ToolError::Storage(_) => "storage",
            ToolError::Clipboard(_) => "clipboard",
            ToolError::Launch(_) => "launch",
            ToolError::Screen(_) => "screen",
            ToolError::Excel(_) => "excel",
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::InvalidArgs { field, reason } => write!(f, "invalid {field}: {reason}"),
            ToolError::NotFound(what) => write!(f, "not found: {what}"),
            ToolError::NotAllowed { app } => write!(
                f,
                "'{app}' is not allowed (only installed apps or built-in tools can be opened)"
            ),
            ToolError::Storage(msg) => write!(f, "notes storage error: {msg}"),
            ToolError::Clipboard(msg) => write!(f, "clipboard error: {msg}"),
            ToolError::Launch(msg) => write!(f, "could not start the app: {msg}"),
            ToolError::Screen(msg) => write!(f, "could not read the screen: {msg}"),
            ToolError::Excel(msg) => write!(f, "excel error: {msg}"),
        }
    }
}

impl std::error::Error for ToolError {}

/// Trim `text` and check it is not empty and not longer than `max_chars`.
pub(crate) fn clean_text(
    field: &'static str,
    text: &str,
    max_chars: usize,
) -> Result<String, ToolError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ToolError::InvalidArgs {
            field,
            reason: "must not be empty".to_string(),
        });
    }
    if text.chars().count() > max_chars {
        return Err(ToolError::InvalidArgs {
            field,
            reason: format!("must be at most {max_chars} characters"),
        });
    }
    Ok(text.to_string())
}

/// First `max_chars` characters of `text` on one line, with "…" if cut.
pub(crate) fn preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    let head = head.replace(['\n', '\r'], " ");
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
