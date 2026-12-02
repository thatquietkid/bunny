//! Finding, focusing and closing windows that belong to an allowlisted app.
//!
//! Island never closes a process. It posts `WM_CLOSE` to the app's top-level
//! windows, exactly like clicking the X. The app can still ask "save your
//! work?" first, which is the safe behaviour we want.
//!
//! Windows are matched by the process executable name, with a title fallback
//! for UWP apps: Settings, Clock and Camera all live inside
//! `ApplicationFrameHost.exe`, so their window titles are the only stable
//! signal.

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, TRUE};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GW_OWNER,
    SW_RESTORE, WM_CLOSE, WS_EX_TOOLWINDOW,
};

use super::app_catalog::InstalledApp;
use super::app_launch::AllowedApp;

/// Executables that count as "a browser" when the user just says "browser".
const BROWSER_EXES: [&str; 7] = [
    "chrome.exe",
    "brave.exe",
    "msedge.exe",
    "firefox.exe",
    "vivaldi.exe",
    "opera.exe",
    "thorium.exe",
];

/// Focus an existing window for `app`. Returns `false` when the app is not
/// running, so the caller can launch it instead.
#[cfg(windows)]
pub fn focus(app: AllowedApp) -> Result<bool, String> {
    let Some(hwnd) = first_window(app) else {
        return Ok(false);
    };
    bring_to_front(hwnd)?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn focus(_app: AllowedApp) -> Result<bool, String> {
    Ok(false)
}

/// Close every top-level window that belongs to `app` by posting `WM_CLOSE`.
/// Returns how many windows were asked to close. Zero means the app was not
/// running.
#[cfg(windows)]
pub fn close(app: AllowedApp) -> Result<usize, String> {
    let handles = matching_windows(app);
    for hwnd in &handles {
        unsafe {
            PostMessageW(*hwnd, WM_CLOSE, 0, 0);
        }
    }
    Ok(handles.len())
}

#[cfg(not(windows))]
pub fn close(_app: AllowedApp) -> Result<usize, String> {
    Err("closing apps is only supported on Windows".to_string())
}

/// Focus the most recent browser window, so a Ctrl+W lands in a browser and
/// not in Island. Returns `false` when no browser is open.
#[cfg(windows)]
pub fn focus_browser() -> Result<bool, String> {
    let Some(hwnd) = browser_window() else {
        return Ok(false);
    };
    bring_to_front(hwnd)?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn focus_browser() -> Result<bool, String> {
    Ok(false)
}

/// The browser window the user is most likely looking at: the foreground
/// window when it is a browser, otherwise the first browser window found.
#[cfg(windows)]
fn browser_window() -> Option<HWND> {
    let browsers = windows_matching(|exe, _| BROWSER_EXES.iter().any(|browser| *browser == exe));
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_null() && browsers.contains(&foreground) {
        return Some(foreground);
    }
    browsers.into_iter().next()
}

/// Title of the browser window, used as an OCR hint.
#[cfg(windows)]
pub fn browser_title() -> Option<String> {
    browser_window().map(window_title)
}

#[cfg(not(windows))]
pub fn browser_title() -> Option<String> {
    None
}

/// A point inside the browser window where a scroll wheel event will reach the
/// page.
///
/// Island's pill sits always-on-top at the centre of the screen. Asking for the
/// window centre therefore puts the pointer underneath Island, and the wheel
/// scrolls the pill instead of the page. This walks a few sensible points and
/// returns the first one whose top-level window really is the browser.
#[cfg(windows)]
pub fn browser_scroll_point() -> Option<(i32, i32)> {
    let hwnd = browser_window()?;
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    let candidates = scroll_candidates(rect.left, rect.top, rect.right, rect.bottom);
    let reachable = candidates
        .iter()
        .copied()
        .find(|(x, y)| window_under(*x, *y) == Some(hwnd));
    // If every candidate is covered (a full-screen overlay, for example), fall
    // back to the first point: the wheel still goes to the browser more often
    // than not, and the caller reports the failure honestly.
    reachable.or_else(|| candidates.first().copied())
}

#[cfg(not(windows))]
pub fn browser_scroll_point() -> Option<(i32, i32)> {
    None
}

/// Points inside a window to try for a scroll, best first. The centre is last
/// because Island's own pill can be there.
fn scroll_candidates(left: i32, top: i32, right: i32, bottom: i32) -> Vec<(i32, i32)> {
    let width = right - left;
    let height = bottom - top;
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let at = |fraction_x: f64, fraction_y: f64| {
        (
            left + (f64::from(width) * fraction_x) as i32,
            top + (f64::from(height) * fraction_y) as i32,
        )
    };
    vec![
        at(0.5, 0.35),
        at(0.35, 0.5),
        at(0.65, 0.5),
        at(0.5, 0.65),
        at(0.5, 0.5),
    ]
}

/// The top-level window at a screen position, or `None` when nothing is there.
#[cfg(windows)]
fn window_under(x: i32, y: i32) -> Option<HWND> {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.is_null() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        Some(if root.is_null() { hwnd } else { root })
    }
}

/// Visible windows owned by real apps, as `(executable, title)`. One
/// `EnumWindows` pass, so callers do not pay for a scan per app.
#[cfg(windows)]
pub fn open_windows() -> Vec<(String, String)> {
    let mut found = Vec::new();
    for hwnd in windows_matching(|_, _| true) {
        if let Some(exe) = window_exe(hwnd) {
            found.push((exe, window_title(hwnd)));
        }
    }
    found
}

#[cfg(not(windows))]
pub fn open_windows() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(windows)]
fn first_window(app: AllowedApp) -> Option<HWND> {
    matching_windows(app).into_iter().next()
}

#[cfg(windows)]
fn matching_windows(app: AllowedApp) -> Vec<HWND> {
    windows_matching(|exe, title| matches(app, exe, title))
}

/// Focus an app discovered on this PC. Returns `false` when it is not running.
#[cfg(windows)]
pub fn focus_installed(app: &InstalledApp) -> Result<bool, String> {
    let Some(hwnd) = windows_matching(|exe, title| matches_installed(app, exe, title))
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    bring_to_front(hwnd)?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn focus_installed(_app: &InstalledApp) -> Result<bool, String> {
    Ok(false)
}

/// Focus a visible window owned by `exe`, for example `excel.exe`. Returns
/// `false` when the app is not running. Tools that talk to a background COM
/// server use this: the server has no window handle to hand back.
#[cfg(windows)]
pub fn focus_exe(exe: &str) -> Result<bool, String> {
    let exe = exe.trim().to_ascii_lowercase();
    if exe.is_empty() {
        return Err("an executable name is required".to_string());
    }
    let Some(hwnd) = windows_matching(|candidate, _| candidate == exe)
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    bring_to_front(hwnd)?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn focus_exe(_exe: &str) -> Result<bool, String> {
    Ok(false)
}

/// Close every top-level window of a discovered app. Returns the count.
#[cfg(windows)]
pub fn close_installed(app: &InstalledApp) -> Result<usize, String> {
    let handles = windows_matching(|exe, title| matches_installed(app, exe, title));
    for hwnd in &handles {
        unsafe {
            PostMessageW(*hwnd, WM_CLOSE, 0, 0);
        }
    }
    Ok(handles.len())
}

#[cfg(not(windows))]
pub fn close_installed(_app: &InstalledApp) -> Result<usize, String> {
    Err("closing apps is only supported on Windows".to_string())
}

#[cfg(windows)]
fn windows_matching<F>(mut predicate: F) -> Vec<HWND>
where
    F: FnMut(&str, &str) -> bool,
{
    struct Search<'a> {
        predicate: &'a mut dyn FnMut(&str, &str) -> bool,
        found: Vec<HWND>,
    }

    unsafe extern "system" fn callback(
        hwnd: HWND,
        lparam: LPARAM,
    ) -> windows_sys::Win32::Foundation::BOOL {
        let search = &mut *(lparam as *mut Search<'_>);
        if let Some(exe) = window_exe(hwnd) {
            let title = window_title(hwnd);
            if is_candidate(hwnd) && (search.predicate)(&exe, &title) {
                search.found.push(hwnd);
            }
        }
        TRUE
    }

    let mut search = Search {
        predicate: &mut predicate,
        found: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(callback), &mut search as *mut Search<'_> as LPARAM);
    }
    search.found
}

/// A real, user-facing window: visible, titled, not a tool window and not an
/// owned dialog.
#[cfg(windows)]
fn is_candidate(hwnd: HWND) -> bool {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return false;
        }
        if !GetWindow(hwnd, GW_OWNER).is_null() {
            return false;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TOOLWINDOW != 0 {
            return false;
        }
    }
    !window_title(hwnd).is_empty()
}

#[cfg(windows)]
fn window_title(hwnd: HWND) -> String {
    unsafe {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; length as usize + 1];
        let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if copied <= 0 {
            return String::new();
        }
        buffer.truncate(copied as usize);
        String::from_utf16_lossy(&buffer)
    }
}

/// The lower-case file name of the process that owns the window.
#[cfg(windows)]
fn window_exe(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut process_id = 0u32;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id);
        if process.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        buffer.truncate(size as usize);
        let path = String::from_utf16_lossy(&buffer);
        path.rsplit(['\\', '/'])
            .next()
            .map(|name| name.to_lowercase())
    }
}

/// Does this window belong to `app`?
///
/// Exported for tests: the matching rules are the part worth checking, and
/// they do not need real windows.
pub fn matches(app: AllowedApp, exe: &str, title: &str) -> bool {
    let title = title.to_lowercase();
    match app {
        AllowedApp::Notepad => exe == "notepad.exe",
        AllowedApp::Calculator => {
            exe == "calculator.exe" || exe == "calculatorapp.exe" || title.contains("calculator")
        }
        AllowedApp::Browser => BROWSER_EXES.contains(&exe),
        AllowedApp::Chrome => exe == "chrome.exe",
        AllowedApp::Brave => exe == "brave.exe",
        AllowedApp::Edge => exe == "msedge.exe",
        AllowedApp::Firefox => exe == "firefox.exe",
        AllowedApp::Explorer => exe == "explorer.exe",
        AllowedApp::Clock => title == "clock" || title.starts_with("alarms") || exe.contains("alarms"),
        AllowedApp::Settings => exe == "systemsettings.exe" || title == "settings",
        AllowedApp::Camera => exe == "windowscamera.exe" || title == "camera",
        AllowedApp::TaskManager => exe == "taskmgr.exe",
        AllowedApp::Paint => exe == "mspaint.exe",
    }
}

/// Does this window belong to a discovered app?
///
/// A Win32 AppID gives us the executable, which is the precise signal. Store
/// apps have no stable executable, so the title is compared with the app name.
pub fn matches_installed(app: &InstalledApp, exe: &str, title: &str) -> bool {
    if let Some(expected) = &app.exe {
        if exe.eq_ignore_ascii_case(expected) {
            return true;
        }
    }

    let name = super::app_catalog::normalize(&app.name);
    if name.is_empty() {
        return false;
    }
    let title = super::app_catalog::normalize(title);
    if title == name {
        return true;
    }
    // A window title usually adds context at the end: "main.rs - Visual Studio
    // Code". Requiring the name at the end avoids focusing a browser tab that
    // merely contains the word.
    let padded_title = format!(" {title}");
    if padded_title.ends_with(&format!(" {name}")) {
        return true;
    }
    let title_words: Vec<&str> = title.split_whitespace().collect();
    if !name.contains(' ') {
        // Short, generic words ("code") match only at the end, above.
        return name.chars().count() >= 5 && title_words.contains(&name.as_str());
    }
    let name_words: Vec<&str> = name.split_whitespace().collect();
    name_words.len() >= 2 && name_words.iter().all(|word| title_words.contains(word))
}

/// Bring a window to the front and prove that it worked.
///
/// `SetForegroundWindow` can report success without changing the foreground
/// window (Windows throttles focus changes), so this compares
/// `GetForegroundWindow` with the target before it reports success.
#[cfg(windows)]
fn bring_to_front(hwnd: HWND) -> Result<(), String> {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
    }
    let attempts = 5;
    for attempt in 0..attempts {
        unsafe {
            if SetForegroundWindow(hwnd) == 0 {
                force_foreground(hwnd);
            }
            if GetForegroundWindow() == hwnd {
                return Ok(());
            }
        }
        if attempt + 1 < attempts {
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }
    Err("Windows did not let Island bring the window to the front".to_string())
}

/// Windows only lets the foreground app hand focus away. Island normally is
/// the foreground app when a command runs, but after launching something it
/// may not be. Attaching to the current foreground thread lifts that lock for
/// the duration of the call.
#[cfg(windows)]
fn force_foreground(hwnd: HWND) {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_null() {
            return;
        }
        let target = GetWindowThreadProcessId(foreground, std::ptr::null_mut());
        let current = GetCurrentThreadId();
        if target == 0 || target == current {
            return;
        }
        if AttachThreadInput(current, target, 1) != 0 {
            SetForegroundWindow(hwnd);
            AttachThreadInput(current, target, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_map_to_their_app() {
        for (app, exe, title) in [
            (AllowedApp::Notepad, "notepad.exe", "Untitled - Notepad"),
            (AllowedApp::Chrome, "chrome.exe", "Google - Chrome"),
            (AllowedApp::Brave, "brave.exe", "Google - Brave"),
            (AllowedApp::Edge, "msedge.exe", "Google - Microsoft Edge"),
            (AllowedApp::Firefox, "firefox.exe", "Mozilla Firefox"),
            (AllowedApp::TaskManager, "taskmgr.exe", "Task Manager"),
            (AllowedApp::Paint, "mspaint.exe", "Untitled - Paint"),
            (AllowedApp::Settings, "systemsettings.exe", "Settings"),
            (AllowedApp::Clock, "applicationframehost.exe", "Clock"),
            (AllowedApp::Camera, "applicationframehost.exe", "Camera"),
        ] {
            assert!(matches(app, exe, title), "{app:?} should match {exe}");
        }
    }

    #[test]
    fn browser_matches_any_installed_browser() {
        for exe in BROWSER_EXES {
            assert!(matches(AllowedApp::Browser, exe, "Google"));
        }
        assert!(!matches(AllowedApp::Browser, "notepad.exe", "Notepad"));
    }

    #[test]
    fn unrelated_processes_do_not_match() {
        for app in [
            AllowedApp::Notepad,
            AllowedApp::Chrome,
            AllowedApp::Brave,
            AllowedApp::Settings,
            AllowedApp::Clock,
        ] {
            assert!(!matches(app, "explorer.exe", "Downloads"), "{app:?}");
        }
        assert!(!matches(AllowedApp::Settings, "chrome.exe", "Settings - Chrome"));
    }

    #[test]
    fn scroll_points_stay_inside_the_window_and_off_its_centre() {
        let points = scroll_candidates(100, 200, 1400, 1000);
        assert_eq!(points.len(), 5);
        for (x, y) in &points {
            assert!((100..1400).contains(x), "x {x} outside the window");
            assert!((200..1000).contains(y), "y {y} outside the window");
        }
        // The centre is the last resort, because Island's pill can cover it.
        assert_eq!(points.last(), Some(&(750, 600)));
        assert_ne!(points[0], (750, 600));
        assert!(scroll_candidates(10, 10, 10, 10).is_empty());
    }

    #[test]
    fn discovered_apps_match_by_executable_or_title() {
        use crate::tools::app_catalog::{AppSource, LaunchTarget};

        let code = InstalledApp::new(
            "Visual Studio Code",
            LaunchTarget::AppId("Code.exe".to_string()),
            Some("code.exe".to_string()),
            AppSource::StartApps,
        );
        assert!(matches_installed(&code, "code.exe", "anything"));
        assert!(matches_installed(
            &code,
            "other.exe",
            "main.rs - Visual Studio Code"
        ));
        assert!(!matches_installed(&code, "notepad.exe", "Untitled - Notepad"));

        let spotify = InstalledApp::new(
            "Spotify",
            LaunchTarget::AppId("SpotifyAB".to_string()),
            None,
            AppSource::StartApps,
        );
        assert!(matches_installed(&spotify, "spotify.exe", "Spotify Premium"));
        assert!(!matches_installed(
            &spotify,
            "notepad.exe",
            "Untitled - Notepad"
        ));
    }
}
