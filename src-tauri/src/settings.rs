//! User settings and secret storage.
//!
//! Non-secret configuration lives in `%LOCALAPPDATA%\Island\settings.json`.
//! API keys never touch that file. They are written to the Windows Credential
//! Manager through `keyring` and only read back into the native process.

use std::{
    env,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock, RwLock,
    },
    time::Duration,
};

use keyring::Entry;
use serde::{Deserialize, Serialize};

pub const DEFAULT_GNANI_ENDPOINT: &str = "https://api.vachana.ai/stt/v3";
pub const DEFAULT_LLM_ENDPOINT: &str = "https://api.groq.com/openai/v1/chat/completions";
pub const DEFAULT_LLM_MODEL: &str = "openai/gpt-oss-20b";

const KEYRING_SERVICE: &str = "Island";
const GNANI_CREDENTIAL: &str = "gnani-api-key";
const LLM_CREDENTIAL: &str = "llm-api-key";

/// Configuration that is safe to keep on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub gnani_endpoint: String,
    pub llm_endpoint: String,
    pub llm_model: String,
    pub cloud_enabled: bool,
    pub onboarding_complete: bool,
    pub autostart_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gnani_endpoint: DEFAULT_GNANI_ENDPOINT.to_string(),
            llm_endpoint: DEFAULT_LLM_ENDPOINT.to_string(),
            llm_model: DEFAULT_LLM_MODEL.to_string(),
            cloud_enabled: true,
            onboarding_complete: false,
            // Island is meant to run in the background all day, like Wispr
            // Flow, so starting with Windows is the default. The Settings
            // "Startup" toggle can turn it off.
            autostart_enabled: true,
        }
    }
}

/// The live settings, including secrets held in memory only.
#[derive(Debug, Clone)]
pub struct RuntimeSettings {
    pub config: Settings,
    pub gnani_key: Option<String>,
    pub llm_key: Option<String>,
}

impl RuntimeSettings {
    pub fn gnani_configured(&self) -> bool {
        self.gnani_key.as_deref().is_some_and(|key| !key.trim().is_empty())
    }

    pub fn llm_configured(&self) -> bool {
        self.llm_key.as_deref().is_some_and(|key| !key.trim().is_empty())
    }
}

/// What the webview is allowed to see. Secrets are reported as booleans only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub gnani_endpoint: String,
    pub llm_endpoint: String,
    pub llm_model: String,
    pub cloud_enabled: bool,
    pub onboarding_complete: bool,
    pub autostart_enabled: bool,
    pub gnani_key_set: bool,
    pub llm_key_set: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SaveSettingsRequest {
    pub gnani_api_key: Option<String>,
    pub llm_api_key: Option<String>,
    #[serde(default)]
    pub clear_gnani_key: bool,
    #[serde(default)]
    pub clear_llm_key: bool,
    pub gnani_endpoint: Option<String>,
    pub llm_endpoint: Option<String>,
    pub llm_model: Option<String>,
    pub cloud_enabled: Option<bool>,
    pub onboarding_complete: Option<bool>,
    pub autostart_enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestConnectionRequest {
    /// "gnani" or "llm".
    pub target: String,
    pub api_key: Option<String>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
}

impl ConnectionTestResult {
    fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
        }
    }
}

static RUNTIME: OnceLock<RwLock<RuntimeSettings>> = OnceLock::new();
static REVISION: AtomicU64 = AtomicU64::new(1);

/// Load settings once at startup. Keyring failures are non-fatal: the user can
/// still open Settings and re-enter a key.
pub fn init() -> RuntimeSettings {
    let config = load_config().unwrap_or_else(|error| {
        eprintln!("[settings] {error}");
        Settings::default()
    });
    let runtime = RuntimeSettings {
        config,
        gnani_key: read_secret(GNANI_CREDENTIAL)
            .or_else(|| developer_env("GNANI_API_KEY")),
        llm_key: read_secret(LLM_CREDENTIAL)
            .or_else(|| developer_env("OPENAI_API_KEY")),
    };

    let lock = RUNTIME.get_or_init(|| RwLock::new(runtime.clone()));
    if let Ok(mut current) = lock.write() {
        *current = runtime.clone();
    }
    runtime
}

pub fn snapshot() -> RuntimeSettings {
    RUNTIME
        .get()
        .and_then(|lock| lock.read().ok().map(|runtime| runtime.clone()))
        .unwrap_or_else(|| RuntimeSettings {
            config: Settings::default(),
            gnani_key: developer_env("GNANI_API_KEY"),
            llm_key: developer_env("OPENAI_API_KEY"),
        })
}

/// Increases whenever settings change, so long-lived worker connections can
/// notice that a key or endpoint was replaced.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

pub fn view(runtime: &RuntimeSettings) -> SettingsView {
    SettingsView {
        gnani_endpoint: runtime.config.gnani_endpoint.clone(),
        llm_endpoint: runtime.config.llm_endpoint.clone(),
        llm_model: runtime.config.llm_model.clone(),
        cloud_enabled: runtime.config.cloud_enabled,
        onboarding_complete: runtime.config.onboarding_complete,
        autostart_enabled: runtime.config.autostart_enabled,
        gnani_key_set: runtime.gnani_configured(),
        llm_key_set: runtime.llm_configured(),
    }
}

pub fn save(request: SaveSettingsRequest) -> Result<SettingsView, String> {
    let current = snapshot();

    let gnani_endpoint = match request.gnani_endpoint.as_deref() {
        Some(value) => normalize_endpoint(value, DEFAULT_GNANI_ENDPOINT)?,
        None => current.config.gnani_endpoint.clone(),
    };
    let llm_endpoint = match request.llm_endpoint.as_deref() {
        Some(value) => normalize_endpoint(value, DEFAULT_LLM_ENDPOINT)?,
        None => current.config.llm_endpoint.clone(),
    };
    let llm_model = match request.llm_model.as_deref() {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => current.config.llm_model.clone(),
    };

    let mut config = current.config.clone();
    config.gnani_endpoint = gnani_endpoint;
    config.llm_endpoint = llm_endpoint;
    config.llm_model = llm_model;
    if let Some(enabled) = request.cloud_enabled {
        config.cloud_enabled = enabled;
    }
    if let Some(complete) = request.onboarding_complete {
        config.onboarding_complete = complete;
    }
    if let Some(enabled) = request.autostart_enabled {
        config.autostart_enabled = enabled;
    }

    let gnani_key = resolve_secret(
        GNANI_CREDENTIAL,
        request.gnani_api_key.as_deref(),
        request.clear_gnani_key,
        current.gnani_key.clone(),
    )?;
    let llm_key = resolve_secret(
        LLM_CREDENTIAL,
        request.llm_api_key.as_deref(),
        request.clear_llm_key,
        current.llm_key.clone(),
    )?;

    write_config(&config)?;

    let next = RuntimeSettings {
        config,
        gnani_key,
        llm_key,
    };
    if let Some(lock) = RUNTIME.get() {
        if let Ok(mut live) = lock.write() {
            *live = next.clone();
        }
    }
    REVISION.fetch_add(1, Ordering::Relaxed);
    Ok(view(&next))
}

/// A minimal live check for each provider. It uses the values currently in the
/// form, so people can test before committing a key.
pub async fn test_connection(request: TestConnectionRequest) -> ConnectionTestResult {
    match request.target.to_ascii_lowercase().as_str() {
        "gnani" => test_gnani(request).await,
        "llm" => test_llm(request).await,
        other => ConnectionTestResult::failed(format!("Unknown connection test '{other}'.")),
    }
}

async fn test_gnani(request: TestConnectionRequest) -> ConnectionTestResult {
    let runtime = snapshot();
    let endpoint = match request.endpoint.as_deref() {
        Some(value) => match normalize_endpoint(value, DEFAULT_GNANI_ENDPOINT) {
            Ok(value) => value,
            Err(error) => return ConnectionTestResult::failed(error),
        },
        None => runtime.config.gnani_endpoint.clone(),
    };
    let key = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| runtime.gnani_key.clone());
    let Some(key) = key else {
        return ConnectionTestResult::failed("Enter your Gnani API key first.");
    };

    let client = match test_client() {
        Ok(client) => client,
        Err(error) => return ConnectionTestResult::failed(error),
    };
    let audio = reqwest::multipart::Part::bytes(silent_wav())
        .file_name("island-connection-test.wav")
        .mime_str("audio/wav");
    let audio = match audio {
        Ok(audio) => audio,
        Err(error) => {
            return ConnectionTestResult::failed(format!("Could not prepare the test clip: {error}"))
        }
    };
    let form = reqwest::multipart::Form::new()
        .part("audio_file", audio)
        .text("language_code", "en-IN")
        .text("format", "transcribe");

    let response = match client
        .post(&endpoint)
        .header("X-API-Key-ID", key)
        .multipart(form)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            return ConnectionTestResult::failed(format!(
                "Could not reach Gnani. Check your connection. ({error})"
            ))
        }
    };

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return ConnectionTestResult::failed(
            "Gnani rejected this key. Copy it again from the Gnani console.",
        );
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return ConnectionTestResult::failed(
            "Gnani is rate-limiting this key. Wait a moment and try again.",
        );
    }
    if status.is_success() {
        return ConnectionTestResult::ok("Gnani accepted the key.");
    }
    let body = preview(&body);
    if body.is_empty() {
        ConnectionTestResult::failed(format!("Gnani returned HTTP {status}."))
    } else {
        ConnectionTestResult::failed(format!("Gnani returned HTTP {status}: {body}"))
    }
}

async fn test_llm(request: TestConnectionRequest) -> ConnectionTestResult {
    let runtime = snapshot();
    let endpoint = match request.endpoint.as_deref() {
        Some(value) => match normalize_endpoint(value, DEFAULT_LLM_ENDPOINT) {
            Ok(value) => value,
            Err(error) => return ConnectionTestResult::failed(error),
        },
        None => runtime.config.llm_endpoint.clone(),
    };
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let configured = runtime.config.llm_model.clone();
            (!configured.trim().is_empty()).then_some(configured)
        })
        .unwrap_or_else(|| DEFAULT_LLM_MODEL.to_string());
    let key = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| runtime.llm_key.clone());
    let Some(key) = key else {
        return ConnectionTestResult::failed("Enter your LLM API key first.");
    };

    let client = match test_client() {
        Ok(client) => client,
        Err(error) => return ConnectionTestResult::failed(error),
    };
    let response = match client
        .post(&endpoint)
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model": model,
            "messages": [{ "role": "user", "content": "Reply with OK." }],
            "max_tokens": 8,
            "stream": false
        }))
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            return ConnectionTestResult::failed(format!(
                "Could not reach the LLM provider. Check your connection. ({error})"
            ))
        }
    };

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    match status {
        reqwest::StatusCode::OK => ConnectionTestResult::ok(format!("Connected to {model}.")),
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            ConnectionTestResult::failed(
                "The provider rejected this key. Copy it again from the provider console.",
            )
        }
        reqwest::StatusCode::NOT_FOUND => ConnectionTestResult::failed(
            "The endpoint or model was not found. Check the endpoint and model name.",
        ),
        reqwest::StatusCode::TOO_MANY_REQUESTS => {
            ConnectionTestResult::failed("The provider is rate-limiting this key. Try again shortly.")
        }
        _ => {
            let body = preview(&body);
            if body.is_empty() {
                ConnectionTestResult::failed(format!("The provider returned HTTP {status}."))
            } else {
                ConnectionTestResult::failed(format!("The provider returned HTTP {status}: {body}"))
            }
        }
    }
}

fn test_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|error| format!("Could not create the connection test client: {error}"))
}

fn preview(body: &str) -> String {
    let collapsed = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    let shortened: String = collapsed.chars().take(180).collect();
    if count > 180 {
        format!("{shortened}…")
    } else {
        shortened
    }
}

/// A short silent clip gives Gnani a valid request without shipping audio.
fn silent_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 16_000;
    const CHANNELS: u16 = 1;
    const SECONDS: u32 = 1;
    let data_len = SAMPLE_RATE * u32::from(CHANNELS) * 2 * SECONDS;
    let mut wav = Vec::with_capacity(data_len as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(data_len + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * u32::from(CHANNELS) * 2).to_le_bytes());
    wav.extend_from_slice(&(CHANNELS * 2).to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(wav.len() + data_len as usize, 0);
    wav
}

fn resolve_secret(
    credential: &str,
    incoming: Option<&str>,
    clear: bool,
    current: Option<String>,
) -> Result<Option<String>, String> {
    if clear {
        delete_secret(credential)?;
        return Ok(None);
    }
    match incoming.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            write_secret(credential, value)?;
            Ok(Some(value.to_string()))
        }
        None => Ok(current),
    }
}

fn read_secret(credential: &str) -> Option<String> {
    let entry = Entry::new(KEYRING_SERVICE, credential).ok()?;
    match entry.get_password() {
        Ok(secret) if !secret.trim().is_empty() => Some(secret),
        Ok(_) => None,
        Err(keyring::Error::NoEntry) => None,
        Err(error) => {
            eprintln!("[settings] could not read {credential} from Windows Credential Manager: {error}");
            None
        }
    }
}

fn write_secret(credential: &str, secret: &str) -> Result<(), String> {
    let entry = Entry::new(KEYRING_SERVICE, credential).map_err(|error| {
        format!("Windows Credential Manager is unavailable: {error}")
    })?;
    entry
        .set_password(secret)
        .map_err(|error| format!("Could not save the key in Windows Credential Manager: {error}"))
}

fn delete_secret(credential: &str) -> Result<(), String> {
    let entry = Entry::new(KEYRING_SERVICE, credential).map_err(|error| {
        format!("Windows Credential Manager is unavailable: {error}")
    })?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!(
            "Could not remove the key from Windows Credential Manager: {error}"
        )),
    }
}

fn developer_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn data_directory() -> Result<PathBuf, String> {
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        return Ok(PathBuf::from(local_app_data).join("Island"));
    }
    if let Some(home) = env::var_os("HOME") {
        #[cfg(target_os = "macos")]
        let path = PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Island");
        #[cfg(not(target_os = "macos"))]
        let path = PathBuf::from(home).join(".local").join("share").join("Island");
        return Ok(path);
    }
    Err("Could not resolve a local Island data directory.".into())
}

pub fn config_path() -> Result<PathBuf, String> {
    Ok(data_directory()?.join("settings.json"))
}

fn load_config() -> Result<Settings, String> {
    let path = config_path()?;
    match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content)
            .map_err(|error| format!("Could not read {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

fn write_config(config: &Settings) -> Result<(), String> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let contents = serde_json::to_string_pretty(config)
        .map_err(|error| format!("Could not serialise settings: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, contents)
        .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
    fs::rename(&temporary, &path)
        .map_err(|error| format!("Could not replace {}: {error}", path.display()))
}

pub fn normalize_endpoint(value: &str, default: &str) -> Result<String, String> {
    let candidate = value.trim();
    let candidate = if candidate.is_empty() { default } else { candidate };
    let parsed = reqwest::Url::parse(candidate)
        .map_err(|_| "Enter a valid HTTPS endpoint.".to_string())?;
    if parsed.scheme() != "https" {
        return Err("The endpoint must start with https://.".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("The endpoint needs a host name.".into());
    }
    Ok(candidate.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_point_at_gnani_and_groq() {
        let settings = Settings::default();
        assert_eq!(settings.gnani_endpoint, DEFAULT_GNANI_ENDPOINT);
        assert_eq!(settings.llm_endpoint, DEFAULT_LLM_ENDPOINT);
        assert_eq!(settings.llm_model, DEFAULT_LLM_MODEL);
        assert!(settings.cloud_enabled);
        assert!(!settings.onboarding_complete);
        assert!(
            settings.autostart_enabled,
            "Island should start with Windows by default"
        );
    }

    #[test]
    fn accepts_https_endpoints() {
        assert_eq!(
            normalize_endpoint(" https://api.groq.com/openai/v1/chat/completions ", "ignored")
                .unwrap(),
            "https://api.groq.com/openai/v1/chat/completions"
        );
        assert_eq!(
            normalize_endpoint("   ", DEFAULT_GNANI_ENDPOINT).unwrap(),
            DEFAULT_GNANI_ENDPOINT
        );
    }

    #[test]
    fn rejects_plain_http_and_malformed_endpoints() {
        assert!(normalize_endpoint("http://example.com", "ignored").is_err());
        assert!(normalize_endpoint("not a url", "ignored").is_err());
        assert!(normalize_endpoint("https://", "ignored").is_err());
    }

    #[test]
    fn connection_test_clip_is_a_valid_silent_wav() {
        let wav = silent_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert!(wav[44..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn view_reports_key_presence_without_exposing_keys() {
        let runtime = RuntimeSettings {
            config: Settings::default(),
            gnani_key: Some("secret-gnani".into()),
            llm_key: None,
        };
        let view = view(&runtime);
        assert!(view.gnani_key_set);
        assert!(!view.llm_key_set);
        let serialised = serde_json::to_string(&view).unwrap();
        assert!(!serialised.contains("secret-gnani"));
    }
}
