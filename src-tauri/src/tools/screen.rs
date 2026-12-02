//! `screen.read_text`: on-device OCR of a window.
//!
//! The text goes back through `ToolResult::context`, so the orchestrator masks
//! personal details before the LLM sees it. The pill only shows how much was
//! read and from which window.

use crate::screen;
use crate::tools::{preview, ToolError, ToolResult};

/// Longest window-title hint we accept, in characters.
const MAX_HINT_CHARS: usize = 120;

pub fn read_text(window: Option<&str>) -> Result<ToolResult, ToolError> {
    let hint = window.map(str::trim).filter(|value| !value.is_empty());
    if let Some(hint) = hint {
        if hint.chars().count() > MAX_HINT_CHARS {
            return Err(ToolError::InvalidArgs {
                field: "window",
                reason: format!("must be at most {MAX_HINT_CHARS} characters"),
            });
        }
    }

    let reading = screen::read(hint).map_err(ToolError::Screen)?;
    let chars = reading.text.chars().count();
    let title = preview(&reading.window_title, 40);
    if chars == 0 {
        return Ok(
            ToolResult::success(format!("Found no readable text in {title}"), None).with_context(
                "The window was captured, but OCR found no text. It may show an image or a video.",
            ),
        );
    }
    Ok(
        ToolResult::success(format!("Read {chars} characters from {title}"), None)
            .with_context(reading.text),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_window_hint_is_rejected_before_any_capture() {
        let hint = "x".repeat(MAX_HINT_CHARS + 1);
        let error = read_text(Some(&hint)).unwrap_err();
        assert!(matches!(
            error,
            ToolError::InvalidArgs {
                field: "window",
                ..
            }
        ));
    }
}
