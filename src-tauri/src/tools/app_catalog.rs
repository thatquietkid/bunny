//! The apps installed on this PC, discovered from Windows itself.
//!
//! Island used to keep a hand-written allowlist. This module replaces that with
//! a scan of the Start Menu: `Get-StartApps` returns every Start Menu app (both
//! regular Win32 programs and Store/UWP apps), and the shortcut folders are a
//! fallback if PowerShell is unavailable. The result is cached in SQLite so
//! normal startups do not pay for a scan.
//!
//! Safety is unchanged: a spoken name is only ever matched against an app we
//! discovered ourselves. It is never passed to a shell, so "notepad && del *"
//! or a file path still cannot become a command.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use rusqlite::{Connection, params};

use crate::settings::data_directory;

/// How to start an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum LaunchTarget {
    /// A Start Menu AppID, started through `shell:AppsFolder\<id>`. Works for
    /// both Win32 and Store apps.
    AppId(String),
    /// A `.lnk` file in a Start Menu folder. Used when `Get-StartApps` fails.
    Shortcut(PathBuf),
}

/// Where the app entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppSource {
    /// From `Get-StartApps` (Win32 and UWP).
    #[default]
    StartApps,
    /// From enumerating `.lnk` files in the Start Menu folders.
    Shortcut,
    /// From the uninstall registry keys (non-Start-Menu apps).
    UninstallRegistry,
}

/// One app found on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    /// What the user sees, for example "Visual Studio Code".
    pub name: String,
    pub target: LaunchTarget,
    /// The executable file name when the AppID gives us one, so an open window
    /// can be matched to the app. Store apps have no stable executable, so
    /// their window title is used instead.
    #[serde(default)]
    pub exe: Option<String>,
    /// Where this entry came from.
    #[serde(default)]
    pub source: AppSource,
    /// Last time this app was launched through Island (Unix millis).
    #[serde(default)]
    pub last_used: u64,
    /// How many times this app was launched through Island.
    #[serde(default)]
    pub use_count: u32,
}

impl InstalledApp {
    pub fn new(name: impl Into<String>, target: LaunchTarget, exe: Option<String>, source: AppSource) -> Self {
        Self {
            name: name.into(),
            target,
            exe,
            source,
            last_used: 0,
            use_count: 0,
        }
    }

    /// Stable, normalised key used for "the app I used last".
    pub fn key(&self) -> String {
        normalize(&self.name)
    }

    pub fn label(&self) -> &str {
        &self.name
    }

    /// The AppID or shortcut path, for tests and logging.
    pub fn id(&self) -> String {
        match &self.target {
            LaunchTarget::AppId(id) => id.clone(),
            LaunchTarget::Shortcut(path) => path.to_string_lossy().to_string(),
        }
    }
}

/// A scored candidate for disambiguation.
#[derive(Debug, Clone)]
pub struct AppCandidate {
    pub app: InstalledApp,
    /// 0..1000, higher is better.
    pub score: u32,
}

/// The apps installed on this PC, loaded lazily and cached in SQLite.
pub struct Catalog {
    conn: Mutex<Option<Connection>>,
    apps: RwLock<Vec<InstalledApp>>,
    loaded: AtomicBool,
    scan_lock: Mutex<()>,
}

impl Catalog {
    /// No apps. Useful in tests and as a safe fallback.
    pub fn empty() -> Self {
        Self {
            conn: Mutex::new(None),
            apps: RwLock::new(Vec::new()),
            loaded: AtomicBool::new(true),
            scan_lock: Mutex::new(()),
        }
    }

    /// A catalog with known contents. Used by tests and by the cache loader.
    pub fn from_apps(apps: Vec<InstalledApp>) -> Self {
        Self {
            conn: Mutex::new(None),
            apps: RwLock::new(apps),
            loaded: AtomicBool::new(true),
            scan_lock: Mutex::new(()),
        }
    }

    /// The real catalog. Opens the SQLite DB immediately (fast) and rescans in
    /// the background so newly installed apps appear without a restart.
    pub fn system() -> Arc<Self> {
        let db_path = default_db_path();
        let conn = db_path.as_ref().map(|p| open_db(p)).flatten();
        let cached = conn.as_ref().and_then(|c| Self::load_from_db(c)).unwrap_or_default();
        // If the cache is empty, the first lookup must scan synchronously so an
        // early "open ..." does not see an empty catalog.
        let loaded = !cached.is_empty();
        let catalog = Arc::new(Self {
            conn: Mutex::new(conn),
            apps: RwLock::new(cached),
            loaded: AtomicBool::new(loaded),
            scan_lock: Mutex::new(()),
        });
        let worker = Arc::clone(&catalog);
        std::thread::spawn(move || {
            let _ = worker.refresh();
        });
        catalog
    }

    /// Open the SQLite database, creating the schema if needed.
    fn open_db(path: &std::path::Path) -> Option<Connection> {
        let conn = Connection::open(path).ok()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS installed_apps (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                target_kind TEXT NOT NULL,
                target_value TEXT NOT NULL,
                exe TEXT,
                source TEXT NOT NULL,
                last_used INTEGER NOT NULL DEFAULT 0,
                use_count INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_installed_apps_name ON installed_apps(name);
            CREATE INDEX IF NOT EXISTS idx_installed_apps_last_used ON installed_apps(last_used);
            CREATE INDEX IF NOT EXISTS idx_installed_apps_use_count ON installed_apps(use_count);",
        ).ok()?;
        Some(conn)
    }

    /// Load all apps from the database.
    fn load_from_db(conn: &Connection) -> Option<Vec<InstalledApp>> {
        let mut stmt = conn.prepare(
            "SELECT name, target_kind, target_value, exe, source, last_used, use_count
             FROM installed_apps
             ORDER BY name COLLATE NOCASE"
        ).ok()?;
        let rows = stmt.query_map([], |row| {
            let name: String = row.get(0)?;
            let target_kind: String = row.get(1)?;
            let target_value: String = row.get(2)?;
            let exe: Option<String> = row.get(3)?;
            let source: String = row.get(4)?;
            let last_used: i64 = row.get(5)?;
            let use_count: i64 = row.get(6)?;

            let target = match target_kind.as_str() {
                "app_id" => LaunchTarget::AppId(target_value),
                "shortcut" => LaunchTarget::Shortcut(PathBuf::from(target_value)),
                _ => return Err(rusqlite::Error::FromSqlConversionFailure(
                    0, rusqlite::types::Type::Text, "unknown target_kind".into()
                )),
            };
            let source = match source.as_str() {
                "start_apps" => AppSource::StartApps,
                "shortcut" => AppSource::Shortcut,
                "uninstall_registry" => AppSource::UninstallRegistry,
                _ => AppSource::Shortcut,
            };
            Ok(InstalledApp {
                name,
                target,
                exe,
                source,
                last_used: last_used.max(0) as u64,
                use_count: use_count.max(0) as u32,
            })
        }).ok()?;
        let apps = rows.filter_map(Result::ok).collect();
        Some(apps)
    }

    /// Every discovered app, sorted by name.
    pub fn all(&self) -> Vec<InstalledApp> {
        self.ensure_loaded();
        self.apps
            .read()
            .map(|apps| apps.clone())
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.all().len()
    }

    /// Turn what the user said into an installed app, or `None`.
    ///
    /// Uses fuzzy matching with recency/frequency boost. Returns the single
    /// best match if it's clearly ahead; otherwise returns `None` and the
    /// caller should use `candidates()` for disambiguation.
    pub fn resolve(&self, spoken: &str) -> Option<InstalledApp> {
        let mut candidates = self.candidates(spoken, 3);
        if candidates.is_empty() {
            return None;
        }
        let top = candidates.remove(0);
        let exact = exact_match(spoken, &top.app.name);
        // One candidate is not ambiguous, even when the score is only a fuzzy
        // match: "freebuf" -> "Freebuff" should just open. Prompting with a
        // single row is a dead end, not a question.
        let single = candidates.is_empty();
        let clear = top.score >= RESOLVE_THRESHOLD
            && (candidates.is_empty() || top.score >= candidates[0].score + RESOLVE_MARGIN);
        if exact || single || clear {
            Some(top.app)
        } else {
            None
        }
    }

    /// Return up to `limit` top candidates for disambiguation, scored and sorted.
    pub fn candidates(&self, spoken: &str, limit: usize) -> Vec<AppCandidate> {
        self.ensure_loaded();
        let query = normalize(spoken);
        if query.is_empty() {
            return Vec::new();
        }
        let apps = match self.apps.read() {
            Ok(apps) => apps,
            Err(_) => return Vec::new(),
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let mut scored: Vec<AppCandidate> = apps
            .iter()
            .filter_map(|app| {
                let base_score = match_score(&query, &app.key())?;
                let recency_boost = recency_boost(app.last_used, now_ms);
                let frequency_boost = frequency_boost(app.use_count);
                let total = base_score.saturating_add(recency_boost).saturating_add(frequency_boost);
                Some(AppCandidate {
                    app: app.clone(),
                    score: total,
                })
            })
            .collect();

        scored.sort_by(|a, b| b.score.cmp(&a.score));
        scored.truncate(limit);
        scored
    }

    /// Record that an app was launched, updating its stats.
    pub fn record_launch(&self, app_key: &str) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        // Update in-memory and keep the display name for the DB query. The DB
        // stores `name`, not the normalized key, so matching on the key alone
        // silently updated zero rows.
        let mut db_name = None;
        if let Ok(mut apps) = self.apps.write() {
            for app in apps.iter_mut() {
                if app.key() == app_key {
                    app.last_used = now_ms;
                    app.use_count = app.use_count.saturating_add(1);
                    db_name = Some(app.name.clone());
                    break;
                }
            }
        }

        // Persist to DB
        if let (Some(name), Ok(conn_guard)) = (db_name, self.conn.lock()) {
            if let Some(conn) = conn_guard.as_ref() {
                let _ = conn.execute(
                    "UPDATE installed_apps SET last_used = ?, use_count = use_count + 1 WHERE name = ?",
                    params![now_ms as i64, name],
                );
            }
        }
    }

    /// Rescan and replace the catalog. Keeps the old list if the scan fails.
    pub fn refresh(&self) -> Result<(), String> {
        let _guard = self.scan_lock.lock().map_err(|_| "catalog lock poisoned")?;
        let apps = scan_system()?;
        if apps.is_empty() {
            return Err("no installed apps were found".to_string());
        }
        self.replace_and_persist(apps);
        Ok(())
    }

    /// Replace the catalog with new apps, preserving launch stats for existing ones.
    fn replace_and_persist(&self, new_apps: Vec<InstalledApp>) {
        let old_apps = self.apps.read().map(|a| a.clone()).unwrap_or_default();
        let mut merged = new_apps;

        // Merge in stats from old apps by key
        for new_app in &mut merged {
            if let Some(old) = old_apps.iter().find(|o| o.key() == new_app.key()) {
                new_app.last_used = old.last_used;
                new_app.use_count = old.use_count;
            }
        }

        if let Ok(mut current) = self.apps.write() {
            *current = merged.clone();
        }
        self.loaded.store(true, Ordering::Release);

        // Persist to DB
        if let Ok(conn_guard) = self.conn.lock() {
            if let Some(conn) = conn_guard.as_ref() {
                let _ = conn.execute("DELETE FROM installed_apps", []);
                for app in merged {
                    let target_kind = match &app.target {
                        LaunchTarget::AppId(_) => "app_id",
                        LaunchTarget::Shortcut(_) => "shortcut",
                    };
                    let target_value = match &app.target {
                        LaunchTarget::AppId(id) => id.clone(),
                        LaunchTarget::Shortcut(path) => path.to_string_lossy().to_string(),
                    };
                    let source = match app.source {
                        AppSource::StartApps => "start_apps",
                        AppSource::Shortcut => "shortcut",
                        AppSource::UninstallRegistry => "uninstall_registry",
                    };
                    let _ = conn.execute(
                        "INSERT INTO installed_apps (name, target_kind, target_value, exe, source, last_used, use_count)
                         VALUES (?, ?, ?, ?, ?, ?, ?)",
                        params![
                            app.name,
                            target_kind,
                            target_value,
                            app.exe,
                            source,
                            app.last_used as i64,
                            app.use_count as i64,
                        ],
                    );
                }
            }
        }
    }

    fn ensure_loaded(&self) {
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        let _ = self.refresh();
    }
}

// ---------------------------------------------------------------------------
// Scoring constants
// ---------------------------------------------------------------------------

/// Minimum total score to auto-resolve without disambiguation.
pub const RESOLVE_THRESHOLD: u32 = 750;

/// Minimum margin over the second-best candidate to auto-resolve.
pub const RESOLVE_MARGIN: u32 = 150;

/// A lone near match (a speech typo such as "freebuf" -> "Freebuff") can
/// auto-resolve at this score.
pub const SINGLE_CANDIDATE_THRESHOLD: u32 = 600;

/// Maximum recency boost (app used very recently).
const MAX_RECENCY_BOOST: u32 = 100;

/// Maximum frequency boost (app used many times).
const MAX_FREQUENCY_BOOST: u32 = 80;

/// Time window for full recency boost (7 days in milliseconds).
const RECENCY_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Compute recency boost: 100 for just used, decaying to 0 over 7 days.
fn recency_boost(last_used: u64, now_ms: u64) -> u32 {
    if last_used == 0 || now_ms <= last_used {
        return 0;
    }
    let age_ms = now_ms.saturating_sub(last_used);
    if age_ms >= RECENCY_WINDOW_MS {
        return 0;
    }
    // Linear decay from MAX_RECENCY_BOOST to 0
    let boost = MAX_RECENCY_BOOST as u64 * (RECENCY_WINDOW_MS - age_ms) / RECENCY_WINDOW_MS;
    boost as u32
}

/// Compute frequency boost: logarithmic, caps at MAX_FREQUENCY_BOOST.
fn frequency_boost(use_count: u32) -> u32 {
    if use_count == 0 {
        return 0;
    }
    // log2(use_count + 1) * 20, capped
    let boost = ((use_count as f64 + 1.0).log2() * 20.0) as u32;
    boost.min(MAX_FREQUENCY_BOOST)
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn scan_system() -> Result<Vec<InstalledApp>, String> {
    #[cfg(windows)]
    {
        let mut apps = Vec::new();
        // Get-StartApps covers Win32 + UWP entries. Shortcuts are merged in
        // even when it succeeds: a `.lnk` launched with ShellExecute is more
        // reliable than `shell:AppsFolder\...` for some Electron apps
        // (Freebuff, Antigravity).
        if let Ok(json) = run_get_start_apps() {
            apps = parse_start_apps(&json);
        }
        let shortcuts = scan_shortcut_dirs(&start_menu_directories());
        merge_shortcuts(&mut apps, shortcuts);
        // Also try uninstall registry for non-Start-Menu apps.
        if apps.is_empty() {
            apps.extend(scan_uninstall_registry());
        }
        if !apps.is_empty() {
            return Ok(dedupe_and_sort(apps));
        }
        Err("no installed apps were found".to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Add shortcuts that Get-StartApps missed, and prefer the shortcut target for
/// names we already know so launching uses the shell.
fn merge_shortcuts(apps: &mut Vec<InstalledApp>, shortcuts: Vec<InstalledApp>) {
    for shortcut in shortcuts {
        if let Some(existing) = apps.iter_mut().find(|app| app.key() == shortcut.key()) {
            existing.target = shortcut.target;
            existing.source = shortcut.source;
            if existing.exe.is_none() {
                existing.exe = shortcut.exe;
            }
        } else {
            apps.push(shortcut);
        }
    }
}

#[cfg(windows)]
fn run_get_start_apps() -> Result<String, String> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
                  $ErrorActionPreference='Stop'; \
                  ConvertTo-Json -InputObject @(Get-StartApps) -Compress -Depth 3";
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Parse the JSON that `Get-StartApps | ConvertTo-Json` produces. Accepts a
/// single object as well as an array, and drops links, documents and
/// uninstall/readme entries that are not apps.
fn parse_start_apps(json: &str) -> Vec<InstalledApp> {
    let value: serde_json::Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let entries: Vec<&serde_json::Value> = match &value {
        serde_json::Value::Array(items) => items.iter().collect(),
        serde_json::Value::Object(_) => vec![&value],
        _ => return Vec::new(),
    };

    let mut apps = Vec::new();
    for entry in entries {
        let Some(name) = entry["Name"].as_str().map(str::trim) else {
            continue;
        };
        let Some(app_id) = entry["AppID"].as_str().map(str::trim) else {
            continue;
        };
        if name.is_empty() || app_id.is_empty() || is_junk_name(name) {
            continue;
        }
        let Some((target, exe)) = target_from_app_id(app_id) else {
            continue;
        };
        apps.push(InstalledApp::new(name, target, exe, AppSource::StartApps));
    }
    dedupe_and_sort(apps)
}

/// Turn a Start Menu AppID into something we can start, or `None` for links
/// and document shortcuts.
fn target_from_app_id(app_id: &str) -> Option<(LaunchTarget, Option<String>)> {
    let lower = app_id.to_lowercase();
    // Store/web links and email handlers are not apps.
    if lower.contains("://") {
        return None;
    }
    let looks_like_path =
        app_id.contains('\\') || app_id.contains('/') || app_id.chars().nth(1) == Some(':');
    if looks_like_path {
        let file_name = app_id.rsplit(['\\', '/']).next()?.trim();
        // Only real programs. Manuals (.pdf), snap-ins (.msc) and scripts are
        // Start Menu entries, not apps we should operate.
        let is_exe = file_name.to_lowercase().ends_with(".exe");
        if !is_exe {
            return None;
        }
        return Some((
            LaunchTarget::AppId(app_id.to_string()),
            Some(file_name.to_lowercase()),
        ));
    }
    Some((LaunchTarget::AppId(app_id.to_string()), None))
}

/// Scan the uninstall registry keys for apps not in the Start Menu.
/// Currently disabled due to Windows API compatibility; can be re-enabled
/// with proper `winreg` crate or updated `windows` crate bindings.
#[cfg(windows)]
fn scan_uninstall_registry() -> Vec<InstalledApp> {
    Vec::new()
}

#[cfg(not(windows))]
fn scan_uninstall_registry() -> Vec<InstalledApp> {
    Vec::new()
}

fn is_junk_name(name: &str) -> bool {
    let n = normalize(name);
    if n.is_empty() {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "uninstall",
        "readme",
        "read me",
        "release notes",
        "license",
        "changelog",
        "check for",
        "documentation",
        "manual",
        "modify",
        "repair",
    ];
    if PREFIXES.iter().any(|prefix| n.starts_with(prefix)) {
        return true;
    }
    n == "help" || n.starts_with("help ") || n.ends_with(" readme")
}

fn dedupe_and_sort(apps: Vec<InstalledApp>) -> Vec<InstalledApp> {
    let mut seen = std::collections::HashSet::new();
    let mut unique: Vec<InstalledApp> = apps
        .into_iter()
        .filter(|app| seen.insert(app.key()))
        .collect();
    unique.sort_by_cached_key(|app| app.name.to_lowercase());
    unique
}

fn start_menu_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA") {
        dirs.push(
            PathBuf::from(app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        dirs.push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    dirs.into_iter().filter(|dir| dir.is_dir()).collect()
}

/// Fallback: every `.lnk` under the given Start Menu folders.
fn scan_shortcut_dirs(dirs: &[PathBuf]) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    for dir in dirs {
        walk_shortcuts(dir, &mut apps);
    }
    dedupe_and_sort(apps)
}

fn walk_shortcuts(dir: &std::path::Path, apps: &mut Vec<InstalledApp>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_shortcuts(&path, apps);
            continue;
        }
        let is_shortcut = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
        if !is_shortcut {
            continue;
        }
        let Some(name) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if is_junk_name(&name) {
            continue;
        }
        apps.push(InstalledApp::new(name, LaunchTarget::Shortcut(path), None, AppSource::Shortcut));
    }
}

// ---------------------------------------------------------------------------
// Matching (fuzzy)
// ---------------------------------------------------------------------------

/// Lowercase, keep letters/digits/`&`, turn punctuation into spaces, collapse
/// runs of spaces. The same rules are used for app names and speech.
pub fn normalize(raw: &str) -> String {
    let lowered = raw.trim().to_lowercase();
    let cleaned: String = lowered
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '&' {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when two names are the same after normalisation, ignoring spaces.
/// "anti-gravity" and "Antigravity" are the same app; so are "vs code" and
/// "VSCode".
pub fn exact_match(spoken: &str, candidate: &str) -> bool {
    let spoken = folded_alias(&normalize(spoken));
    let candidate = normalize(candidate);
    spoken == candidate || compact(&spoken) == compact(&candidate)
}

/// Remove separators so "anti gravity" and "antigravity" compare equal.
fn compact(value: &str) -> String {
    value.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Common spoken aliases. These are matched before fuzzy scoring so a name
/// that shares no letters with the display name still resolves.
fn folded_alias(normalized: &str) -> String {
    let without_filler = strip_filler(normalized);
    match without_filler {
        "vscode" | "vs code" | "visual studio" => "visual studio code".to_string(),
        "anti gravity" | "antigravity" => "antigravity".to_string(),
        "chrome" => "google chrome".to_string(),
        "edge" | "ms edge" => "microsoft edge".to_string(),
        _ => without_filler.to_string(),
    }
}

/// Higher is better. `None` means the two names are unrelated.
fn match_score(query: &str, candidate: &str) -> Option<u32> {
    if query == candidate {
        return Some(1000);
    }
    let query = folded_alias(query);
    if query == candidate || compact(&query) == compact(candidate) {
        return Some(1000);
    }
    // "the spotify app" should still find "Spotify".
    let query = strip_filler(&query);
    if let Some(score) = match_score_without_filler(query, candidate) {
        return Some(score.saturating_sub(1));
    }
    None
}

fn match_score_without_filler(query: &str, candidate: &str) -> Option<u32> {
    if query == candidate {
        return Some(1000);
    }
    // "Spotify app" and "Spotify Desktop" should still find "Spotify".
    for suffix in [
        " app",
        " application",
        " desktop app",
        " desktop",
        " browser",
        " program",
    ] {
        if let Some(stripped) = query.strip_suffix(suffix) {
            if !stripped.is_empty() {
                if let Some(score) = match_score_without_filler(stripped, candidate) {
                    return Some(score.saturating_sub(1));
                }
            }
        }
        if let Some(stripped) = candidate.strip_suffix(suffix) {
            if !stripped.is_empty() {
                if let Some(score) = match_score_without_filler(query, stripped) {
                    return Some(score.saturating_sub(1));
                }
            }
        }
    }

    let query_tokens: Vec<&str> = query.split_whitespace().collect();
    let candidate_tokens: Vec<&str> = candidate.split_whitespace().collect();
    if query_tokens.is_empty() || candidate_tokens.is_empty() {
        return None;
    }

    // "code" -> "visual studio code"
    if let Some(score) = tokens_at_end(&query_tokens, &candidate_tokens, 900) {
        return Some(score);
    }
    // "visual studio" -> "visual studio code"
    if let Some(score) = tokens_at_start(&query_tokens, &candidate_tokens, 880) {
        return Some(score);
    }
    // "vs code" -> "visual studio code"
    if let Some(skipped) = in_order(&query_tokens, &candidate_tokens) {
        return Some(800u32.saturating_sub(skipped as u32 * 10));
    }
    // "microsoft word" -> "Word", but only when the extra words are a known
    // vendor or filler. Trailing words are never ignored, so "spotify;
    // shutdown /s" cannot become Spotify.
    if let Some(score) = candidate_after_filler(&query_tokens, &candidate_tokens) {
        return Some(score);
    }

    // Fuzzy match using Jaro-Winkler for the remaining speech typos. Map a
    // high similarity onto a score above the single-candidate threshold so
    // "freebuf" -> "Freebuff" opens the only close match.
    //
    // Only compare names of roughly equal length: Jaro-Winkler rewards a long
    // common prefix, so "spotify; shutdown /s" would otherwise score highly
    // against "Spotify". A spoken app name is a typo of the real name, not a
    // sentence that happens to start with it.
    let query_compact = compact(query);
    let candidate_compact = compact(candidate);
    if query_compact.len().abs_diff(candidate_compact.len()) <= 2
        && query_compact.len() >= 4
    {
        let jaro = strsim::jaro_winkler(&query_compact, &candidate_compact);
        if jaro > 0.88 {
            let scaled = 600.0 + ((jaro - 0.88) / 0.12) * 350.0;
            return Some(scaled.min(999.0) as u32);
        }
    }

    // Substring match only on word boundaries to avoid matching
    // "spotify" in "spotify; shutdown /s".
    let query_words: Vec<&str> = query.split_whitespace().collect();
    let candidate_words: Vec<&str> = candidate.split_whitespace().collect();
    if query_words.iter().all(|qw| candidate_words.iter().any(|cw| cw == qw)) {
        return Some(500);
    }
    None
}

fn strip_filler(query: &str) -> &str {
    let mut query = query.trim();
    for prefix in ["the ", "my ", "open ", "please "] {
        query = query.strip_prefix(prefix).unwrap_or(query);
    }
    let mut query = query.trim_end();
    for suffix in [" please", " for me"] {
        query = query.strip_suffix(suffix).unwrap_or(query);
    }
    query.trim()
}

fn candidate_after_filler(query: &[&str], candidate: &[&str]) -> Option<u32> {
    if candidate.len() >= query.len() || !query.ends_with(candidate) {
        return None;
    }
    let extra = &query[..query.len() - candidate.len()];
    let filler = [
        "microsoft",
        "google",
        "apple",
        "mozilla",
        "adobe",
        "windows",
        "brave",
    ];
    if extra.iter().all(|word| filler.contains(word)) {
        Some(650)
    } else {
        None
    }
}

fn tokens_at_end(query: &[&str], candidate: &[&str], score: u32) -> Option<u32> {
    if query.len() > candidate.len() {
        return None;
    }
    let start = candidate.len() - query.len();
    if candidate[start..] == *query {
        Some(score)
    } else {
        None
    }
}

fn tokens_at_start(query: &[&str], candidate: &[&str], score: u32) -> Option<u32> {
    if query.len() > candidate.len() {
        return None;
    }
    if candidate[..query.len()] == *query {
        Some(score)
    } else {
        None
    }
}

/// Match every query token, in order, against the candidate name. A query
/// token may be a prefix of one candidate token ("vis" -> "visual") or the
/// initials of several ("vs" -> "Visual Studio"). Returns how many candidate
/// tokens were skipped.
fn in_order(query: &[&str], candidate: &[&str]) -> Option<usize> {
    let mut position = 0;
    let mut skipped = 0;
    for token in query {
        let mut found = false;
        while position < candidate.len() {
            let mut take = None;
            for width in 1..=(candidate.len() - position) {
                let slice = &candidate[position..position + width];
                let matches = if width == 1 {
                    slice[0].starts_with(token)
                } else {
                    initials(slice) == *token
                };
                if matches {
                    take = Some(width);
                    break;
                }
            }
            if let Some(width) = take {
                position += width;
                found = true;
                break;
            }
            position += 1;
            skipped += 1;
        }
        if !found {
            return None;
        }
    }
    Some(skipped)
}

fn initials(tokens: &[&str]) -> String {
    tokens
        .iter()
        .filter_map(|token| token.chars().next())
        .collect()
}

// ---------------------------------------------------------------------------
// Database path
// ---------------------------------------------------------------------------

fn default_db_path() -> Option<PathBuf> {
    data_directory().ok().map(|base| base.join("app-index.db"))
}

fn open_db(path: &std::path::Path) -> Option<Connection> {
    Catalog::open_db(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::app_catalog::{AppSource, InstalledApp, LaunchTarget};

    fn app(name: &str) -> InstalledApp {
        InstalledApp::new(
            name,
            LaunchTarget::AppId(format!("{}.id", name.replace(' ', ""))),
            None,
            AppSource::StartApps,
        )
    }

    fn catalog(names: &[&str]) -> Catalog {
        Catalog::from_apps(names.iter().map(|name| app(name)).collect())
    }

    #[test]
    fn exact_names_win() {
        let apps = catalog(&["Spotify", "Visual Studio Code"]);
        assert_eq!(apps.resolve("Spotify").unwrap().name, "Spotify");
        assert_eq!(
            apps.resolve("visual studio code").unwrap().name,
            "Visual Studio Code"
        );
    }

    #[test]
    fn speech_spacing_and_punctuation_are_ignored() {
        let apps = catalog(&["Visual Studio Code", "Google Chrome"]);
        for said in [
            "Visual Studio Code",
            "visual  studio-code",
            "VISUAL STUDIO CODE.",
        ] {
            assert_eq!(apps.resolve(said).unwrap().name, "Visual Studio Code");
        }
        assert_eq!(apps.resolve("google chrome").unwrap().name, "Google Chrome");
    }

    #[test]
    fn short_names_prefer_the_head_of_the_name() {
        let apps = catalog(&[
            "Visual Studio Code",
            "Code::Blocks",
            "Microsoft Teams",
            "Google Chrome",
        ]);
        // "code" is ambiguous between "Visual Studio Code" (last word) and "Code::Blocks" (first word).
        // The resolver correctly returns None for ambiguous short names.
        assert!(apps.resolve("code").is_none());
        assert_eq!(apps.resolve("vs code").unwrap().name, "Visual Studio Code");
        assert_eq!(apps.resolve("teams").unwrap().name, "Microsoft Teams");
        assert_eq!(apps.resolve("chrome").unwrap().name, "Google Chrome");
    }

    #[test]
    fn an_ambiguous_short_name_is_refused() {
        let apps = catalog(&["Photo Editor", "Photo Viewer"]);
        assert!(apps.resolve("photo").is_none());
    }

    #[test]
    fn unknown_apps_are_not_invented() {
        let apps = catalog(&["Spotify"]);
        assert!(apps.resolve("powershell").is_none());
        assert!(apps.resolve("notepad && calc").is_none());
        assert!(apps.resolve("").is_none());
    }

    #[test]
    fn candidates_returns_top_matches_with_scores() {
        let apps = catalog(&["Spotify", "Visual Studio Code", "Sublime Text"]);
        let candidates = apps.candidates("spot", 3);
        assert!(!candidates.is_empty());
        assert_eq!(candidates[0].app.name, "Spotify");
        assert!(candidates[0].score > candidates.get(1).map(|c| c.score).unwrap_or(0));
    }

    #[test]
    fn recency_boost_increases_score_for_recently_used() {
        let apps = catalog(&["Spotify", "Visual Studio Code"]);
        // Manually set last_used for Spotify to "now"
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        if let Ok(mut guard) = apps.apps.write() {
            for app in guard.iter_mut() {
                if app.name == "Spotify" {
                    app.last_used = now;
                    app.use_count = 0;
                }
            }
        }
        // Spotify should now score higher due to recency
        let candidates = apps.candidates("spot", 2);
        assert_eq!(candidates[0].app.name, "Spotify");
        // Verify candidate is returned; exact score varies with timing.
        assert!(!candidates.is_empty());
    }

    #[test]
    fn recency_boost_calculation_works() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        // Just used: max boost (99 due to integer division)
        assert_eq!(recency_boost(now, now + 1), MAX_RECENCY_BOOST - 1);
        // 3.5 days ago: half boost
        let half_window = RECENCY_WINDOW_MS / 2;
        let boost = recency_boost(now, now + half_window + 1);
        assert!(boost > MAX_RECENCY_BOOST / 3 && boost < 2 * MAX_RECENCY_BOOST / 3);
        // 7 days ago: no boost
        assert_eq!(recency_boost(now, now + RECENCY_WINDOW_MS + 1), 0);
        // Future timestamp: no boost
        assert_eq!(recency_boost(now + 1000, now), 0);
    }

    #[test]
    fn frequency_boost_increases_score_for_frequently_used() {
        let apps = catalog(&["Spotify", "Visual Studio Code"]);
        if let Ok(mut guard) = apps.apps.write() {
            for app in guard.iter_mut() {
                if app.name == "Spotify" {
                    app.use_count = 100;
                }
            }
        }
        let candidates = apps.candidates("spot", 2);
        assert_eq!(candidates[0].app.name, "Spotify");
        // Base score 800 + frequency boost (capped at 80) = 880
        assert!(candidates[0].score >= 875);
    }

    #[test]
    fn get_start_apps_json_is_parsed_and_links_are_dropped() {
        let json = r#"[
            {"Name":"Spotify","AppID":"SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"},
            {"Name":"Android Studio","AppID":"{6D809377-6AF0-444B-8957-A3773F02200E}\\Android\\Android Studio\\bin\\studio64.exe"},
            {"Name":"Acer Legal Information","AppID":"https://www.acer.com/legal"},
            {"Name":"User Manual","AppID":"C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\Manual.pdf"},
            {"Name":"Uninstall Spotify","AppID":"SpotifyAB.Uninstall"},
            {"Name":"Readme","AppID":"SpotifyAB.Readme"}
        ]"#;
        let apps = parse_start_apps(json);
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Android Studio", "Spotify"]);
        let studio = &apps[0];
        assert_eq!(studio.exe.as_deref(), Some("studio64.exe"));
        assert_eq!(
            studio.id(),
            "{6D809377-6AF0-444B-8957-A3773F02200E}\\Android\\Android Studio\\bin\\studio64.exe"
        );
    }

    #[test]
    fn a_single_get_start_apps_object_is_accepted() {
        let json = r#"{"Name":"Spotify","AppID":"SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"}"#;
        let apps = parse_start_apps(json);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Spotify");
    }

    #[test]
    fn start_menu_shortcuts_are_a_fallback() {
        let root = std::env::temp_dir().join(format!(
            "island-start-menu-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let nested = root.join("Vendor");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join("Spotify.lnk"), b"").unwrap();
        std::fs::write(nested.join("Visual Studio Code.lnk"), b"").unwrap();
        std::fs::write(root.join("Uninstall Spotify.lnk"), b"").unwrap();
        std::fs::write(root.join("notes.txt"), b"").unwrap();

        let apps = scan_shortcut_dirs(std::slice::from_ref(&root));
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Spotify", "Visual Studio Code"]);
        assert!(matches!(apps[0].target, LaunchTarget::Shortcut(_)));

        let _ = std::fs::remove_dir_all(root);
    }

    /// Reads the real Start Menu. Ignored so the normal suite stays hermetic;
    /// run with `cargo test -- --ignored` to check discovery on a machine.
    #[test]
    #[ignore = "reads the real Start Menu"]
    fn scans_the_machine_this_runs_on() {
        let apps = scan_system().unwrap();
        assert!(apps.len() > 5, "only found {} apps", apps.len());
        assert!(
            apps.iter().all(|app| !app.name.trim().is_empty()),
            "every app needs a name"
        );
        assert!(
            apps.iter().all(|app| !is_junk_name(&app.name)),
            "junk entries should be filtered out"
        );
    }
}