pub mod capture_contract;
pub mod cancellation;
pub mod hotkeys;
pub mod session;
pub mod session_controller;

mod audio_capture_adapter;
mod laya_bridge;
mod dispatch_contract;
mod rules;
mod tools;
mod undo;
mod approval;
mod executor;
mod tool_schemas;
mod plan;
mod orchestrator;
mod privacy;
mod screen;
mod settings;
mod stt_bridge;
mod telemetry;
mod transcript_contract;
mod tray;

use std::sync::{Arc, RwLock};

use hotkeys::{install_hotkeys, LateBoundEscapeRegistration};
use session::{SessionPhase, SessionSeverity, SessionStatusSnapshot};
use session_controller::{SessionController, SessionStatusPublisher};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

const SESSION_STATUS_EVENT: &str = "island://session-status";

struct TauriSessionStatusPublisher {
    app: tauri::AppHandle,
    status: RwLock<SessionStatusSnapshot>,
}

impl TauriSessionStatusPublisher {
    fn new(app: tauri::AppHandle) -> Self {
        Self {
            app,
            status: RwLock::new(SessionStatusSnapshot {
                phase: SessionPhase::Idle,
                severity: SessionSeverity::None,
                message: None,
            }),
        }
    }

    fn status(&self) -> SessionStatusSnapshot {
        self.status.read().unwrap().clone()
    }
}

impl SessionStatusPublisher for TauriSessionStatusPublisher {
    fn publish(&self, status: SessionStatusSnapshot) {
        *self.status.write().unwrap() = status.clone();
        let _ = self.app.emit(SESSION_STATUS_EVENT, status);
    }
}

#[tauri::command]
fn session_status(
    status_publisher: State<'_, Arc<TauriSessionStatusPublisher>>,
) -> SessionStatusSnapshot {
    status_publisher.status()
}

/// Demo-mode entry point: injects a transcript directly into the Laya pipeline,
/// bypassing STT. Used for demo reliability when voice input isn't available.
#[tauri::command]
fn demo_transcript(app: AppHandle, session_id: u64, transcript: String) {
    laya_bridge::classify_final(&app, session_id, &transcript);
}

/// The pill's orb acts as the press edge of Ctrl+Space.
#[tauri::command]
fn start_voice_input(controller: State<'_, SessionController>) {
    controller.ctrl_space_pressed();
}

/// The pill's orb acts as the release edge of Ctrl+Space.
#[tauri::command]
fn stop_voice_input(controller: State<'_, SessionController>) {
    controller.ctrl_space_released();
}

/// The user clicked "Do it" on a held action (timer delete, note delete, or a
/// clipboard overwrite). Only now does the tool actually run.
#[tauri::command]
async fn approve_action(app: AppHandle, session_id: u64, approval_id: u64) {
    let Some(orchestrator) = app
        .try_state::<Arc<orchestrator::Orchestrator>>()
        .map(|state| Arc::clone(state.inner()))
    else {
        return;
    };
    // Timer deletion drives UI Automation, so keep it off the UI thread.
    let _ = tauri::async_runtime::spawn_blocking(move || orchestrator.approve(session_id, approval_id))
        .await;
}

/// The user dismissed a held action.
#[tauri::command]
async fn reject_action(app: AppHandle, session_id: u64, approval_id: u64) {
    let Some(orchestrator) = app
        .try_state::<Arc<orchestrator::Orchestrator>>()
        .map(|state| Arc::clone(state.inner()))
    else {
        return;
    };
    let _ = tauri::async_runtime::spawn_blocking(move || orchestrator.reject(session_id, approval_id))
        .await;
}

/// The user selected an app from the disambiguation list.
#[tauri::command]
async fn select_app(app: AppHandle, session_id: u64, disambiguation_id: u64, index: usize) {
    let Some(orchestrator) = app
        .try_state::<Arc<orchestrator::Orchestrator>>()
        .map(|state| Arc::clone(state.inner()))
    else {
        return;
    };
    orchestrator.select_app(session_id, disambiguation_id, index);
}

/// The user cancelled the disambiguation prompt.
#[tauri::command]
async fn cancel_disambiguation(app: AppHandle, session_id: u64, disambiguation_id: u64) {
    let Some(orchestrator) = app
        .try_state::<Arc<orchestrator::Orchestrator>>()
        .map(|state| Arc::clone(state.inner()))
    else {
        return;
    };
    orchestrator.cancel_disambiguation(session_id, disambiguation_id);
}

#[tauri::command]
fn get_diagnostics() -> Value {
    let runtime = settings::snapshot();
    let tool_names: Vec<String> = tool_schemas::tools()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    json!({
        "tier0_rules": {
            "available": true,
            "name": "Rules engine",
            "latency_ms": "< 20",
            "patterns": 14,
            "details": "14 regex patterns: app.launch, app.close, browser.close_tab, browser.read_page, browser.scroll, browser.click, search.web, keyboard.type, notes.create, clipboard.set, timer.set, timer.cancel, screen.read_text, excel.open"
        },
        "tier1_classifier": {
            "available": true,
            "name": "Classifier (Laya or stub)",
            "latency_ms": "2-50",
            "threshold": 0.37,
            "backend": if laya_bridge::real_backend_active() { "laya" } else { "stub" },
            "details": "Intent + confidence + slot extraction; low confidence falls back to Tier 2"
        },
        "tier2_planner": {
            "available": true,
            "name": "Bounded planner + DAG executor",
            "max_steps": 4,
            "max_depth": 2,
            "parallel_execution": true,
            "details": "Micro-planner emits ≤4 steps at depth ≤2; independent steps run in parallel; dependent steps wait on their inputs; approval interrupts are explicit state with per-approval oneshot channels; every step logged with start/end timestamps to plan-steps.jsonl"
        },
        "tools": {
            "available": true,
            "count": tool_names.len(),
            "names": tool_names,
            "details": "Safe tools run immediately; risky tools (delete, clipboard overwrite, timer cancel) require user approval. Apps are discovered from this PC's Start Menu (Win32 and Store apps), so no hand-written allowlist is needed; an already-open app is focused instead of duplicated, searches open in the default browser, keyboard.type types into the app that is open, app.close closes a running app, browser.close_tab closes the current tab, timers are created in the Windows Clock app, screen.read_text reads the focused window with on-device OCR, and excel.open/excel.write create or fill a real workbook through COM and read every written cell back before reporting success."
        },
        "privacy": {
            "available": true,
            "name": "PII masking before the LLM",
            "placeholders": ["[email]", "[phone]", "[number]"],
            "details": "Emails, phone numbers and long card-like numbers are replaced in every transcript and tool result before text is sent to the LLM. The pill reports how many details were masked."
        },
        "timer_backend": {
            "available": cfg!(windows),
            "name": "Windows Clock automation",
            "details": "timer.set creates and starts a timer in the Clock app; timer.cancel deletes the newest Clock timer through UI Automation, and falls back to an in-process timer if automation fails"
        },
        "excel_backend": {
            "available": cfg!(windows),
            "name": "Microsoft Excel COM automation",
            "details": "excel.open creates or focuses a workbook; excel.write writes plain text and numbers on a dedicated COM thread, rejects formulas, and reads every cell back before it reports success"
        },
        "undo": {
            "available": true,
            "window_seconds": 5,
            "capacity": 10,
            "details": "Undo pill + Ctrl+Z; clipboard restore invalidated if clipboard changed"
        },
        "approval": {
            "available": true,
            "window_seconds": 30,
            "max_pending": 8,
            "details": "Confirm/cancel gate before any risky tool executes"
        },
        "stt": {
            "available": runtime.gnani_configured(),
            "provider": "gnani",
            "endpoint": runtime.config.gnani_endpoint,
            "details": "Gnani STT via sidecar worker; the key is read from Windows Credential Manager"
        },
        "llm": {
            "available": runtime.llm_configured() && runtime.config.cloud_enabled,
            "cloud_enabled": runtime.config.cloud_enabled,
            "model": runtime.config.llm_model,
            "endpoint": runtime.config.llm_endpoint,
            "details": "Configure the provider and key in Settings. Keys are stored in Windows Credential Manager."
        },
    })
}

#[tauri::command]
fn get_budget_status(orchestrator: State<'_, Arc<orchestrator::Orchestrator>>) -> Value {
    let metrics = orchestrator.telemetry().get_metrics();
    json!({
        "budget_status": metrics.budget_status,
        "router_hit_rate": metrics.router_hit_rate,
        "min_router_hit_rate": telemetry::MIN_ROUTER_HIT_RATE,
    })
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    let autostart_manager = app.autolaunch();
    if enabled {
        autostart_manager.enable().map_err(|e| e.to_string())?;
    } else {
        autostart_manager.disable().map_err(|e| e.to_string())?;
    }
    // Also persist the setting via the public save function
    settings::save(crate::settings::SaveSettingsRequest {
        autostart_enabled: Some(enabled),
        ..Default::default()
    })?;
    Ok(())
}

/// The pill is a tiny window (120x36). Demo mode needs room for the transcript
/// panel and the diagnostics overlay, so it grows the window and keeps it near
/// the top of the screen. Closing demo mode puts the pill back in the middle.
#[tauri::command]
fn set_demo_layout(window: tauri::WebviewWindow, open: bool) -> Result<(), String> {
    use tauri::{LogicalPosition, LogicalSize};

    let monitor = window
        .current_monitor()
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "no monitor for the Island window".to_string())?;
    let scale = monitor.scale_factor();
    let screen = monitor.size().to_logical::<f64>(scale);
    let origin = monitor.position().to_logical::<f64>(scale);

    let (width, height) = if open {
        (
            640.0_f64.min(screen.width - 40.0),
            760.0_f64.min(screen.height - 80.0),
        )
    } else {
        (120.0, 36.0)
    };

    let x = origin.x + (screen.width - width) / 2.0;
    let y = if open {
        origin.y + 40.0
    } else {
        origin.y + (screen.height - height) / 2.0
    };

    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|error| error.to_string())?;
    window
        .set_position(LogicalPosition::new(x, y))
        .map_err(|error| error.to_string())?;
    if open {
        let _ = window.set_focus();
    }
    Ok(())
}

#[tauri::command]
fn get_settings() -> settings::SettingsView {
    settings::view(&settings::snapshot())
}

#[tauri::command]
fn save_settings(request: settings::SaveSettingsRequest) -> Result<settings::SettingsView, String> {
    settings::save(request)
}

#[tauri::command]
async fn test_connection(
    request: settings::TestConnectionRequest,
) -> settings::ConnectionTestResult {
    settings::test_connection(request).await
}

#[tauri::command]
fn microphone_status() -> Value {
    use cpal::traits::{DeviceTrait, HostTrait};

    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        return json!({
            "available": false,
            "device": Value::Null,
            "message": "No microphone found. Plug one in, then allow microphone access for Island in Windows Settings."
        });
    };
    let name = device
        .name()
        .unwrap_or_else(|_| "Default microphone".to_string());

    match device.default_input_config() {
        Ok(config) => json!({
            "available": true,
            "device": name,
            "message": format!(
                "Microphone ready at {} Hz. Windows may ask for permission the first time Island records.",
                config.sample_rate().0
            )
        }),
        Err(error) => json!({
            "available": false,
            "device": name,
            "message": format!(
                "Windows can see a microphone, but Island could not open it ({error}). Check Settings > Privacy & security > Microphone."
            )
        }),
    }
}

const HELP_URLS: [&str; 2] = [
    "https://app.gnani.ai/voice/api-keys",
    "https://console.groq.com/keys",
];

#[tauri::command]
fn open_help_url(url: String) -> Result<(), String> {
    if !HELP_URLS.contains(&url.as_str()) {
        return Err("That help link is not recognised.".into());
    }
    open_in_browser(&url)
}

#[cfg(windows)]
fn open_in_browser(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        Err("Windows could not open the link.".into())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn open_in_browser(_url: &str) -> Result<(), String> {
    Err("Opening help links is only supported on Windows.".into())
}

#[tauri::command]
fn hide_settings_window(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("settings") {
        window.hide().map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn run() {
    match dotenvy::dotenv() {
        Ok(path) => eprintln!("Loaded environment from {}.", path.display()),
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("Unable to load .env: {error}"),
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .setup(|app| {
            app.handle()
                .plugin(tauri_plugin_global_shortcut::Builder::new().build())?;

            // Load Credential Manager secrets and the settings file before the
            // agent, STT bridge, or diagnostics ask for them.
            let runtime_settings = settings::init();

            // Keep the OS autostart entry in step with the setting. Skip this in
            // a debug build so development runs never register a debug binary
            // to start with Windows.
            if !cfg!(debug_assertions) {
                let autostart_manager = app.autolaunch();
                if runtime_settings.config.autostart_enabled {
                    let _ = autostart_manager.enable();
                } else {
                    let _ = autostart_manager.disable();
                }
            }

            let publisher = Arc::new(TauriSessionStatusPublisher::new(app.handle().clone()));
            let escape_registration =
                Arc::new(LateBoundEscapeRegistration::new(app.handle().clone()));
            let controller = SessionController::new(publisher.clone(), escape_registration.clone());
            escape_registration.bind(&controller);
            app.manage(controller.clone());
            app.manage(publisher.clone());
            match audio_capture_adapter::AudioCaptureAdapter::new(app.handle().clone(), &controller) {
                Ok(adapter) => {
                    if let Err(message) = controller.attach_capture_port(adapter.clone()) {
                        publisher.publish(SessionStatusSnapshot {
                            phase: SessionPhase::Idle,
                            severity: SessionSeverity::Error,
                            message: Some(message),
                        });
                    } else {
                        app.manage(adapter);
                    }
                }
                Err(message) => publisher.publish(SessionStatusSnapshot {
                    phase: SessionPhase::Idle,
                    severity: SessionSeverity::Error,
                    message: Some(message),
                }),
            }
            // FR-4.8: the engine must pass its health check before the island
            // is usable. A failure here is surfaced, not swallowed.
            if let Err(message) = laya_bridge::install(app.handle()) {
                publisher.publish(SessionStatusSnapshot {
                    phase: SessionPhase::Idle,
                    severity: SessionSeverity::Error,
                    message: Some(message),
                });
            } else if let Err(message) = install_hotkeys(app.handle(), &controller) {
                publisher.publish(SessionStatusSnapshot {
                    phase: SessionPhase::Idle,
                    severity: SessionSeverity::Error,
                    message: Some(message),
                });
            }
            tray::install_tray(app.handle())?;

            // First run of an installed build: open the setup wizard before the
            // user needs the pill. A development run never pops Settings; the
            // tray and the explicit shortcut open it instead.
            if !cfg!(debug_assertions) && !runtime_settings.config.onboarding_complete {
                if let Some(window) = app.get_webview_window("settings") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            session_status,
            get_diagnostics,
            get_budget_status,
            set_autostart,
            demo_transcript,
            start_voice_input,
            stop_voice_input,
            approve_action,
            reject_action,
            select_app,
            cancel_disambiguation,
            set_demo_layout,
            get_settings,
            save_settings,
            test_connection,
            microphone_status,
            open_help_url,
            hide_settings_window
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Island");
}
