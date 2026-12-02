use std::{
    collections::{HashMap, HashSet},
    future::Future,
    panic::AssertUnwindSafe,
    path::Path,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use laya_engine::{Classification, Classifier, Intent};
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::{
    approval::PendingApproval,
    cancellation::CancellationToken,
    dispatch_contract::DispatchDecision,
    executor::{ExecError, Executor, Outcome, ToolCall},
    plan::{self, Plan, PlanStep, PlannerDecision, StepOutput},
    rules::RulesEngine,
    telemetry::{self, Telemetry},
    tool_schemas,
};

/// A candidate app in a disambiguation request.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppDisambiguationCandidate {
    pub name: String,
    pub source: &'static str,
    pub last_used: u64,
    pub use_count: u32,
}

pub const AGENT_EVENT: &str = "island://agent";

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AgentEvent {
    Thinking { session_id: u64 },
    Classified {
        session_id: u64,
        intent: String,
        confidence: f32,
        tier: &'static str,
    },
    Acting { session_id: u64, tool: String, tier: &'static str },
    ToolResult {
        session_id: u64,
        tool: String,
        display: String,
        undo_id: Option<u64>,
        tier: &'static str,
    },
    ApprovalPending {
        session_id: u64,
        approval_id: u64,
        tool: String,
        summary: String,
        expires_in_ms: u64,
        tier: &'static str,
    },
    /// Multiple apps matched the spoken name; the user must pick one.
    AppDisambiguation {
        session_id: u64,
        disambiguation_id: u64,
        query: String,
        candidates: Vec<AppDisambiguationCandidate>,
        expires_in_ms: u64,
        tier: &'static str,
    },
    TimerFinished { timer_id: u64, label: Option<String> },
    ResponseDelta { session_id: u64, text: String },
    ResponseComplete { session_id: u64, text: String, tier: &'static str },
    Clarify { session_id: u64, message: String, tier: &'static str },
    /// Personal details were replaced before text went to the LLM.
    PrivacyMasked { session_id: u64, redactions: usize },
    Error { session_id: u64, message: String, tier: &'static str },
    Cancelled { session_id: u64 },
    /// Request user feedback on an action result ("Was this right?").
    ActionFeedbackRequest {
        session_id: u64,
        tool: String,
        display: String,
        tier: &'static str,
    },
}

pub trait AgentEventSink: Send + Sync {
    fn emit(&self, event: AgentEvent);
}

#[derive(Clone, Debug)]
pub struct UtteranceRecord {
    pub session_id: u64,
    pub tier: &'static str,
    pub tool: Option<String>,
    pub latency_ms: u128,
    pub outcome: &'static str,
}

pub struct JsonlInstrumentation {
    file: Mutex<std::io::BufWriter<std::fs::File>>,
}

impl JsonlInstrumentation {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self { file: Mutex::new(std::io::BufWriter::new(file)) })
    }

    pub fn record(&self, record: &UtteranceRecord) -> std::io::Result<()> {
        use std::io::Write;

        let json = serde_json::to_string(&json!({
            "session_id": record.session_id,
            "tier": record.tier,
            "tool": record.tool,
            "latency_ms": record.latency_ms,
            "outcome": record.outcome,
        }))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let mut file = self.file.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::Other, "instrumentation log lock is poisoned")
        })?;
        writeln!(file, "{json}")?;
        file.flush()
    }
}

/// One step's timing record. Written to `plan-steps.jsonl` so a slow node can
/// be found without re-running the plan.
#[derive(Debug, Clone)]
pub struct StepRecord {
    pub session_id: u64,
    pub plan_id: u64,
    pub plan_kind: &'static str,
    pub step_id: String,
    pub tool: String,
    pub started_at_ms: u128,
    pub ended_at_ms: u128,
    pub latency_ms: u128,
    pub outcome: &'static str,
    pub tier: &'static str,
}

pub struct StepInstrumentation {
    file: Mutex<std::io::BufWriter<std::fs::File>>,
}

impl StepInstrumentation {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self {
            file: Mutex::new(std::io::BufWriter::new(file)),
        })
    }

    pub fn record(&self, record: &StepRecord) -> std::io::Result<()> {
        use std::io::Write;

        let json = serde_json::to_string(&json!({
            "session_id": record.session_id,
            "plan_id": record.plan_id,
            "plan": record.plan_kind,
            "step_id": record.step_id,
            "tool": record.tool,
            "started_at_ms": record.started_at_ms,
            "ended_at_ms": record.ended_at_ms,
            "latency_ms": record.latency_ms,
            "outcome": record.outcome,
            "tier": record.tier,
        }))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let mut file = self.file.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::Other, "step log lock is poisoned")
        })?;
        writeln!(file, "{json}")?;
        file.flush()
    }
}

static NEXT_PLAN_ID: AtomicU64 = AtomicU64::new(1);

static NEXT_DISAMBIGUATION_ID: AtomicU64 = AtomicU64::new(1);

fn next_plan_id() -> u64 {
    NEXT_PLAN_ID.fetch_add(1, Ordering::Relaxed)
}

fn next_disambiguation_id() -> u64 {
    NEXT_DISAMBIGUATION_ID.fetch_add(1, Ordering::Relaxed)
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

#[derive(Debug)]
pub enum ProviderError {
    Cancelled,
    Request(String),
    HttpStatus { status: u16, body: String },
    InvalidResponse(String),
}

/// The model call used by Tier 2. `answer` streams plain text; `plan` asks for
/// a JSON plan and returns the raw text so `plan.rs` can parse and bound it.
pub trait LlmProvider: Send + Sync {
    fn answer<'a>(
        &'a self,
        prompt: &'a str,
        cancellation: CancellationToken,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send + 'a>>;

    fn plan<'a>(
        &'a self,
        prompt: &'a str,
        cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send + 'a>>;
}

/// OpenAI Chat Completions adapter. Configuration is read from the live
/// settings on each call, so a key or endpoint change needs no restart.
pub struct OpenAiProvider {
    client: Client,
}

impl OpenAiProvider {
    pub fn new() -> Self {
        Self {
            client: Client::new(),
        }
    }
}

struct ProviderConfig {
    endpoint: String,
    api_key: String,
    model: String,
}

fn provider_config() -> Result<ProviderConfig, ProviderError> {
    let settings = crate::settings::snapshot();
    if !settings.config.cloud_enabled {
        return Err(ProviderError::Request("Cloud is disabled.".into()));
    }
    let Some(api_key) = settings.llm_key.clone() else {
        return Err(ProviderError::Request(
            "No LLM API key is configured.".into(),
        ));
    };
    Ok(ProviderConfig {
        endpoint: settings.config.llm_endpoint.clone(),
        api_key,
        model: settings.config.llm_model.clone(),
    })
}

impl LlmProvider for OpenAiProvider {
    fn answer<'a>(
        &'a self,
        prompt: &'a str,
        cancellation: CancellationToken,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send + 'a>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let config = provider_config()?;
            let request = self
                .client
                .post(&config.endpoint)
                .bearer_auth(&config.api_key)
                .json(&json!({
                    "model": config.model,
                    "stream": true,
                    "messages": [{ "role": "user", "content": prompt }]
                }));
            let mut response = tokio::select! {
                _ = cancellation.cancelled() => return Err(ProviderError::Cancelled),
                response = request.send() => response.map_err(|error| ProviderError::Request(error.to_string()))?,
            };

            if !response.status().is_success() {
                let status = response.status().as_u16();
                let body = response.text().await.unwrap_or_default();
                return Err(ProviderError::HttpStatus {
                    status,
                    body: crate::tools::preview(body.trim(), 300),
                });
            }

            let mut text = String::new();
            let mut pending = String::new();
            let mut done = false;
            loop {
                let chunk = tokio::select! {
                    _ = cancellation.cancelled() => return Err(ProviderError::Cancelled),
                    chunk = response.chunk() => chunk.map_err(|error| ProviderError::Request(error.to_string()))?,
                };
                let Some(chunk) = chunk else { break };
                pending.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(newline) = pending.find('\n') {
                    let line: String = pending.drain(..=newline).collect();
                    let line = line.trim();
                    let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                    if data == "[DONE]" {
                        done = true;
                        break;
                    }
                    if data.is_empty() {
                        continue;
                    }
                    let packet: Value = serde_json::from_str(data)
                        .map_err(|error| ProviderError::InvalidResponse(error.to_string()))?;
                    let Some(delta) = packet["choices"].get(0).and_then(|choice| choice.get("delta")) else {
                        continue;
                    };
                    if let Some(delta_text) = delta["content"].as_str() {
                        if !delta_text.is_empty() {
                            if cancellation.is_cancelled() {
                                return Err(ProviderError::Cancelled);
                            }
                            text.push_str(delta_text);
                            on_text(delta_text);
                        }
                    }
                }
                if done {
                    break;
                }
                if cancellation.is_cancelled() {
                    return Err(ProviderError::Cancelled);
                }
            }

            if text.trim().is_empty() {
                return Err(ProviderError::InvalidResponse("provider returned no text".into()));
            }
            Ok(text)
        })
    }

    fn plan<'a>(
        &'a self,
        prompt: &'a str,
        cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send + 'a>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let config = provider_config()?;
            let request = self
                .client
                .post(&config.endpoint)
                .bearer_auth(&config.api_key)
                .json(&json!({
                    "model": config.model,
                    "stream": false,
                    "temperature": 0,
                    "messages": [{ "role": "user", "content": prompt }]
                }));
            let response = tokio::select! {
                _ = cancellation.cancelled() => return Err(ProviderError::Cancelled),
                response = request.send() => response.map_err(|error| ProviderError::Request(error.to_string()))?,
            };

            if !response.status().is_success() {
                let status = response.status().as_u16();
                let body = response.text().await.unwrap_or_default();
                return Err(ProviderError::HttpStatus {
                    status,
                    body: crate::tools::preview(body.trim(), 300),
                });
            }

            let packet: Value = tokio::select! {
                _ = cancellation.cancelled() => return Err(ProviderError::Cancelled),
                packet = response.json() => packet.map_err(|error| ProviderError::InvalidResponse(error.to_string()))?,
            };
            let content = packet["choices"]
                .get(0)
                .and_then(|choice| choice.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ProviderError::InvalidResponse("planner returned no message content".into())
                })?;
            if content.trim().is_empty() {
                return Err(ProviderError::InvalidResponse(
                    "planner returned empty content".into(),
                ));
            }
            Ok(content.to_string())
        })
    }
}

struct ToolRegistry {
    schemas: HashMap<String, Value>,
}

impl ToolRegistry {
    fn new() -> Self {
        let schemas = tool_schemas::tools()
            .into_iter()
            .filter_map(|schema| {
                let name = schema["name"].as_str()?.to_owned();
                Some((name, schema))
            })
            .collect();
        Self { schemas }
    }

    fn validate(&self, decision: &DispatchDecision) -> Result<(), String> {
        let schema = self.schemas.get(&decision.tool)
            .ok_or_else(|| format!("there is no tool called '{}'", decision.tool))?;
        validate_against_schema(&decision.args, &schema["parameters"])
    }
}

fn validate_against_schema(args: &Value, schema: &Value) -> Result<(), String> {
    let values = args.as_object().ok_or_else(|| "tool arguments must be a JSON object".to_string())?;
    let properties = schema["properties"].as_object()
        .ok_or_else(|| "tool schema has no properties object".to_string())?;
    if schema["additionalProperties"] == false {
        if let Some(extra) = values.keys().find(|key| !properties.contains_key(*key)) {
            return Err(format!("unexpected tool argument '{extra}'"));
        }
    }
    if let Some(required) = schema["required"].as_array() {
        for field in required.iter().filter_map(Value::as_str) {
            if !values.contains_key(field) {
                return Err(format!("tool argument '{field}' is required"));
            }
        }
    }
    for (field, value) in values {
        let Some(field_schema) = properties.get(field) else { continue };
        let valid_type = match &field_schema["type"] {
            Value::String(name) => schema_type_matches(value, name),
            Value::Array(types) => types.iter().filter_map(Value::as_str).any(|name| schema_type_matches(value, name)),
            _ => false,
        };
        if !valid_type {
            return Err(format!("tool argument '{field}' has the wrong type"));
        }
        if let Some(choices) = field_schema["enum"].as_array() {
            if !choices.contains(value) {
                return Err(format!("tool argument '{field}' is not an allowed value"));
            }
        }
    }
    Ok(())
}

fn schema_type_matches(value: &Value, name: &str) -> bool {
    match name {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => false,
    }
}

/// What a tool left behind for the plan executor.
struct ToolOutcome {
    /// Line for the user, already shown in the pill.
    display: String,
    /// Extra text for the model (clipboard contents), not shown to the user.
    context: Option<String>,
}

/// The result of one dispatch that may pause for approval.
enum DispatchOutcome {
    Done(ToolOutcome),
    ApprovalPending {
        pending: PendingApproval,
        /// Present when the caller needs to wait for the user's answer.
        receiver: Option<oneshot::Receiver<ApprovalDecision>>,
    },
    /// The app name matched more than one installed app. The prompt is on
    /// screen and the user's answer will launch it as a later utterance.
    ChoicePending,
}

enum ApprovalDecision {
    Approved,
    Rejected,
}

enum ApprovalSlot {
    Waiting(oneshot::Sender<ApprovalDecision>),
    Resolved,
}

enum ApprovalWait {
    Approved,
    Rejected,
    TimedOut,
    Cancelled,
}

/// User's choice in an app disambiguation prompt.
enum DisambiguationChoice {
    Selected(usize),
    Cancelled,
}

/// A "which app?" prompt waiting for the user's answer.
///
/// The command that asked the question has already finished. The answer
/// arrives as its own utterance and launches the chosen app here, so starting a
/// new recording can never cancel the very prompt it is answering.
#[derive(Clone)]
struct PendingAppChoice {
    id: u64,
    /// The spoken name that produced the list, used to re-rank candidates.
    query: String,
    /// Display names, in the order shown to the user.
    candidates: Vec<String>,
    created: Instant,
    tier: &'static str,
}

/// How long a "which app?" prompt stays answerable.
const CHOICE_TTL: Duration = Duration::from_secs(45);

/// Interpret a spoken reply to "which app?".
fn parse_spoken_choice(transcript: &str, candidates: &[String]) -> Option<DisambiguationChoice> {
    let lower = transcript.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    if ["cancel", "never mind", "nevermind", "forget it", "stop", "no thanks", "none"]
        .iter()
        .any(|word| lower == *word || lower.contains(&format!(" {word}")))
    {
        return Some(DisambiguationChoice::Cancelled);
    }

    // A candidate's own name is the clearest answer.
    let spoken = crate::tools::app_catalog::normalize(&lower);
    let spoken_compact: String = spoken.chars().filter(|c| c.is_alphanumeric()).collect();
    let compact = |value: &str| -> String {
        crate::tools::app_catalog::normalize(value)
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()
    };

    // Exact names first, so "Antigravity IDE" beats the shorter neighbour.
    for (index, name) in candidates.iter().enumerate() {
        let candidate = crate::tools::app_catalog::normalize(name);
        if !candidate.is_empty() && (spoken == candidate || compact(name) == spoken_compact) {
            return Some(DisambiguationChoice::Selected(index));
        }
    }
    // Then a name spoken inside a sentence, such as "the anti-gravity one".
    for (index, name) in candidates.iter().enumerate() {
        let candidate = compact(name);
        if candidate.chars().count() >= 4 && spoken_compact.contains(&candidate) {
            return Some(DisambiguationChoice::Selected(index));
        }
    }

    // "choice number one", "the first", "2"
    let number = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .find_map(|word| match word {
            "one" | "first" | "1" | "1st" => Some(1),
            "two" | "second" | "2" | "2nd" => Some(2),
            "three" | "third" | "3" | "3rd" => Some(3),
            "four" | "fourth" | "4" | "4th" => Some(4),
            "five" | "fifth" | "5" | "5th" => Some(5),
            _ => None,
        })?;
    let index = number - 1;
    if index < candidates.len() {
        Some(DisambiguationChoice::Selected(index))
    } else {
        None
    }
}

/// One finished step, kept so a follow-up answer can see the tool output.
struct FinishedStep {
    id: String,
    tool: String,
    output: StepOutput,
}

struct PlanRun {
    outcome: &'static str,
    tools: Vec<String>,
    steps: Vec<FinishedStep>,
}

pub struct Orchestrator {
    rules: RulesEngine,
    classifier: Arc<dyn Classifier>,
    provider: Option<Arc<dyn LlmProvider>>,
    executor: Arc<Executor>,
    registry: ToolRegistry,
    events: Arc<dyn AgentEventSink>,
    instrumentation: Arc<JsonlInstrumentation>,
    steps: Arc<StepInstrumentation>,
    telemetry: Arc<Telemetry>,
    /// Per-step start/end records for `plan-steps.jsonl`.
    /// Approval waits live here as explicit state, not as a later re-check.
    plan_approvals: Mutex<HashMap<u64, ApprovalSlot>>,
    /// App disambiguation waits: explicit state for "which app?" prompts.
    disambiguations: Mutex<HashMap<u64, PendingAppChoice>>,
    /// The last few things Island did, so the LLM can continue a task instead
    /// of starting over ("write hello world on the opened notepad").
    recent_actions: Mutex<Vec<String>>,
}

impl Orchestrator {
    pub fn new(
        classifier: Arc<dyn Classifier>,
        provider: Option<Arc<dyn LlmProvider>>,
        executor: Arc<Executor>,
        events: Arc<dyn AgentEventSink>,
        instrumentation: Arc<JsonlInstrumentation>,
        steps: Arc<StepInstrumentation>,
        telemetry: Arc<Telemetry>,
    ) -> Self {
        Self {
            rules: RulesEngine::new(),
            classifier,
            provider,
            executor,
            registry: ToolRegistry::new(),
            events,
            instrumentation,
            steps,
            telemetry,
            plan_approvals: Mutex::new(HashMap::new()),
            disambiguations: Mutex::new(HashMap::new()),
            recent_actions: Mutex::new(Vec::new()),
        }
    }

    /// Access the telemetry instance for metrics and budget status.
    pub fn telemetry(&self) -> &Arc<Telemetry> {
        &self.telemetry
    }

    pub async fn handle(&self, session_id: u64, transcript: String, cancellation: CancellationToken) {
        // A "which app?" prompt is still open. A spoken reply belongs to that
        // prompt, not to a fresh command, so resolve it before routing. The
        // choice is launched here, in the answering session, so a new recording
        // cannot cancel the prompt it is answering.
        if let Some(pending) = self.pending_choice() {
            if let Some(choice) = parse_spoken_choice(&transcript, &pending.candidates) {
                self.take_choice(pending.id);
                match choice {
                    DisambiguationChoice::Selected(index) => {
                        let name = pending
                            .candidates
                            .get(index)
                            .cloned()
                            .unwrap_or_else(|| pending.query.clone());
                        self.events.emit(AgentEvent::Acting {
                            session_id,
                            tool: "app.launch".to_string(),
                            tier: pending.tier,
                        });
                        let executor = Arc::clone(&self.executor);
                        let query = pending.query.clone();
                        let result = tokio::task::spawn_blocking(move || {
                            std::panic::catch_unwind(AssertUnwindSafe(|| {
                                executor.launcher().launch_candidate(&query, index)
                            }))
                        })
                        .await;
                        match result {
                            Ok(Ok(result)) => {
                                self.report_choice_result(session_id, &name, pending.tier, result)
                            }
                            _ => self.events.emit(AgentEvent::Error {
                                session_id,
                                message: format!("I couldn't open {name}. Please try again."),
                                tier: pending.tier,
                            }),
                        }
                    }
                    DisambiguationChoice::Cancelled => {
                        self.events.emit(AgentEvent::ToolResult {
                            session_id,
                            tool: "disambiguation".to_string(),
                            display: "Okay, I won't open anything.".to_string(),
                            undo_id: None,
                            tier: "disambiguation",
                        });
                    }
                }
                return;
            }
        }

        let started = Instant::now();
        // Record total latency
        let total_timer = telemetry::StageTimer::new(Arc::clone(&self.telemetry), session_id, telemetry::Stage::Total);
        
        let (tier, tool, outcome) = self.route(session_id, &transcript, cancellation.clone()).await;
        
        drop(total_timer); // Record total latency
        
        let cancelled = cancellation.is_cancelled();
        if cancelled {
            self.events.emit(AgentEvent::Cancelled { session_id });
        }
        
        let record = UtteranceRecord {
            session_id,
            tier,
            tool,
            latency_ms: started.elapsed().as_millis(),
            outcome,
        };
        if let Err(error) = self.instrumentation.record(&record) {
            eprintln!("[agent] failed to write utterance instrumentation: {error}");
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "The action finished, but its local usage log could not be written.".into(),
                tier,
            });
        }
        
        // Record command result for telemetry
        let command = record.tool.clone().unwrap_or_else(|| "answer".to_string());
        let success = outcome == "dispatched" || outcome == "responded";
        let error = if success { None } else { Some(record.outcome.to_string()) };
        self.telemetry.record_command_result(session_id, command, success, error);
    }

    async fn route(
        &self,
        session_id: u64,
        transcript: &str,
        cancellation: CancellationToken,
    ) -> (&'static str, Option<String>, &'static str) {
        if cancellation.is_cancelled() {
            return ("rules", None, "cancelled");
        }
        let launcher = self.executor.launcher();
        if let Some(decisions) = self.rules.route_with_resolver(
            transcript,
            self.executor.recent_app(),
            |name| launcher.resolve_name(name),
        ) {
            // Verify that any app.launch matched by rules refers to a real app.
            // If the user said "open a coding agent" or "open the door", the rules engine
            // captures an unknown app. Instead of failing at Tier 0, let the request fall
            // through to the classifier/planner.
            let mut rules_valid = true;
            for decision in &decisions {
                if decision.tool == "app.launch" {
                    if let Some(app_name) = decision.args.get("app").and_then(Value::as_str) {
                        if crate::tools::app_launch::AllowedApp::parse(app_name).is_none()
                            && launcher.resolve_or_disambiguate(app_name).is_err()
                        {
                            rules_valid = false;
                            break;
                        }
                    }
                }
            }
            if rules_valid {
                let tools = decisions
                    .iter()
                    .map(|decision| decision.tool.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                let mut success = true;
                let mut finished: Vec<FinishedStep> = Vec::new();
                for (index, decision) in decisions.into_iter().enumerate() {
                    if cancellation.is_cancelled() {
                        return ("rules", Some(tools), "cancelled");
                    }
                    let name = decision.tool.clone();
                    match self
                        .dispatch(session_id, decision, "rules", &cancellation, false)
                        .await
                    {
                        Ok(DispatchOutcome::Done(outcome)) => finished.push(FinishedStep {
                            id: format!("s{}", index + 1),
                            tool: name,
                            output: StepOutput {
                                display: outcome.display,
                                context: outcome.context,
                            },
                        }),
                        Ok(DispatchOutcome::ChoicePending) => {
                            // The prompt is on screen; the answer launches the
                            // app as its own utterance.
                            return ("rules", Some(tools), "awaiting_choice");
                        }
                        Ok(_) => {}
                        Err(_) => {
                            if cancellation.is_cancelled() {
                                return ("rules", Some(tools), "cancelled");
                            }
                            success = false;
                        }
                    }
                }
                // Record router hit for rules tier
                let tool = if tools.is_empty() { None } else { Some(tools.clone()) };
                self.telemetry
                    .record_router_hit(session_id, telemetry::Tier::Rules, tool);

                // "Read/scrape this page" is an action plus a question. Answer
                // from the text we just read instead of only showing a count.
                let read_page = finished
                    .iter()
                    .any(|step| step.tool == "browser.read_page");
                if success
                    && read_page
                    && crate::rules::wants_page_answer(transcript)
                {
                    let (outcome, answer_tool) = self
                        .follow_up_answer(session_id, transcript, &finished, "rules", &cancellation)
                        .await;
                    return ("rules", answer_tool.or(Some(tools)), outcome);
                }
                return ("rules", Some(tools), if success { "dispatched" } else { "error" });
            }
        }

        // Planning-only requests (compound browsing, generated code written
        // into an app) skip the classifier's "answer" shortcut.
        if crate::rules::requires_planner(transcript) {
            self.telemetry
                .record_router_hit(session_id, telemetry::Tier::Planner, None);
            let (outcome, tool) = self
                .plan_and_run(session_id, transcript, "planner", &cancellation)
                .await;
            return ("planner", tool, outcome);
        }

        self.events.emit(AgentEvent::Thinking { session_id });
        let classifier = Arc::clone(&self.classifier);
        let classifier_transcript = transcript.to_owned();
        let classification = tokio::task::spawn_blocking(move || {
            classifier.classify(session_id, &classifier_transcript)
        })
        .await;

        let classification = match classification {
            Ok(Ok(classification)) => Ok(classification),
            Ok(Err(error)) => {
                eprintln!("[agent] classifier failed for session {session_id}: {error}");
                Err(error.to_string())
            }
            Err(error) => {
                eprintln!("[agent] classifier task failed for session {session_id}: {error}");
                Err(error.to_string())
            }
        };

        if let Ok(classification) = &classification {
            self.events.emit(AgentEvent::Classified {
                session_id,
                intent: classification.intent.as_str().to_owned(),
                confidence: classification.confidence,
                tier: "classifier",
            });
        }

        if cancellation.is_cancelled() {
            return ("planner", None, "cancelled");
        }

        // High-confidence concrete intent: the tool selector is deterministic.
        if let Ok(classification) = &classification {
            if classification.confidence > laya_engine::engine::DEFAULT_THRESHOLD {
                // Record router hit for classifier tier
                self.telemetry.record_router_hit(session_id, telemetry::Tier::Classifier, None);
                match decision_from_classification(classification) {
                    Ok(Some(decision)) => {
                        let tool = decision.tool.clone();
                        let plan = single_step_plan(decision.tool, decision.args);
                        let (outcome, _) = self
                            .run_plan(
                                session_id,
                                transcript,
                                &plan,
                                "classifier",
                                "single_tool",
                                &cancellation,
                            )
                            .await;
                        return ("classifier", Some(tool), outcome);
                    }
                    Ok(None) => {
                        // GeneralQuery / Draft: answer directly unless the
                        // request needs local text (clipboard, screen, page).
                        if matches!(
                            classification.intent,
                            Intent::GeneralQuery | Intent::Draft
                        ) && !needs_local_context(transcript)
                        {
                            let (outcome, tool) =
                                self.answer(session_id, transcript, "planner", &cancellation).await;
                            return ("planner", tool, outcome);
                        }
                    }
                    Err(message) => {
                        self.clarify(session_id, message, "classifier");
                        return ("classifier", None, "clarified");
                    }
                }
            }
        }

        // Everything else is residual: let the bounded planner decide between
        // a single tool, a small DAG, a direct answer, or a clarification.
        // Record router hit for planner tier
        self.telemetry.record_router_hit(session_id, telemetry::Tier::Planner, None);
        let (outcome, tool) = self
            .plan_and_run(session_id, transcript, "planner", &cancellation)
            .await;
        ("planner", tool, outcome)
    }

    /// Ask the planner for a bounded decision, then run it.
    async fn plan_and_run(
        &self,
        session_id: u64,
        transcript: &str,
        tier: &'static str,
        cancellation: &CancellationToken,
    ) -> (&'static str, Option<String>) {
        if cancellation.is_cancelled() {
            return ("cancelled", None);
        }
        let settings = crate::settings::snapshot();
        if !settings.config.cloud_enabled {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Cloud is off. Turn it on in Settings to plan multi-step requests."
                    .into(),
                tier,
            });
            return ("error", None);
        }
        if !settings.llm_configured() {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Add an LLM API key in Settings to plan multi-step requests.".into(),
                tier,
            });
            return ("error", None);
        }
        let Some(provider) = &self.provider else {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Multi-step requests need an LLM provider. Add an LLM API key in Settings and try again.".into(),
                tier,
            });
            return ("error", None);
        };

        let masked = crate::privacy::mask(transcript);
        if masked.redactions > 0 {
            self.events.emit(AgentEvent::PrivacyMasked {
                session_id,
                redactions: masked.redactions,
            });
        }
        let prompt = self.planner_prompt(&masked.text);
        let raw = match provider.plan(&prompt, cancellation.clone()).await {
            Ok(raw) => raw,
            Err(ProviderError::Cancelled) => return ("cancelled", None),
            Err(error) => {
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: format_provider_error(&error),
                    tier,
                });
                return ("error", None);
            }
        };

        let decision = match plan::parse_planner_decision(&raw) {
            Ok(decision) => decision,
            Err(reason) => {
                eprintln!("[agent] rejected planner output: {reason}");
                self.clarify(
                    session_id,
                    "I couldn’t turn that into a safe plan. Could you say it another way?".into(),
                    tier,
                );
                return ("clarified", None);
            }
        };

        match decision {
            PlannerDecision::Answer(text) => {
                if cancellation.is_cancelled() {
                    return ("cancelled", None);
                }
                self.events.emit(AgentEvent::ResponseComplete {
                    session_id,
                    text,
                    tier,
                });
                ("responded", None)
            }
            PlannerDecision::Clarify(question) => {
                self.clarify(session_id, question, tier);
                ("clarified", None)
            }
            PlannerDecision::SingleTool { tool, args } => {
                let plan = single_step_plan(tool, args);
                self.run_plan(
                    session_id,
                    transcript,
                    &plan,
                    tier,
                    "single_tool",
                    cancellation,
                )
                .await
            }
            PlannerDecision::Plan(plan) => {
                let kind = if plan.steps.len() == 1 {
                    "single_tool"
                } else {
                    "multi_step"
                };
                self.run_plan(session_id, transcript, &plan, tier, kind, cancellation)
                    .await
            }
        }
    }

    async fn run_plan(
        &self,
        session_id: u64,
        transcript: &str,
        plan: &Plan,
        tier: &'static str,
        plan_kind: &'static str,
        cancellation: &CancellationToken,
    ) -> (&'static str, Option<String>) {
        if let Err(reason) = plan.validate() {
            eprintln!("[agent] rejected plan: {reason}");
            self.clarify(
                session_id,
                "I couldn’t build a safe plan for that. Could you say it another way?".into(),
                tier,
            );
            return ("clarified", None);
        }

        let run = self
            .execute_plan(session_id, plan, tier, plan_kind, cancellation)
            .await;

        if cancellation.is_cancelled() {
            return ("cancelled", None);
        }

        let tools = run.tools.join(",");
        let tool = if tools.is_empty() { None } else { Some(tools) };

        if run.outcome == "dispatched" && plan.respond {
            let (outcome, answer_tool) = self
                .follow_up_answer(session_id, transcript, &run.steps, tier, cancellation)
                .await;
            return (outcome, answer_tool.or(tool));
        }

        (run.outcome, tool)
    }

    /// Run the plan batch by batch. Safe steps in a batch start together;
    /// risky steps run one at a time so the pill shows one approval chip.
    async fn execute_plan(
        &self,
        session_id: u64,
        plan: &Plan,
        tier: &'static str,
        plan_kind: &'static str,
        cancellation: &CancellationToken,
    ) -> PlanRun {
        let plan_id = next_plan_id();
        let batches = match plan.batches() {
            Ok(batches) => batches,
            Err(reason) => {
                eprintln!("[agent] plan batches rejected: {reason}");
                return PlanRun {
                    outcome: "error",
                    tools: Vec::new(),
                    steps: Vec::new(),
                };
            }
        };

        let mut outputs: HashMap<String, StepOutput> = HashMap::new();
        let mut failed: HashSet<String> = HashSet::new();
        let mut tools: Vec<String> = Vec::new();
        let mut steps: Vec<FinishedStep> = Vec::new();

        for batch in batches {
            let mut safe: Vec<(&PlanStep, DispatchDecision)> = Vec::new();
            let mut risky: Vec<(&PlanStep, DispatchDecision)> = Vec::new();

            for step in batch {
                if step.depends_on.iter().any(|dep| failed.contains(dep)) {
                    failed.insert(step.id.clone());
                    let now = unix_millis();
                    self.log_step(
                        session_id,
                        plan_id,
                        plan_kind,
                        step,
                        tier,
                        now,
                        now,
                        0,
                        "skipped",
                    );
                    continue;
                }

                let args = match plan::substitute(&step.args, &outputs) {
                    Ok(args) => args,
                    Err(reason) => {
                        failed.insert(step.id.clone());
                        let now = unix_millis();
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: format!("Step '{}' could not start: {reason}", step.id),
                            tier,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            step,
                            tier,
                            now,
                            now,
                            0,
                            "error",
                        );
                        continue;
                    }
                };

                let decision = DispatchDecision {
                    tool: step.tool.clone(),
                    args,
                    matched: step.id.clone(),
                };
                if let Err(reason) = self.registry.validate(&decision) {
                    failed.insert(step.id.clone());
                    let now = unix_millis();
                    self.events.emit(AgentEvent::Error {
                        session_id,
                        message: format!("Step '{}' is invalid: {reason}", step.id),
                        tier,
                    });
                    self.log_step(
                        session_id,
                        plan_id,
                        plan_kind,
                        step,
                        tier,
                        now,
                        now,
                        0,
                        "error",
                    );
                    continue;
                }

                // app.launch also takes the sequential path: a spoken name can
                // match several installed apps, and only this path can ask.
                let needs_approval = decision.tool == "app.launch"
                    || ToolCall::from_decision(&decision)
                        .map(|call| call.needs_approval())
                        .unwrap_or(false);
                if needs_approval {
                    risky.push((step, decision));
                } else {
                    safe.push((step, decision));
                }
            }

            // Independent safe steps start together. Awaiting the handles in
            // order only affects result processing, not start time.
            let mut handles = Vec::new();
            for (step, decision) in safe {
                let tool = decision.tool.clone();
                self.events.emit(AgentEvent::Acting {
                    session_id,
                    tool: tool.clone(),
                    tier,
                });
                let executor = Arc::clone(&self.executor);
                let cancel = cancellation.clone();
                let started_at = unix_millis();
                let started = Instant::now();
                let handle = tokio::task::spawn_blocking(move || {
                    std::panic::catch_unwind(AssertUnwindSafe(|| {
                        executor.dispatch_with_cancellation(&decision, &cancel)
                    }))
                });
                handles.push((step.clone(), tool, handle, started_at, started));
            }

            for (step, tool, handle, started_at, started) in handles {
                let ended_at = unix_millis();
                let latency = started.elapsed().as_millis();
                match handle.await {
                    Ok(Ok(Ok(Some(Outcome::Done(result))))) => {
                        let display = result.display.clone();
                        self.remember_action(&tool, &display);
                        self.events.emit(AgentEvent::ToolResult {
                            session_id,
                            tool: tool.clone(),
                            display: result.display,
                            undo_id: result.undo.map(|undo| undo.id),
                            tier,
                        });
                        let output = StepOutput {
                            display,
                            context: result.context,
                        };
                        outputs.insert(step.id.clone(), output.clone());
                        tools.push(tool.clone());
                        steps.push(FinishedStep {
                            id: step.id.clone(),
                            tool: tool.clone(),
                            output,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "done",
                        );
                    }
                    Ok(Ok(Ok(Some(Outcome::ApprovalPending(_))))) => {
                        failed.insert(step.id.clone());
                        let message =
                            "A tool asked for approval after it had already started.".to_string();
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message,
                            tier,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "error",
                        );
                    }
                    Ok(Ok(Ok(None))) => {
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "cancelled",
                        );
                        return PlanRun {
                            outcome: "cancelled",
                            tools,
                            steps,
                        };
                    }
                    Ok(Ok(Err(error))) => {
                        failed.insert(step.id.clone());
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: error.to_string(),
                            tier,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "error",
                        );
                    }
                    Ok(Err(_panic)) => {
                        failed.insert(step.id.clone());
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: "The tool failed unexpectedly. Please try again.".into(),
                            tier,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "error",
                        );
                    }
                    Err(error) => {
                        failed.insert(step.id.clone());
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: format!("The tool worker stopped unexpectedly: {error}"),
                            tier,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "error",
                        );
                    }
                }
            }

            for (step, decision) in risky {
                if cancellation.is_cancelled() {
                    return PlanRun {
                        outcome: "cancelled",
                        tools,
                        steps,
                    };
                }
                let tool = decision.tool.clone();
                let started_at = unix_millis();
                let started = Instant::now();

                match self
                    .dispatch(session_id, decision, tier, cancellation, true)
                    .await
                {
                    Ok(DispatchOutcome::Done(outcome)) => {
                        let ended_at = unix_millis();
                        let latency = started.elapsed().as_millis();
                        let output = StepOutput {
                            display: outcome.display,
                            context: outcome.context,
                        };
                        outputs.insert(step.id.clone(), output.clone());
                        tools.push(tool.clone());
                        steps.push(FinishedStep {
                            id: step.id.clone(),
                            tool: tool.clone(),
                            output,
                        });
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            latency,
                            "done",
                        );
                    }
                    Ok(DispatchOutcome::ChoicePending) => {
                        // The user has to pick an app before this step can run.
                        // The planned request ends here; the answer launches it.
                        let ended_at = unix_millis();
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            started.elapsed().as_millis(),
                            "awaiting_choice",
                        );
                        return PlanRun {
                            outcome: "awaiting_choice",
                            tools,
                            steps,
                        };
                    }
                    Ok(DispatchOutcome::ApprovalPending { pending, receiver }) => {
                        let approval_id = pending.id;
                        let Some(receiver) = receiver else {
                            failed.insert(step.id.clone());
                            let ended_at = unix_millis();
                            self.log_step(
                                session_id,
                                plan_id,
                                plan_kind,
                                &step,
                                tier,
                                started_at,
                                ended_at,
                                started.elapsed().as_millis(),
                                "error",
                            );
                            continue;
                        };
                        match self
                            .wait_for_approval(pending, receiver, cancellation)
                            .await
                        {
                            ApprovalWait::Approved => {
                                let ended_at = unix_millis();
                                let latency = started.elapsed().as_millis();
                                match self
                                    .confirm_approval(session_id, &tool, approval_id, tier)
                                    .await
                                {
                                    Ok(output) => {
                                        outputs.insert(step.id.clone(), output.clone());
                                        tools.push(tool.clone());
                                        steps.push(FinishedStep {
                                            id: step.id.clone(),
                                            tool: tool.clone(),
                                            output,
                                        });
                                        self.log_step(
                                            session_id,
                                            plan_id,
                                            plan_kind,
                                            &step,
                                            tier,
                                            started_at,
                                            ended_at,
                                            latency,
                                            "approved",
                                        );
                                    }
                                    Err(_) => {
                                        failed.insert(step.id.clone());
                                        self.log_step(
                                            session_id,
                                            plan_id,
                                            plan_kind,
                                            &step,
                                            tier,
                                            started_at,
                                            ended_at,
                                            latency,
                                            "error",
                                        );
                                    }
                                }
                            }
                            ApprovalWait::Rejected => {
                                failed.insert(step.id.clone());
                                self.events.emit(AgentEvent::ToolResult {
                                    session_id,
                                    tool: "approval".to_string(),
                                    display: "Okay, I left it as it was.".to_string(),
                                    undo_id: None,
                                    tier: "approval",
                                });
                                let ended_at = unix_millis();
                                self.log_step(
                                    session_id,
                                    plan_id,
                                    plan_kind,
                                    &step,
                                    tier,
                                    started_at,
                                    ended_at,
                                    started.elapsed().as_millis(),
                                    "rejected",
                                );
                            }
                            ApprovalWait::TimedOut => {
                                failed.insert(step.id.clone());
                                self.events.emit(AgentEvent::Error {
                                    session_id,
                                    message: "That approval expired before it was confirmed."
                                        .into(),
                                    tier,
                                });
                                let ended_at = unix_millis();
                                self.log_step(
                                    session_id,
                                    plan_id,
                                    plan_kind,
                                    &step,
                                    tier,
                                    started_at,
                                    ended_at,
                                    started.elapsed().as_millis(),
                                    "expired",
                                );
                            }
                            ApprovalWait::Cancelled => {
                                let ended_at = unix_millis();
                                self.log_step(
                                    session_id,
                                    plan_id,
                                    plan_kind,
                                    &step,
                                    tier,
                                    started_at,
                                    ended_at,
                                    started.elapsed().as_millis(),
                                    "cancelled",
                                );
                                return PlanRun {
                                    outcome: "cancelled",
                                    tools,
                                    steps,
                                };
                            }
                        }
                    }
                    Err(_) if cancellation.is_cancelled() => {
                        let ended_at = unix_millis();
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            started.elapsed().as_millis(),
                            "cancelled",
                        );
                        return PlanRun {
                            outcome: "cancelled",
                            tools,
                            steps,
                        };
                    }
                    Err(_) => {
                        failed.insert(step.id.clone());
                        let ended_at = unix_millis();
                        self.log_step(
                            session_id,
                            plan_id,
                            plan_kind,
                            &step,
                            tier,
                            started_at,
                            ended_at,
                            started.elapsed().as_millis(),
                            "error",
                        );
                    }
                }
            }
        }

        PlanRun {
            outcome: if failed.is_empty() {
                "dispatched"
            } else {
                "error"
            },
            tools,
            steps,
        }
    }

    async fn wait_for_approval(
        &self,
        pending: PendingApproval,
        receiver: oneshot::Receiver<ApprovalDecision>,
        cancellation: &CancellationToken,
    ) -> ApprovalWait {
        let approval_id = pending.id;
        let timeout = pending.expires_in + Duration::from_secs(1);
        let wait = tokio::time::timeout(timeout, receiver);
        tokio::select! {
            _ = cancellation.cancelled() => {
                let _ = self.executor.cancel(approval_id);
                self.remove_approval(approval_id);
                ApprovalWait::Cancelled
            }
            result = wait => match result {
                Ok(Ok(ApprovalDecision::Approved)) => ApprovalWait::Approved,
                Ok(Ok(ApprovalDecision::Rejected)) => ApprovalWait::Rejected,
                Ok(Err(_)) | Err(_) => {
                    let _ = self.executor.cancel(approval_id);
                    self.remove_approval(approval_id);
                    ApprovalWait::TimedOut
                }
            }
        }
    }

    async fn confirm_approval(
        &self,
        session_id: u64,
        tool: &str,
        approval_id: u64,
        tier: &'static str,
    ) -> Result<StepOutput, String> {
        let executor = Arc::clone(&self.executor);
        let result = tokio::task::spawn_blocking(move || executor.confirm(approval_id)).await;
        self.remove_approval(approval_id);
        match result {
            Ok(Ok(result)) => {
                let display = result.display.clone();
                let display_for_feedback = result.display.clone();
                self.remember_action(tool, &display);
                self.events.emit(AgentEvent::ToolResult {
                    session_id,
                    tool: tool.to_string(),
                    display: result.display,
                    undo_id: result.undo.map(|undo| undo.id),
                    tier,
                });
                // Request feedback for this approved action
                self.events.emit(AgentEvent::ActionFeedbackRequest {
                    session_id,
                    tool: tool.to_string(),
                    display: display_for_feedback,
                    tier,
                });
                Ok(StepOutput {
                    display,
                    context: result.context,
                })
            }
            Ok(Err(error)) => {
                let message = error.to_string();
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: message.clone(),
                    tier,
                });
                Err(message)
            }
            Err(error) => {
                let message = format!("The tool worker stopped unexpectedly: {error}");
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: message.clone(),
                    tier,
                });
                Err(message)
            }
        }
    }

    fn remove_approval(&self, approval_id: u64) {
        if let Ok(mut slots) = self.plan_approvals.lock() {
            slots.remove(&approval_id);
        }
    }

    /// Answer a question or draft without running any tool.
    async fn answer(
        &self,
        session_id: u64,
        transcript: &str,
        tier: &'static str,
        cancellation: &CancellationToken,
    ) -> (&'static str, Option<String>) {
        self.follow_up_answer(session_id, transcript, &[], tier, cancellation)
            .await
    }

    /// Answer using the original request and the output of the steps that ran.
    async fn follow_up_answer(
        &self,
        session_id: u64,
        transcript: &str,
        steps: &[FinishedStep],
        tier: &'static str,
        cancellation: &CancellationToken,
    ) -> (&'static str, Option<String>) {
        if cancellation.is_cancelled() {
            return ("cancelled", None);
        }
        let settings = crate::settings::snapshot();
        if !settings.config.cloud_enabled {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Cloud is off. Turn it on in Settings to answer questions.".into(),
                tier,
            });
            return ("error", None);
        }
        if !settings.llm_configured() {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Add an LLM API key in Settings to answer questions and drafts.".into(),
                tier,
            });
            return ("error", None);
        }
        let Some(provider) = &self.provider else {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "Question and draft responses need an LLM provider. Add an LLM API key in Settings and try again.".into(),
                tier,
            });
            return ("error", None);
        };

        let masked = crate::privacy::mask(transcript);
        if masked.redactions > 0 {
            self.events.emit(AgentEvent::PrivacyMasked {
                session_id,
                redactions: masked.redactions,
            });
        }

        let mut prompt = format!("{}\n\nUser said: {}", self.assistant_context(), masked.text);
        if !steps.is_empty() {
            prompt.push_str("\n\nResults from the steps you just ran (oldest first):\n");
            for step in steps {
                let text = step.output.context.as_deref().unwrap_or(&step.output.display);
                let masked_output = crate::privacy::mask(text);
                if masked_output.redactions > 0 {
                    self.events.emit(AgentEvent::PrivacyMasked {
                        session_id,
                        redactions: masked_output.redactions,
                    });
                }
                prompt.push_str(&format!(
                    "- {} ({}): {}\n",
                    step.id, step.tool, masked_output.text
                ));
            }
            prompt.push_str(
                "\nReply to the user in one or two short sentences. Do not call any tools.",
            );
        }

        let events = Arc::clone(&self.events);
        let mut on_text = move |text: &str| {
            events.emit(AgentEvent::ResponseDelta {
                session_id,
                text: text.to_owned(),
            });
        };
        match provider
            .answer(&prompt, cancellation.clone(), &mut on_text)
            .await
        {
            Ok(text) => {
                if cancellation.is_cancelled() {
                    return ("cancelled", None);
                }
                self.events.emit(AgentEvent::ResponseComplete {
                    session_id,
                    text,
                    tier,
                });
                ("responded", None)
            }
            Err(ProviderError::Cancelled) => ("cancelled", None),
            Err(error) => {
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: format_provider_error(&error),
                    tier,
                });
                ("error", None)
            }
        }
    }

    fn planner_prompt(&self, transcript: &str) -> String {
        let mut tools = String::new();
        for schema in tool_schemas::tools() {
            let name = schema["name"].as_str().unwrap_or("");
            let description = schema["description"].as_str().unwrap_or("");
            let parameters = schema["parameters"].to_string();
            tools.push_str(&format!(
                "- {name}: {description}\n  arguments: {parameters}\n"
            ));
        }

        let mut recent = String::new();
        if let Ok(actions) = self.recent_actions.lock() {
            for action in actions.iter() {
                let masked = crate::privacy::mask(action);
                recent.push_str("- ");
                recent.push_str(&masked.text);
                recent.push('\n');
            }
        }

        let editor_hint = match self.executor.launcher().code_target() {
            Some(editor) => format!(
                "An editor/IDE is available: {editor}. When the user asks for code, a program, a script, a function or a table and does not name a different app, put the complete generated content in \"keyboard.type\" with \"app\": \"{editor}\". Do not answer with the code on screen while an editor is open."
            ),
            None => "No editor/IDE is detected. If the user asks for code and names no app, use \"answer\" and say that opening an editor (for example VS Code) lets Island write it straight into the file.".to_string(),
        };

        format!(
            "You are Island's planner, running on Windows. Turn the user's request into the smallest safe plan.\n\
             Return ONLY one JSON object. Do not use Markdown. Do not add commentary.\n\
             \n\
             Choose exactly one action:\n\
             - \"single_tool\": one tool call. Use \"tool\" and \"args\".\n\
             - \"multi_step\": a small dependency graph. Use \"steps\" and optionally \"respond\".\n\
             - \"answer\": answer directly with \"answer\" when no tool is needed.\n\
             - \"clarify\": ask one short question with \"question\" when the request is ambiguous.\n\
             \n\
             Plan rules:\n\
             - At most {max_steps} steps.\n\
             - At most {max_depth} levels of dependency. A step may depend only on root steps, never on another dependent step.\n\
             - Every step has an id, a tool, an args object, and a depends_on array.\n\
             - Every field from the tool schema must be present in args; use null for an optional value you do not have.\n\
             - A dependent step may use \"{{{{s1}}}}\" for step s1's text result, \"{{{{s1.display}}}}\" for its short pill line, or \"{{{{s1.context}}}}\" for its full text.\n\
             - Use \"respond\": true when the user needs a short answer after the steps, such as a summary of clipboard or screen text.\n\
             - Never invent a tool, a file path, or a shell command.\n\
             - \"app.launch\" is strictly for desktop apps (e.g. \"notepad\", \"spotify\", \"chrome\"). Never pass search queries, sentences, or questions into \"app.launch\".\n\
             - For web searches (flights, queries, questions requiring browsing), use \"search.web\" with the search query.\n\
             - To read or scrape the page that is open, use \"browser.read_page\"; to move it, use \"browser.scroll\"; to follow a link, use \"browser.click\" with its visible text.\n\
             - For \"search for X and read/scrape the results\", use search.web then browser.read_page with depends_on, and set \"respond\": true.\n\
             - When the user asks to write code, a program, a table or a script into an app (for example \"write a table of 12 in python in the focused vscode app\"), generate the complete content yourself and put it in \"keyboard.type\" text with that app. Never type the instruction itself.\n\
             - Writing code, a program, a script or a table without naming an app is still a writing request: send it to the available editor with \"keyboard.type\", not to \"answer\".\n\
             - For questions, conversation, or queries needing no local tool, use \"answer\".\n\
             - If the request needs more than {max_steps} steps or deeper than {max_depth}, choose clarify instead.\n\
             \n\
             Step shape: {{\"id\":\"s1\",\"tool\":\"clipboard.read\",\"args\":{{}},\"depends_on\":[]}}\n\
             Single tool shape: {{\"action\":\"single_tool\",\"tool\":\"app.launch\",\"args\":{{\"app\":\"notepad\"}}}}\n\
             Multi-step shape: {{\"action\":\"multi_step\",\"respond\":true,\"steps\":[...]}}\n\
             \n\
             {editor_hint}\n\
             \n\
             Available tools:\n{tools}\n\
             Recent actions in this conversation (oldest first):\n{recent}\n\
             User said: {transcript}",
            max_steps = plan::MAX_STEPS,
            max_depth = plan::MAX_DEPTH,
            editor_hint = editor_hint,
            tools = tools,
            recent = recent,
            transcript = transcript,
        )
    }

    async fn dispatch(
        &self,
        session_id: u64,
        decision: DispatchDecision,
        tier: &'static str,
        cancellation: &CancellationToken,
        pause_for_approval: bool,
    ) -> Result<DispatchOutcome, String> {
        if cancellation.is_cancelled() {
            return Err("cancelled".into());
        }
        if let Err(message) = self.registry.validate(&decision) {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: message.clone(),
                tier,
            });
            return Err(message);
        }
        let tool = decision.tool.clone();

        // Handle app.launch disambiguation before executing.
        if tool == "app.launch" {
            return self.dispatch_app_launch(session_id, decision, tier, cancellation, pause_for_approval).await;
        }

        self.events.emit(AgentEvent::Acting {
            session_id,
            tool: tool.clone(),
            tier,
        });
        let executor = Arc::clone(&self.executor);
        let dispatch_cancellation = cancellation.clone();
        let result = tokio::task::spawn_blocking(move || {
            std::panic::catch_unwind(AssertUnwindSafe(|| {
                executor.dispatch_with_cancellation(&decision, &dispatch_cancellation)
            }))
        })
        .await;
        if cancellation.is_cancelled() {
            // A tool already in progress is allowed to finish. Its result is
            // intentionally discarded after Esc so it is never fed back or shown.
            return Err("cancelled".into());
        }
        match result {
            Ok(Ok(Ok(Some(Outcome::Done(result))))) => {
                let display = result.display.clone();
                let display_for_feedback = result.display.clone();
                self.remember_action(&tool, &display);
                self.events.emit(AgentEvent::ToolResult {
                    session_id,
                    tool: tool.clone(),
                    display: result.display,
                    undo_id: result.undo.map(|undo| undo.id),
                    tier,
                });
                // Request feedback for this action ("Was this right?")
                self.events.emit(AgentEvent::ActionFeedbackRequest {
                    session_id,
                    tool: tool.clone(),
                    display: display_for_feedback,
                    tier,
                });
                Ok(DispatchOutcome::Done(ToolOutcome {
                    display,
                    context: result.context,
                }))
            }
            Ok(Ok(Ok(Some(Outcome::ApprovalPending(pending))))) => {
                let summary = pending.summary.clone();
                let tool_name = pending.tool.to_owned();
                let approval_id = pending.id;
                let expires_in_ms = pending.expires_in.as_millis().min(u128::from(u64::MAX)) as u64;
                let receiver = if pause_for_approval {
                    let (sender, receiver) = oneshot::channel();
                    if let Ok(mut slots) = self.plan_approvals.lock() {
                        slots.insert(approval_id, ApprovalSlot::Waiting(sender));
                    }
                    Some(receiver)
                } else {
                    None
                };
                self.events.emit(AgentEvent::ApprovalPending {
                    session_id,
                    approval_id,
                    tool: tool_name,
                    summary,
                    expires_in_ms,
                    tier,
                });
                Ok(DispatchOutcome::ApprovalPending { pending, receiver })
            }
            Ok(Ok(Ok(None))) => Err("cancelled".into()),
            Ok(Ok(Err(error))) => self.emit_dispatch_error(session_id, error, tier),
            Ok(Err(_panic)) => {
                let message = "The tool failed unexpectedly. Please try again.".to_string();
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: message.clone(),
                    tier,
                });
                Err(message)
            }
            Err(error) => {
                let message = format!("The tool worker stopped unexpectedly: {error}");
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: message.clone(),
                    tier,
                });
                Err(message)
            }
        }
    }

    /// Handle app.launch with potential disambiguation.
    async fn dispatch_app_launch(
        &self,
        session_id: u64,
        decision: DispatchDecision,
        tier: &'static str,
        cancellation: &CancellationToken,
        pause_for_approval: bool,
    ) -> Result<DispatchOutcome, String> {
        let app_name = decision
            .args
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // Check if the app name needs disambiguation.
        let launcher = self.executor.launcher();
        let resolve_result = match launcher.resolve_or_disambiguate(&app_name) {
            Ok(result) => result,
            Err(error) => {
                self.events.emit(AgentEvent::Error {
                    session_id,
                    message: error.to_string(),
                    tier,
                });
                return Err(error.to_string());
            }
        };

        match resolve_result {
            crate::tools::app_launch::ResolveResult::Resolved(target) => {
                // Clear winner: launch directly by updating the decision args with the
                // canonical name and proceeding to normal dispatch.
                let canonical_name = target.key();
                let mut new_decision = decision;
                new_decision.args["app"] = Value::String(canonical_name);
                self.events.emit(AgentEvent::Acting {
                    session_id,
                    tool: "app.launch".to_string(),
                    tier,
                });
                let executor = Arc::clone(&self.executor);
                let dispatch_cancellation = cancellation.clone();
                let result = tokio::task::spawn_blocking(move || {
                    std::panic::catch_unwind(AssertUnwindSafe(|| {
                        executor.dispatch_with_cancellation(&new_decision, &dispatch_cancellation)
                    }))
                })
                .await;
                if cancellation.is_cancelled() {
                    return Err("cancelled".into());
                }
                match result {
                    Ok(Ok(Ok(Some(Outcome::Done(result))))) => {
                        let display = result.display.clone();
                        self.remember_action("app.launch", &display);
                        self.events.emit(AgentEvent::ToolResult {
                            session_id,
                            tool: "app.launch".to_string(),
                            display: result.display,
                            undo_id: result.undo.map(|undo| undo.id),
                            tier,
                        });
                        Ok(DispatchOutcome::Done(ToolOutcome {
                            display,
                            context: result.context,
                        }))
                    }
                    Ok(Ok(Ok(Some(Outcome::ApprovalPending(pending))))) => {
                        let summary = pending.summary.clone();
                        let tool_name = pending.tool.to_owned();
                        let approval_id = pending.id;
                        let expires_in_ms = pending.expires_in.as_millis().min(u128::from(u64::MAX)) as u64;
                        let receiver = if pause_for_approval {
                            let (sender, receiver) = oneshot::channel();
                            if let Ok(mut slots) = self.plan_approvals.lock() {
                                slots.insert(approval_id, ApprovalSlot::Waiting(sender));
                            }
                            Some(receiver)
                        } else {
                            None
                        };
                        self.events.emit(AgentEvent::ApprovalPending {
                            session_id,
                            approval_id,
                            tool: tool_name,
                            summary,
                            expires_in_ms,
                            tier,
                        });
                        Ok(DispatchOutcome::ApprovalPending { pending, receiver })
                    }
                    Ok(Ok(Ok(None))) => Err("cancelled".into()),
                    Ok(Ok(Err(error))) => self.emit_dispatch_error(session_id, error, tier),
                    Ok(Err(_panic)) => {
                        let message = "The tool failed unexpectedly. Please try again.".to_string();
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: message.clone(),
                            tier,
                        });
                        Err(message)
                    }
                    Err(error) => {
                        let message = format!("The tool worker stopped unexpectedly: {error}");
                        self.events.emit(AgentEvent::Error {
                            session_id,
                            message: message.clone(),
                            tier,
                        });
                        Err(message)
                    }
                }
            }
            crate::tools::app_launch::ResolveResult::Disambiguation { query, candidates } => {
                // Ambiguous: show the list and remember it. The command stops
                // here; the spoken (or tapped) answer launches the app.
                let expires_in_ms = CHOICE_TTL.as_millis() as u64;
                let orchestrator_candidates: Vec<AppDisambiguationCandidate> = candidates
                    .iter()
                    .map(|c| AppDisambiguationCandidate {
                        name: c.name.clone(),
                        source: c.source,
                        last_used: c.last_used,
                        use_count: c.use_count,
                    })
                    .collect();
                let disambiguation_id = self.remember_choice(
                    query.clone(),
                    candidates.iter().map(|c| c.name.clone()).collect(),
                    tier,
                );

                self.events.emit(AgentEvent::AppDisambiguation {
                    session_id,
                    disambiguation_id,
                    query,
                    candidates: orchestrator_candidates,
                    expires_in_ms,
                    tier,
                });
                Ok(DispatchOutcome::ChoicePending)
            }
        }
    }

    fn emit_dispatch_error(
        &self,
        session_id: u64,
        error: ExecError,
        tier: &'static str,
    ) -> Result<DispatchOutcome, String> {
        let message = error.to_string();
        self.events.emit(AgentEvent::Error {
            session_id,
            message: message.clone(),
            tier,
        });
        Err(message)
    }

    /// The user approved a held action. If a plan is waiting on it, hand the
    /// decision to the plan task, which runs the tool and logs the step.
    pub fn approve(&self, session_id: u64, approval_id: u64) {
        if self.resolve_plan_approval(approval_id, ApprovalDecision::Approved) {
            return;
        }
        match self.executor.confirm(approval_id) {
            Ok(result) => {
                let display = result.display.clone();
                self.remember_action("approved action", &display);
                self.events.emit(AgentEvent::ToolResult {
                    session_id,
                    tool: "approval".to_string(),
                    display: result.display,
                    undo_id: result.undo.map(|undo| undo.id),
                    tier: "approval",
                });
            }
            Err(error) => self.events.emit(AgentEvent::Error {
                session_id,
                message: error.to_string(),
                tier: "approval",
            }),
        }
    }

    /// The user dismissed a held action. If a plan is waiting on it, the plan
    /// task reports the rejection; otherwise nothing runs.
    pub fn reject(&self, session_id: u64, approval_id: u64) {
        if self.resolve_plan_approval(approval_id, ApprovalDecision::Rejected) {
            return;
        }
        match self.executor.cancel(approval_id) {
            Ok(()) => self.events.emit(AgentEvent::ToolResult {
                session_id,
                tool: "approval".to_string(),
                display: "Okay, I left it as it was.".to_string(),
                undo_id: None,
                tier: "approval",
            }),
            Err(error) => self.events.emit(AgentEvent::Error {
                session_id,
                message: error.to_string(),
                tier: "approval",
            }),
        }
    }

    /// The user tapped an app in the disambiguation card.
    pub fn select_app(&self, session_id: u64, disambiguation_id: u64, index: usize) {
        let Some(pending) = self.take_choice(disambiguation_id) else {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "That app selection has expired.".into(),
                tier: "disambiguation",
            });
            return;
        };
        let Some(name) = pending.candidates.get(index) else {
            self.events.emit(AgentEvent::Error {
                session_id,
                message: "That app is no longer in the list.".into(),
                tier: "disambiguation",
            });
            return;
        };
        self.events.emit(AgentEvent::Acting {
            session_id,
            tool: "app.launch".to_string(),
            tier: pending.tier,
        });
        let result = self.executor.launcher().launch_candidate(&pending.query, index);
        self.report_choice_result(session_id, name, pending.tier, result);
    }

    /// The user cancelled the disambiguation prompt.
    pub fn cancel_disambiguation(&self, session_id: u64, disambiguation_id: u64) {
        self.take_choice(disambiguation_id);
        self.events.emit(AgentEvent::ToolResult {
            session_id,
            tool: "disambiguation".to_string(),
            display: "Okay, I won't open anything.".to_string(),
            undo_id: None,
            tier: "disambiguation",
        });
    }

    /// The open disambiguation prompt, if there is one and it has not expired.
    fn pending_choice(&self) -> Option<PendingAppChoice> {
        let Ok(mut slots) = self.disambiguations.lock() else {
            return None;
        };
        slots.retain(|_, slot| slot.created.elapsed() < CHOICE_TTL);
        slots.values().next().cloned()
    }

    fn remember_choice(&self, query: String, candidates: Vec<String>, tier: &'static str) -> u64 {
        let id = next_disambiguation_id();
        if let Ok(mut slots) = self.disambiguations.lock() {
            slots.retain(|_, slot| slot.created.elapsed() < CHOICE_TTL);
            slots.insert(
                id,
                PendingAppChoice {
                    id,
                    query,
                    candidates,
                    created: Instant::now(),
                    tier,
                },
            );
        }
        id
    }

    fn take_choice(&self, disambiguation_id: u64) -> Option<PendingAppChoice> {
        let Ok(mut slots) = self.disambiguations.lock() else {
            return None;
        };
        let pending = slots.remove(&disambiguation_id)?;
        if pending.created.elapsed() >= CHOICE_TTL {
            return None;
        }
        Some(pending)
    }

    /// Show the result of a launch that answered a "which app?" prompt.
    fn report_choice_result(
        &self,
        session_id: u64,
        name: &str,
        tier: &'static str,
        result: Result<crate::tools::ToolResult, crate::tools::ToolError>,
    ) {
        match result {
            Ok(result) => {
                let display = result.display.clone();
                let display_for_feedback = result.display.clone();
                self.remember_action("app.launch", &display);
                self.events.emit(AgentEvent::ToolResult {
                    session_id,
                    tool: "app.launch".to_string(),
                    display: result.display,
                    undo_id: result.undo.map(|undo| undo.id),
                    tier,
                });
                self.events.emit(AgentEvent::ActionFeedbackRequest {
                    session_id,
                    tool: "app.launch".to_string(),
                    display: display_for_feedback,
                    tier,
                });
            }
            Err(error) => self.events.emit(AgentEvent::Error {
                session_id,
                message: format!("I couldn't open {name}: {error}"),
                tier,
            }),
        }
    }

    fn resolve_plan_approval(&self, approval_id: u64, decision: ApprovalDecision) -> bool {
        let Ok(mut slots) = self.plan_approvals.lock() else {
            return false;
        };
        let Some(slot) = slots.get_mut(&approval_id) else {
            return false;
        };
        match slot {
            ApprovalSlot::Waiting(_) => {
                let waiting = std::mem::replace(slot, ApprovalSlot::Resolved);
                if let ApprovalSlot::Waiting(sender) = waiting {
                    let _ = sender.send(decision);
                }
                true
            }
            // A second click after the plan was already resumed must not fall
            // through to the legacy path and run the same tool twice.
            ApprovalSlot::Resolved => true,
        }
    }

    fn clarify(&self, session_id: u64, message: String, tier: &'static str) {
        self.events.emit(AgentEvent::Clarify {
            session_id,
            message,
            tier,
        });
    }

    fn log_step(
        &self,
        session_id: u64,
        plan_id: u64,
        plan_kind: &'static str,
        step: &PlanStep,
        tier: &'static str,
        started_at_ms: u128,
        ended_at_ms: u128,
        latency_ms: u128,
        outcome: &'static str,
    ) {
        let record = StepRecord {
            session_id,
            plan_id,
            plan_kind,
            step_id: step.id.clone(),
            tool: step.tool.clone(),
            started_at_ms,
            ended_at_ms,
            latency_ms,
            outcome,
            tier,
        };
        if let Err(error) = self.steps.record(&record) {
            eprintln!("[agent] failed to write plan step log: {error}");
        }
    }

    /// Keep a short memory of completed actions. The LLM sees this so a
    /// follow-up in the same conversation can build on what just happened.
    fn remember_action(&self, tool: &str, display: &str) {
        if let Ok(mut actions) = self.recent_actions.lock() {
            actions.push(format!("{tool}: {display}"));
            if actions.len() > 8 {
                actions.remove(0);
            }
        }
    }

    /// Instructions and recent actions prepended to every LLM request.
    /// The action lines are masked as they are read, because a typed line can
    /// contain the same personal details as the transcript.
    fn assistant_context(&self) -> String {
        let mut preamble = String::from(
            "You are Island, a concise desktop assistant running on Windows.\n\
             Behave like a real assistant:\n\
             - Continue the current task. If the user refers to an app that is already open, or says \"it\", \"that\" or \"the opened app\", use keyboard.type with that app. Never open a second copy.\n\
             - To close an app use app.close. To close a browser tab use browser.close_tab.\n\
             - To remove or cancel a timer use timer.cancel with id null.\n\
             - For Microsoft Excel use excel.open to create or focus a workbook. Use excel.write to put data in a sheet: send tab-separated columns and newline-separated rows, optionally with start_cell (A1 form) and sheet. Never use keyboard.type for Excel, and never write formulas.\n\
             - Do not repeat the user's command. Reply with one or two short sentences, and keep answers natural and specific.\n",
        );
        let actions = self
            .recent_actions
            .lock()
            .map(|actions| actions.clone())
            .unwrap_or_default();
        if !actions.is_empty() {
            preamble.push_str("\nRecent actions in this conversation (oldest first):\n");
            for action in actions {
                let masked = crate::privacy::mask(&action);
                preamble.push_str("- ");
                preamble.push_str(&masked.text);
                preamble.push('\n');
            }
        }
        preamble
    }
}

fn single_step_plan(tool: String, args: Value) -> Plan {
    Plan {
        steps: vec![PlanStep {
            id: "s1".to_string(),
            tool,
            args,
            depends_on: Vec::new(),
        }],
        respond: false,
    }
}

/// Questions that need local text are sent to the planner, which can call
/// `clipboard.read` or `screen.read_text` before answering.
fn needs_local_context(transcript: &str) -> bool {
    let normalized = transcript.to_lowercase();
    [
        "clipboard",
        "copied",
        "copy of",
        "on my screen",
        "this screen",
        "this page",
        "this email",
        "the email",
        "this document",
        "the document",
        "this window",
        "the window",
    ]
    .iter()
    .any(|phrase| normalized.contains(phrase))
}

fn decision_from_classification(classification: &Classification) -> Result<Option<DispatchDecision>, String> {
    match classification.intent {
        Intent::NotesCreate if classification.slots.text.is_none() => {
            return Err("What would you like me to save as a note?".into());
        }
        Intent::ClipboardSet if classification.slots.text.is_none() => {
            return Err("What text would you like me to copy?".into());
        }
        Intent::AppLaunch if classification.slots.app.is_none() => {
            return Err("Which app should I open?".into());
        }
        Intent::TimerSet if classification.slots.timer_minutes.is_none() => {
            return Err("How many minutes should I set the timer for?".into());
        }
        _ => {}
    }
    let (tool, args) = match classification.intent {
        Intent::NotesCreate => ("notes.create", json!({ "text": classification.slots.text })),
        Intent::NotesDelete => ("notes.delete", json!({ "id": null })),
        Intent::ClipboardSet => ("clipboard.set", json!({ "text": classification.slots.text })),
        Intent::AppLaunch => ("app.launch", json!({ "app": classification.slots.app })),
        Intent::TimerSet => ("timer.set", json!({ "minutes": classification.slots.timer_minutes, "label": null })),
        Intent::TimerCancel => ("timer.cancel", json!({ "id": null })),
        Intent::GeneralQuery | Intent::Draft | Intent::Summarize => return Ok(None),
        Intent::Clarify => return Err("I didn’t quite catch that. Could you rephrase it or tell me what you’d like me to do?".into()),
    };
    Ok(Some(DispatchDecision {
        tool: tool.to_owned(),
        args,
        matched: classification.transcript.clone(),
    }))
}

fn format_provider_error(error: &ProviderError) -> String {
    match error {
        ProviderError::Cancelled => "Request cancelled.".into(),
        ProviderError::HttpStatus { status, body } if body.is_empty() => {
            format!("The LLM provider returned HTTP {status}.")
        }
        ProviderError::HttpStatus { status, body } => {
            let masked = crate::privacy::mask(body);
            format!(
                "The LLM provider returned HTTP {status}: {}",
                crate::tools::preview(masked.text.trim(), 200)
            )
        }
        ProviderError::Request(message) if message.contains("Cloud is disabled") => {
            "Cloud answers are turned off. Turn them on in Settings.".into()
        }
        ProviderError::Request(message) if message.contains("No LLM API key") => {
            "No LLM API key is set. Add one in Settings.".into()
        }
        ProviderError::Request(message) => {
            let masked = crate::privacy::mask(message);
            format!(
                "I couldn’t reach the LLM provider. Check your connection and try again. ({})",
                crate::tools::preview(masked.text.trim(), 160)
            )
        }
        ProviderError::InvalidResponse(message) => {
            let masked = crate::privacy::mask(message);
            format!(
                "The LLM provider returned an invalid response: {}",
                crate::tools::preview(masked.text.trim(), 160)
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_spoken_choice, DisambiguationChoice};

    fn candidates() -> Vec<String> {
        vec![
            "Antigravity".to_string(),
            "Antigravity IDE".to_string(),
            "Freebuff".to_string(),
        ]
    }

    fn selected(transcript: &str) -> Option<usize> {
        match parse_spoken_choice(transcript, &candidates())? {
            DisambiguationChoice::Selected(index) => Some(index),
            DisambiguationChoice::Cancelled => None,
        }
    }

    #[test]
    fn a_spoken_number_picks_the_same_prompt() {
        assert_eq!(selected("one"), Some(0));
        assert_eq!(selected("choice number one"), Some(0));
        assert_eq!(selected("the second one"), Some(1));
        assert_eq!(selected("number two"), Some(1));
        assert_eq!(selected("3"), Some(2));
    }

    #[test]
    fn a_candidate_name_picks_its_row() {
        assert_eq!(selected("Antigravity IDE"), Some(1));
        assert_eq!(selected("the anti-gravity one"), Some(0));
        assert_eq!(selected("freebuff"), Some(2));
    }

    #[test]
    fn a_spoken_cancel_resolves_the_prompt() {
        assert!(matches!(
            parse_spoken_choice("never mind", &candidates()),
            Some(DisambiguationChoice::Cancelled)
        ));
        assert!(matches!(
            parse_spoken_choice("cancel", &candidates()),
            Some(DisambiguationChoice::Cancelled)
        ));
    }

    #[test]
    fn an_unrelated_utterance_starts_a_new_command() {
        assert!(parse_spoken_choice("open notepad", &candidates()).is_none());
        assert!(parse_spoken_choice("number nine", &candidates()).is_none());
    }
}
