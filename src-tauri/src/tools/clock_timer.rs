//! `timer.set` backend that creates the timer inside the Windows Clock app.
//!
//! The Clock app has no public timer API. Its `ms-clock:timer` protocol opens
//! the timer page, and the rest is driven through UI Automation: add a timer,
//! fill the duration pickers, name it, save, then press Start. This mirrors
//! what an assistant like Siri or Google Assistant does: it hands the timer to
//! the system clock app instead of keeping a private countdown.
//!
//! The automation script is embedded so the app never has to ship extra files.
//! If it fails (Clock not installed, UI changed, PowerShell blocked) the
//! caller falls back to Island's in-process timer.

use std::sync::Mutex;
use std::time::Instant;

use base64::Engine;

const SCRIPT: &str = include_str!("clock_timer.ps1");
const CANCEL_SCRIPT: &str = include_str!("clock_timer_cancel.ps1");

/// Clock timer ids sit far above the in-process timer ids (which start at 1),
/// so a cancel request can tell which backend owns the id.
const CLOCK_ID_BASE: u64 = 1_000_000;

/// Create and start a timer in the Windows Clock app. Returns the name the
/// timer was given, so the caller can record it for a later cancel.
pub fn set_timer(minutes: u32, label: Option<&str>) -> Result<String, String> {
    if minutes == 0 {
        return Err("minutes must be positive".to_string());
    }
    let label = sanitize_label(label, minutes);

    #[cfg(windows)]
    {
        run_script(SCRIPT, &[("ISLAND_CLOCK_MINUTES", minutes.to_string()), ("ISLAND_CLOCK_LABEL", label.clone())])?;
        Ok(label)
    }

    #[cfg(not(windows))]
    {
        let _ = (minutes, label);
        Err("the Clock app is only available on Windows".to_string())
    }
}

/// Delete the most recent Clock timer with this label. Clock has no delete
/// button on the card itself: it appears in edit mode, so the script clicks
/// "Edit timer" first.
pub fn cancel_timer(label: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        run_script(CANCEL_SCRIPT, &[("ISLAND_CLOCK_LABEL", label.to_string())])
    }

    #[cfg(not(windows))]
    {
        let _ = label;
        Err("the Clock app is only available on Windows".to_string())
    }
}

/// Timers Island created in the Clock app. They are not in the in-process
/// `TimerTool`, so without this list `timer.cancel` would say "no timer is
/// running" even though Clock is counting down.
#[derive(Debug)]
pub struct ClockTimers {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    timers: Vec<ClockTimer>,
}

#[derive(Debug, Clone)]
pub struct ClockTimer {
    pub id: u64,
    pub label: String,
    pub minutes: u32,
    started: Instant,
}

impl ClockTimer {
    fn remaining_secs(&self) -> u64 {
        let total = u64::from(self.minutes) * 60;
        let elapsed = self.started.elapsed().as_secs();
        total.saturating_sub(elapsed)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClockTimerInfo {
    pub id: u64,
    pub label: String,
    pub remaining_secs: u64,
}

impl Default for ClockTimers {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockTimers {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                next_id: CLOCK_ID_BASE,
                timers: Vec::new(),
            }),
        }
    }

    /// Record a successfully started Clock timer.
    pub fn record(&self, label: &str, minutes: u32) -> u64 {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        let id = state.next_id;
        state.next_id += 1;
        state.timers.push(ClockTimer {
            id,
            label: label.to_string(),
            minutes,
            started: Instant::now(),
        });
        id
    }

    /// Look at the newest Clock timer (or a specific one) without changing it.
    pub fn peek(&self, id: Option<u64>) -> Option<ClockTimerInfo> {
        let state = self.state.lock().ok()?;
        let timer = match id {
            Some(id) => state.timers.iter().find(|timer| timer.id == id)?,
            None => state.timers.last()?,
        };
        Some(ClockTimerInfo {
            id: timer.id,
            label: timer.label.clone(),
            remaining_secs: timer.remaining_secs(),
        })
    }

    /// Remove a timer from the list. Returns it so the caller can put it back
    /// if Clock automation fails.
    pub fn take(&self, id: Option<u64>) -> Option<ClockTimer> {
        let mut state = self.state.lock().ok()?;
        let index = match id {
            Some(id) => state.timers.iter().position(|timer| timer.id == id)?,
            None => state.timers.len().checked_sub(1)?,
        };
        Some(state.timers.remove(index))
    }

    pub fn restore(&self, timer: ClockTimer) {
        if let Ok(mut state) = self.state.lock() {
            state.timers.push(timer);
        }
    }
}

/// Keep the timer name safe for the automation script (no separators that
/// would confuse the UI Automation name we search for afterwards).
fn sanitize_label(label: Option<&str>, minutes: u32) -> String {
    let cleaned: String = label
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .take(40)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        format!("Island {minutes} min")
    } else {
        cleaned.to_string()
    }
}

#[cfg(windows)]
fn run_script(script: &str, env: &[(&str, String)]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    // Do not flash a console window; this is a background action.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let encoded = encode_utf16le_base64(script);
    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ]);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("could not start PowerShell: {error}"))?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    Err(if message.is_empty() {
        format!("Clock automation exited with {}", output.status)
    } else {
        message.to_string()
    })
}

/// `powershell.exe -EncodedCommand` expects base64 of UTF-16LE.
fn encode_utf16le_base64(text: &str) -> String {
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_label_gets_a_readable_default() {
        assert_eq!(sanitize_label(None, 5), "Island 5 min");
        assert_eq!(sanitize_label(Some("   "), 12), "Island 12 min");
    }

    #[test]
    fn labels_are_trimmed_and_limited_to_safe_characters() {
        assert_eq!(sanitize_label(Some("  Tea timer!  "), 5), "Tea timer");
        assert_eq!(sanitize_label(Some("pasta's, 9 min"), 9), "pastas 9 min");
    }

    #[test]
    fn the_script_is_encoded_as_utf16le_for_powershell() {
        // "OK" is 0x4F 0x00 0x4B 0x00 -> "TwBLAA==" in base64.
        assert_eq!(encode_utf16le_base64("OK"), "TwBLAA==");
    }

    #[test]
    fn clock_ids_do_not_collide_with_in_process_timer_ids() {
        let timers = ClockTimers::new();
        let id = timers.record("tea", 5);
        assert!(id >= CLOCK_ID_BASE, "{id} should be a Clock id");
    }

    #[test]
    fn the_newest_clock_timer_is_the_one_that_gets_cancelled() {
        let timers = ClockTimers::new();
        let older = timers.record("tea", 5);
        let newer = timers.record("pasta", 10);

        let latest = timers.peek(None).unwrap();
        assert_eq!(latest.id, newer);
        assert_eq!(latest.label, "pasta");
        assert!((590..=600).contains(&latest.remaining_secs), "{}", latest.remaining_secs);

        let taken = timers.take(None).unwrap();
        assert_eq!(taken.id, newer);
        assert_eq!(timers.peek(None).unwrap().id, older);
        assert!(timers.peek(Some(newer)).is_none());
    }

    #[test]
    fn a_taken_timer_can_be_put_back_when_cancelling_fails() {
        let timers = ClockTimers::new();
        timers.record("tea", 5);
        let taken = timers.take(Some(CLOCK_ID_BASE)).unwrap();
        assert!(timers.peek(None).is_none());
        timers.restore(taken);
        assert_eq!(timers.peek(None).unwrap().label, "tea");
    }
}
