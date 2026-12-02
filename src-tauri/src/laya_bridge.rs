//! Installs the decision worker and hands final transcripts to the orchestrator.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use laya_engine::engine::{DecisionSink, JsonlSink, LayaWorker, NullSink, StubBackend};
use laya_engine::Classifier;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    cancellation::CancellationToken,
    executor::Executor,
    orchestrator::{
        AgentEvent, AgentEventSink, JsonlInstrumentation, OpenAiProvider, Orchestrator,
        AGENT_EVENT,
    },
    session_controller::SessionController,
    tools::{app_launch::AppLauncher, clipboard::ClipboardTool, notes::Notes, timer::TimerTool},
};

struct TauriAgentEventSink(AppHandle);

impl AgentEventSink for TauriAgentEventSink {
    fn emit(&self, event: AgentEvent) {
        let _ = self.0.emit(AGENT_EVENT, event);
    }
}

/// Whether the real LibLayaX backend (not the stub) is the one classifying.
/// Diagnostics report this rather than the requested configuration, so a
/// fallback is visible instead of looking like a working model.
static REAL_BACKEND_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn real_backend_active() -> bool {
    REAL_BACKEND_ACTIVE.load(Ordering::Relaxed)
}

fn decision_sink(logs: &std::path::Path) -> Box<dyn DecisionSink> {
    match JsonlSink::open(logs.join("laya-decisions.jsonl")) {
        Ok(sink) => Box::new(sink),
        Err(error) => {
            eprintln!("[laya] could not open classifier decision log: {error}");
            Box::new(NullSink)
        }
    }
}

/// Starts Laya, opens the mandatory utterance log, and registers the rule,
/// classifier, provider, and existing local tool executor.
pub fn install(app: &AppHandle) -> Result<(), String> {
    let data_directory = crate::settings::data_directory()?;
    let logs_directory = data_directory.join("logs");
    std::fs::create_dir_all(&logs_directory)
        .map_err(|error| format!("Could not create the local logs directory: {error}"))?;
    let instrumentation = Arc::new(
        JsonlInstrumentation::open(logs_directory.join("agent-utterances.jsonl"))
            .map_err(|error| format!("Could not open the required utterance log: {error}"))?,
    );
    let step_instrumentation = Arc::new(
        crate::orchestrator::StepInstrumentation::open(logs_directory.join("plan-steps.jsonl"))
            .map_err(|error| format!("Could not open the required plan step log: {error}"))?,
    );
    let telemetry = Arc::new(
        crate::telemetry::Telemetry::open()
            .map_err(|error| format!("Could not open the telemetry log: {error}"))?,
    );

    // `laya` forces the model, `stub` forces the placeholder, and unset uses the
    // model when the downloaded artifacts are present. Having the artifacts and
    // still silently classifying with the stub was the confusing part.
    let requested_backend = std::env::var("ISLAND_LAYA_BACKEND").ok();
    let use_laya = match requested_backend.as_deref() {
        Some(value) if value.eq_ignore_ascii_case("stub") => false,
        Some(value) if value.eq_ignore_ascii_case("laya") => true,
        _ => laya_engine::ffi::LayaBackend::artifacts_available(),
    };
    let budget = std::env::var("ISLAND_LAYA_BUDGET_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or_else(|| std::time::Duration::from_millis(10_000));
    let stub = || {
        LayaWorker::spawn(|| Ok(StubBackend::default()), 16, decision_sink(&logs_directory))
            .map_err(|error| format!("Laya failed to start: {error}"))
    };
    let classifier = if use_laya {
        match LayaWorker::spawn(
            || {
                let path = laya_engine::ffi::LayaBackend::default_artifact_path()
                    .ok_or_else(|| laya_engine::BackendError::Load("no artifact path resolved".into()))?;
                laya_engine::ffi::LayaBackend::load(&path)
            },
            16,
            decision_sink(&logs_directory),
        ) {
            Ok(worker) => {
                REAL_BACKEND_ACTIVE.store(true, Ordering::Relaxed);
                worker
            }
            Err(error) => {
                // A missing or broken laya.dll must not take the assistant down
                // with it: the stub still routes every local tool, just without
                // the model's judgement. The reason is logged loudly enough to
                // fix the artifact.
                eprintln!(
                    "[laya] real backend unavailable ({error}); \
                     continuing with the stub classifier. Check the artifact \
                     download, or set ISLAND_LAYA_DLL and ISLAND_LAYA_MODEL."
                );
                stub()?
            }
        }
    } else {
        stub()?
    }
    .with_budget(budget);

    // One line at startup so the terminal (and a smoke test) can tell which
    // classifier is live without opening Settings.
    eprintln!(
        "[laya] backend: {}",
        if real_backend_active() { "laya" } else { "stub" }
    );

    std::fs::create_dir_all(&data_directory)
        .map_err(|error| format!("Could not create the local data directory: {error}"))?;
    let notes = Arc::new(
        Notes::open(data_directory.join("notes.sqlite3"))
            .map_err(|error| format!("Could not open local notes storage: {error}"))?,
    );
    let clipboard = Arc::new(ClipboardTool::system());
    let events = Arc::new(TauriAgentEventSink(app.clone()));
    let timer_events = Arc::clone(&events);
    let timers = Arc::new(TimerTool::new(
        tauri::async_runtime::handle().inner().clone(),
        move |fired| {
        timer_events.emit(AgentEvent::TimerFinished { timer_id: fired.id, label: fired.label });
        },
    ));
    let executor = Arc::new(Executor::new(notes, clipboard, timers, Arc::new(AppLauncher::system())));
    // The provider reads the current settings on every call, so changing a key
    // or the cloud toggle in Settings takes effect without a restart.
    let provider = Some(Arc::new(OpenAiProvider::new()) as Arc<dyn crate::orchestrator::LlmProvider>);
    let orchestrator = Orchestrator::new(
        Arc::new(classifier) as Arc<dyn Classifier>,
        provider,
        executor,
        events,
        instrumentation,
        step_instrumentation,
        telemetry,
    );

    app.manage(Arc::new(orchestrator));
    Ok(())
}

/// Called with the final transcript only. The classifier and tool path run
/// away from the STT event loop so a slow model or tool cannot block capture.
pub fn classify_final(app: &AppHandle, session_id: u64, transcript: &str) {
    let Some(orchestrator) = app.try_state::<Arc<Orchestrator>>().map(|state| Arc::clone(state.inner())) else {
        eprintln!("[agent] orchestrator not installed; dropping transcript for session {session_id}");
        return;
    };
    let cancellation = CancellationToken::new();
    let controller = app.try_state::<SessionController>().map(|state| state.inner().clone());
    if let Some(controller) = &controller {
        if let Err(error) = controller.begin_agent_work(cancellation.clone()) {
            eprintln!("[agent] unable to register Esc for session {session_id}: {error}");
            cancellation.cancel();
        }
    }

    let token_id = cancellation.id();
    let transcript = transcript.to_owned();
    tauri::async_runtime::spawn(async move {
        orchestrator.handle(session_id, transcript, cancellation).await;
        if let Some(controller) = controller {
            controller.finish_agent_work(token_id);
        }
    });
}
