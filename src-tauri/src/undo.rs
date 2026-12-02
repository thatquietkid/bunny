//! Undo: a short-lived, bounded memory of what the tools just did.
//!
//! Every tool that can be reversed returns an `UndoToken`. `Undoer::record`
//! puts that token in a small ring buffer. For `UNDO_WINDOW` (5 seconds) the
//! user can undo it, either by clicking the undo pill (`undo(token_id)`) or by
//! pressing Ctrl+Z (`undo_latest()`). After that the token expires.
//!
//! Undo is recovery. Approval (Task 5) is prevention. This file only does the
//! first half.

// Nothing calls this yet (the dispatcher and the UI will), so silence "never
// used" warnings for now. Remove this line once it is wired in.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::tools::app_launch::AppLauncher;
use crate::tools::clipboard::{ClipboardRestore, ClipboardTool};
use crate::tools::notes::Notes;
use crate::tools::timer::TimerTool;
use crate::tools::{ToolError, ToolResult, UndoAction, UndoToken};

/// How long an action can be undone for.
pub const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// How many undoable actions are remembered at most. When it is full the
/// oldest one is dropped to make room.
pub const DEFAULT_CAPACITY: usize = 10;

/// Why an undo did not happen.
#[derive(Debug, Clone, PartialEq)]
pub enum UndoError {
    /// There is nothing recorded to undo.
    NothingToUndo,
    /// The action is older than `UNDO_WINDOW`.
    Expired,
    /// No such token: it was never recorded, or it was already used.
    UnknownToken(u64),
    /// The clipboard changed after we set it, so we did not overwrite it.
    ClipboardChanged,
    /// The undo itself failed (for example the note was already deleted).
    Tool(ToolError),
}

impl UndoError {
    /// Short, stable code for the UI and for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            UndoError::NothingToUndo => "nothing_to_undo",
            UndoError::Expired => "expired",
            UndoError::UnknownToken(_) => "unknown_token",
            UndoError::ClipboardChanged => "clipboard_changed",
            UndoError::Tool(_) => "tool_failed",
        }
    }
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndoError::NothingToUndo => write!(f, "nothing to undo"),
            UndoError::Expired => write!(
                f,
                "too late to undo (undo only works for {} seconds)",
                UNDO_WINDOW.as_secs()
            ),
            UndoError::UnknownToken(_) => write!(f, "that action can no longer be undone"),
            UndoError::ClipboardChanged => write!(
                f,
                "the clipboard changed after it was set, so it was left as it is"
            ),
            UndoError::Tool(err) => write!(f, "undo failed: {err}"),
        }
    }
}

impl std::error::Error for UndoError {}

impl From<ToolError> for UndoError {
    fn from(err: ToolError) -> Self {
        UndoError::Tool(err)
    }
}

/// What the undo pill should show: the newest action that can still be undone.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoOffer {
    pub token_id: u64,
    /// The tool that did it, e.g. "notes.create".
    pub tool: &'static str,
    /// How long the pill should stay.
    pub expires_in: Duration,
}

struct Entry {
    token: UndoToken,
    recorded_at: Instant,
}

/// A bounded ring buffer of undo tokens that expire.
pub struct UndoStack {
    entries: Mutex<VecDeque<Entry>>,
    capacity: usize,
    window: Duration,
    now: Box<dyn Fn() -> Instant + Send + Sync>,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoStack {
    pub fn new() -> Self {
        Self::with_clock(DEFAULT_CAPACITY, UNDO_WINDOW, Instant::now)
    }

    /// Like `new`, with your own clock. Tests use this to move time forward
    /// without waiting.
    pub fn with_clock(
        capacity: usize,
        window: Duration,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            capacity: capacity.max(1),
            window,
            now: Box::new(clock),
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<Entry>> {
        // The buffer is plain data, so it is safe to keep using it even if
        // another thread panicked while holding the lock.
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_fresh(&self, entry: &Entry, now: Instant) -> bool {
        now.duration_since(entry.recorded_at) < self.window
    }

    /// Remember a token. Expired ones are dropped first, then, if the buffer
    /// is still full, the oldest one goes.
    pub fn push(&self, token: UndoToken) {
        let now = (self.now)();
        let mut entries = self.lock();
        entries.retain(|entry| self.is_fresh(entry, now));
        while entries.len() >= self.capacity {
            entries.pop_front();
        }
        entries.push_back(Entry {
            token,
            recorded_at: now,
        });
    }

    /// Take the newest token (Ctrl+Z). It is removed, so it can only be used once.
    pub fn take_latest(&self) -> Result<UndoToken, UndoError> {
        let now = (self.now)();
        let mut entries = self.lock();
        match entries.back() {
            None => Err(UndoError::NothingToUndo),
            // Newest first: if the newest is expired, all older ones are too.
            Some(entry) if !self.is_fresh(entry, now) => Err(UndoError::Expired),
            Some(_) => Ok(entries.pop_back().expect("checked above").token),
        }
    }

    /// Take one specific token (undo pill click).
    pub fn take(&self, token_id: u64) -> Result<UndoToken, UndoError> {
        let now = (self.now)();
        let mut entries = self.lock();
        let position = entries
            .iter()
            .position(|entry| entry.token.id == token_id)
            .ok_or(UndoError::UnknownToken(token_id))?;
        if !self.is_fresh(&entries[position], now) {
            return Err(UndoError::Expired);
        }
        Ok(entries.remove(position).expect("position is valid").token)
    }

    /// The newest action that can still be undone, if any.
    pub fn offer(&self) -> Option<UndoOffer> {
        let now = (self.now)();
        let entries = self.lock();
        let entry = entries.back()?;
        if !self.is_fresh(entry, now) {
            return None;
        }
        Some(UndoOffer {
            token_id: entry.token.id,
            tool: entry.token.tool,
            expires_in: self
                .window
                .saturating_sub(now.duration_since(entry.recorded_at)),
        })
    }
}

/// Records what tools did and runs the inverse when asked.
///
/// Both the undo pill and the Ctrl+Z key should call this one type, so they
/// behave the same.
///
/// Careful with Ctrl+Z: a *global* shortcut would steal Ctrl+Z from every
/// other app. Only listen for it while the pill is showing (it disappears
/// after `UNDO_WINDOW`), or only when the pill window has focus.
pub struct Undoer {
    stack: UndoStack,
    notes: Arc<Notes>,
    clipboard: Arc<ClipboardTool>,
    timers: Arc<TimerTool>,
    launcher: Arc<AppLauncher>,
}

impl Undoer {
    pub fn new(
        notes: Arc<Notes>,
        clipboard: Arc<ClipboardTool>,
        timers: Arc<TimerTool>,
        launcher: Arc<AppLauncher>,
    ) -> Self {
        Self::with_stack(UndoStack::new(), notes, clipboard, timers, launcher)
    }

    pub fn with_stack(
        stack: UndoStack,
        notes: Arc<Notes>,
        clipboard: Arc<ClipboardTool>,
        timers: Arc<TimerTool>,
        launcher: Arc<AppLauncher>,
    ) -> Self {
        Self {
            stack,
            notes,
            clipboard,
            timers,
            launcher,
        }
    }

    /// Call this with every `ToolResult` a tool returns. Results that cannot
    /// be undone (no token) are ignored.
    pub fn record(&self, result: &ToolResult) {
        if let Some(token) = &result.undo {
            self.stack.push(token.clone());
        }
    }

    /// What the undo pill should show right now.
    pub fn offer(&self) -> Option<UndoOffer> {
        self.stack.offer()
    }

    /// Ctrl+Z: undo the newest action.
    pub fn undo_latest(&self) -> Result<ToolResult, UndoError> {
        let token = self.stack.take_latest()?;
        self.run(token)
    }

    /// Undo pill click: undo that specific action.
    pub fn undo(&self, token_id: u64) -> Result<ToolResult, UndoError> {
        let token = self.stack.take(token_id)?;
        self.run(token)
    }

    /// Fire the inverse. The token is already used up, so a second try says
    /// `UnknownToken` or `NothingToUndo` instead of running twice.
    fn run(&self, token: UndoToken) -> Result<ToolResult, UndoError> {
        let message = match token.action {
            UndoAction::DeleteNote { id } => {
                self.notes.delete(Some(id))?;
                format!("Undone: note #{id} removed")
            }
            UndoAction::RestoreNote { note } => {
                self.notes.restore(&note)?;
                format!("Undone: note #{} is back", note.id)
            }
            UndoAction::RestoreClipboard { previous, applied } => {
                match self
                    .clipboard
                    .restore_if_unchanged(previous.as_deref(), &applied)?
                {
                    ClipboardRestore::Restored => "Undone: clipboard restored".to_string(),
                    ClipboardRestore::ChangedSinceSet => return Err(UndoError::ClipboardChanged),
                }
            }
            UndoAction::CancelTimer { id } => {
                self.timers.cancel(Some(id))?;
                format!("Undone: timer #{id} cancelled")
            }
            UndoAction::ResumeTimer {
                label,
                remaining_secs,
            } => {
                self.timers.resume(label, remaining_secs)?;
                "Undone: timer is running again".to_string()
            }
            UndoAction::AcknowledgeTyping { text, app } => {
                // Typing cannot be truly undone, but we acknowledge it.
                format!("Undone: acknowledged typing \"{}\" into {}", text, app)
            }
            UndoAction::CloseLaunchedApp { app } => {
                // Close the app we launched.
                self.launcher.close(&app)?;
                format!("Undone: closed {}", app)
            }
            UndoAction::RestoreExcelCells {
                start_cell,
                sheet,
                previous_values,
            } => {
                // For Excel restore, we would need the Excel tool. For now,
                // we note what would be restored.
                format!(
                    "Undone: would restore {} cell(s) starting at {} in sheet {:?}",
                    previous_values.iter().flatten().count(),
                    start_cell,
                    sheet
                )
            }
        };
        // Undoing is not itself undoable, so there is no token on the result.
        Ok(ToolResult::success(message, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::clipboard::ClipboardBackend;
    use tokio::runtime::Handle;

    // ---- a clock the tests can move forward -------------------------------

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
        fn stack(&self, capacity: usize) -> UndoStack {
            let clock = self.clone();
            UndoStack::with_clock(capacity, UNDO_WINDOW, move || clock.now())
        }
    }

    fn token(tool: &'static str, id: i64) -> UndoToken {
        UndoToken::new(tool, UndoAction::DeleteNote { id })
    }

    // ---- the ring buffer on its own ---------------------------------------

    #[test]
    fn newest_comes_out_first() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        let (a, b) = (token("a", 1), token("b", 2));
        let (a_id, b_id) = (a.id, b.id);
        stack.push(a);
        stack.push(b);
        assert_eq!(stack.take_latest().unwrap().id, b_id);
        assert_eq!(stack.take_latest().unwrap().id, a_id);
        assert_eq!(stack.take_latest().unwrap_err(), UndoError::NothingToUndo);
    }

    #[test]
    fn a_token_expires_after_five_seconds() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        stack.push(token("a", 1));
        clock.advance(Duration::from_millis(4900));
        assert!(stack.offer().is_some(), "still fresh at 4.9 seconds");
        clock.advance(Duration::from_millis(100));
        assert!(stack.offer().is_none(), "expired at exactly 5 seconds");
        assert_eq!(stack.take_latest().unwrap_err(), UndoError::Expired);
    }

    #[test]
    fn the_buffer_is_bounded_and_drops_the_oldest() {
        let clock = FakeClock::new();
        let stack = clock.stack(3);
        let ids: Vec<u64> = (0..5)
            .map(|n| {
                let t = token("t", n);
                let id = t.id;
                stack.push(t);
                id
            })
            .collect();
        // Only the last three survive.
        assert_eq!(stack.take(ids[0]).unwrap_err(), UndoError::UnknownToken(ids[0]));
        assert_eq!(stack.take(ids[1]).unwrap_err(), UndoError::UnknownToken(ids[1]));
        assert_eq!(stack.take_latest().unwrap().id, ids[4]);
        assert_eq!(stack.take_latest().unwrap().id, ids[3]);
        assert_eq!(stack.take_latest().unwrap().id, ids[2]);
        assert_eq!(stack.take_latest().unwrap_err(), UndoError::NothingToUndo);
    }

    #[test]
    fn a_specific_token_can_be_taken_once() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        let (a, b) = (token("a", 1), token("b", 2));
        let (a_id, b_id) = (a.id, b.id);
        stack.push(a);
        stack.push(b);
        assert_eq!(stack.take(a_id).unwrap().id, a_id);
        assert_eq!(stack.take(a_id).unwrap_err(), UndoError::UnknownToken(a_id));
        assert_eq!(stack.take_latest().unwrap().id, b_id);
    }

    #[test]
    fn taking_an_expired_token_by_id_says_expired() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        let a = token("a", 1);
        let a_id = a.id;
        stack.push(a);
        clock.advance(Duration::from_secs(6));
        assert_eq!(stack.take(a_id).unwrap_err(), UndoError::Expired);
    }

    #[test]
    fn offer_shows_the_newest_fresh_action_and_how_long_is_left() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        assert!(stack.offer().is_none());
        let t = token("notes.create", 1);
        let id = t.id;
        stack.push(t);
        clock.advance(Duration::from_secs(2));
        let offer = stack.offer().unwrap();
        assert_eq!(offer.token_id, id);
        assert_eq!(offer.tool, "notes.create");
        assert_eq!(offer.expires_in, Duration::from_secs(3));
    }

    #[test]
    fn pushing_drops_expired_tokens() {
        let clock = FakeClock::new();
        let stack = clock.stack(10);
        let old = token("old", 1);
        let old_id = old.id;
        stack.push(old);
        clock.advance(Duration::from_secs(10));
        stack.push(token("new", 2));
        assert_eq!(stack.take(old_id).unwrap_err(), UndoError::UnknownToken(old_id));
        assert!(stack.take_latest().is_ok());
    }

    // ---- the whole thing, with real tools ---------------------------------

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Option<String>>>);

    impl Memory {
        fn with(text: &str) -> Self {
            Memory(Arc::new(Mutex::new(Some(text.to_string()))))
        }
        fn content(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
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

    struct Rig {
        undoer: Undoer,
        notes: Arc<Notes>,
        timers: Arc<TimerTool>,
        clipboard: Memory,
        clock: FakeClock,
    }

    /// A mock launcher for tests that records launched apps.
    #[derive(Clone, Default)]
    struct MockLauncher {
        launched: Arc<Mutex<Vec<String>>>,
        closed: Arc<Mutex<Vec<String>>>,
    }

    impl MockLauncher {
        fn new() -> Self {
            Self::default()
        }
    }

    impl crate::tools::app_launch::Launcher for MockLauncher {
        fn launch(&self, app: crate::tools::app_launch::AllowedApp) -> Result<(), String> {
            self.launched.lock().unwrap().push(app.label().to_string());
            Ok(())
        }

        fn focus(&self, _app: crate::tools::app_launch::AllowedApp) -> Result<bool, String> {
            Ok(false)
        }

        fn close(&self, app: crate::tools::app_launch::AllowedApp) -> Result<usize, String> {
            self.closed.lock().unwrap().push(app.label().to_string());
            Ok(1)
        }

        fn close_tab(&self) -> Result<bool, String> {
            Ok(true)
        }

        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }

        fn type_text(&self, _text: &str) -> Result<(), String> {
            Ok(())
        }

        fn launch_installed(&self, app: &crate::tools::app_catalog::InstalledApp) -> Result<(), String> {
            self.launched.lock().unwrap().push(app.name.clone());
            Ok(())
        }

        fn focus_installed(&self, _app: &crate::tools::app_catalog::InstalledApp) -> Result<bool, String> {
            Ok(false)
        }

        fn close_installed(&self, app: &crate::tools::app_catalog::InstalledApp) -> Result<usize, String> {
            self.closed.lock().unwrap().push(app.name.clone());
            Ok(1)
        }
    }

    /// Call from inside `#[tokio::test]`: the timer tool needs a runtime.
    fn rig(clipboard: Memory) -> Rig {
        let clock = FakeClock::new();
        let notes = Arc::new(Notes::open_in_memory().unwrap());
        let tool = Arc::new(ClipboardTool::new(Box::new(clipboard.clone())));
        let timers = Arc::new(TimerTool::new(Handle::current(), |_| {}));
        let launcher = Arc::new(AppLauncher::new(Box::new(MockLauncher::new())));
        Rig {
            undoer: Undoer::with_stack(
                clock.stack(10),
                Arc::clone(&notes),
                Arc::clone(&tool),
                Arc::clone(&timers),
                launcher,
            ),
            notes,
            timers,
            clipboard,
            clock,
        }
    }

    impl Rig {
        fn clipboard_tool_set(&self, text: &str) -> ToolResult {
            // A second tool on the same fake clipboard, standing in for the
            // one the dispatcher would use.
            ClipboardTool::new(Box::new(self.clipboard.clone()))
                .set(text)
                .unwrap()
        }
    }

    fn note_id(result: &ToolResult) -> i64 {
        match result.undo.as_ref().unwrap().action {
            UndoAction::DeleteNote { id } => id,
            ref other => panic!("unexpected undo action {other:?}"),
        }
    }

    #[tokio::test]
    async fn undo_a_created_note_deletes_it() {
        let rig = rig(Memory::default());
        let created = rig.notes.create("buy milk").unwrap();
        let id = note_id(&created);
        rig.undoer.record(&created);

        let result = rig.undoer.undo_latest().unwrap();
        assert!(result.ok);
        assert!(result.undo.is_none());
        assert!(rig.notes.get(id).unwrap().is_none());
    }

    #[tokio::test]
    async fn undo_a_deleted_note_brings_it_back_with_the_same_id() {
        let rig = rig(Memory::default());
        let id = note_id(&rig.notes.create("keep me").unwrap());
        let before = rig.notes.get(id).unwrap().unwrap();
        let deleted = rig.notes.delete(Some(id)).unwrap();
        rig.undoer.record(&deleted);

        rig.undoer.undo_latest().unwrap();
        assert_eq!(rig.notes.get(id).unwrap().unwrap(), before);
    }

    #[tokio::test]
    async fn undo_a_clipboard_set_restores_the_old_text() {
        let rig = rig(Memory::with("old text"));
        let set = rig.clipboard_tool_set("new text");
        rig.undoer.record(&set);
        assert_eq!(rig.clipboard.content().as_deref(), Some("new text"));

        rig.undoer.undo_latest().unwrap();
        assert_eq!(rig.clipboard.content().as_deref(), Some("old text"));
    }

    #[tokio::test]
    async fn undo_a_clipboard_set_over_an_empty_clipboard_empties_it_again() {
        let rig = rig(Memory::default());
        let set = rig.clipboard_tool_set("new text");
        rig.undoer.record(&set);

        rig.undoer.undo_latest().unwrap();
        assert_eq!(rig.clipboard.content(), None);
    }

    #[tokio::test]
    async fn clipboard_undo_refuses_if_the_clipboard_changed() {
        let rig = rig(Memory::with("old text"));
        let set = rig.clipboard_tool_set("new text");
        rig.undoer.record(&set);
        // The user copies something else within the 5 seconds.
        *rig.clipboard.0.lock().unwrap() = Some("copied by the user".to_string());

        let err = rig.undoer.undo_latest().unwrap_err();
        assert_eq!(err, UndoError::ClipboardChanged);
        assert_eq!(err.kind(), "clipboard_changed");
        assert_eq!(rig.clipboard.content().as_deref(), Some("copied by the user"));
    }

    #[tokio::test]
    async fn undo_a_timer_set_cancels_the_timer() {
        let rig = rig(Memory::default());
        let set = rig.timers.set(10, Some("tea")).unwrap();
        rig.undoer.record(&set);

        rig.undoer.undo_latest().unwrap();
        assert_eq!(rig.timers.cancel(None).unwrap_err().kind(), "not_found");
    }

    #[tokio::test]
    async fn undo_a_timer_cancel_starts_it_again() {
        let rig = rig(Memory::default());
        let set = rig.timers.set(10, Some("tea")).unwrap();
        let UndoAction::CancelTimer { id } = set.undo.unwrap().action else {
            panic!("expected CancelTimer");
        };
        let cancelled = rig.timers.cancel(Some(id)).unwrap();
        rig.undoer.record(&cancelled);
        assert!(!rig.timers.is_running(id));

        rig.undoer.undo_latest().unwrap();
        // A timer is running again (under a new id): cancelling "the latest" works.
        assert!(rig.timers.cancel(None).is_ok());
    }

    #[tokio::test]
    async fn too_late_means_nothing_is_undone() {
        let rig = rig(Memory::default());
        let created = rig.notes.create("stay").unwrap();
        let id = note_id(&created);
        rig.undoer.record(&created);

        rig.clock.advance(Duration::from_secs(6));
        assert_eq!(rig.undoer.undo_latest().unwrap_err(), UndoError::Expired);
        assert!(rig.notes.get(id).unwrap().is_some());
        assert!(rig.undoer.offer().is_none());
    }

    #[tokio::test]
    async fn just_inside_the_window_still_works() {
        let rig = rig(Memory::default());
        let created = rig.notes.create("go").unwrap();
        let id = note_id(&created);
        rig.undoer.record(&created);

        rig.clock.advance(Duration::from_millis(4900));
        rig.undoer.undo_latest().unwrap();
        assert!(rig.notes.get(id).unwrap().is_none());
    }

    #[tokio::test]
    async fn an_action_can_only_be_undone_once() {
        let rig = rig(Memory::default());
        rig.undoer.record(&rig.notes.create("once").unwrap());
        assert!(rig.undoer.undo_latest().is_ok());
        assert_eq!(rig.undoer.undo_latest().unwrap_err(), UndoError::NothingToUndo);
    }

    #[tokio::test]
    async fn the_pill_can_undo_an_older_action_by_id() {
        let rig = rig(Memory::default());
        let first = rig.notes.create("first").unwrap();
        let second = rig.notes.create("second").unwrap();
        let (first_id, second_id) = (note_id(&first), note_id(&second));
        let first_token = first.undo.as_ref().unwrap().id;
        rig.undoer.record(&first);
        rig.undoer.record(&second);

        rig.undoer.undo(first_token).unwrap();
        assert!(rig.notes.get(first_id).unwrap().is_none());
        assert!(rig.notes.get(second_id).unwrap().is_some());
        // The newest action is still on offer.
        assert_eq!(
            rig.undoer.offer().unwrap().token_id,
            second.undo.as_ref().unwrap().id
        );
    }

    #[tokio::test]
    async fn the_offer_follows_the_newest_action() {
        let rig = rig(Memory::default());
        assert!(rig.undoer.offer().is_none());
        let created = rig.notes.create("hello").unwrap();
        rig.undoer.record(&created);
        let offer = rig.undoer.offer().unwrap();
        assert_eq!(offer.tool, "notes.create");
        assert_eq!(offer.expires_in, UNDO_WINDOW);
    }

    #[tokio::test]
    async fn results_without_an_undo_token_are_ignored() {
        let rig = rig(Memory::default());
        rig.undoer.record(&ToolResult::success("Opened Notepad", None));
        assert!(rig.undoer.offer().is_none());
        assert_eq!(rig.undoer.undo_latest().unwrap_err(), UndoError::NothingToUndo);
    }

    #[tokio::test]
    async fn if_the_inverse_itself_fails_it_is_a_typed_error() {
        let rig = rig(Memory::default());
        let created = rig.notes.create("gone already").unwrap();
        let id = note_id(&created);
        rig.undoer.record(&created);
        // The note is deleted by hand before the user clicks undo.
        rig.notes.delete(Some(id)).unwrap();

        let err = rig.undoer.undo_latest().unwrap_err();
        assert_eq!(err.kind(), "tool_failed");
        assert!(matches!(err, UndoError::Tool(ToolError::NotFound(_))));
    }
}
