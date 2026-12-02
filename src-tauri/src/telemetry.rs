//! Local telemetry: per-stage latency, command success/failure, router hit rate.
//!
//! All data stays on the machine. Nothing is uploaded without explicit opt-in.
//! Data is written to `%LOCALAPPDATA%\Island\logs\telemetry.jsonl`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::data_directory;

/// Latency budget configuration (target p50 in milliseconds).
/// These are the Phase 4 targets from the spec.
pub const LATENCY_BUDGETS: &[(&str, u128)] = &[
    ("stt", 300),         // STT final transcript ≤ 300 ms after release
    ("router", 5),        // Deterministic router < 5 ms
    ("classifier", 200),  // Cheap classifier ≤ 200 ms
    ("planner", 600),     // Planner (only on multi_step) ≤ 600 ms
    ("tool", 300),        // Tool execution (local) ≤ 300 ms
    ("total", 1800),      // Total ≤ 1.8 s p50
];

/// Minimum acceptable router hit rate (percentage).
pub const MIN_ROUTER_HIT_RATE: f64 = 60.0;

/// A single telemetry event, written as one JSON line.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TelemetryEvent {
    /// Stage timing: STT, router, planner, tool, total
    StageTiming {
        session_id: u64,
        stage: Stage,
        duration_ms: u128,
    },
    /// Command completed (success or failure)
    CommandResult {
        session_id: u64,
        command: String,
        success: bool,
        error: Option<String>,
    },
    /// Router decision: which tier handled the request
    RouterHit {
        session_id: u64,
        tier: Tier,
        tool: Option<String>,
    },
    /// Budget check result
    BudgetCheck {
        stage: String,
        duration_ms: u128,
        budget_ms: u128,
        exceeded: bool,
    },
}

/// Processing stage for timing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Stt,
    Router,
    Classifier,
    Planner,
    Tool,
    Total,
}

/// Tier that handled the request.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Rules,
    Classifier,
    Planner,
}

/// Latency percentile sample for a stage (uses reservoir sampling for memory efficiency).
#[derive(Debug, Clone, Default, Serialize)]
struct LatencySamples {
    samples: Vec<u128>,
    capacity: usize,
}

impl LatencySamples {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            samples: Vec::with_capacity(capacity),
            capacity,
        }
    }

    fn add(&mut self, value: u128) {
        if self.samples.len() < self.capacity {
            self.samples.push(value);
        } else {
            // Reservoir sampling: replace a random existing sample
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut hasher = DefaultHasher::new();
            value.hash(&mut hasher);
            let idx = (hasher.finish() as usize) % self.capacity;
            self.samples[idx] = value;
        }
    }

    fn percentile(&self, p: f64) -> Option<u128> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted = self.samples.clone();
        sorted.sort_unstable();
        // Use linear interpolation for percentiles (similar to numpy percentile)
        // For p50 with 100 elements: idx = 0.5 * 99 = 49.5 -> floor to 49
        let idx_f = (p / 100.0) * (sorted.len() - 1) as f64;
        let idx = idx_f.floor() as usize;
        Some(sorted[idx.min(sorted.len() - 1)])
    }
}

/// Aggregated metrics for the diagnostics panel.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TelemetryMetrics {
    /// Total commands processed
    pub total_commands: u64,
    /// Successful commands
    pub successful_commands: u64,
    /// Failed commands
    pub failed_commands: u64,
    /// Average latency per stage (ms)
    pub avg_latency_ms: HashMap<String, f64>,
    /// p50 latency per stage (ms)
    pub p50_latency_ms: HashMap<String, u128>,
    /// p95 latency per stage (ms)
    pub p95_latency_ms: HashMap<String, u128>,
    /// Router hit rate per tier
    pub router_hits: HashMap<String, u64>,
    /// Commands by tool
    pub commands_by_tool: HashMap<String, u64>,
    /// Budget status per stage
    pub budget_status: HashMap<String, BudgetStatus>,
    /// Overall router hit rate percentage
    pub router_hit_rate: f64,
}

/// Budget status for a stage.
#[derive(Debug, Clone, Serialize)]
pub struct BudgetStatus {
    pub stage: String,
    pub budget_ms: u128,
    pub p50_ms: Option<u128>,
    pub p95_ms: Option<u128>,
    pub exceeded: bool,
    pub severity: BudgetSeverity,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum BudgetSeverity {
    Ok,
    Warning,  // p50 within budget but p95 exceeded
    Critical, // p50 exceeded
}

/// Telemetry writer: appends JSON lines to a file.
pub struct Telemetry {
    file: Arc<Mutex<std::io::BufWriter<std::fs::File>>>,
    /// In-memory metrics for the diagnostics panel.
    metrics: Arc<Mutex<TelemetryMetrics>>,
    /// Track stage start times for the current session.
    stage_starts: Arc<Mutex<HashMap<(u64, Stage), Instant>>>,
    /// Latency samples for percentile calculation (reservoir sampling).
    latency_samples: Arc<Mutex<HashMap<String, LatencySamples>>>,
}

impl Telemetry {
    /// Open the telemetry log file.
    pub fn open() -> std::io::Result<Self> {
        let log_dir = data_directory()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?
            .join("logs");
        std::fs::create_dir_all(&log_dir)?;
        let path = log_dir.join("telemetry.jsonl");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        Ok(Self {
            file: Arc::new(Mutex::new(std::io::BufWriter::new(file))),
            metrics: Arc::new(Mutex::new(TelemetryMetrics::default())),
            stage_starts: Arc::new(Mutex::new(HashMap::new())),
            latency_samples: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Mark the start of a stage for a session.
    pub fn start_stage(&self, session_id: u64, stage: Stage) {
        let mut starts = self.stage_starts.lock().unwrap();
        starts.insert((session_id, stage), Instant::now());
    }

    /// Record a stage timing.
    pub fn record_stage_timing(&self, session_id: u64, stage: Stage, duration_ms: u128) {
        self.write_event(&TelemetryEvent::StageTiming {
            session_id,
            stage,
            duration_ms,
        });

        // Update in-memory metrics
        let mut metrics = self.metrics.lock().unwrap();
        let key = format!("{:?}", stage).to_lowercase();
        let total = metrics.total_commands as f64;
        let entry = metrics.avg_latency_ms.entry(key.clone()).or_insert(0.0);
        // Running average
        *entry = (*entry * total + duration_ms as f64) / (total + 1.0);

        // Add to latency samples for percentile calculation
        let mut samples = self.latency_samples.lock().unwrap();
        let sample = samples
            .entry(key.clone())
            .or_insert_with(|| LatencySamples::with_capacity(1000));
        sample.add(duration_ms);

        // Update percentiles
        if let Some(p50) = sample.percentile(50.0) {
            metrics.p50_latency_ms.insert(key.clone(), p50);
        }
        if let Some(p95) = sample.percentile(95.0) {
            metrics.p95_latency_ms.insert(key.clone(), p95);
        }

        // Update budget status
        self.update_budget_status(&mut metrics, &key);
    }

    /// Update budget status for a stage.
    fn update_budget_status(&self, metrics: &mut TelemetryMetrics, stage_key: &str) {
        let budget_ms = LATENCY_BUDGETS
            .iter()
            .find(|(name, _)| *name == stage_key)
            .map(|(_, budget)| *budget);

        if let Some(budget_ms) = budget_ms {
            let p50 = metrics.p50_latency_ms.get(stage_key).copied();
            let p95 = metrics.p95_latency_ms.get(stage_key).copied();

            let exceeded = p50.map_or(false, |p| p > budget_ms);
            let severity = if exceeded {
                BudgetSeverity::Critical
            } else if p95.map_or(false, |p| p > budget_ms) {
                BudgetSeverity::Warning
            } else {
                BudgetSeverity::Ok
            };

            metrics.budget_status.insert(
                stage_key.to_string(),
                BudgetStatus {
                    stage: stage_key.to_string(),
                    budget_ms,
                    p50_ms: p50,
                    p95_ms: p95,
                    exceeded,
                    severity,
                },
            );
        }
    }

    /// Record a command result.
    pub fn record_command_result(&self, session_id: u64, command: String, success: bool, error: Option<String>) {
        self.write_event(&TelemetryEvent::CommandResult {
            session_id,
            command: command.clone(),
            success,
            error,
        });

        let mut metrics = self.metrics.lock().unwrap();
        metrics.total_commands += 1;
        if success {
            metrics.successful_commands += 1;
        } else {
            metrics.failed_commands += 1;
        }
        *metrics.commands_by_tool.entry(command).or_insert(0) += 1;

        // Update router hit rate
        self.update_router_hit_rate(&mut metrics);
    }

    /// Update router hit rate.
    fn update_router_hit_rate(&self, metrics: &mut TelemetryMetrics) {
        let total_hits: u64 = metrics.router_hits.values().sum();
        if total_hits > 0 {
            let rules_hits = *metrics.router_hits.get("rules").unwrap_or(&0);
            metrics.router_hit_rate = (rules_hits as f64 / total_hits as f64) * 100.0;
        }
    }

    /// Record a router hit.
    pub fn record_router_hit(&self, session_id: u64, tier: Tier, tool: Option<String>) {
        self.write_event(&TelemetryEvent::RouterHit {
            session_id,
            tier,
            tool,
        });

        let mut metrics = self.metrics.lock().unwrap();
        let key = format!("{:?}", tier).to_lowercase();
        *metrics.router_hits.entry(key).or_insert(0) += 1;

        // Update router hit rate
        self.update_router_hit_rate(&mut metrics);
    }

    /// Get current metrics for the diagnostics panel.
    pub fn get_metrics(&self) -> TelemetryMetrics {
        self.metrics.lock().unwrap().clone()
    }

    fn write_event(&self, event: &TelemetryEvent) {
        // Add timestamp
        if let Ok(json) = serde_json::to_value(event) {
            let mut obj = json.as_object().cloned().unwrap_or_default();
            obj.insert(
                "timestamp".to_string(),
                Value::String(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis().to_string())
                        .unwrap_or_default(),
                ),
            );
            if let Ok(line) = serde_json::to_string(&obj) {
                if let Ok(mut file) = self.file.lock() {
                    use std::io::Write;
                    let _ = writeln!(file, "{}", line);
                    let _ = file.flush();
                }
            }
        }
    }
}

/// Convenience timer that records stage duration on drop.
pub struct StageTimer {
    telemetry: Arc<Telemetry>,
    session_id: u64,
    stage: Stage,
    started: Instant,
}

impl StageTimer {
    pub fn new(telemetry: Arc<Telemetry>, session_id: u64, stage: Stage) -> Self {
        telemetry.start_stage(session_id, stage);
        Self {
            telemetry,
            session_id,
            stage,
            started: Instant::now(),
        }
    }
}

impl Drop for StageTimer {
    fn drop(&mut self) {
        let duration = self.started.elapsed().as_millis();
        self.telemetry.record_stage_timing(self.session_id, self.stage, duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_timer_records_duration() {
        let telemetry = Arc::new(Telemetry::open().unwrap());
        let session_id = 1;

        {
            let _timer = StageTimer::new(Arc::clone(&telemetry), session_id, Stage::Stt);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let metrics = telemetry.get_metrics();
        assert!(metrics.avg_latency_ms.get("stt").unwrap() >= &10.0);
    }

    #[test]
    fn command_result_updates_metrics() {
        let telemetry = Telemetry::open().unwrap();
        let session_id = 2;

        telemetry.record_command_result(session_id, "notes.create".into(), true, None);
        telemetry.record_command_result(session_id, "notes.create".into(), false, Some("error".into()));

        let metrics = telemetry.get_metrics();
        assert_eq!(metrics.total_commands, 2);
        assert_eq!(metrics.successful_commands, 1);
        assert_eq!(metrics.failed_commands, 1);
        assert_eq!(metrics.commands_by_tool.get("notes.create"), Some(&2));
    }

    #[test]
    fn router_hit_records_tier() {
        let telemetry = Telemetry::open().unwrap();
        let session_id = 3;

        telemetry.record_router_hit(session_id, Tier::Rules, Some("app.launch".into()));
        telemetry.record_router_hit(session_id, Tier::Classifier, Some("timer.set".into()));

        let metrics = telemetry.get_metrics();
        assert_eq!(metrics.router_hits.get("rules"), Some(&1));
        assert_eq!(metrics.router_hits.get("classifier"), Some(&1));
    }

    #[test]
    fn budget_status_tracks_exceeded() {
        let telemetry = Telemetry::open().unwrap();
        let session_id = 4;

        // Simulate a slow router (exceeds 5ms budget)
        telemetry.record_stage_timing(session_id, Stage::Router, 100);

        let metrics = telemetry.get_metrics();
        let status = metrics.budget_status.get("router").unwrap();
        assert!(status.exceeded);
        assert_eq!(status.severity, BudgetSeverity::Critical);
    }

    #[test]
    fn budget_status_warning_on_p95() {
        let telemetry = Telemetry::open().unwrap();
        let session_id = 5;

        // Add samples: p50 within budget, p95 exceeds
        for i in 1..100 {
            if i <= 50 {
                telemetry.record_stage_timing(session_id, Stage::Classifier, 50); // p50 ~ 50
            } else {
                telemetry.record_stage_timing(session_id, Stage::Classifier, 500); // p95 ~ 500
            }
        }

        let metrics = telemetry.get_metrics();
        let status = metrics.budget_status.get("classifier").unwrap();
        assert!(!status.exceeded); // p50 (50) < 200 budget
        assert_eq!(status.severity, BudgetSeverity::Warning); // p95 (500) > 200 budget
    }

    #[test]
    fn router_hit_rate_calculated() {
        let telemetry = Telemetry::open().unwrap();
        let session_id = 6;

        telemetry.record_router_hit(session_id, Tier::Rules, Some("app.launch".into()));
        telemetry.record_router_hit(session_id, Tier::Rules, Some("timer.set".into()));
        telemetry.record_router_hit(session_id, Tier::Classifier, Some("notes.create".into()));

        let metrics = telemetry.get_metrics();
        // 2 rules / 3 total = 66.67%
        assert!((metrics.router_hit_rate - 66.67).abs() < 0.1);
    }

    #[test]
    fn latency_samples_percentile() {
        let mut samples = LatencySamples::with_capacity(100);
        for i in 1..=100 {
            samples.add(i);
        }
        assert_eq!(samples.percentile(50.0), Some(50));
        assert_eq!(samples.percentile(95.0), Some(95));
    }
}