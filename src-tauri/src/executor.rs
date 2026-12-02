//! The executor: the one place that turns a `DispatchDecision` into a tool run.
//!
//! * Safe tools (`notes.create`, `app.launch`, `timer.set`) run at once.
//! * Risky tools (`notes.delete`, `clipboard.set`, `timer.cancel`) do NOT run.
//!   They come back as `Outcome::ApprovalPending`, and run only when the UI
//!   calls `confirm(id)`. `cancel(id)` throws them away.
//! * Every result that can be undone is recorded for the undo pill / Ctrl+Z.
//!
//! "Undo is recovery, approval is prevention. Need both."
//!
//! Undo itself is never gated: it is the user pressing undo, and asking
//! "are you sure?" about an undo would be silly.

// Nothing calls this yet (the dispatcher and UI will), so silence "never used"
// warnings for now. Remove this line once it is wired in.
#![allow(dead_code)]

use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::approval::{ApprovalError, ApprovalGate, PendingApproval};
use crate::cancellation::CancellationToken;
use crate::dispatch_contract::DispatchDecision;
use crate::tools::app_launch::AppLauncher;
use crate::tools::clipboard::{ClipboardTool, MAX_CLIPBOARD_CHARS};
use crate::tools::clock_timer::ClockTimers;
use crate::tools::notes::Notes;
use crate::tools::timer::TimerTool;
use crate::tools::{clean_text, preview, ToolError, ToolResult};
use crate::undo::Undoer;

/// A tool call whose arguments have been checked.
///
/// `NotesDelete.id` and `TimerCancel.id` are `None` only until the call is
/// put in the waiting room; there they are bound to a real id (see `request`).
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCall {
    NotesCreate { text: String },
    NotesDelete { id: Option<i64> },
    ClipboardSet { text: String },
    ClipboardRead,
    AppLaunch { app: String },
    AppClose { app: String },
    BrowserCloseTab,
    BrowserReadPage,
    BrowserScroll {
        direction: String,
        pages: u32,
    },
    BrowserClick {
        target: Option<String>,
        index: Option<usize>,
    },
    SearchWeb { query: String },
    KeyboardType { app: String, text: String },
    ExcelOpen,
    ExcelWrite {
        text: String,
        start_cell: Option<String>,
        sheet: Option<String>,
    },
    TimerSet { minutes: u32, label: Option<String> },
    TimerCancel { id: Option<u64> },
    ScreenReadText { window: Option<String> },
}

/// The parts of a running timer the approval box needs, from either backend.
struct TimerView {
    id: u64,
    label: Option<String>,
    remaining_secs: u64,
}

impl ToolCall {
    /// Check a decision's tool name and arguments strictly.
    ///
    /// This follows the strict-schema rules: the arguments must be a JSON
    /// object, every field must be present (optional ones as `null`), and no
    /// extra fields are allowed.
    pub fn from_decision(decision: &DispatchDecision) -> Result<Self, ExecError> {
        let args = &decision.args;
        match decision.tool.as_str() {
            "notes.create" => {
                let map = object(args, &["text"])?;
                Ok(ToolCall::NotesCreate {
                    text: string_field(map, "text")?,
                })
            }
            "notes.delete" => {
                let map = object(args, &["id"])?;
                Ok(ToolCall::NotesDelete {
                    id: nullable_i64(map, "id")?,
                })
            }
            "notes.delete_last" => {
                object(args, &[])?;
                Ok(ToolCall::NotesDelete { id: None })
            }
            "clipboard.set" => {
                let map = object(args, &["text"])?;
                Ok(ToolCall::ClipboardSet {
                    text: string_field(map, "text")?,
                })
            }
            "app.launch" => {
                let map = object(args, &["app"])?;
                Ok(ToolCall::AppLaunch {
                    app: string_field(map, "app")?,
                })
            }
            "app.close" => {
                let map = object(args, &["app"])?;
                Ok(ToolCall::AppClose {
                    app: string_field(map, "app")?,
                })
            }
            "browser.close_tab" => {
                object(args, &[])?;
                Ok(ToolCall::BrowserCloseTab)
            }
            "browser.read_page" => {
                object(args, &[])?;
                Ok(ToolCall::BrowserReadPage)
            }
            "browser.scroll" => {
                let map = object(args, &["direction", "pages"])?;
                let direction = string_field(map, "direction")?;
                let pages = u64_field(map, "pages")?;
                let pages = u32::try_from(pages).map_err(|_| ToolError::InvalidArgs {
                    field: "pages",
                    reason: "is too large".to_string(),
                })?;
                Ok(ToolCall::BrowserScroll { direction, pages })
            }
            "browser.click" => {
                let map = object(args, &["target", "index"])?;
                let target = nullable_string(map, "target")?;
                let index = nullable_u64(map, "index")?
                    .map(|value| {
                        usize::try_from(value).map_err(|_| ToolError::InvalidArgs {
                            field: "index",
                            reason: "is too large".to_string(),
                        })
                    })
                    .transpose()?;
                Ok(ToolCall::BrowserClick { target, index })
            }
            "search.web" => {
                let map = object(args, &["query"])?;
                Ok(ToolCall::SearchWeb {
                    query: string_field(map, "query")?,
                })
            }
            "keyboard.type" => {
                let map = object(args, &["app", "text"])?;
                Ok(ToolCall::KeyboardType {
                    app: string_field(map, "app")?,
                    text: string_field(map, "text")?,
                })
            }
            "clipboard.read" => {
                object(args, &[])?;
                Ok(ToolCall::ClipboardRead)
            }
            "excel.open" => {
                object(args, &[])?;
                Ok(ToolCall::ExcelOpen)
            }
            "excel.write" => {
                let map = object(args, &["text", "start_cell", "sheet"])?;
                Ok(ToolCall::ExcelWrite {
                    text: string_field(map, "text")?,
                    start_cell: nullable_string(map, "start_cell")?,
                    sheet: nullable_string(map, "sheet")?,
                })
            }
            "timer.set" => {
                let map = object(args, &["minutes", "label"])?;
                let minutes = u64_field(map, "minutes")?;
                let minutes = u32::try_from(minutes).map_err(|_| ToolError::InvalidArgs {
                    field: "minutes",
                    reason: "is too large".to_string(),
                })?;
                Ok(ToolCall::TimerSet {
                    minutes,
                    label: nullable_string(map, "label")?,
                })
            }
            "timer.cancel" => {
                let map = object(args, &["id"])?;
                Ok(ToolCall::TimerCancel {
                    id: nullable_u64(map, "id")?,
                })
            }
            "screen.read_text" => {
                let map = object(args, &["window"])?;
                Ok(ToolCall::ScreenReadText {
                    window: nullable_string(map, "window")?,
                })
            }
            other => Err(ExecError::UnknownTool(preview(other, 40))),
        }
    }

    /// The tool's name, as in the schemas.
    pub fn tool(&self) -> &'static str {
        match self {
            ToolCall::NotesCreate { .. } => "notes.create",
            ToolCall::NotesDelete { .. } => "notes.delete",
            ToolCall::ClipboardSet { .. } => "clipboard.set",
            ToolCall::ClipboardRead => "clipboard.read",
            ToolCall::AppLaunch { .. } => "app.launch",
            ToolCall::AppClose { .. } => "app.close",
            ToolCall::BrowserCloseTab => "browser.close_tab",
            ToolCall::BrowserReadPage => "browser.read_page",
            ToolCall::BrowserScroll { .. } => "browser.scroll",
            ToolCall::BrowserClick { .. } => "browser.click",
            ToolCall::SearchWeb { .. } => "search.web",
            ToolCall::KeyboardType { .. } => "keyboard.type",
            ToolCall::ExcelOpen => "excel.open",
            ToolCall::ExcelWrite { .. } => "excel.write",
            ToolCall::TimerSet { .. } => "timer.set",
            ToolCall::TimerCancel { .. } => "timer.cancel",
            ToolCall::ScreenReadText { .. } => "screen.read_text",
        }
    }

    /// `true` for the tools that must be confirmed before they run.
    pub fn needs_approval(&self) -> bool {
        matches!(
            self,
            ToolCall::NotesDelete { .. }
                | ToolCall::ClipboardSet { .. }
                | ToolCall::TimerCancel { .. }
        )
    }
}

// ---- strict argument helpers ------------------------------------------------

fn bad(field: &'static str, reason: impl Into<String>) -> ExecError {
    ExecError::Tool(ToolError::InvalidArgs {
        field,
        reason: reason.into(),
    })
}

/// `args` must be an object with exactly the `fields`, no more, no fewer.
fn object<'a>(args: &'a Value, fields: &[&'static str]) -> Result<&'a Map<String, Value>, ExecError> {
    let map = args
        .as_object()
        .ok_or_else(|| bad("args", "must be a JSON object"))?;
    for field in fields {
        if !map.contains_key(*field) {
            return Err(bad(field, "is required (use null for \"no value\")"));
        }
    }
    for key in map.keys() {
        if !fields.contains(&key.as_str()) {
            return Err(bad(
                "args",
                format!("unexpected field '{}'", preview(key, 40)),
            ));
        }
    }
    Ok(map)
}

fn string_field(map: &Map<String, Value>, field: &'static str) -> Result<String, ExecError> {
    match map.get(field) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad(field, "must be a string")),
    }
}

fn nullable_string(
    map: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<String>, ExecError> {
    match map.get(field) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(bad(field, "must be a string or null")),
    }
}

fn u64_field(map: &Map<String, Value>, field: &'static str) -> Result<u64, ExecError> {
    map.get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| bad(field, "must be a whole number"))
}

fn nullable_u64(map: &Map<String, Value>, field: &'static str) -> Result<Option<u64>, ExecError> {
    match map.get(field) {
        Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| bad(field, "must be a whole number or null")),
        None => Err(bad(field, "is required")),
    }
}

fn nullable_i64(map: &Map<String, Value>, field: &'static str) -> Result<Option<i64>, ExecError> {
    match map.get(field) {
        Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| bad(field, "must be a whole number or null")),
        None => Err(bad(field, "is required")),
    }
}

// ---- results ----------------------------------------------------------------

/// What happened to a tool call.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The tool ran. The result is already recorded for undo.
    Done(ToolResult),
    /// The tool has NOT run. Show confirm / cancel, then call
    /// `Executor::confirm(id)` or `Executor::cancel(id)`.
    ApprovalPending(PendingApproval),
}

/// Why a tool call did not run or did not finish.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecError {
    /// A tool name that does not exist (yet), e.g. "search.web".
    UnknownTool(String),
    /// The tool itself failed (bad arguments, not found, storage ...).
    Tool(ToolError),
    /// The approval did not go through (expired, already used, too many).
    Approval(ApprovalError),
}

impl ExecError {
    /// Short, stable code for the UI and for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            ExecError::UnknownTool(_) => "unknown_tool",
            ExecError::Tool(err) => err.kind(),
            ExecError::Approval(err) => err.kind(),
        }
    }
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::UnknownTool(name) => write!(f, "there is no tool called '{name}'"),
            ExecError::Tool(err) => err.fmt(f),
            ExecError::Approval(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ExecError {}

impl From<ToolError> for ExecError {
    fn from(err: ToolError) -> Self {
        ExecError::Tool(err)
    }
}

impl From<ApprovalError> for ExecError {
    fn from(err: ApprovalError) -> Self {
        ExecError::Approval(err)
    }
}

// ---- the executor -----------------------------------------------------------

pub struct Executor {
    notes: Arc<Notes>,
    clipboard: Arc<ClipboardTool>,
    timers: Arc<TimerTool>,
    clock_timers: Arc<ClockTimers>,
    launcher: Arc<AppLauncher>,
    undoer: Arc<Undoer>,
    gate: ApprovalGate<ToolCall>,
}

impl Executor {
    /// The normal way to build one. Undo and approval use their defaults
    /// (5 second undo window, 30 second approval window).
    pub fn new(
        notes: Arc<Notes>,
        clipboard: Arc<ClipboardTool>,
        timers: Arc<TimerTool>,
        launcher: Arc<AppLauncher>,
    ) -> Self {
        let undoer = Arc::new(Undoer::new(
            Arc::clone(&notes),
            Arc::clone(&clipboard),
            Arc::clone(&timers),
            Arc::clone(&launcher),
        ));
        Self::with_parts(notes, clipboard, timers, launcher, undoer, ApprovalGate::new())
    }

    /// Like `new`, with your own undoer and gate (tests give them fake clocks).
    /// The undoer must use the same tools, or undo would act on other data.
    pub fn with_parts(
        notes: Arc<Notes>,
        clipboard: Arc<ClipboardTool>,
        timers: Arc<TimerTool>,
        launcher: Arc<AppLauncher>,
        undoer: Arc<Undoer>,
        gate: ApprovalGate<ToolCall>,
    ) -> Self {
        Self {
            notes,
            clipboard,
            timers,
            clock_timers: Arc::new(ClockTimers::new()),
            launcher,
            undoer,
            gate,
        }
    }

    /// Timers Island created in the Windows Clock app. `timer.cancel` has to
    /// look here as well as in the in-process timer tool.
    pub fn clock_timers(&self) -> &ClockTimers {
        &self.clock_timers
    }

    /// The app Island opened or typed into most recently. The rules engine
    /// uses it to understand "write hello world on it".
    pub fn recent_app(&self) -> Option<String> {
        self.launcher.recent_app()
    }

    /// Access the app launcher for disambiguation checks.
    pub fn launcher(&self) -> &AppLauncher {
        &self.launcher
    }

    /// For the undo pill (`offer`) and for Ctrl+Z (`undo_latest`).
    pub fn undoer(&self) -> &Undoer {
        &self.undoer
    }

    /// What the confirm / cancel box should show right now.
    pub fn pending(&self) -> Vec<PendingApproval> {
        self.gate.pending()
    }

    /// Run (or hold) every decision. One failing does not stop the others, so
    /// "open calculator and note: milk" gives two answers, in order.
    pub fn dispatch_all(&self, decisions: &[DispatchDecision]) -> Vec<Result<Outcome, ExecError>> {
        decisions.iter().map(|d| self.dispatch(d)).collect()
    }

    /// Check one decision and run it, or hold it for approval.
    pub fn dispatch(&self, decision: &DispatchDecision) -> Result<Outcome, ExecError> {
        self.execute(ToolCall::from_decision(decision)?)
    }

    /// Dispatch with the utterance's cancellation token. A cancelled request
    /// is rejected before it starts; if cancellation arrives while a tool is
    /// running, that tool finishes and its outcome is discarded.
    pub fn dispatch_with_cancellation(
        &self,
        decision: &DispatchDecision,
        cancellation: &CancellationToken,
    ) -> Result<Option<Outcome>, ExecError> {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let call = ToolCall::from_decision(decision)?;
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let outcome = self.execute(call)?;
        if cancellation.is_cancelled() {
            if let Outcome::ApprovalPending(pending) = &outcome {
                let _ = self.cancel(pending.id);
            }
            Ok(None)
        } else {
            Ok(Some(outcome))
        }
    }

    /// Run a checked call, or hold it for approval.
    pub fn execute(&self, call: ToolCall) -> Result<Outcome, ExecError> {
        if !call.needs_approval() {
            return self.run(call).map(Outcome::Done);
        }
        // Look first, so the box says exactly what will happen, and so a
        // doomed request ("delete the last note" with no notes) fails now
        // instead of after the user clicked confirm.
        let (bound, summary) = self.describe(call)?;
        let pending = self.gate.request(bound.tool(), summary, bound)?;
        Ok(Outcome::ApprovalPending(pending))
    }

    /// The user clicked confirm: now (and only now) the tool runs.
    pub fn confirm(&self, id: u64) -> Result<ToolResult, ExecError> {
        let call = self.gate.approve(id)?;
        self.run(call)
    }

    /// The user clicked cancel: nothing runs.
    pub fn cancel(&self, id: u64) -> Result<(), ExecError> {
        self.gate.reject(id).map_err(ExecError::from)
    }

    /// Work out what a gated call would do, WITHOUT doing it. Returns the call
    /// with "the last note" / "the latest timer" pinned to a real id (so if a
    /// newer note appears while the box is open, confirm still deletes the one
    /// the user was shown), and the sentence for the box.
    fn describe(&self, call: ToolCall) -> Result<(ToolCall, String), ExecError> {
        match call {
            ToolCall::NotesDelete { id } => {
                let note = match id {
                    Some(id) => self.notes.get(id)?,
                    None => self.notes.latest()?,
                }
                .ok_or_else(|| match id {
                    Some(id) => ToolError::NotFound(format!("note #{id}")),
                    None => ToolError::NotFound("no notes to delete".to_string()),
                })?;
                let summary = format!("Delete note #{}: {}", note.id, preview(&note.text, 40));
                Ok((ToolCall::NotesDelete { id: Some(note.id) }, summary))
            }
            ToolCall::ClipboardSet { text } => {
                let text = clean_text("text", &text, MAX_CLIPBOARD_CHARS)?;
                let summary = format!("Replace your clipboard with: {}", preview(&text, 40));
                Ok((ToolCall::ClipboardSet { text }, summary))
            }
            ToolCall::TimerCancel { id } => {
                let info = self.peek_timer(id).ok_or_else(|| match id {
                    Some(id) => ToolError::NotFound(format!("timer #{id} is not running")),
                    None => ToolError::NotFound("no timer is running".to_string()),
                })?;
                let left = if info.remaining_secs >= 60 {
                    format!("{} min left", info.remaining_secs.div_ceil(60))
                } else {
                    format!("{} sec left", info.remaining_secs)
                };
                let name = match &info.label {
                    Some(label) => format!("{}, {left}", preview(label, 40)),
                    None => left,
                };
                let summary = format!("Cancel timer #{} ({name})", info.id);
                Ok((ToolCall::TimerCancel { id: Some(info.id) }, summary))
            }
            // Never gated, so never described.
            other => Ok((other.clone(), other.tool().to_string())),
        }
    }

    /// The timer the approval box should describe. Clock timers are checked
    /// first because they are not in the in-process timer list.
    fn peek_timer(&self, id: Option<u64>) -> Option<TimerView> {
        if let Some(info) = self.clock_timers.peek(id) {
            return Some(TimerView {
                id: info.id,
                label: Some(info.label),
                remaining_secs: info.remaining_secs,
            });
        }
        self.timers.peek(id).map(|info| TimerView {
            id: info.id,
            label: info.label,
            remaining_secs: info.remaining_secs,
        })
    }

    /// Actually run a call and record its undo token. Only `execute` (for safe
    /// tools) and `confirm` (for approved ones) get here.
    fn run(&self, call: ToolCall) -> Result<ToolResult, ExecError> {
        let result = match call {
            ToolCall::NotesCreate { text } => self.notes.create(&text),
            ToolCall::NotesDelete { id } => self.notes.delete(id),
            ToolCall::ClipboardSet { text } => self.clipboard.set(&text),
            ToolCall::ClipboardRead => self.clipboard.read(),
            ToolCall::AppLaunch { app } => self.launcher.launch(&app),
            ToolCall::AppClose { app } => self.launcher.close(&app),
            ToolCall::BrowserCloseTab => self.launcher.close_tab(),
            ToolCall::BrowserReadPage => self.launcher.read_page(),
            ToolCall::BrowserScroll { direction, pages } => {
                self.launcher.scroll_page(&direction, pages)
            }
            ToolCall::BrowserClick { target, index } => {
                self.launcher.click_page(target.as_deref(), index)
            }
            ToolCall::SearchWeb { query } => self.launcher.open_search(&query),
            ToolCall::KeyboardType { app, text } => self.launcher.type_into(&app, &text),
            ToolCall::ExcelOpen => crate::tools::excel::open(),
            ToolCall::ExcelWrite {
                text,
                start_cell,
                sheet,
            } => crate::tools::excel::write(&text, start_cell.as_deref(), sheet.as_deref()),
            ToolCall::ScreenReadText { window } => {
                crate::tools::screen::read_text(window.as_deref())
            }
            ToolCall::TimerSet { minutes, label } => {
                // Prefer the system Clock app, the way Siri and Google
                // Assistant hand timers to the OS. If automation is not
                // available, fall back to the in-process timer below.
                #[cfg(all(windows, not(test)))]
                {
                    match crate::tools::clock_timer::set_timer(minutes, label.as_deref()) {
                        Ok(clock_label) => {
                            let id = self.clock_timers.record(&clock_label, minutes);
                            let display = match label.as_deref().map(str::trim) {
                                Some(label) if !label.is_empty() => format!(
                                    "Started a {minutes}-minute timer in Clock: {}",
                                    preview(label, 40)
                                ),
                                _ => format!("Started a {minutes}-minute timer in Clock"),
                            };
                            let mut result = ToolResult::success(display, None);
                            result.context = Some(format!(
                                "Clock timer id {id}, label \"{clock_label}\"."
                            ));
                            return Ok(result);
                        }
                        Err(error) => eprintln!(
                            "Clock timer automation failed ({error}); using the Island timer instead."
                        ),
                    }
                }
                self.timers.set(minutes, label.as_deref())
            }
            ToolCall::TimerCancel { id } => {
                // A Clock timer lives in the Clock app, not in the local timer
                // tool, so try that registry first. A failed automation run
                // puts the timer back, because it is still counting down.
                if let Some(id) = id {
                    if let Some(timer) = self.clock_timers.take(Some(id)) {
                        if let Err(error) = crate::tools::clock_timer::cancel_timer(&timer.label) {
                            self.clock_timers.restore(timer);
                            return Err(ExecError::Tool(ToolError::Launch(error)));
                        }
                        let display = format!(
                            "Cancelled the timer in Clock: {}",
                            preview(&timer.label, 40)
                        );
                        return Ok(ToolResult::success(display, None));
                    }
                }
                self.timers.cancel(id)
            }
        }?;
        self.undoer.record(&result);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::APPROVAL_WINDOW;
    use crate::rules::RulesEngine;
    use crate::tools::app_launch::{AllowedApp, Launcher};
    use crate::tools::clipboard::ClipboardBackend;
    use crate::undo::{UndoError, UndoStack, UNDO_WINDOW};
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use tokio::runtime::Handle;

    // ---- fakes ------------------------------------------------------------

    #[derive(Clone)]
    struct FakeClock {
        base: Instant,
        offset: Arc<Mutex<Duration>>,
    }

    impl FakeClock {
        fn new() -> Self {
            FakeClock {
                base: Instant::now(),
                offset: Arc::default(),
            }
        }
        fn now(&self) -> Instant {
            self.base + *self.offset.lock().unwrap()
        }
        fn advance(&self, by: Duration) {
            *self.offset.lock().unwrap() += by;
        }
    }

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Option<String>>>);

    impl Memory {
        fn content(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
        fn put(&self, text: &str) {
            *self.0.lock().unwrap() = Some(text.to_string());
        }
    }

    impl ClipboardBackend for Memory {
        fn get_text(&mut self) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn set_text(&mut self, text: &str) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(text.to_string());
            Ok(())
        }
        fn clear(&mut self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct Recorder {
        apps: Arc<Mutex<Vec<AllowedApp>>>,
        running: Arc<Mutex<Vec<AllowedApp>>>,
        closed: Arc<Mutex<Vec<AllowedApp>>>,
        urls: Arc<Mutex<Vec<String>>>,
        typed: Arc<Mutex<Vec<String>>>,
        tabs_closed: Arc<Mutex<usize>>,
    }

    impl Launcher for Recorder {
        fn launch(&self, app: AllowedApp) -> Result<(), String> {
            self.apps.lock().unwrap().push(app);
            self.running.lock().unwrap().push(app);
            Ok(())
        }

        fn focus(&self, app: AllowedApp) -> Result<bool, String> {
            Ok(self.running.lock().unwrap().contains(&app))
        }

        fn close(&self, app: AllowedApp) -> Result<usize, String> {
            let mut running = self.running.lock().unwrap();
            let before = running.len();
            running.retain(|open| *open != app);
            let closed = before - running.len();
            if closed > 0 {
                self.closed.lock().unwrap().push(app);
            }
            Ok(closed)
        }

        fn close_tab(&self) -> Result<bool, String> {
            *self.tabs_closed.lock().unwrap() += 1;
            Ok(true)
        }

        fn open_url(&self, url: &str) -> Result<(), String> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(())
        }

        fn type_text(&self, text: &str) -> Result<(), String> {
            self.typed.lock().unwrap().push(text.to_string());
            Ok(())
        }
    }

    struct Rig {
        exec: Executor,
        notes: Arc<Notes>,
        timers: Arc<TimerTool>,
        clipboard: Memory,
        launched: Recorder,
        clock: FakeClock,
    }

    /// Call from inside `#[tokio::test]`: the timer tool needs a runtime.
    fn rig() -> Rig {
        rig_with_capacity(8)
    }

    fn rig_with_capacity(max_pending: usize) -> Rig {
        let clock = FakeClock::new();
        let clipboard = Memory::default();
        let launched = Recorder::default();
        let notes = Arc::new(Notes::open_in_memory().unwrap());
        let tool = Arc::new(ClipboardTool::new(Box::new(clipboard.clone())));
        let timers = Arc::new(TimerTool::new(Handle::current(), |_| {}));

        let undo_clock = clock.clone();
        let launcher = Arc::new(AppLauncher::new(Box::new(launched.clone())));
        let undoer = Arc::new(Undoer::with_stack(
            UndoStack::with_clock(10, UNDO_WINDOW, move || undo_clock.now()),
            Arc::clone(&notes),
            Arc::clone(&tool),
            Arc::clone(&timers),
            Arc::clone(&launcher),
        ));
        let gate_clock = clock.clone();
        let gate = ApprovalGate::with_clock(max_pending, APPROVAL_WINDOW, move || gate_clock.now());

        let exec = Executor::with_parts(
            Arc::clone(&notes),
            tool,
            Arc::clone(&timers),
            Arc::new(AppLauncher::new(Box::new(launched.clone()))),
            undoer,
            gate,
        );
        Rig {
            exec,
            notes,
            timers,
            clipboard,
            launched,
            clock,
        }
    }

    fn decision(tool: &str, args: Value) -> DispatchDecision {
        DispatchDecision {
            tool: tool.to_string(),
            args,
            matched: String::new(),
        }
    }

    fn done(outcome: Result<Outcome, ExecError>) -> ToolResult {
        match outcome {
            Ok(Outcome::Done(result)) => result,
            other => panic!("expected Done, got {other:?}"),
        }
    }

    fn pending(outcome: Result<Outcome, ExecError>) -> PendingApproval {
        match outcome {
            Ok(Outcome::ApprovalPending(pending)) => pending,
            other => panic!("expected ApprovalPending, got {other:?}"),
        }
    }

    fn make_note(rig: &Rig, text: &str) -> i64 {
        let result = done(rig.exec.dispatch(&decision("notes.create", json!({ "text": text }))));
        match result.undo.expect("create gives an undo token").action {
            crate::tools::UndoAction::DeleteNote { id } => id,
            other => panic!("unexpected undo action {other:?}"),
        }
    }

    fn make_timer(rig: &Rig, minutes: u32) -> u64 {
        let result = done(rig.exec.dispatch(&decision(
            "timer.set",
            json!({ "minutes": minutes, "label": null }),
        )));
        match result.undo.expect("set gives an undo token").action {
            crate::tools::UndoAction::CancelTimer { id } => id,
            other => panic!("unexpected undo action {other:?}"),
        }
    }

    // ---- safe tools run at once --------------------------------------------

    #[tokio::test]
    async fn safe_tools_run_immediately() {
        let rig = rig();

        let note = done(rig.exec.dispatch(&decision("notes.create", json!({ "text": "milk" }))));
        assert!(note.ok);
        assert!(note.display.contains("milk"));
        assert!(rig.notes.latest().unwrap().is_some());

        let launch = done(rig.exec.dispatch(&decision("app.launch", json!({ "app": "calculator" }))));
        assert!(launch.ok);
        assert_eq!(*rig.launched.apps.lock().unwrap(), vec![AllowedApp::Calculator]);

        let timer = done(rig.exec.dispatch(&decision(
            "timer.set",
            json!({ "minutes": 5, "label": "tea" }),
        )));
        assert!(timer.display.contains("tea"));

        assert!(rig.exec.pending().is_empty(), "nothing needed approval");
    }

    #[tokio::test]
    async fn reading_the_clipboard_returns_its_text_as_context() {
        let rig = rig();
        rig.clipboard.put("From: jane@example.com\nSee you at noon.");
        let result = done(rig.exec.dispatch(&decision("clipboard.read", json!({}))));
        assert!(result.ok);
        assert!(result.display.contains("characters"));
        assert_eq!(
            result.context.as_deref(),
            Some("From: jane@example.com\nSee you at noon.")
        );
    }

    #[tokio::test]
    async fn search_and_typing_run_immediately() {
        let rig = rig();

        done(rig.exec.dispatch(&decision(
            "search.web",
            json!({ "query": "cheap flights" }),
        )));
        assert_eq!(
            *rig.launched.urls.lock().unwrap(),
            vec!["https://www.google.com/search?q=cheap+flights".to_string()]
        );

        done(rig.exec.dispatch(&decision(
            "keyboard.type",
            json!({ "app": "chrome", "text": "cheap flights" }),
        )));
        assert_eq!(
            *rig.launched.apps.lock().unwrap(),
            vec![AllowedApp::Chrome]
        );
        assert_eq!(
            *rig.launched.typed.lock().unwrap(),
            vec!["cheap flights".to_string()]
        );
    }

    #[tokio::test]
    async fn closing_an_app_closes_its_windows_and_clears_the_recent_app() {
        let rig = rig();
        done(rig.exec.dispatch(&decision("app.launch", json!({ "app": "notepad" }))));
        assert_eq!(rig.exec.recent_app(), Some("notepad".to_string()));

        let result = done(rig.exec.dispatch(&decision("app.close", json!({ "app": "notepad" }))));
        assert_eq!(result.display, "Closed Notepad");
        assert_eq!(rig.exec.recent_app(), None);
        assert_eq!(*rig.launched.closed.lock().unwrap(), vec![AllowedApp::Notepad]);
    }

    #[tokio::test]
    async fn closing_the_browser_tab_uses_the_browser_shortcut() {
        let rig = rig();
        let result = done(rig.exec.dispatch(&decision("browser.close_tab", json!({}))));
        assert_eq!(result.display, "Closed the browser tab");
        assert_eq!(*rig.launched.tabs_closed.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn launching_an_app_that_is_already_open_focuses_it_instead() {
        let rig = rig();
        done(rig.exec.dispatch(&decision("app.launch", json!({ "app": "notepad" }))));
        let second = done(rig.exec.dispatch(&decision("app.launch", json!({ "app": "notepad" }))));

        assert_eq!(second.display, "Focused Notepad");
        assert_eq!(
            *rig.launched.apps.lock().unwrap(),
            vec![AllowedApp::Notepad],
            "no second Notepad window"
        );
    }

    #[tokio::test]
    async fn typing_into_an_open_app_reuses_its_window() {
        let rig = rig();
        done(rig.exec.dispatch(&decision("app.launch", json!({ "app": "notepad" }))));
        done(rig.exec.dispatch(&decision(
            "keyboard.type",
            json!({ "app": "notepad", "text": "hello world" }),
        )));

        assert_eq!(*rig.launched.apps.lock().unwrap(), vec![AllowedApp::Notepad]);
        assert_eq!(
            *rig.launched.typed.lock().unwrap(),
            vec!["hello world".to_string()]
        );
    }

    #[tokio::test]
    async fn results_that_can_be_undone_are_recorded() {
        let rig = rig();
        make_note(&rig, "milk");
        assert_eq!(rig.exec.undoer().offer().unwrap().tool, "notes.create");
    }

    // ---- gated tools do not run until confirmed -------------------------------

    #[tokio::test]
    async fn notes_delete_waits_for_confirm() {
        let rig = rig();
        let id = make_note(&rig, "buy milk");

        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": id }))));
        assert_eq!(p.tool, "notes.delete");
        assert_eq!(p.summary, format!("Delete note #{id}: buy milk"));
        assert!(rig.notes.get(id).unwrap().is_some(), "not deleted yet");

        let result = rig.exec.confirm(p.id).unwrap();
        assert!(result.ok);
        assert!(result.undo.is_some());
        assert!(rig.notes.get(id).unwrap().is_none(), "deleted after confirm");
        assert!(rig.exec.pending().is_empty());
    }

    #[tokio::test]
    async fn clipboard_set_waits_for_confirm() {
        let rig = rig();
        rig.clipboard.put("mine");

        let p = pending(rig.exec.dispatch(&decision("clipboard.set", json!({ "text": "  hello  " }))));
        assert_eq!(p.tool, "clipboard.set");
        assert_eq!(p.summary, "Replace your clipboard with: hello");
        assert_eq!(rig.clipboard.content().as_deref(), Some("mine"), "untouched so far");

        rig.exec.confirm(p.id).unwrap();
        assert_eq!(rig.clipboard.content().as_deref(), Some("hello"));
    }

    #[tokio::test]
    async fn timer_cancel_waits_for_confirm() {
        let rig = rig();
        let timer = make_timer(&rig, 5);

        let p = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": timer }))));
        assert_eq!(p.tool, "timer.cancel");
        assert!(p.summary.contains(&format!("#{timer}")));
        assert!(p.summary.contains("5 min left"), "{}", p.summary);
        assert!(rig.timers.is_running(timer), "still running");

        rig.exec.confirm(p.id).unwrap();
        assert!(!rig.timers.is_running(timer));
    }

    #[tokio::test]
    async fn cancel_means_nothing_runs() {
        let rig = rig();
        let note = make_note(&rig, "keep");
        rig.clipboard.put("mine");
        let timer = make_timer(&rig, 5);

        let a = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": note }))));
        let b = pending(rig.exec.dispatch(&decision("clipboard.set", json!({ "text": "x" }))));
        let c = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": timer }))));
        for p in [&a, &b, &c] {
            rig.exec.cancel(p.id).unwrap();
        }

        assert!(rig.notes.get(note).unwrap().is_some());
        assert_eq!(rig.clipboard.content().as_deref(), Some("mine"));
        assert!(rig.timers.is_running(timer));
        assert!(rig.exec.pending().is_empty());
        // A cancelled request cannot be confirmed afterwards.
        assert_eq!(rig.exec.confirm(a.id).unwrap_err().kind(), "approval_unknown");
    }

    #[tokio::test]
    async fn a_request_cannot_be_confirmed_twice() {
        let rig = rig();
        let id = make_note(&rig, "x");
        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": id }))));
        rig.exec.confirm(p.id).unwrap();
        assert_eq!(rig.exec.confirm(p.id).unwrap_err().kind(), "approval_unknown");
    }

    #[tokio::test]
    async fn an_unconfirmed_request_lapses_and_nothing_runs() {
        let rig = rig();
        let id = make_note(&rig, "keep");
        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": id }))));

        rig.clock.advance(Duration::from_secs(31));
        assert!(rig.exec.pending().is_empty());
        let err = rig.exec.confirm(p.id).unwrap_err();
        assert_eq!(err, ExecError::Approval(ApprovalError::Expired));
        assert!(rig.notes.get(id).unwrap().is_some(), "late confirm does nothing");
    }

    // ---- "last note" / "latest timer" are pinned when asked -----------------

    #[tokio::test]
    async fn delete_last_note_deletes_the_note_the_user_was_shown() {
        let rig = rig();
        let first = make_note(&rig, "first");
        let p = pending(rig.exec.dispatch(&decision("notes.delete_last", json!({}))));
        assert!(p.summary.contains("first"));

        // A newer note appears while the box is open.
        let second = make_note(&rig, "second");
        rig.exec.confirm(p.id).unwrap();

        assert!(rig.notes.get(first).unwrap().is_none(), "the shown note went");
        assert!(rig.notes.get(second).unwrap().is_some(), "the new one is safe");
    }

    #[tokio::test]
    async fn null_id_means_the_newest_note() {
        let rig = rig();
        make_note(&rig, "older");
        let newest = make_note(&rig, "newer");
        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": null }))));
        assert!(p.summary.contains(&format!("#{newest}")));
    }

    #[tokio::test]
    async fn cancel_timer_with_null_id_cancels_the_timer_the_user_was_shown() {
        let rig = rig();
        let first = make_timer(&rig, 5);
        let p = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": null }))));
        assert!(p.summary.contains(&format!("#{first}")));

        let second = make_timer(&rig, 10);
        rig.exec.confirm(p.id).unwrap();
        assert!(!rig.timers.is_running(first));
        assert!(rig.timers.is_running(second), "the newer timer is safe");
    }

    #[tokio::test]
    async fn the_box_names_a_timer_label() {
        let rig = rig();
        done(rig.exec.dispatch(&decision("timer.set", json!({ "minutes": 3, "label": "tea" }))));
        let p = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": null }))));
        assert!(p.summary.contains("tea"), "{}", p.summary);
        assert!(p.summary.contains("3 min left"), "{}", p.summary);
    }

    // ---- doomed requests fail before asking ------------------------------------

    #[tokio::test]
    async fn nothing_to_delete_is_an_error_not_a_question() {
        let rig = rig();
        let err = rig
            .exec
            .dispatch(&decision("notes.delete", json!({ "id": null })))
            .unwrap_err();
        assert_eq!(err.kind(), "not_found");
        let err = rig
            .exec
            .dispatch(&decision("notes.delete", json!({ "id": 99 })))
            .unwrap_err();
        assert_eq!(err.kind(), "not_found");
        assert!(rig.exec.pending().is_empty(), "no pointless confirm box");
    }

    #[tokio::test]
    async fn no_timer_to_cancel_is_an_error_not_a_question() {
        let rig = rig();
        let err = rig
            .exec
            .dispatch(&decision("timer.cancel", json!({ "id": null })))
            .unwrap_err();
        assert_eq!(err.kind(), "not_found");
        assert!(rig.exec.pending().is_empty());
    }

    #[tokio::test]
    async fn bad_clipboard_text_is_refused_before_asking() {
        let rig = rig();
        rig.clipboard.put("mine");
        for text in ["", "   "] {
            let err = rig
                .exec
                .dispatch(&decision("clipboard.set", json!({ "text": text })))
                .unwrap_err();
            assert_eq!(err.kind(), "invalid_args");
        }
        let huge = "x".repeat(MAX_CLIPBOARD_CHARS + 1);
        assert!(rig
            .exec
            .dispatch(&decision("clipboard.set", json!({ "text": huge })))
            .is_err());
        assert!(rig.exec.pending().is_empty());
        assert_eq!(rig.clipboard.content().as_deref(), Some("mine"));
    }

    #[tokio::test]
    async fn something_that_vanished_while_waiting_is_a_typed_error() {
        let rig = rig();
        let id = make_note(&rig, "x");
        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": id }))));
        rig.notes.delete(Some(id)).unwrap(); // gone by another route
        let err = rig.exec.confirm(p.id).unwrap_err();
        assert_eq!(err.kind(), "not_found");
    }

    #[tokio::test]
    async fn several_requests_wait_independently() {
        let rig = rig();
        let a = make_note(&rig, "a");
        let timer = make_timer(&rig, 5);
        let pa = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": a }))));
        let pt = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": timer }))));
        assert_eq!(rig.exec.pending().len(), 2);

        rig.exec.confirm(pt.id).unwrap();
        assert!(rig.notes.get(a).unwrap().is_some(), "the other one still waits");
        assert_eq!(rig.exec.pending().len(), 1);
        rig.exec.cancel(pa.id).unwrap();
        assert!(rig.notes.get(a).unwrap().is_some());
    }

    #[tokio::test]
    async fn too_many_waiting_requests_is_a_typed_error() {
        let rig = rig_with_capacity(2);
        for text in ["one", "two"] {
            pending(rig.exec.dispatch(&decision("clipboard.set", json!({ "text": text }))));
        }
        let err = rig
            .exec
            .dispatch(&decision("clipboard.set", json!({ "text": "three" })))
            .unwrap_err();
        assert_eq!(err, ExecError::Approval(ApprovalError::TooManyPending));
        assert_eq!(rig.clipboard.content(), None, "nothing ran");
    }

    // ---- undo works alongside approval ---------------------------------------------

    #[tokio::test]
    async fn undo_after_a_confirmed_delete_brings_the_note_back_without_asking() {
        let rig = rig();
        let id = make_note(&rig, "precious");
        let p = pending(rig.exec.dispatch(&decision("notes.delete", json!({ "id": id }))));
        rig.exec.confirm(p.id).unwrap();

        let undone = rig.exec.undoer().undo_latest().unwrap();
        assert!(undone.ok);
        assert_eq!(rig.notes.get(id).unwrap().unwrap().text, "precious");
        assert!(rig.exec.pending().is_empty(), "undo is not gated");
    }

    #[tokio::test]
    async fn undo_of_a_confirmed_clipboard_set_respects_the_five_seconds() {
        let rig = rig();
        rig.clipboard.put("before");
        let p = pending(rig.exec.dispatch(&decision("clipboard.set", json!({ "text": "after" }))));
        rig.exec.confirm(p.id).unwrap();
        assert_eq!(rig.clipboard.content().as_deref(), Some("after"));

        rig.exec.undoer().undo_latest().unwrap();
        assert_eq!(rig.clipboard.content().as_deref(), Some("before"));
    }

    #[tokio::test]
    async fn undo_of_a_confirmed_clipboard_set_leaves_a_newer_copy_alone() {
        let rig = rig();
        rig.clipboard.put("before");
        let p = pending(rig.exec.dispatch(&decision("clipboard.set", json!({ "text": "after" }))));
        rig.exec.confirm(p.id).unwrap();
        rig.clipboard.put("user copied this meanwhile");

        let err = rig.exec.undoer().undo_latest().unwrap_err();
        assert_eq!(err, UndoError::ClipboardChanged);
        assert_eq!(
            rig.clipboard.content().as_deref(),
            Some("user copied this meanwhile")
        );
    }

    #[tokio::test]
    async fn undo_of_a_confirmed_timer_cancel_restarts_the_timer() {
        let rig = rig();
        let timer = make_timer(&rig, 5);
        let p = pending(rig.exec.dispatch(&decision("timer.cancel", json!({ "id": timer }))));
        rig.exec.confirm(p.id).unwrap();
        assert!(!rig.timers.is_running(timer));

        rig.exec.undoer().undo_latest().unwrap();
        let restarted = rig.timers.peek(None).expect("a timer is running again");
        assert!(restarted.remaining_secs > 290);
    }

    #[tokio::test]
    async fn a_failed_tool_leaves_nothing_to_undo() {
        let rig = rig();
        let _ = rig.exec.dispatch(&decision("notes.create", json!({ "text": "  " })));
        assert!(rig.exec.undoer().offer().is_none());
    }

    // ---- strict argument checking ------------------------------------------------------

    fn parse(tool: &str, args: Value) -> Result<ToolCall, ExecError> {
        ToolCall::from_decision(&decision(tool, args))
    }

    #[test]
    fn well_formed_decisions_parse() {
        assert_eq!(
            parse("notes.create", json!({ "text": "hi" })).unwrap(),
            ToolCall::NotesCreate { text: "hi".into() }
        );
        assert_eq!(
            parse("notes.delete", json!({ "id": 3 })).unwrap(),
            ToolCall::NotesDelete { id: Some(3) }
        );
        assert_eq!(
            parse("notes.delete", json!({ "id": null })).unwrap(),
            ToolCall::NotesDelete { id: None }
        );
        assert_eq!(
            parse("notes.delete_last", json!({})).unwrap(),
            ToolCall::NotesDelete { id: None }
        );
        assert_eq!(
            parse("clipboard.set", json!({ "text": "hi" })).unwrap(),
            ToolCall::ClipboardSet { text: "hi".into() }
        );
        assert_eq!(
            parse("app.launch", json!({ "app": "notepad" })).unwrap(),
            ToolCall::AppLaunch { app: "notepad".into() }
        );
        assert_eq!(
            parse("app.close", json!({ "app": "chrome" })).unwrap(),
            ToolCall::AppClose { app: "chrome".into() }
        );
        assert_eq!(
            parse("browser.close_tab", json!({})).unwrap(),
            ToolCall::BrowserCloseTab
        );
        assert_eq!(
            parse("search.web", json!({ "query": "cats" })).unwrap(),
            ToolCall::SearchWeb { query: "cats".into() }
        );
        assert_eq!(
            parse("keyboard.type", json!({ "app": "chrome", "text": "cheap flights" })).unwrap(),
            ToolCall::KeyboardType {
                app: "chrome".into(),
                text: "cheap flights".into()
            }
        );
        assert_eq!(
            parse("clipboard.read", json!({})).unwrap(),
            ToolCall::ClipboardRead
        );
        assert_eq!(
            parse("excel.open", json!({})).unwrap(),
            ToolCall::ExcelOpen
        );
        assert_eq!(
            parse(
                "excel.write",
                json!({ "text": "a\tb", "start_cell": null, "sheet": null })
            )
            .unwrap(),
            ToolCall::ExcelWrite {
                text: "a\tb".into(),
                start_cell: None,
                sheet: None
            }
        );
        assert_eq!(
            parse(
                "excel.write",
                json!({ "text": "a", "start_cell": "B2", "sheet": "Sales" })
            )
            .unwrap(),
            ToolCall::ExcelWrite {
                text: "a".into(),
                start_cell: Some("B2".into()),
                sheet: Some("Sales".into())
            }
        );
        assert_eq!(
            parse("timer.set", json!({ "minutes": 5, "label": null })).unwrap(),
            ToolCall::TimerSet { minutes: 5, label: None }
        );
        assert_eq!(
            parse("timer.set", json!({ "minutes": 5, "label": "tea" })).unwrap(),
            ToolCall::TimerSet { minutes: 5, label: Some("tea".into()) }
        );
        assert_eq!(
            parse("timer.cancel", json!({ "id": 2 })).unwrap(),
            ToolCall::TimerCancel { id: Some(2) }
        );
        assert_eq!(
            parse("screen.read_text", json!({ "window": null })).unwrap(),
            ToolCall::ScreenReadText { window: None }
        );
        assert_eq!(
            parse("screen.read_text", json!({ "window": "Chrome" })).unwrap(),
            ToolCall::ScreenReadText {
                window: Some("Chrome".into())
            }
        );
    }

    #[test]
    fn missing_fields_are_rejected() {
        for (tool, args) in [
            ("notes.create", json!({})),
            ("notes.delete", json!({})),
            ("clipboard.set", json!({})),
            ("app.launch", json!({})),
            ("app.close", json!({})),
            ("search.web", json!({})),
            ("keyboard.type", json!({ "app": "chrome" })),
            ("keyboard.type", json!({ "text": "hi" })),
            ("timer.set", json!({ "minutes": 5 })),
            ("timer.set", json!({ "label": null })),
            ("timer.cancel", json!({})),
            ("excel.write", json!({ "start_cell": null, "sheet": null })),
            ("excel.write", json!({ "text": "a", "sheet": null })),
        ] {
            let err = parse(tool, args.clone()).unwrap_err();
            assert_eq!(err.kind(), "invalid_args", "{tool} {args}");
        }
    }

    #[test]
    fn extra_fields_are_rejected() {
        for (tool, args) in [
            ("notes.create", json!({ "text": "x", "color": "red" })),
            ("keyboard.type", json!({ "app": "chrome", "text": "hi", "enter": true })),
            ("clipboard.read", json!({ "app": "chrome" })),
            ("timer.set", json!({ "minutes": 5, "label": null, "loud": true })),
            ("timer.cancel", json!({ "id": null, "all": true })),
            ("notes.delete_last", json!({ "id": 1 })),
            ("browser.close_tab", json!({ "app": "chrome" })),
            ("excel.open", json!({ "app": "excel" })),
            (
                "excel.write",
                json!({ "text": "a", "start_cell": null, "sheet": null, "bold": true }),
            ),
        ] {
            let err = parse(tool, args.clone()).unwrap_err();
            assert_eq!(err.kind(), "invalid_args", "{tool} {args}");
        }
    }

    #[test]
    fn wrong_types_are_rejected() {
        for (tool, args) in [
            ("notes.create", json!({ "text": 5 })),
            ("notes.create", json!({ "text": null })),
            ("clipboard.set", json!({ "text": ["a"] })),
            ("app.launch", json!({ "app": null })),
            ("app.close", json!({ "app": 5 })),
            ("search.web", json!({ "query": 5 })),
            ("keyboard.type", json!({ "app": "chrome", "text": null })),
            ("keyboard.type", json!({ "app": ["chrome"], "text": "hi" })),
            ("notes.delete", json!({ "id": "3" })),
            ("notes.delete", json!({ "id": 1.5 })),
            ("timer.set", json!({ "minutes": "5", "label": null })),
            ("timer.set", json!({ "minutes": 5.5, "label": null })),
            ("timer.set", json!({ "minutes": -5, "label": null })),
            ("timer.set", json!({ "minutes": null, "label": null })),
            ("timer.set", json!({ "minutes": 5, "label": 7 })),
            ("timer.set", json!({ "minutes": 99999999999u64, "label": null })),
            ("timer.cancel", json!({ "id": -1 })),
            ("timer.cancel", json!({ "id": "one" })),
            (
                "excel.write",
                json!({ "text": 5, "start_cell": null, "sheet": null }),
            ),
            (
                "excel.write",
                json!({ "text": "a", "start_cell": 1, "sheet": null }),
            ),
            (
                "excel.write",
                json!({ "text": "a", "start_cell": null, "sheet": [] }),
            ),
        ] {
            let err = parse(tool, args.clone()).unwrap_err();
            assert_eq!(err.kind(), "invalid_args", "{tool} {args}");
        }
    }

    #[test]
    fn arguments_must_be_an_object() {
        for args in [json!(null), json!("text"), json!(["x"]), json!(5)] {
            let err = parse("notes.create", args.clone()).unwrap_err();
            assert_eq!(err.kind(), "invalid_args", "{args}");
        }
    }

    #[test]
    fn unknown_tools_are_a_typed_error() {
        let err = parse("shell.run", json!({ "command": "dir" })).unwrap_err();
        assert_eq!(err, ExecError::UnknownTool("shell.run".to_string()));
        assert_eq!(err.kind(), "unknown_tool");
        assert!(parse("rm.rf", json!({})).is_err());
        assert!(parse("", json!({})).is_err());
    }

    #[test]
    fn exactly_the_three_risky_tools_need_approval() {
        let calls = [
            (ToolCall::NotesCreate { text: "x".into() }, false),
            (ToolCall::NotesDelete { id: None }, true),
            (ToolCall::ClipboardSet { text: "x".into() }, true),
            (ToolCall::AppLaunch { app: "notepad".into() }, false),
            (ToolCall::AppClose { app: "notepad".into() }, false),
            (ToolCall::BrowserCloseTab, false),
            (ToolCall::SearchWeb { query: "cats".into() }, false),
            (ToolCall::KeyboardType { app: "chrome".into(), text: "hi".into() }, false),
            (ToolCall::ClipboardRead, false),
            (ToolCall::ScreenReadText { window: None }, false),
            (ToolCall::ExcelOpen, false),
            (
                ToolCall::ExcelWrite {
                    text: "a".into(),
                    start_cell: None,
                    sheet: None,
                },
                false,
            ),
            (ToolCall::TimerSet { minutes: 1, label: None }, false),
            (ToolCall::TimerCancel { id: None }, true),
        ];
        for (call, expected) in calls {
            assert_eq!(call.needs_approval(), expected, "{}", call.tool());
        }
    }

    // ---- the rules engine feeding the executor ---------------------------------------------

    #[tokio::test]
    async fn two_matches_dispatch_both() {
        let rig = rig();
        let rules = RulesEngine::new();
        let decisions = rules.route("open calculator and note: buy milk").unwrap();
        assert_eq!(decisions.len(), 2);

        let outcomes = rig.exec.dispatch_all(&decisions);
        assert_eq!(outcomes.len(), 2);
        assert!(matches!(outcomes[0], Ok(Outcome::Done(_))));
        assert!(matches!(outcomes[1], Ok(Outcome::Done(_))));
        assert_eq!(*rig.launched.apps.lock().unwrap(), vec![AllowedApp::Calculator]);
        assert_eq!(rig.notes.latest().unwrap().unwrap().text, "buy milk");
    }

    #[tokio::test]
    async fn spoken_copy_this_asks_first() {
        let rig = rig();
        rig.clipboard.put("mine");
        let decisions = RulesEngine::new().route("copy this: hello world").unwrap();
        let p = pending(rig.exec.dispatch(&decisions[0]));
        assert_eq!(rig.clipboard.content().as_deref(), Some("mine"));
        rig.exec.confirm(p.id).unwrap();
        assert_eq!(rig.clipboard.content().as_deref(), Some("hello world"));
    }

    #[tokio::test]
    async fn spoken_timer_then_cancel_timer() {
        let rig = rig();
        let rules = RulesEngine::new();

        let set = rules.route("timer for 10 minutes").unwrap();
        done(rig.exec.dispatch(&set[0]));
        assert!(rig.timers.peek(None).is_some());

        let cancel = rules.route("cancel timer").unwrap();
        let p = pending(rig.exec.dispatch(&cancel[0]));
        assert!(rig.timers.peek(None).is_some(), "still running while we ask");
        rig.exec.confirm(p.id).unwrap();
        assert!(rig.timers.peek(None).is_none());
    }

    #[tokio::test]
    async fn one_failure_does_not_stop_the_other_decisions() {
        let rig = rig();
        let decisions = vec![
            decision("app.launch", json!({ "app": "notepad" })),
            decision("shell.run", json!({ "command": "dir" })),
            decision("notes.create", json!({ "text": "after the failure" })),
        ];
        let outcomes = rig.exec.dispatch_all(&decisions);
        assert!(matches!(outcomes[0], Ok(Outcome::Done(_))));
        assert_eq!(outcomes[1].as_ref().unwrap_err().kind(), "unknown_tool");
        assert!(matches!(outcomes[2], Ok(Outcome::Done(_))));
        assert_eq!(rig.notes.latest().unwrap().unwrap().text, "after the failure");
    }

    #[tokio::test]
    async fn an_app_outside_the_allowlist_is_refused_through_the_executor() {
        let rig = rig();
        let err = rig
            .exec
            .dispatch(&decision("app.launch", json!({ "app": "powershell" })))
            .unwrap_err();
        assert_eq!(err.kind(), "not_allowed");
        assert!(rig.launched.apps.lock().unwrap().is_empty());
    }
}
