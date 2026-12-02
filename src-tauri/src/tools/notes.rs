//! `notes.create` and `notes.delete` (plus `delete_last`), stored in SQLite.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use super::{clean_text, preview, Note, ToolError, ToolResult, UndoAction, UndoToken};

const MAX_NOTE_CHARS: usize = 10_000;

pub struct Notes {
    conn: Mutex<Connection>,
}

impl Notes {
    /// Open (or create) the notes database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ToolError> {
        Self::from_connection(Connection::open(path).map_err(storage)?)
    }

    /// A throw-away database that lives only in memory (for tests).
    pub fn open_in_memory() -> Result<Self, ToolError> {
        Self::from_connection(Connection::open_in_memory().map_err(storage)?)
    }

    fn from_connection(conn: Connection) -> Result<Self, ToolError> {
        // AUTOINCREMENT means an id is never handed out twice, even after a
        // note is deleted. That keeps "undo delete" (which puts the old id
        // back) from ever clashing with a newer note.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS notes (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 text       TEXT    NOT NULL,
                 created_at INTEGER NOT NULL
             );",
        )
        .map_err(storage)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, ToolError> {
        self.conn
            .lock()
            .map_err(|_| ToolError::Storage("notes database lock is poisoned".to_string()))
    }

    /// `notes.create(text)`: saves a note, returns its id and an undo token.
    pub fn create(&self, text: &str) -> Result<ToolResult, ToolError> {
        let text = clean_text("text", text, MAX_NOTE_CHARS)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO notes (text, created_at) VALUES (?1, ?2)",
            params![text, now_secs()],
        )
        .map_err(storage)?;
        let id = conn.last_insert_rowid();
        Ok(ToolResult::success(
            format!("Saved note #{id}: {}", preview(&text, 40)),
            Some(UndoToken::new(
                "notes.create",
                UndoAction::DeleteNote { id },
            )),
        ))
    }

    /// `notes.delete(id)`. With `None` it deletes the most recent note.
    pub fn delete(&self, id: Option<i64>) -> Result<ToolResult, ToolError> {
        let conn = self.lock()?;
        let note = find(&conn, id)?.ok_or_else(|| match id {
            Some(id) => ToolError::NotFound(format!("note #{id}")),
            None => ToolError::NotFound("no notes to delete".to_string()),
        })?;
        conn.execute("DELETE FROM notes WHERE id = ?1", params![note.id])
            .map_err(storage)?;
        Ok(ToolResult::success(
            format!("Deleted note #{}: {}", note.id, preview(&note.text, 40)),
            Some(UndoToken::new(
                "notes.delete",
                UndoAction::RestoreNote { note },
            )),
        ))
    }

    /// `notes.delete_last()`: deletes the most recent note.
    pub fn delete_last(&self) -> Result<ToolResult, ToolError> {
        self.delete(None)
    }

    /// Used by undo (Task 4): put a deleted note back with its old id.
    pub fn restore(&self, note: &Note) -> Result<ToolResult, ToolError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO notes (id, text, created_at) VALUES (?1, ?2, ?3)",
            params![note.id, note.text, note.created_at],
        )
        .map_err(storage)?;
        Ok(ToolResult::success(
            format!("Restored note #{}: {}", note.id, preview(&note.text, 40)),
            None,
        ))
    }

    /// Look one note up (used by tests and, later, the UI).
    pub fn get(&self, id: i64) -> Result<Option<Note>, ToolError> {
        let conn = self.lock()?;
        find(&conn, Some(id))
    }

    /// The most recent note, if there is one. The approval screen uses this to
    /// show which note "delete the last note" would remove.
    pub fn latest(&self) -> Result<Option<Note>, ToolError> {
        let conn = self.lock()?;
        find(&conn, None)
    }
}

fn find(conn: &Connection, id: Option<i64>) -> Result<Option<Note>, ToolError> {
    match id {
        Some(id) => conn
            .query_row(
                "SELECT id, text, created_at FROM notes WHERE id = ?1",
                params![id],
                row_to_note,
            )
            .optional(),
        None => conn
            .query_row(
                "SELECT id, text, created_at FROM notes ORDER BY id DESC LIMIT 1",
                [],
                row_to_note,
            )
            .optional(),
    }
    .map_err(storage)
}

fn row_to_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        text: row.get(1)?,
        created_at: row.get(2)?,
    })
}

fn storage(err: rusqlite::Error) -> ToolError {
    ToolError::Storage(err.to_string())
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes() -> Notes {
        Notes::open_in_memory().unwrap()
    }

    fn created_id(result: &ToolResult) -> i64 {
        match &result.undo.as_ref().expect("create must give an undo token").action {
            UndoAction::DeleteNote { id } => *id,
            other => panic!("unexpected undo action {other:?}"),
        }
    }

    #[test]
    fn create_saves_the_note_and_returns_id_and_undo() {
        let notes = notes();
        let result = notes.create("  buy milk  ").unwrap();
        assert!(result.ok);
        assert!(result.display.contains("buy milk"));
        let id = created_id(&result);
        assert!(result.display.contains(&format!("#{id}")));
        assert_eq!(notes.get(id).unwrap().unwrap().text, "buy milk");
        assert_eq!(result.undo.as_ref().unwrap().tool, "notes.create");
    }

    #[test]
    fn create_rejects_empty_and_huge_text() {
        let notes = notes();
        for bad in ["", "   ", "\n\t"] {
            let err = notes.create(bad).unwrap_err();
            assert!(matches!(err, ToolError::InvalidArgs { field: "text", .. }));
        }
        let huge = "x".repeat(MAX_NOTE_CHARS + 1);
        assert_eq!(notes.create(&huge).unwrap_err().kind(), "invalid_args");
        assert!(notes.create(&"x".repeat(MAX_NOTE_CHARS)).is_ok());
    }

    #[test]
    fn delete_by_id_returns_undo_with_the_deleted_content() {
        let notes = notes();
        let id = created_id(&notes.create("first").unwrap());
        let other = created_id(&notes.create("second").unwrap());

        let result = notes.delete(Some(id)).unwrap();
        assert!(notes.get(id).unwrap().is_none());
        assert!(notes.get(other).unwrap().is_some());
        match result.undo.unwrap().action {
            UndoAction::RestoreNote { note } => {
                assert_eq!(note.id, id);
                assert_eq!(note.text, "first");
            }
            other => panic!("unexpected undo action {other:?}"),
        }
    }

    #[test]
    fn delete_last_removes_the_newest_note() {
        let notes = notes();
        let first = created_id(&notes.create("first").unwrap());
        let second = created_id(&notes.create("second").unwrap());

        let result = notes.delete_last().unwrap();
        assert!(notes.get(second).unwrap().is_none());
        assert!(notes.get(first).unwrap().is_some());
        assert!(result.display.contains("second"));
        assert_eq!(result.undo.unwrap().tool, "notes.delete");
    }

    #[test]
    fn delete_with_none_means_last() {
        let notes = notes();
        created_id(&notes.create("only").unwrap());
        assert!(notes.delete(None).is_ok());
        assert_eq!(notes.delete(None).unwrap_err().kind(), "not_found");
    }

    #[test]
    fn delete_missing_note_is_a_typed_error() {
        let notes = notes();
        assert_eq!(
            notes.delete(Some(42)).unwrap_err(),
            ToolError::NotFound("note #42".to_string())
        );
        assert_eq!(notes.delete_last().unwrap_err().kind(), "not_found");
    }

    #[test]
    fn restore_puts_the_note_back_with_the_same_id_and_time() {
        let notes = notes();
        let id = created_id(&notes.create("keep me").unwrap());
        let before = notes.get(id).unwrap().unwrap();

        let deleted = notes.delete(Some(id)).unwrap();
        let UndoAction::RestoreNote { note } = deleted.undo.unwrap().action else {
            panic!("expected RestoreNote");
        };
        notes.restore(&note).unwrap();
        assert_eq!(notes.get(id).unwrap().unwrap(), before);
    }

    #[test]
    fn ids_are_not_reused_after_delete_last() {
        let notes = notes();
        let first = created_id(&notes.create("a").unwrap());
        notes.delete_last().unwrap();
        let second = created_id(&notes.create("b").unwrap());
        assert!(second > first, "new note must not reuse a deleted id");
    }

    #[test]
    fn restoring_over_an_existing_id_is_an_error_not_a_panic() {
        let notes = notes();
        let id = created_id(&notes.create("a").unwrap());
        let note = notes.get(id).unwrap().unwrap();
        assert_eq!(notes.restore(&note).unwrap_err().kind(), "storage");
    }

    #[test]
    fn latest_is_the_newest_note_or_none() {
        let notes = notes();
        assert!(notes.latest().unwrap().is_none());
        created_id(&notes.create("older").unwrap());
        let newest = created_id(&notes.create("newer").unwrap());
        let latest = notes.latest().unwrap().unwrap();
        assert_eq!(latest.id, newest);
        assert_eq!(latest.text, "newer");
        // Looking does not delete anything.
        assert!(notes.get(newest).unwrap().is_some());
    }

    #[test]
    fn notes_survive_a_restart() {
        let path = std::env::temp_dir().join(format!(
            "life-inbox-notes-test-{}-{}.db",
            std::process::id(),
            now_secs()
        ));
        let id = {
            let notes = Notes::open(&path).unwrap();
            created_id(&notes.create("still here").unwrap())
        };
        let reopened = Notes::open(&path).unwrap();
        assert_eq!(reopened.get(id).unwrap().unwrap().text, "still here");
        drop(reopened);
        let _ = std::fs::remove_file(&path);
    }
}
