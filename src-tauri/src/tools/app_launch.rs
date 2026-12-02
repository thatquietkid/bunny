//! `app.launch`: opens one of the allowed apps and nothing else.
//!
//! The allowlist is a closed `enum`. The text we are given is only ever
//! compared against known names, and never passed to a shell or used as a
//! program name, so "notepad && del *" or a file path is simply rejected.
//!
//! Speech-to-text often spells app names oddly ("note pad", "note-pad"), so
//! names are normalised before matching: case, punctuation and extra spaces do
//! not matter.

#[cfg(not(test))]
use std::time::Duration;

use std::sync::{Arc, Mutex};

use super::app_catalog::{
    exact_match, AppSource, Catalog, InstalledApp, LaunchTarget, RESOLVE_MARGIN, RESOLVE_THRESHOLD,
};
use super::{preview, ToolError, ToolResult};

/// What "browser" opens. Change this if the team wants another start page.
const BROWSER_URL: &str = "https://www.google.com";

/// The longest text `keyboard.type` accepts in one go.
const MAX_TYPED_CHARS: usize = 2_000;

/// Result of resolving an app name: either a single match or candidates for disambiguation.
#[derive(Debug)]
pub enum ResolveResult {
    Resolved(ResolvedApp),
    Disambiguation {
        query: String,
        candidates: Vec<DisambiguationCandidate>,
    },
}

/// A candidate app for disambiguation.
#[derive(Debug, Clone)]
pub struct DisambiguationCandidate {
    pub name: String,
    pub source: &'static str,
    pub last_used: u64,
    pub use_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowedApp {
    Notepad,
    Calculator,
    Browser,
    Explorer,
    Clock,
    Settings,
    Camera,
    Chrome,
    Brave,
    Edge,
    Firefox,
    TaskManager,
    Paint,
}

impl AllowedApp {
    /// Turn what the user said into an allowed app, or `None`.
    pub fn parse(name: &str) -> Option<Self> {
        let key = normalize(name);
        match key.as_str() {
            "notepad" | "note pad" | "not pad" | "windows notepad" => Some(AllowedApp::Notepad),
            "calculator" | "calc" => Some(AllowedApp::Calculator),
            "browser" | "web browser" | "default browser" | "internet browser" => {
                Some(AllowedApp::Browser)
            }
            "explorer" | "file explorer" | "windows explorer" => Some(AllowedApp::Explorer),
            "clock" | "clock app" | "alarms" | "alarms & clock" | "alarm clock" | "timers" => {
                Some(AllowedApp::Clock)
            }
            "settings" | "windows settings" | "system settings" | "pc settings"
            | "windows system settings" => Some(AllowedApp::Settings),
            "camera" | "windows camera" => Some(AllowedApp::Camera),
            "task manager" | "taskmanager" | "windows task manager" => {
                Some(AllowedApp::TaskManager)
            }
            "paint" | "ms paint" | "microsoft paint" => Some(AllowedApp::Paint),
            "chrome" | "google chrome" | "chrome browser" => Some(AllowedApp::Chrome),
            "brave" | "brave browser" | "brave browser app" => Some(AllowedApp::Brave),
            "edge" | "microsoft edge" | "ms edge" | "edge browser" => Some(AllowedApp::Edge),
            "firefox" | "fire fox" | "mozilla firefox" => Some(AllowedApp::Firefox),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AllowedApp::Notepad => "Notepad",
            AllowedApp::Calculator => "Calculator",
            AllowedApp::Browser => "the browser",
            AllowedApp::Explorer => "File Explorer",
            AllowedApp::Clock => "Clock",
            AllowedApp::Settings => "Settings",
            AllowedApp::Camera => "Camera",
            AllowedApp::Chrome => "Chrome",
            AllowedApp::Brave => "Brave",
            AllowedApp::Edge => "Edge",
            AllowedApp::Firefox => "Firefox",
            AllowedApp::TaskManager => "Task Manager",
            AllowedApp::Paint => "Paint",
        }
    }

    /// The name the tool schemas use. Speech often says "note pad" or "google
    /// chrome"; the model-facing enum is the canonical spelling.
    pub fn canonical(self) -> &'static str {
        match self {
            AllowedApp::Notepad => "notepad",
            AllowedApp::Calculator => "calculator",
            AllowedApp::Browser => "browser",
            AllowedApp::Explorer => "explorer",
            AllowedApp::Clock => "clock",
            AllowedApp::Settings => "settings",
            AllowedApp::Camera => "camera",
            AllowedApp::Chrome => "chrome",
            AllowedApp::Brave => "brave",
            AllowedApp::Edge => "edge",
            AllowedApp::Firefox => "firefox",
            AllowedApp::TaskManager => "task_manager",
            AllowedApp::Paint => "paint",
        }
    }
}

/// Lowercase, keep letters/digits/`&`/spaces, drop other punctuation, collapse
/// runs of spaces, and drop a leading "the".
fn normalize(raw: &str) -> String {
    let lowered = raw.trim().to_lowercase();
    let cleaned: String = lowered
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '&' { c } else { ' ' })
        .collect();
    let mut trimmed = cleaned.trim();
    // "the opened notepad", "current browser", "same app" all name the window
    // the user is already looking at. The words in front are not part of the
    // app name.
    for _ in 0..2 {
        for prefix in [
            "the ",
            "open ",
            "opened ",
            "current ",
            "same ",
            "this ",
            "that ",
            "focused ",
            "active ",
            "currently focused ",
        ] {
            trimmed = trimmed.strip_prefix(prefix).unwrap_or(trimmed);
        }
    }
    // "the focused VSCode app" and "Notepad application" name the app itself.
    for suffix in [" app", " application", " window"] {
        trimmed = trimmed.strip_suffix(suffix).unwrap_or(trimmed);
    }
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Starts a program. Behind a trait so tests do not open real windows.
pub trait Launcher: Send + Sync {
    fn launch(&self, app: AllowedApp) -> Result<(), String>;
    /// Bring an already-running app to the front. `false` means it was not
    /// running, so the caller should launch it.
    fn focus(&self, app: AllowedApp) -> Result<bool, String>;
    /// Ask every window of the app to close (WM_CLOSE). Returns the count.
    fn close(&self, app: AllowedApp) -> Result<usize, String>;
    /// Close the current tab in the most recent browser window. `false` means
    /// no browser window is open.
    fn close_tab(&self) -> Result<bool, String>;
    /// Open a URL in the default browser.
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Type text into the window that currently has focus.
    fn type_text(&self, text: &str) -> Result<(), String>;

    /// Paste text into the focused window. Defaults to typing for fakes.
    fn paste_text(&self, text: &str) -> Result<(), String> {
        self.type_text(text)
    }

    /// Start an app discovered on this PC (from the Start Menu).
    fn launch_installed(&self, _app: &InstalledApp) -> Result<(), String> {
        Err("opening discovered apps is not supported here".to_string())
    }

    /// Bring a running discovered app to the front. `false` means it was not
    /// running.
    fn focus_installed(&self, _app: &InstalledApp) -> Result<bool, String> {
        Ok(false)
    }

    /// Ask every window of a discovered app to close. Returns the count.
    fn close_installed(&self, _app: &InstalledApp) -> Result<usize, String> {
        Ok(0)
    }
}

/// Starts the real programs (Windows only).
pub struct SystemLauncher;

#[cfg(windows)]
impl Launcher for SystemLauncher {
    fn launch(&self, app: AllowedApp) -> Result<(), String> {
        use std::process::Command;

        let mut command = match app {
            AllowedApp::Notepad => Command::new("notepad.exe"),
            AllowedApp::Calculator => Command::new("calc.exe"),
            AllowedApp::Explorer => Command::new("explorer.exe"),
            AllowedApp::Browser => return self.open_url(BROWSER_URL),
            AllowedApp::Clock => shell_start("ms-clock:"),
            AllowedApp::Settings => shell_start("ms-settings:"),
            AllowedApp::Camera => shell_start("microsoft.windows.camera:"),
            AllowedApp::TaskManager => Command::new("taskmgr.exe"),
            AllowedApp::Paint => Command::new("mspaint.exe"),
            // Named browsers open the start page, which puts the caret in the
            // search box, ready for `keyboard.type`.
            AllowedApp::Chrome | AllowedApp::Brave | AllowedApp::Edge | AllowedApp::Firefox => {
                let exe = browser_exe(app).ok_or_else(|| {
                    format!("{} is not installed on this PC", app.label())
                })?;
                let mut command = Command::new(exe);
                command.arg(BROWSER_URL);
                command
            }
        };
        command.spawn().map(|_child| ()).map_err(|e| e.to_string())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        shell_start(url).spawn().map(|_child| ()).map_err(|e| e.to_string())
    }

    fn focus(&self, app: AllowedApp) -> Result<bool, String> {
        super::windowing::focus(app)
    }

    fn close(&self, app: AllowedApp) -> Result<usize, String> {
        super::windowing::close(app)
    }

    fn close_tab(&self) -> Result<bool, String> {
        if !super::windowing::focus_browser()? {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        // Ctrl+W is the browser shortcut every major browser understands.
        super::keyboard::send_ctrl(0x57)?;
        Ok(true)
    }

    fn type_text(&self, text: &str) -> Result<(), String> {
        super::keyboard::type_text(text)
    }

    fn paste_text(&self, text: &str) -> Result<(), String> {
        super::keyboard::paste_text(text)
    }

    fn launch_installed(&self, app: &InstalledApp) -> Result<(), String> {
        match &app.target {
            // `shell:AppsFolder\<AppID>` is how the Start Menu starts both
            // regular programs and Store apps.
            LaunchTarget::AppId(id) => std::process::Command::new("explorer.exe")
                .arg(format!("shell:AppsFolder\\{id}"))
                .spawn()
                .map(|_child| ())
                .map_err(|error| error.to_string()),
            LaunchTarget::Shortcut(path) => shell_start(&path.to_string_lossy())
                .spawn()
                .map(|_child| ())
                .map_err(|error| error.to_string()),
        }
    }

    fn focus_installed(&self, app: &InstalledApp) -> Result<bool, String> {
        super::windowing::focus_installed(app)
    }

    fn close_installed(&self, app: &InstalledApp) -> Result<usize, String> {
        super::windowing::close_installed(app)
    }
}

#[cfg(windows)]
fn browser_exe(app: AllowedApp) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;

    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);

    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |base: Option<&PathBuf>, rest: &[&str]| {
        if let Some(base) = base {
            let mut path = base.clone();
            for part in rest {
                path.push(part);
            }
            candidates.push(path);
        }
    };

    match app {
        AllowedApp::Chrome => {
            push(program_files.as_ref(), &["Google", "Chrome", "Application", "chrome.exe"]);
            push(program_files_x86.as_ref(), &["Google", "Chrome", "Application", "chrome.exe"]);
            push(local_app_data.as_ref(), &["Google", "Chrome", "Application", "chrome.exe"]);
        }
        AllowedApp::Brave => {
            push(program_files.as_ref(), &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]);
            push(program_files_x86.as_ref(), &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]);
            push(local_app_data.as_ref(), &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]);
        }
        AllowedApp::Edge => {
            push(program_files_x86.as_ref(), &["Microsoft", "Edge", "Application", "msedge.exe"]);
            push(program_files.as_ref(), &["Microsoft", "Edge", "Application", "msedge.exe"]);
        }
        AllowedApp::Firefox => {
            push(program_files.as_ref(), &["Mozilla Firefox", "firefox.exe"]);
            push(program_files_x86.as_ref(), &["Mozilla Firefox", "firefox.exe"]);
        }
        _ => return None,
    }

    candidates.into_iter().find(|path| path.is_file())
}

/// `start` hands the target to the shell, which resolves protocol URIs (for
/// example `ms-clock:`) and opens URLs in the default browser.
#[cfg(windows)]
fn shell_start(target: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    // Do not flash a console window when we start `cmd`.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut command = Command::new("cmd");
    command.args(["/C", "start", "", target]);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(not(windows))]
impl Launcher for SystemLauncher {
    fn launch(&self, _app: AllowedApp) -> Result<(), String> {
        Err("opening apps is only supported on Windows".to_string())
    }

    fn focus(&self, _app: AllowedApp) -> Result<bool, String> {
        Ok(false)
    }

    fn close(&self, _app: AllowedApp) -> Result<usize, String> {
        Err("closing apps is only supported on Windows".to_string())
    }

    fn close_tab(&self) -> Result<bool, String> {
        Err("closing tabs is only supported on Windows".to_string())
    }

    fn open_url(&self, _url: &str) -> Result<(), String> {
        Err("opening URLs is only supported on Windows".to_string())
    }

    fn type_text(&self, _text: &str) -> Result<(), String> {
        Err("typing is only supported on Windows".to_string())
    }
}

/// An app name resolved from speech. Built-ins keep their special launch
/// rules (Settings protocols, default browser); everything else comes from the
/// catalog of apps discovered on this PC.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedApp {
    Builtin(AllowedApp),
    Installed(InstalledApp),
}

impl ResolvedApp {
    pub fn label(&self) -> &str {
        match self {
            ResolvedApp::Builtin(app) => app.label(),
            ResolvedApp::Installed(app) => app.label(),
        }
    }

    pub fn key(&self) -> String {
        match self {
            ResolvedApp::Builtin(app) => app.canonical().to_string(),
            ResolvedApp::Installed(app) => app.key(),
        }
    }

    pub fn is_browser(&self) -> bool {
        matches!(
            self,
            ResolvedApp::Builtin(
                AllowedApp::Chrome
                    | AllowedApp::Brave
                    | AllowedApp::Edge
                    | AllowedApp::Firefox
                    | AllowedApp::Browser
            )
        )
    }

    /// Spreadsheet data must go through `excel.write`, not keystrokes: typing
    /// tabs and new lines into a grid cell is not a reliable sheet edit.
    pub fn is_spreadsheet(&self) -> bool {
        match self {
            ResolvedApp::Builtin(_) => false,
            ResolvedApp::Installed(app) => {
                super::excel::is_spreadsheet_name(&app.name)
                    || app
                        .exe
                        .as_deref()
                        .map(|exe| exe.to_ascii_lowercase().contains("excel"))
                        .unwrap_or(false)
            }
        }
    }
}

/// Names that mean "an editor or IDE". These are the apps that can receive
/// generated code.
fn is_editor_name(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    const EDITORS: [&str; 19] = [
        "visual studio code",
        "vs code",
        "vscode",
        "code.exe",
        "cursor",
        "antigravity",
        "windsurf",
        "sublime",
        "intellij",
        "pycharm",
        "webstorm",
        "goland",
        "rider",
        "android studio",
        "neovim",
        "nvim",
        "vim",
        "emacs",
        "notepad",
    ];
    EDITORS.iter().any(|editor| lower.contains(editor))
}

/// Pick where generated code belongs.
///
/// The app Island touched last wins when it is an editor, because "write code
/// in python" right after opening the IDE means that IDE. Otherwise the first
/// open window that resolves to a discovered editor/IDE is used. Exported for
/// tests: choosing the target is the part worth checking, and it needs no real
/// windows.
pub fn editor_candidate(
    recent: Option<String>,
    open: &[(String, String)],
    apps: &[InstalledApp],
) -> Option<String> {
    if let Some(recent) = recent {
        if is_editor_name(&recent) {
            return Some(recent);
        }
    }
    for (exe, title) in open {
        if !is_editor_name(exe) && !is_editor_name(title) {
            continue;
        }
        if let Some(app) = apps
            .iter()
            .find(|app| super::windowing::matches_installed(app, exe, title))
        {
            return Some(app.name.clone());
        }
    }
    None
}

pub struct AppLauncher {
    launcher: Box<dyn Launcher>,
    catalog: Arc<Catalog>,
    /// The app Island touched last, as a stable key. "Write hello world on it"
    /// needs this.
    recent: Mutex<Option<String>>,
}

impl AppLauncher {
    /// A launcher with only the built-in apps. Used by tests and as a safe
    /// fallback.
    pub fn new(launcher: Box<dyn Launcher>) -> Self {
        Self::with_catalog(launcher, Arc::new(Catalog::empty()))
    }

    /// A launcher that also accepts apps discovered on this PC.
    pub fn with_catalog(launcher: Box<dyn Launcher>, catalog: Arc<Catalog>) -> Self {
        Self {
            launcher,
            catalog,
            recent: Mutex::new(None),
        }
    }

    /// The tool wired to the real operating system.
    pub fn system() -> Self {
        Self::with_catalog(Box::new(SystemLauncher), Catalog::system())
    }

    /// The app Island opened or typed into most recently.
    pub fn recent_app(&self) -> Option<String> {
        self.recent.lock().ok().and_then(|recent| recent.clone())
    }

    /// Where a "write code" request should go when the user does not name an
    /// app: the editor Island touched last, otherwise an editor/IDE that is
    /// open right now. `None` means there is nothing to write into.
    pub fn code_target(&self) -> Option<String> {
        let open = super::windowing::open_windows();
        let apps = self.catalog.all();
        editor_candidate(self.recent_app(), &open, &apps)
    }

    fn remember(&self, key: String) {
        if let Ok(mut recent) = self.recent.lock() {
            *recent = Some(key);
        }
    }

    fn resolve(&self, app: &str) -> Option<ResolvedApp> {
        if let Some(builtin) = AllowedApp::parse(app) {
            return Some(ResolvedApp::Builtin(builtin));
        }
        // Drop filler such as "the focused ... app" before asking the catalog,
        // so "write code in the focused VS Code app" names VS Code.
        let cleaned = normalize(app);
        if cleaned.is_empty() {
            return None;
        }
        self.catalog.resolve(&cleaned).map(ResolvedApp::Installed)
    }

    /// Resolve a spoken name to the catalog's canonical app name. The rules
    /// engine uses this so "vscode" and "anti-gravity" become real apps
    /// instead of being dropped.
    pub fn resolve_name(&self, app: &str) -> Option<String> {
        match self.resolve(app)? {
            ResolvedApp::Builtin(builtin) => Some(builtin.canonical().to_string()),
            ResolvedApp::Installed(installed) => Some(installed.name),
        }
    }

    /// Resolve an app name, returning either a single match or candidates for
    /// disambiguation.
    pub fn resolve_or_disambiguate(&self, app: &str) -> Result<ResolveResult, ToolError> {
        let spoken = normalize(app);
        if spoken.is_empty() {
            return Err(ToolError::InvalidArgs {
                field: "app",
                reason: "must not be empty".to_string(),
            });
        }
        // Built-ins are never ambiguous - they have exact canonical names.
        if let Some(builtin) = AllowedApp::parse(&spoken) {
            return Ok(ResolveResult::Resolved(ResolvedApp::Builtin(builtin)));
        }
        // For discovered apps, check candidates.
        let candidates = self.catalog.candidates(&spoken, 5);
        if candidates.is_empty() {
            return Err(Self::not_allowed(app));
        }
        let top = &candidates[0];
        // Exact names win even when a longer name ("Antigravity IDE") is
        // nearby. A lone match is also accepted: asking the user to pick from a
        // list of one wastes their turn and loses the request.
        let exact = exact_match(&spoken, &top.app.name);
        let single = candidates.len() == 1;
        let strong = top.score >= RESOLVE_THRESHOLD
            && (candidates.len() == 1 || top.score >= candidates[1].score + RESOLVE_MARGIN);
        if exact || single || strong {
            return Ok(ResolveResult::Resolved(ResolvedApp::Installed(top.app.clone())));
        }
        // Ambiguous: return candidates for disambiguation.
        Ok(ResolveResult::Disambiguation {
            query: spoken,
            candidates: candidates
                .into_iter()
                .map(|c| DisambiguationCandidate {
                    name: c.app.name,
                    source: match c.app.source {
                        AppSource::StartApps => "start_menu",
                        AppSource::Shortcut => "shortcut",
                        AppSource::UninstallRegistry => "uninstall_registry",
                    },
                    last_used: c.app.last_used,
                    use_count: c.app.use_count,
                })
                .collect(),
        })
    }

    fn not_allowed(app: &str) -> ToolError {
        ToolError::NotAllowed {
            app: preview(app.trim(), 40),
        }
    }

    /// `app.launch(app)`: looks the app up, starts it, reports back. If the
    /// app is already running, its window is brought to the front instead of
    /// opening a second copy.
    pub fn launch(&self, app: &str) -> Result<ToolResult, ToolError> {
        match self.resolve_or_disambiguate(app)? {
            ResolveResult::Resolved(target) => self.launch_resolved(target),
            ResolveResult::Disambiguation { .. } => {
                // This should not be called directly; the orchestrator handles
                // disambiguation before calling launch.
                Err(ToolError::InvalidArgs {
                    field: "app",
                    reason: "ambiguous app name; use launch_candidate instead".to_string(),
                })
            }
        }
    }

    /// Launch a specific candidate by its index in the disambiguation list.
    pub fn launch_candidate(&self, query: &str, index: usize) -> Result<ToolResult, ToolError> {
        let candidates = self.catalog.candidates(query, 5);
        let candidate = candidates.get(index).ok_or_else(|| ToolError::NotFound(
            "candidate index out of range".to_string()
        ))?;
        let target = ResolvedApp::Installed(candidate.app.clone());
        self.launch_resolved(target)
    }

    fn launch_resolved(&self, target: ResolvedApp) -> Result<ToolResult, ToolError> {
        let key = target.key();
        let focused = match &target {
            ResolvedApp::Builtin(app) => self.launcher.focus(*app),
            ResolvedApp::Installed(app) => self.launcher.focus_installed(app),
        }
        .map_err(ToolError::Launch)?;
        if focused {
            self.remember(key.clone());
            // Record launch for recency/frequency tracking.
            if let ResolvedApp::Installed(app) = &target {
                self.catalog.record_launch(&app.key());
            }
            return Ok(ToolResult::success(
                format!("Focused {}", target.label()),
                None,
            ));
        }
        match &target {
            ResolvedApp::Builtin(app) => self.launcher.launch(*app),
            ResolvedApp::Installed(app) => self.launcher.launch_installed(app),
        }
        .map_err(ToolError::Launch)?;
        self.remember(key.clone());
        // Record launch for recency/frequency tracking.
        if let ResolvedApp::Installed(app) = &target {
            self.catalog.record_launch(&app.key());
        }
        // Closing a window someone may have started working in is not a safe
        // "undo", so launching has no undo token.
        Ok(ToolResult::success(
            format!("Opened {}", target.label()),
            None,
        ))
    }

    /// `search.web(query)`: opens a Google search in the default browser.
    pub fn open_search(&self, query: &str) -> Result<ToolResult, ToolError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ToolError::InvalidArgs {
                field: "query",
                reason: "must not be empty".to_string(),
            });
        }
        if query.chars().count() > 500 {
            return Err(ToolError::InvalidArgs {
                field: "query",
                reason: "must be at most 500 characters".to_string(),
            });
        }
        let url = format!("https://www.google.com/search?q={}", encode_query(query));
        self.launcher.open_url(&url).map_err(ToolError::Launch)?;
        Ok(ToolResult::success(
            format!("Searched the web for \"{}\"", preview(query, 60)),
            None,
        ))
    }

    /// `keyboard.type(text, app)`: focuses an app, then types. An already-open
    /// window is reused, which is what "write hello world on the opened
    /// notepad" means.
    pub fn type_into(&self, app: &str, text: &str) -> Result<ToolResult, ToolError> {
        let target = self.resolve(app).ok_or_else(|| Self::not_allowed(app))?;
        if target.is_spreadsheet() {
            return Err(ToolError::InvalidArgs {
                field: "app",
                reason: "Excel sheet data needs excel.write, not keyboard.type".to_string(),
            });
        }
        let text = text.trim_end();
        if text.is_empty() {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: "must not be empty".to_string(),
            });
        }
        if text.chars().count() > MAX_TYPED_CHARS {
            return Err(ToolError::InvalidArgs {
                field: "text",
                reason: format!("must be at most {MAX_TYPED_CHARS} characters"),
            });
        }

        let key = target.key();
        let already_open = match &target {
            ResolvedApp::Builtin(app) => self.launcher.focus(*app),
            ResolvedApp::Installed(app) => self.launcher.focus_installed(app),
        }
        .map_err(ToolError::Launch)?;
        if !already_open {
            match &target {
                ResolvedApp::Builtin(app) => self.launcher.launch(*app),
                ResolvedApp::Installed(app) => self.launcher.launch_installed(app),
            }
            .map_err(ToolError::Launch)?;
        }
        self.remember(key);
        // Give the window a moment to come to the front before the keystrokes
        // are sent. Browsers start cold more slowly than Notepad. Tests use a
        // fake launcher, so skip the wait there.
        #[cfg(not(test))]
        {
            use AllowedApp::*;
            let wait_ms = if already_open {
                250
            } else {
                match &target {
                    ResolvedApp::Builtin(Chrome | Brave | Edge | Firefox | Browser) => 2_200,
                    ResolvedApp::Builtin(_) => 800,
                    ResolvedApp::Installed(_) => 1_200,
                }
            };
            std::thread::sleep(Duration::from_millis(wait_ms));

            // A browser keeps its search box in the address bar. Focusing that
            // first means the text lands somewhere useful, whether the window
            // was just opened or was already sitting on some page.
            if target.is_browser() {
                super::keyboard::send_ctrl(0x4C).map_err(ToolError::Launch)?; // Ctrl+L
                std::thread::sleep(Duration::from_millis(150));
            }
        }
        // Long text, code and multi-line tables are pasted: VS Code's
        // auto-close and auto-indent turn raw newline keystrokes into mangled
        // code. Short single-line text is still typed.
        let paste = text.contains('\n') || text.chars().count() > 120;
        if paste {
            self.launcher.paste_text(text).map_err(ToolError::Launch)?;
        } else {
            self.launcher.type_text(text).map_err(ToolError::Launch)?;
        }

        Ok(ToolResult::success(
            format!("Typed into {}: \"{}\"", target.label(), preview(text, 60)),
            None,
        ))
    }

    /// `app.close(app)`: asks every window of the app to close. Unsaved work
    /// still prompts, because `WM_CLOSE` is exactly the X button.
    pub fn close(&self, app: &str) -> Result<ToolResult, ToolError> {
        let target = self.resolve(app).ok_or_else(|| Self::not_allowed(app))?;
        let key = target.key();
        let windows = match &target {
            ResolvedApp::Builtin(app) => self.launcher.close(*app),
            ResolvedApp::Installed(app) => self.launcher.close_installed(app),
        }
        .map_err(ToolError::Launch)?;
        if windows == 0 {
            return Err(ToolError::NotFound(format!(
                "{} is not running",
                target.label()
            )));
        }
        if self.recent_app().as_deref() == Some(key.as_str()) {
            if let Ok(mut recent) = self.recent.lock() {
                *recent = None;
            }
        }
        Ok(ToolResult::success(
            format!("Closed {}", target.label()),
            None,
        ))
    }

    /// `browser.close_tab`: focuses the most recent browser window and sends
    /// Ctrl+W. `Ctrl+Shift+T` brings the tab back.
    pub fn close_tab(&self) -> Result<ToolResult, ToolError> {
        if !self.launcher.close_tab().map_err(ToolError::Launch)? {
            return Err(ToolError::NotFound(
                "no browser window is open".to_string(),
            ));
        }
        Ok(ToolResult::success("Closed the browser tab", None))
    }

    /// `browser.read_page`: the visible text of the page in the browser.
    pub fn read_page(&self) -> Result<ToolResult, ToolError> {
        super::browser::read_page()
    }

    /// `browser.scroll`: move the open page up or down.
    pub fn scroll_page(&self, direction: &str, pages: u32) -> Result<ToolResult, ToolError> {
        super::browser::scroll(direction, pages)
    }

    /// `browser.click`: click a visible link or button.
    pub fn click_page(
        &self,
        target: Option<&str>,
        index: Option<usize>,
    ) -> Result<ToolResult, ToolError> {
        super::browser::click(target, index)
    }
}

fn encode_query(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Recorder {
        apps: Arc<Mutex<Vec<AllowedApp>>>,
        running: Arc<Mutex<Vec<AllowedApp>>>,
        closed: Arc<Mutex<Vec<AllowedApp>>>,
        installed: Arc<Mutex<Vec<String>>>,
        installed_running: Arc<Mutex<Vec<String>>>,
        installed_closed: Arc<Mutex<Vec<String>>>,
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

        fn launch_installed(&self, app: &InstalledApp) -> Result<(), String> {
            self.installed.lock().unwrap().push(app.name.clone());
            self.installed_running.lock().unwrap().push(app.name.clone());
            Ok(())
        }

        fn focus_installed(&self, app: &InstalledApp) -> Result<bool, String> {
            Ok(self
                .installed_running
                .lock()
                .unwrap()
                .contains(&app.name))
        }

        fn close_installed(&self, app: &InstalledApp) -> Result<usize, String> {
            let mut running = self.installed_running.lock().unwrap();
            let before = running.len();
            running.retain(|open| *open != app.name);
            let closed = before - running.len();
            if closed > 0 {
                self.installed_closed.lock().unwrap().push(app.name.clone());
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

    struct Failing;

    impl Launcher for Failing {
        fn launch(&self, _app: AllowedApp) -> Result<(), String> {
            Err("file not found".to_string())
        }

        fn focus(&self, _app: AllowedApp) -> Result<bool, String> {
            Ok(false)
        }

        fn close(&self, _app: AllowedApp) -> Result<usize, String> {
            Err("file not found".to_string())
        }

        fn close_tab(&self) -> Result<bool, String> {
            Err("file not found".to_string())
        }

        fn open_url(&self, _url: &str) -> Result<(), String> {
            Err("file not found".to_string())
        }

        fn type_text(&self, _text: &str) -> Result<(), String> {
            Err("file not found".to_string())
        }
    }

    #[test]
    fn the_allowed_apps_and_their_aliases_parse() {
        use AllowedApp::*;
        for (said, expected) in [
            ("notepad", Notepad),
            ("Notepad", Notepad),
            ("open note pad", Notepad),
            ("note-pad", Notepad),
            ("  the calculator ", Calculator),
            ("calc", Calculator),
            ("browser", Browser),
            ("web browser", Browser),
            ("explorer", Explorer),
            ("File Explorer", Explorer),
            ("clock", Clock),
            ("the clock app", Clock),
            ("alarms", Clock),
            ("alarm clock", Clock),
            ("settings", Settings),
            ("system settings", Settings),
            ("windows system settings", Settings),
            ("camera", Camera),
            ("task manager", TaskManager),
            ("paint", Paint),
            ("chrome", Chrome),
            ("google chrome", Chrome),
            ("brave", Brave),
            ("brave browser", Brave),
            ("microsoft edge", Edge),
            ("firefox", Firefox),
        ] {
            assert_eq!(AllowedApp::parse(said), Some(expected), "{said:?}");
        }
    }

    #[test]
    fn launches_an_allowed_app_and_reports_it() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        let result = tool.launch("notepad").unwrap();
        assert!(result.ok);
        assert_eq!(result.display, "Opened Notepad");
        assert!(result.undo.is_none());
        assert_eq!(*recorder.apps.lock().unwrap(), vec![AllowedApp::Notepad]);
    }

    #[test]
    fn everything_else_is_refused_and_nothing_is_started() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        for bad in [
            "powershell",
            "cmd",
            "regedit",
            "notepad.exe",
            "notepad && calc",
            "notepad; shutdown /s",
            r"C:\Windows\System32\cmd.exe",
            "door",
        ] {
            let err = tool.launch(bad).unwrap_err();
            assert!(matches!(err, ToolError::NotAllowed { .. }), "{bad:?} -> {err:?}");
        }
        assert!(recorder.apps.lock().unwrap().is_empty());
    }

    #[test]
    fn empty_app_name_is_invalid_args() {
        let tool = AppLauncher::new(Box::new(Recorder::default()));
        assert!(matches!(
            tool.launch("  ").unwrap_err(),
            ToolError::InvalidArgs { field: "app", .. }
        ));
    }

    #[test]
    fn a_failed_start_is_a_typed_launch_error() {
        let tool = AppLauncher::new(Box::new(Failing));
        assert_eq!(
            tool.launch("calculator").unwrap_err(),
            ToolError::Launch("file not found".to_string())
        );
    }

    #[test]
    fn a_very_long_refused_name_is_shortened_in_the_error() {
        let tool = AppLauncher::new(Box::new(Recorder::default()));
        let err = tool.launch(&"x".repeat(500)).unwrap_err();
        assert!(err.to_string().len() < 400);
    }

    #[test]
    fn search_opens_an_encoded_google_url() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        let result = tool.open_search("cheap flights to Rome?").unwrap();
        assert_eq!(
            result.display,
            "Searched the web for \"cheap flights to Rome?\""
        );
        assert_eq!(
            recorder.urls.lock().unwrap()[0],
            "https://www.google.com/search?q=cheap+flights+to+Rome%3F"
        );
    }

    #[test]
    fn search_rejects_empty_queries() {
        let tool = AppLauncher::new(Box::new(Recorder::default()));
        assert!(matches!(
            tool.open_search("   ").unwrap_err(),
            ToolError::InvalidArgs { field: "query", .. }
        ));
    }

    #[test]
    fn typing_opens_the_app_first_then_sends_the_text() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        let result = tool.type_into("chrome", "best pizza in town").unwrap();
        assert_eq!(
            result.display,
            "Typed into Chrome: \"best pizza in town\""
        );
        assert_eq!(*recorder.apps.lock().unwrap(), vec![AllowedApp::Chrome]);
        assert_eq!(
            *recorder.typed.lock().unwrap(),
            vec!["best pizza in town".to_string()]
        );
    }

    #[test]
    fn excel_is_not_a_typing_target() {
        let catalog = Catalog::from_apps(vec![InstalledApp::new(
            "Microsoft Excel",
            LaunchTarget::AppId("Microsoft.Office.EXCEL.EXE.15".to_string()),
            Some("excel.exe".to_string()),
            AppSource::StartApps,
        )]);
        let recorder = Recorder::default();
        let tool = AppLauncher::with_catalog(Box::new(recorder.clone()), Arc::new(catalog));
        for name in ["excel", "Microsoft Excel"] {
            let error = tool.type_into(name, "1\t2").unwrap_err();
            assert!(
                matches!(
                    error,
                    ToolError::InvalidArgs {
                        field: "app",
                        ..
                    }
                ),
                "{name}: {error:?}"
            );
        }
        assert!(recorder.typed.lock().unwrap().is_empty());
        assert!(recorder.installed.lock().unwrap().is_empty());
    }

    #[test]
    fn typing_into_an_unknown_app_is_refused_before_it_types() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        assert!(matches!(
            tool.type_into("powershell", "rm -rf /").unwrap_err(),
            ToolError::NotAllowed { .. }
        ));
        assert!(recorder.typed.lock().unwrap().is_empty());
    }

    #[test]
    fn the_opened_notepad_names_the_window_that_is_already_open() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        tool.launch("notepad").unwrap();
        let result = tool.type_into("the opened notepad", "hello world").unwrap();

        assert_eq!(result.display, "Typed into Notepad: \"hello world\"");
        assert_eq!(
            *recorder.apps.lock().unwrap(),
            vec![AllowedApp::Notepad],
            "no second Notepad"
        );
        assert_eq!(
            *recorder.typed.lock().unwrap(),
            vec!["hello world".to_string()]
        );
        assert_eq!(tool.recent_app(), Some("notepad".to_string()));
    }

    #[test]
    fn closing_an_app_that_is_running_is_reported() {
        let recorder = Recorder::default();
        let tool = AppLauncher::new(Box::new(recorder.clone()));
        tool.launch("notepad").unwrap();
        let result = tool.close("notepad").unwrap();

        assert_eq!(result.display, "Closed Notepad");
        assert_eq!(*recorder.closed.lock().unwrap(), vec![AllowedApp::Notepad]);
        assert_eq!(tool.recent_app(), None);
    }

    #[test]
    fn closing_an_app_that_is_not_running_is_not_found() {
        let tool = AppLauncher::new(Box::new(Recorder::default()));
        assert!(matches!(
            tool.close("notepad").unwrap_err(),
            ToolError::NotFound(_)
        ));
    }

    // ---- apps discovered on this PC -----------------------------------------

    fn catalog(apps: &[(&str, &str)]) -> Arc<Catalog> {
        Arc::new(Catalog::from_apps(
            apps.iter()
                .map(|(name, id)| {
                    InstalledApp::new(*name, LaunchTarget::AppId((*id).to_string()), None, AppSource::StartApps)
                })
                .collect(),
        ))
    }

    fn discovered_tool(recorder: &Recorder, apps: &[(&str, &str)]) -> AppLauncher {
        AppLauncher::with_catalog(Box::new(recorder.clone()), catalog(apps))
    }

    #[test]
    fn launches_an_app_discovered_on_this_pc() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Spotify", "SpotifyAB.SpotifyMusic")]);

        let result = tool.launch("spotify").unwrap();

        assert_eq!(result.display, "Opened Spotify");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Spotify"]);
        assert_eq!(tool.recent_app(), Some("spotify".to_string()));
    }

    #[test]
    fn discovered_apps_are_matched_the_way_people_say_them() {
        let recorder = Recorder::default();
        let tool = discovered_tool(
            &recorder,
            &[("Visual Studio Code", "Code.exe"), ("Spotify", "SpotifyAB")],
        );

        assert_eq!(tool.launch("vs code").unwrap().display, "Opened Visual Studio Code");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Visual Studio Code"]);
    }

    #[test]
    fn a_focused_app_phrase_resolves_to_an_installed_app() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Visual Studio Code", "Code.exe")]);

        let result = tool
            .type_into("the focused vscode app", "print('hello')")
            .unwrap();

        assert_eq!(result.display, "Typed into Visual Studio Code: \"print('hello')\"");
        assert_eq!(
            *recorder.installed.lock().unwrap(),
            vec!["Visual Studio Code"]
        );
    }

    #[test]
    fn a_common_typo_still_finds_the_only_close_app() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Freebuff", "Freebuff.exe")]);

        assert_eq!(tool.launch("freebuf").unwrap().display, "Opened Freebuff");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Freebuff"]);
    }

    #[test]
    fn a_discovered_app_is_still_not_an_arbitrary_command() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Spotify", "SpotifyAB")]);

        for bad in [
            "powershell",
            "notepad && calc",
            "spotify; shutdown /s",
            r"C:\Windows\System32\cmd.exe",
        ] {
            assert!(
                matches!(tool.launch(bad).unwrap_err(), ToolError::NotAllowed { .. }),
                "{bad:?} must be refused"
            );
        }
        assert!(recorder.installed.lock().unwrap().is_empty());
    }

    #[test]
    fn typing_into_a_discovered_app_opens_it_first() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Spotify", "SpotifyAB")]);

        let result = tool.type_into("spotify", "lofi beats").unwrap();

        assert_eq!(result.display, "Typed into Spotify: \"lofi beats\"");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Spotify"]);
        assert_eq!(*recorder.typed.lock().unwrap(), vec!["lofi beats".to_string()]);
    }

    #[test]
    fn reopening_a_discovered_app_focuses_it_instead_of_duplicating_it() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Spotify", "SpotifyAB")]);

        tool.launch("spotify").unwrap();
        let second = tool.launch("spotify").unwrap();

        assert_eq!(second.display, "Focused Spotify");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Spotify"]);
    }

    #[test]
    fn closing_a_discovered_app_forgets_it() {
        let recorder = Recorder::default();
        let tool = discovered_tool(&recorder, &[("Spotify", "SpotifyAB")]);
        tool.launch("spotify").unwrap();

        let result = tool.close("spotify").unwrap();

        assert_eq!(result.display, "Closed Spotify");
        assert_eq!(*recorder.installed_closed.lock().unwrap(), vec!["Spotify"]);
        assert_eq!(tool.recent_app(), None);
    }

    // ---- where generated code goes ------------------------------------------

    #[test]
    fn a_single_candidate_is_never_a_question() {
        let recorder = Recorder::default();
        // The only app on this PC, and the spoken name is a close typo.
        let tool = discovered_tool(&recorder, &[("Freebuff", "Freebuff.exe")]);

        let result = tool.launch("freebuf").unwrap();

        assert_eq!(result.display, "Opened Freebuff");
        assert_eq!(*recorder.installed.lock().unwrap(), vec!["Freebuff"]);
        // No "which app?" prompt for a list with one row.
        assert!(matches!(
            tool.resolve_or_disambiguate("freebuf").unwrap(),
            ResolveResult::Resolved(_)
        ));
    }

    #[test]
    fn the_last_editor_is_the_place_for_generated_code() {
        assert_eq!(
            editor_candidate(Some("antigravity ide".to_string()), &[], &[]),
            Some("antigravity ide".to_string())
        );
        // Not an editor, so an editor that is open wins instead.
        let apps = [InstalledApp::new(
            "Antigravity IDE",
            LaunchTarget::AppId("Antigravity.exe".to_string()),
            Some("antigravity.exe".to_string()),
            AppSource::StartApps,
        )];
        assert_eq!(
            editor_candidate(
                Some("spotify".to_string()),
                &[("antigravity.exe".to_string(), "main.py - Antigravity IDE".to_string())],
                &apps,
            ),
            Some("Antigravity IDE".to_string())
        );
        assert_eq!(editor_candidate(Some("spotify".to_string()), &[], &[]), None);
    }
}
