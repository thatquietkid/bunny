//! `keyboard.type`: types text into whatever window has focus.
//!
//! Windows has no "type this string" API, so this synthesizes keystrokes with
//! `SendInput` and the `KEYEVENTF_UNICODE` flag. Unicode means any character
//! works without a keyboard layout, and unlike `SendKeys` there is no escaping
//! to get wrong (`+`, `^`, `%`, braces and quotes are just characters).
//!
//! The caller is responsible for focusing the target window first. Island only
//! types into apps from its own allowlist, and the text never goes through a
//! shell.

/// A newline is sent as Enter rather than as a literal control character.
#[cfg(windows)]
pub fn type_text(text: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, VIRTUAL_KEY,
    };

    const VK_RETURN: VIRTUAL_KEY = 0x0D;
    const ENTER: KEYBD_EVENT_FLAGS = 0;

    fn key(scan: u16, vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    let mut events: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => {
                events.push(key(0, VK_RETURN, ENTER));
                events.push(key(0, VK_RETURN, ENTER | KEYEVENTF_KEYUP));
            }
            _ => {
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    events.push(key(*unit, 0, KEYEVENTF_UNICODE));
                    events.push(key(*unit, 0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
    }

    if events.is_empty() {
        return Ok(());
    }

    let size = std::mem::size_of::<INPUT>() as i32;
    let sent = unsafe { SendInput(events.len() as u32, events.as_ptr(), size) };
    if sent as usize != events.len() {
        return Err("Windows rejected some of the keystrokes".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn type_text(_text: &str) -> Result<(), String> {
    Err("typing is only supported on Windows".to_string())
}

/// Paste text through the clipboard, then press Ctrl+V. This is how multi-line
/// code reaches an editor: VS Code's auto-closing brackets and auto-indent
/// mangle raw keystrokes, while a paste inserts exactly what the model wrote.
/// The previous clipboard text is restored afterwards.
#[cfg(windows)]
pub fn paste_text(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|error| format!("could not open the clipboard: {error}"))?;
    let previous = clipboard.get_text().ok();
    clipboard
        .set_text(text.to_string())
        .map_err(|error| format!("could not copy the text: {error}"))?;
    // Let the clipboard owner publish the new contents before Ctrl+V.
    std::thread::sleep(std::time::Duration::from_millis(80));
    let pasted = send_ctrl(0x56); // Ctrl+V
    std::thread::sleep(std::time::Duration::from_millis(80));
    match previous {
        Some(previous) => {
            let _ = clipboard.set_text(previous);
        }
        None => {
            let _ = clipboard.clear();
        }
    }
    pasted
}

#[cfg(not(windows))]
pub fn paste_text(_text: &str) -> Result<(), String> {
    Err("pasting is only supported on Windows".to_string())
}

/// Scroll the window under the pointer. Positive `notches` scroll up, negative
/// scroll down. One notch is the usual three lines; callers pass five for a
/// page-like jump.
#[cfg(windows)]
pub fn scroll(notches: i32) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };

    const WHEEL_DELTA: i32 = 120;
    let delta = notches.saturating_mul(WHEEL_DELTA);
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let size = std::mem::size_of::<INPUT>() as i32;
    let sent = unsafe { SendInput(1, &input, size) };
    if sent != 1 {
        return Err("Windows rejected the scroll".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn scroll(_notches: i32) -> Result<(), String> {
    Err("scrolling is only supported on Windows".to_string())
}

/// Move the pointer without clicking.
#[cfg(windows)]
pub fn move_pointer(x: i32, y: i32) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

    let moved = unsafe { SetCursorPos(x, y) };
    if moved == 0 {
        return Err("could not move the pointer".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn move_pointer(_x: i32, _y: i32) -> Result<(), String> {
    Err("moving the pointer is only supported on Windows".to_string())
}

/// Left-click at an absolute screen position.
#[cfg(windows)]
pub fn click_at(x: i32, y: i32) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEINPUT,
    };

    move_pointer(x, y)?;
    let size = std::mem::size_of::<INPUT>() as i32;
    for flags in [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP] {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(1, &input, size) };
        if sent != 1 {
            return Err("Windows rejected the click".to_string());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn click_at(_x: i32, _y: i32) -> Result<(), String> {
    Err("clicking is only supported on Windows".to_string())
}

/// Send Ctrl+<key>, where `key` is a virtual-key code (for example `0x57` for
/// W). Used for Ctrl+L (focus the browser address bar) and Ctrl+W (close tab).
#[cfg(windows)]
pub fn send_ctrl(key: u16) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY,
    };

    const VK_CONTROL: u16 = 0x11;
    const ENTER: KEYBD_EVENT_FLAGS = 0;

    fn input(scan: u16, vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    let events = [
        input(0, VK_CONTROL, ENTER),
        input(0, key, ENTER),
        input(0, key, KEYEVENTF_KEYUP),
        input(0, VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let size = std::mem::size_of::<INPUT>() as i32;
    let sent = unsafe { SendInput(events.len() as u32, events.as_ptr(), size) };
    if sent as usize != events.len() {
        return Err("Windows rejected the shortcut".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn send_ctrl(_key: u16) -> Result<(), String> {
    Err("shortcuts are only supported on Windows".to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_module_compiles_without_touching_a_real_keyboard() {
        // Behaviour is exercised through `AppLauncher`'s injected launcher;
        // this only guards the platform split.
        assert!(cfg!(windows) || super::type_text("hi").is_err());
    }
}
