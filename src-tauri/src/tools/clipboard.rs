//! `clipboard.set`: copies text, remembering what was there before.

use std::sync::{Mutex, MutexGuard};

use super::{clean_text, preview, ToolError, ToolResult, UndoAction, UndoToken};

/// The longest text `clipboard.set` accepts.
pub const MAX_CLIPBOARD_CHARS: usize = 100_000;

/// The most clipboard text `clipboard.read` hands to the LLM at once.
pub const MAX_READ_CHARS: usize = 12_000;

/// The real clipboard is hidden behind this trait so tests can use a fake one.
pub trait ClipboardBackend: Send {
    /// Current text, or `None` if the clipboard is empty or holds no text.
    fn get_text(&mut self) -> Result<Option<String>, String>;
    fn set_text(&mut self, text: &str) -> Result<(), String>;
    /// Empty the clipboard (used when undoing a copy that replaced nothing).
    fn clear(&mut self) -> Result<(), String>;
}

/// What happened when undo tried to put the old clipboard text back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardRestore {
    /// The old text is back on the clipboard.
    Restored,
    /// The clipboard no longer holds what we copied, so we left it alone.
    ChangedSinceSet,
}

/// The operating system clipboard, through the `arboard` library.
pub struct SystemClipboard;

impl ClipboardBackend for SystemClipboard {
    fn get_text(&mut self) -> Result<Option<String>, String> {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        match clipboard.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        clipboard.set_text(text.to_owned()).map_err(|e| e.to_string())
    }

    fn clear(&mut self) -> Result<(), String> {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        clipboard.clear().map_err(|e| e.to_string())
    }
}

/// Compare clipboard text without caring whether lines end in "\n" or "\r\n",
/// because Windows may change line endings when text goes through the clipboard.
fn same_text(a: &str, b: &str) -> bool {
    a.replace("\r\n", "\n") == b.replace("\r\n", "\n")
}

pub struct ClipboardTool {
    backend: Mutex<Box<dyn ClipboardBackend>>,
}

impl ClipboardTool {
    pub fn new(backend: Box<dyn ClipboardBackend>) -> Self {
        Self {
            backend: Mutex::new(backend),
        }
    }

    /// The tool wired to the real clipboard.
    pub fn system() -> Self {
        Self::new(Box::new(SystemClipboard))
    }

    fn lock(&self) -> Result<MutexGuard<'_, Box<dyn ClipboardBackend>>, ToolError> {
        self.backend
            .lock()
            .map_err(|_| ToolError::Clipboard("clipboard lock is poisoned".to_string()))
    }

    /// `clipboard.set(text)`: reads the current clipboard, saves it, then sets
    /// the new text. The undo token holds the previous text and the text we
    /// set, so undo can check the clipboard has not changed since.
    ///
    /// Only text is saved. If the clipboard held an image, undo cannot bring
    /// it back (`previous` will be `None`).
    pub fn set(&self, text: &str) -> Result<ToolResult, ToolError> {
        let text = clean_text("text", text, MAX_CLIPBOARD_CHARS)?;
        let mut backend = self.lock()?;
        let previous = backend.get_text().map_err(ToolError::Clipboard)?;
        backend.set_text(&text).map_err(ToolError::Clipboard)?;
        Ok(ToolResult::success(
            format!("Copied: {}", preview(&text, 40)),
            Some(UndoToken::new(
                "clipboard.set",
                UndoAction::RestoreClipboard {
                    previous,
                    applied: text,
                },
            )),
        ))
    }

    /// The text currently on the clipboard. Undo (Task 4) compares this with
    /// `applied` to decide whether it is safe to restore.
    pub fn current_text(&self) -> Result<Option<String>, ToolError> {
        self.lock()?.get_text().map_err(ToolError::Clipboard)
    }

    /// `clipboard.read`: hands the clipboard text to the LLM (after masking),
    /// so it can summarise an email the user copied. The text is not shown in
    /// the pill, and no undo token is needed because nothing changed.
    pub fn read(&self) -> Result<ToolResult, ToolError> {
        let text = self
            .current_text()?
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| ToolError::NotFound("the clipboard has no text".to_string()))?;

        let mut context: String = text.chars().take(MAX_READ_CHARS).collect();
        if context.chars().count() < text.chars().count() {
            context.push_str("\n\n[clipped: the clipboard text was too long to read in full]");
        }

        let chars = text.chars().count();
        Ok(ToolResult::success(
            format!("Read {chars} characters from the clipboard"),
            None,
        )
        .with_context(context))
    }

    /// Undo of `clipboard.set`: put `previous` back (or empty the clipboard if
    /// there was no text), but only if the clipboard still holds `applied`, the
    /// text we copied. If anything else was copied since, leave it alone.
    pub fn restore_if_unchanged(
        &self,
        previous: Option<&str>,
        applied: &str,
    ) -> Result<ClipboardRestore, ToolError> {
        // One lock for the check and the write, so nothing else in this app
        // can slip in between them.
        let mut backend = self.lock()?;
        let current = backend.get_text().map_err(ToolError::Clipboard)?;
        let unchanged = current
            .as_deref()
            .is_some_and(|current| same_text(current, applied));
        if !unchanged {
            return Ok(ClipboardRestore::ChangedSinceSet);
        }
        let written = match previous {
            Some(text) => backend.set_text(text),
            None => backend.clear(),
        };
        written.map_err(ToolError::Clipboard)?;
        Ok(ClipboardRestore::Restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A clipboard that lives in memory. Clones share the same content, so a
    /// test can change it behind the tool's back.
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

    struct Broken;

    impl ClipboardBackend for Broken {
        fn get_text(&mut self) -> Result<Option<String>, String> {
            Ok(Some("old".to_string()))
        }
        fn set_text(&mut self, _text: &str) -> Result<(), String> {
            Err("clipboard is locked by another program".to_string())
        }
        fn clear(&mut self) -> Result<(), String> {
            Err("clipboard is locked by another program".to_string())
        }
    }

    #[test]
    fn set_replaces_the_clipboard_and_saves_the_previous_text() {
        let memory = Memory::with("old text");
        let tool = ClipboardTool::new(Box::new(memory.clone()));

        let result = tool.set("hello world").unwrap();
        assert!(result.ok);
        assert!(result.display.contains("hello world"));
        assert_eq!(memory.content().as_deref(), Some("hello world"));

        let token = result.undo.unwrap();
        assert_eq!(token.tool, "clipboard.set");
        assert_eq!(
            token.action,
            UndoAction::RestoreClipboard {
                previous: Some("old text".to_string()),
                applied: "hello world".to_string(),
            }
        );
    }

    #[test]
    fn previous_is_none_when_the_clipboard_had_no_text() {
        let tool = ClipboardTool::new(Box::new(Memory::default()));
        let token = tool.set("first").unwrap().undo.unwrap();
        assert_eq!(
            token.action,
            UndoAction::RestoreClipboard {
                previous: None,
                applied: "first".to_string(),
            }
        );
    }

    #[test]
    fn empty_text_is_rejected_and_the_clipboard_is_untouched() {
        let memory = Memory::with("keep");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        let err = tool.set("   ").unwrap_err();
        assert!(matches!(err, ToolError::InvalidArgs { field: "text", .. }));
        assert_eq!(memory.content().as_deref(), Some("keep"));
    }

    #[test]
    fn too_long_text_is_rejected() {
        let tool = ClipboardTool::new(Box::new(Memory::default()));
        let err = tool.set(&"x".repeat(MAX_CLIPBOARD_CHARS + 1)).unwrap_err();
        assert_eq!(err.kind(), "invalid_args");
    }

    #[test]
    fn a_failing_clipboard_gives_a_typed_error_and_no_undo() {
        let tool = ClipboardTool::new(Box::new(Broken));
        let err = tool.set("hello").unwrap_err();
        assert_eq!(
            err,
            ToolError::Clipboard("clipboard is locked by another program".to_string())
        );
    }

    #[test]
    fn current_text_sees_changes_made_outside_the_tool() {
        let memory = Memory::default();
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("mine").unwrap();
        assert_eq!(tool.current_text().unwrap().as_deref(), Some("mine"));
        *memory.0.lock().unwrap() = Some("someone else".to_string());
        assert_eq!(tool.current_text().unwrap().as_deref(), Some("someone else"));
    }

    #[test]
    fn read_returns_the_clipboard_text_for_the_llm() {
        let memory = Memory::with("From: jane@example.com\nSubject: Lunch\nSee you at noon.");
        let tool = ClipboardTool::new(Box::new(memory));
        let result = tool.read().unwrap();
        assert_eq!(result.display, "Read 54 characters from the clipboard");
        assert_eq!(
            result.context.as_deref(),
            Some("From: jane@example.com\nSubject: Lunch\nSee you at noon.")
        );
        assert!(result.undo.is_none(), "reading changes nothing");
    }

    #[test]
    fn read_reports_an_empty_clipboard() {
        let tool = ClipboardTool::new(Box::new(Memory::with("   ")));
        assert_eq!(
            tool.read().unwrap_err(),
            ToolError::NotFound("the clipboard has no text".to_string())
        );
    }

    #[test]
    fn read_clips_very_long_text_and_says_so() {
        let tool = ClipboardTool::new(Box::new(Memory::with(&"x".repeat(MAX_READ_CHARS + 10))));
        let context = tool.read().unwrap().context.unwrap();
        assert!(context.contains("[clipped:"));
        assert!(context.chars().count() < MAX_READ_CHARS + 100);
    }

    #[test]
    fn restore_puts_the_old_text_back_when_nothing_changed() {
        let memory = Memory::with("old text");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("new text").unwrap();

        let outcome = tool.restore_if_unchanged(Some("old text"), "new text").unwrap();
        assert_eq!(outcome, ClipboardRestore::Restored);
        assert_eq!(memory.content().as_deref(), Some("old text"));
    }

    #[test]
    fn restore_empties_the_clipboard_if_it_had_no_text_before() {
        let memory = Memory::default();
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("new text").unwrap();

        let outcome = tool.restore_if_unchanged(None, "new text").unwrap();
        assert_eq!(outcome, ClipboardRestore::Restored);
        assert_eq!(memory.content(), None);
    }

    #[test]
    fn restore_refuses_when_the_clipboard_changed_and_leaves_it_alone() {
        let memory = Memory::with("old text");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("new text").unwrap();
        *memory.0.lock().unwrap() = Some("copied by the user".to_string());

        let outcome = tool.restore_if_unchanged(Some("old text"), "new text").unwrap();
        assert_eq!(outcome, ClipboardRestore::ChangedSinceSet);
        assert_eq!(memory.content().as_deref(), Some("copied by the user"));
    }

    #[test]
    fn restore_refuses_when_someone_cleared_the_clipboard() {
        let memory = Memory::with("old text");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("new text").unwrap();
        *memory.0.lock().unwrap() = None;

        let outcome = tool.restore_if_unchanged(Some("old text"), "new text").unwrap();
        assert_eq!(outcome, ClipboardRestore::ChangedSinceSet);
        assert_eq!(memory.content(), None);
    }

    #[test]
    fn restore_ignores_windows_changing_line_endings() {
        let memory = Memory::with("old");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("line one\nline two").unwrap();
        // Pretend the OS turned \n into \r\n on the way through.
        *memory.0.lock().unwrap() = Some("line one\r\nline two".to_string());

        let outcome = tool.restore_if_unchanged(Some("old"), "line one\nline two").unwrap();
        assert_eq!(outcome, ClipboardRestore::Restored);
        assert_eq!(memory.content().as_deref(), Some("old"));
    }

    #[test]
    fn restore_can_bring_back_an_empty_string() {
        let memory = Memory::with("");
        let tool = ClipboardTool::new(Box::new(memory.clone()));
        tool.set("new text").unwrap();
        let outcome = tool.restore_if_unchanged(Some(""), "new text").unwrap();
        assert_eq!(outcome, ClipboardRestore::Restored);
        assert_eq!(memory.content().as_deref(), Some(""));
    }

    #[test]
    fn a_failing_clipboard_during_restore_is_a_typed_error() {
        let tool = ClipboardTool::new(Box::new(Broken));
        // Broken always reports "old" as current text, so this passes the
        // "unchanged" check and then fails to write.
        let err = tool.restore_if_unchanged(None, "old").unwrap_err();
        assert_eq!(err.kind(), "clipboard");
    }
}
