//! Browser tools: read the visible page, scroll it, and click a link.
//!
//! Accessibility is the first choice: Chromium/Electron apps expose a
//! `Document` with a `TextPattern`, so the embedded PowerShell helper can read
//! the page and invoke links. Some browsers expose only their chrome, so both
//! reading and clicking fall back to the existing on-device OCR screen reader.

use serde::Deserialize;

use super::{preview, ToolError, ToolResult};
use crate::screen;

/// Longest page text handed back to the model.
const MAX_PAGE_CHARS: usize = 12_000;

const SCRIPT: &str = include_str!("browser.ps1");

#[derive(Debug, Default, Deserialize)]
struct HelperReply {
    #[serde(default)]
    found: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    name: String,
}

/// Run the embedded helper with the given environment.
#[cfg(windows)]
fn run_helper(action: &str, target: Option<&str>, index: Option<usize>) -> Result<HelperReply, String> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let bytes: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);

    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ]);
    command.env("ISLAND_BROWSER_ACTION", action);
    command.env("ISLAND_BROWSER_TARGET", target.unwrap_or_default());
    command.env(
        "ISLAND_BROWSER_INDEX",
        index.map(|value| value.to_string()).unwrap_or_default(),
    );

    let output = command
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("could not start the browser helper: {error}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .ok_or_else(|| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.trim().is_empty() {
                "the browser helper returned no result".to_string()
            } else {
                stderr.trim().to_string()
            }
        })?;

    serde_json::from_str(line).map_err(|error| format!("could not read the browser helper reply: {error}"))
}

#[cfg(not(windows))]
fn run_helper(_action: &str, _target: Option<&str>, _index: Option<usize>) -> Result<HelperReply, String> {
    Err("reading the browser is only supported on Windows".to_string())
}

/// `browser.read_page`: return the text of the page currently open.
pub fn read_page() -> Result<ToolResult, ToolError> {
    // UI Automation is the first choice, but it fails on browsers that expose
    // only their chrome. In that case read the window pixels on this PC.
    let reply = run_helper("read", None, None)
        .ok()
        .filter(|reply| reply.found);

    let (title, url, mut text, mut source) = match reply {
        Some(reply) => (
            reply.title.trim().to_string(),
            reply.url.trim().to_string(),
            reply.text,
            "the page's accessibility text",
        ),
        None => {
            let Some(hint) = super::windowing::browser_title() else {
                return Err(ToolError::NotFound(
                    "no browser window is open".to_string(),
                ));
            };
            let reading = screen::read(Some(&hint)).map_err(ToolError::Screen)?;
            (
                reading.window_title,
                String::new(),
                reading.text,
                "on-device OCR",
            )
        }
    };

    // A document with no text (a blank or still-loading tab) also gets one
    // OCR pass.
    if text.trim().is_empty() && source == "the page's accessibility text" {
        let hint = if title.is_empty() {
            super::windowing::browser_title()
        } else {
            Some(title.clone())
        };
        if let Some(hint) = hint {
            if let Ok(reading) = screen::read(Some(&hint)) {
                text = reading.text;
                source = "on-device OCR";
            }
        }
    }

    let text = text.trim();
    if text.is_empty() {
        return Ok(ToolResult::success(
            format!(
                "The browser is open but \"{}\" has no readable text",
                preview(&title, 50)
            ),
            None,
        ));
    }

    let capped: String = text.chars().take(MAX_PAGE_CHARS).collect();
    let heading = if url.is_empty() {
        format!("Page: {}", preview(&title, 80))
    } else {
        format!("Page: {} ({})", preview(&title, 80), url)
    };
    let context = format!("{heading}\nRead with {source}.\n\n{capped}");
    let chars = capped.chars().count();
    Ok(ToolResult::success(
        format!(
            "Read {chars} characters from \"{}\"",
            preview(&title, 50)
        ),
        None,
    )
    .with_context(context))
}

/// `browser.scroll`: scroll the open page up or down.
pub fn scroll(direction: &str, pages: u32) -> Result<ToolResult, ToolError> {
    let direction = direction.trim().to_ascii_lowercase();
    let down = match direction.as_str() {
        "down" | "page_down" | "pagedown" | "forward" => true,
        "up" | "page_up" | "pageup" | "back" => false,
        other => {
            return Err(ToolError::InvalidArgs {
                field: "direction",
                reason: format!("must be up or down, not '{other}'"),
            })
        }
    };
    if pages == 0 || pages > 10 {
        return Err(ToolError::InvalidArgs {
            field: "pages",
            reason: "must be from 1 to 10".to_string(),
        });
    }

    let focused = super::windowing::focus_browser();
    match focused {
        Ok(true) => {}
        Ok(false) => return Err(ToolError::NotFound("no browser window is open".to_string())),
        // The window exists but Windows refused to bring it to the front. The
        // wheel is delivered by pointer position, so try anyway.
        Err(_) => {
            if super::windowing::browser_title().is_none() {
                return Err(ToolError::NotFound("no browser window is open".to_string()));
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(120));

    // Put the pointer over the page so the wheel goes to the page, not to the
    // window that happened to be under the old pointer position. The exact
    // centre is avoided: Island's always-on-top pill can be sitting there.
    let Some((x, y)) = super::windowing::browser_scroll_point() else {
        return Err(ToolError::NotFound("no browser window is open".to_string()));
    };
    super::keyboard::move_pointer(x, y).map_err(ToolError::Launch)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    // One notch is about three lines; five is a comfortable page step.
    let notches = (pages as i32) * 5;
    super::keyboard::scroll(if down { -notches } else { notches })
        .map_err(ToolError::Launch)?;

    Ok(ToolResult::success(
        if down { "Scrolled down" } else { "Scrolled up" },
        None,
    ))
}

/// `browser.click`: click a link or button by its visible text, or by its
/// position in the page (`index`, 1-based).
pub fn click(target: Option<&str>, index: Option<usize>) -> Result<ToolResult, ToolError> {
    let target = target.map(str::trim).filter(|value| !value.is_empty());
    if target.is_none() && index.is_none() {
        return Err(ToolError::InvalidArgs {
            field: "target",
            reason: "give the link text or a position".to_string(),
        });
    }
    if let Some(index) = index {
        if index == 0 {
            return Err(ToolError::InvalidArgs {
                field: "index",
                reason: "starts at 1".to_string(),
            });
        }
    }

    let focused = super::windowing::focus_browser().map_err(ToolError::Launch)?;
    if !focused {
        return Err(ToolError::NotFound("no browser window is open".to_string()));
    }

    if let Ok(reply) = run_helper("click", target, index) {
        if reply.found {
            let name = if reply.name.trim().is_empty() {
                target.unwrap_or("the link").to_string()
            } else {
                reply.name.clone()
            };
            return Ok(ToolResult::success(
                format!("Clicked \"{}\" on the page", preview(&name, 60)),
                None,
            ));
        }
    }

    // Accessibility exposed no link (Brave/Chrome with no document): find the
    // text with OCR and click its centre.
    let Some(target) = target else {
        return Err(ToolError::NotFound(
            "the page's links are not accessible; say the link text instead of a number".to_string(),
        ));
    };
    let hint = super::windowing::browser_title();
    let position = screen::find_text(hint.as_deref(), target).map_err(ToolError::Screen)?;
    let Some((x, y)) = position else {
        return Err(ToolError::NotFound(format!(
            "no link or button matching \"{}\" is visible on the page",
            preview(target, 60)
        )));
    };
    super::keyboard::click_at(x, y).map_err(ToolError::Launch)?;
    Ok(ToolResult::success(
        format!("Clicked \"{}\" on the page", preview(target, 60)),
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_scroll_reject_bad_arguments() {
        assert!(scroll("sideways", 1).is_err());
        assert!(scroll("down", 0).is_err());
        assert!(scroll("down", 11).is_err());
        assert!(click(None, None).is_err());
        assert!(click(Some("  "), None).is_err());
        assert!(click(Some("Docs"), Some(0)).is_err());
    }
}
