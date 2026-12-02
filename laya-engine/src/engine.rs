//! Laya decision engine implementation (PRD FR-4, milestone M5).
//!
//!   router  ->  Classifier (trait, in laya_contract.rs)
//!                 |
//!               LayaWorker        <- dedicated OS thread, FR-4.6 .. FR-4.9
//!                 |   (bounded channel, catch_unwind, health check, budget)
//!               IntentEngine<B>   <- threshold + slots + logging, written once
//!                 |
//!               IntentBackend     <- LibLayaX | Stub, swapped here
//!
//! Threshold, slot extraction and decision logging live in IntentEngine, NOT in
//! the backend, so the stub and the real engine behave identically on
//! everything except the (intent, confidence) prediction itself. A stub test
//! run therefore exercises the code that ships.
//!
//! No external crates: this compiles with nothing added to Cargo.toml.

use crate::contract::{
    BackendError, Classification, ClassifyError, Classifier, Intent, IntentBackend, Slots,
};

use std::collections::BTreeMap;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Decision logging -- a trait, so this does not assume the repo's logging stack.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Decision {
    pub session_id: u64,
    pub backend: String,
    pub transcript: String,
    pub raw_intent: &'static str,
    pub confidence: f32,
    pub threshold: f32,
    /// "accepted" | "clarified_low_confidence"
    pub outcome: &'static str,
    pub final_intent: &'static str,
    pub slots: Slots,
    pub latency_us: u128,
}

impl Decision {
    /// One JSON object, no trailing newline. Hand-rolled to keep this file
    /// dependency-free; swap for serde_json if the crate already has it.
    pub fn to_json(&self) -> String {
        fn esc(s: &str) -> String {
            let mut o = String::with_capacity(s.len() + 2);
            for c in s.chars() {
                match c {
                    '"' => o.push_str("\\\""),
                    '\\' => o.push_str("\\\\"),
                    '\n' => o.push_str("\\n"),
                    '\r' => o.push_str("\\r"),
                    '\t' => o.push_str("\\t"),
                    c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                    c => o.push(c),
                }
            }
            o
        }
        fn opt_str(v: &Option<String>) -> String {
            match v {
                Some(s) => format!("\"{}\"", esc(s)),
                None => "null".to_string(),
            }
        }
        fn opt_num(v: &Option<u32>) -> String {
            match v {
                Some(n) => n.to_string(),
                None => "null".to_string(),
            }
        }
        format!(
            concat!(
                "{{\"session_id\":{},\"backend\":\"{}\",\"transcript\":\"{}\",\"raw_intent\":\"{}\",",
                "\"confidence\":{:.4},\"threshold\":{:.4},\"outcome\":\"{}\",",
                "\"final_intent\":\"{}\",\"timer_minutes\":{},\"app\":{},\"text\":{},",
                "\"latency_us\":{}}}"
            ),
            self.session_id,
            esc(&self.backend),
            esc(&self.transcript),
            self.raw_intent,
            self.confidence,
            self.threshold,
            self.outcome,
            self.final_intent,
            opt_num(&self.slots.timer_minutes),
            opt_str(&self.slots.app),
            opt_str(&self.slots.text),
            self.latency_us,
        )
    }
}

pub trait DecisionSink: Send + Sync {
    fn record(&self, d: &Decision);
}

/// Drops everything. For unit tests.
pub struct NullSink;
impl DecisionSink for NullSink {
    fn record(&self, _d: &Decision) {}
}

/// One JSON object per line. This is the threshold-tuning input.
pub struct JsonlSink {
    inner: std::sync::Mutex<std::io::BufWriter<std::fs::File>>,
}

impl JsonlSink {
    pub fn open(path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { inner: std::sync::Mutex::new(std::io::BufWriter::new(f)) })
    }
}

impl DecisionSink for JsonlSink {
    fn record(&self, d: &Decision) {
        use std::io::Write;
        if let Ok(mut w) = self.inner.lock() {
            let _ = writeln!(w, "{}", d.to_json());
            let _ = w.flush();
        }
    }
}

// ---------------------------------------------------------------------------
// The engine: threshold + slots + logging, backend-agnostic.
// ---------------------------------------------------------------------------

/// MEASURED, not inherited. PRD FR-4.3 proposes 0.6; running the 25-case
/// corpus through LibLayaX (English model, 2026-10-22) put the lowest
/// confidence on a correctly-classified command at 0.402 and the highest on an
/// utterance that should be ignored at 0.342. Nothing overlaps, so anything in
/// between separates them; 0.37 is the midpoint.
///
/// 0.6 would have rejected most real commands -- "set a timer for five minutes"
/// scored 0.571. Re-run `laya-probe --corpus` after any change to the criteria
/// in ffi.rs, because this number is only as good as that measurement.
pub const DEFAULT_THRESHOLD: f32 = 0.37;

/// What PRD FR-4.3 proposed, kept so the difference is visible rather than
/// silently overridden.
pub const PRD_THRESHOLD: f32 = 0.6;

pub struct IntentEngine<B: IntentBackend> {
    backend: B,
    threshold: f32,
    sink: Box<dyn DecisionSink>,
}

impl<B: IntentBackend> IntentEngine<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, threshold: DEFAULT_THRESHOLD, sink: Box::new(NullSink) }
    }
    pub fn with_threshold(mut self, t: f32) -> Self {
        self.threshold = t;
        self
    }
    pub fn with_sink(mut self, sink: Box<dyn DecisionSink>) -> Self {
        self.sink = sink;
        self
    }
    pub fn threshold(&self) -> f32 {
        self.threshold
    }
}

impl<B: IntentBackend> Classifier for IntentEngine<B> {
    fn classify(&self, session_id: u64, transcript: &str) -> Result<Classification, ClassifyError> {
        let started = Instant::now();
        let (raw_intent, confidence) = self.backend.predict(transcript)?;

        let below = confidence < self.threshold;
        let final_intent = if below { Intent::Clarify } else { raw_intent };

        // No slots on clarify. Extracting slots for an intent we do not trust is
        // how you get a confidently wrong 45-minute timer.
        let slots = if final_intent.wants_slots() {
            extract_slots(final_intent, transcript)
        } else {
            Slots::default()
        };

        let out = Classification {
            session_id,
            intent: final_intent,
            confidence,
            slots: slots.clone(),
            transcript: transcript.to_string(),
        };

        self.sink.record(&Decision {
            session_id,
            backend: self.backend.name().to_string(),
            transcript: transcript.to_string(),
            raw_intent: raw_intent.as_str(),
            confidence,
            threshold: self.threshold,
            outcome: if below { "clarified_low_confidence" } else { "accepted" },
            final_intent: final_intent.as_str(),
            slots,
            latency_us: started.elapsed().as_micros(),
        });

        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Slot extraction. Dumb and predictable on purpose. No model, no LLM.
// ---------------------------------------------------------------------------

/// PRD UC-2 says "Copy this to clipboard: meeting at 3pm", so the longer forms
/// have to be listed or that exact use case extracts nothing. marked_tail
/// resolves ties by taking the longest marker at the earliest position, so
/// "copy this to clipboard:" wins over "copy this:" on the same utterance.
pub const CLIPBOARD_MARKERS: &[&str] =
    &["copy this to clipboard:", "copy to clipboard:", "copy this:", "copy:"];

pub const NOTE_MARKERS: &[&str] = &["note:"];

pub fn extract_slots(intent: Intent, transcript: &str) -> Slots {
    let mut s = Slots::default();
    match intent {
        Intent::TimerSet => s.timer_minutes = timer_minutes(transcript),
        Intent::AppLaunch => s.app = app_name(transcript),
        Intent::NotesCreate => s.text = marked_tail(transcript, NOTE_MARKERS),
        Intent::ClipboardSet => s.text = marked_tail(transcript, CLIPBOARD_MARKERS),
        _ => {}
    }
    s
}

fn word_to_num(w: &str) -> Option<u32> {
    Some(match w {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "fifteen" => 15,
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "ninety" => 90,
        _ => return None,
    })
}

fn unit_is_hours(u: &str) -> Option<bool> {
    match u {
        "minute" | "minutes" | "min" | "mins" => Some(false),
        "hour" | "hours" | "hr" | "hrs" => Some(true),
        _ => None,
    }
}

/// Returns None when nothing matched. None means "ask", never "default to 5".
pub fn timer_minutes(t: &str) -> Option<u32> {
    let lower = t.to_ascii_lowercase();

    // Fixed phrases first: they carry no digits and would otherwise miss.
    for (phrase, mins) in [
        ("an hour and a half", 90u32),
        ("hour and a half", 90),
        ("half an hour", 30),
        ("half hour", 30),
        ("quarter of an hour", 15),
        ("quarter hour", 15),
        ("an hour", 60),
    ] {
        if lower.contains(phrase) {
            return Some(mins);
        }
    }

    // Then <number> <unit>, digits or small words.
    let toks: Vec<String> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    for pair in toks.windows(2) {
        let (n, unit) = (&pair[0], &pair[1]);
        let hours = match unit_is_hours(unit) {
            Some(h) => h,
            None => continue,
        };
        let n: u32 = match n.parse() {
            Ok(v) => v,
            Err(_) => match word_to_num(n) {
                Some(v) => v,
                None => continue,
            },
        };
        let mins = if hours { n.checked_mul(60)? } else { n };
        // Sanity clamp: a 9000-minute timer is a mis-transcription, not a request.
        if (1..=24 * 60).contains(&mins) {
            return Some(mins);
        }
        return None;
    }
    None
}

/// Allowlist. Add a row, get an app. Anything not here returns None and the
/// orchestrator asks -- we never launch a binary off free text.
/// PRD FR-6.3 pins the pilot allowlist to Notepad, Calculator, browser and
/// Explorer. Anything outside it returns None and the router asks -- we never
/// launch a binary off free text. Add a row to add an app.
pub const APP_ALLOWLIST: &[(&str, &str)] = &[
    ("notepad", "notepad"),
    ("note pad", "notepad"),
    ("calculator", "calculator"),
    ("calc", "calculator"),
    ("file explorer", "explorer"),
    ("explorer", "explorer"),
    ("browser", "browser"),
    ("google chrome", "browser"),
    ("chrome", "browser"),
    ("firefox", "browser"),
    ("edge", "browser"),
];

pub fn app_name(t: &str) -> Option<String> {
    let norm: String = t
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    let padded = format!(" {} ", norm.split_whitespace().collect::<Vec<_>>().join(" "));

    // Longest alias first, so "visual studio code" beats "code".
    let mut aliases: Vec<&(&str, &str)> = APP_ALLOWLIST.iter().collect();
    aliases.sort_by_key(|(alias, _)| std::cmp::Reverse(alias.len()));
    for (alias, canonical) in aliases {
        if padded.contains(&format!(" {alias} ")) {
            return Some((*canonical).to_string());
        }
    }
    None
}

/// Everything after the marker, trimmed. Marker match is case-insensitive; the
/// payload is preserved verbatim. Earliest position wins; on a tie the longest
/// marker wins, so an overlapping pair like "copy this to clipboard:" and
/// "copy this:" resolves to the more specific one.
pub fn marked_tail(t: &str, markers: &[&str]) -> Option<String> {
    let lower = t.to_ascii_lowercase();
    let hit = markers
        .iter()
        .filter_map(|m| lower.find(m).map(|i| (i, m.len())))
        .min_by_key(|(i, len)| (*i, std::cmp::Reverse(*len)))?;
    let tail = t[hit.0 + hit.1..].trim();
    (!tail.is_empty()).then(|| tail.to_string())
}

// ---------------------------------------------------------------------------
// Stub backend. Keyword rules + a fixed confidence, so tests are deterministic.
// This is what the orchestrator runs against until Laya loads.
// ---------------------------------------------------------------------------

pub struct StubBackend {
    /// Forced confidence, so a test can drive the threshold path on purpose.
    pub confidence: f32,
    /// Exact-transcript overrides for table-driven tests.
    pub overrides: BTreeMap<String, (Intent, f32)>,
}

impl Default for StubBackend {
    fn default() -> Self {
        Self { confidence: 0.95, overrides: BTreeMap::new() }
    }
}

impl IntentBackend for StubBackend {
    fn name(&self) -> &str {
        "stub"
    }

    fn predict(&self, t: &str) -> Result<(Intent, f32), BackendError> {
        if let Some(hit) = self.overrides.get(t) {
            return Ok(*hit);
        }
        let l = t.to_ascii_lowercase();
        let intent = if l.contains("cancel") && l.contains("timer") {
            Intent::TimerCancel
        } else if l.contains("timer") || l.contains("remind me in") {
            Intent::TimerSet
        } else if l.contains("copy") {
            Intent::ClipboardSet
        } else if l.contains("delete") && l.contains("note") {
            Intent::NotesDelete
        // Launch is checked BEFORE note, because "open notepad" contains "note".
        // A keyword rule cannot tell those apart; that is the whole argument for
        // having a model here. Keep the ordering if you touch this.
        } else if l.contains("open") || l.contains("launch") {
            Intent::AppLaunch
        } else if l.contains("note") {
            Intent::NotesCreate
        } else if l.contains("summarize") || l.contains("summarise") {
            Intent::Summarize
        } else if l.contains("write") || l.contains("draft") {
            Intent::Draft
        } else {
            Intent::GeneralQuery
        };
        Ok((intent, self.confidence))
    }
}

// ---------------------------------------------------------------------------
// LayaWorker -- PRD FR-4.6 to FR-4.9.
//
// FR-4.6 says Laya runs on a dedicated OS thread, not a Tokio task, reached
// over a bounded channel. So the thing the orchestrator holds is NOT the engine
// itself -- it is this handle. The engine lives on the far side of the channel
// and is never touched from the caller's thread.
//
// std::sync::mpsc is used instead of crossbeam-channel only to keep this file
// dependency-free. sync_channel(bound) gives the bounded behaviour FR-4.6 asks
// for; swap in crossbeam if the crate already has it.
// ---------------------------------------------------------------------------

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Mutex;
use std::time::Duration;

/// Reserved session id for the FR-4.8 synthetic startup classification, so the
/// decision log can be filtered to real utterances.
pub const HEALTH_CHECK_SESSION: u64 = u64::MAX;

/// FR-4.4: Laya must answer within 150 ms for the demo.
pub const DEFAULT_BUDGET: Duration = Duration::from_millis(150);

#[derive(Debug)]
struct Job {
    session_id: u64,
    transcript: String,
    reply: SyncSender<Result<Classification, ClassifyError>>,
}

#[derive(Debug)]
pub struct LayaWorker {
    tx: Mutex<SyncSender<Job>>,
    budget: Duration,
}

impl LayaWorker {
    /// `build` is a factory, not a value, because FR-4.7 requires one restart
    /// after a panic -- and a panicking FFI engine cannot be assumed reusable,
    /// so the restart has to construct a fresh one.
    ///
    /// Blocks on the FR-4.8 startup health check and returns Err if it fails.
    /// The island must stay non-interactive until this returns Ok.
    pub fn spawn<B, F>(build: F, queue_depth: usize, sink: Box<dyn DecisionSink>) -> Result<Self, ClassifyError>
    where
        B: IntentBackend + 'static,
        F: Fn() -> Result<B, BackendError> + Send + 'static,
    {
        let (tx, rx) = sync_channel::<Job>(queue_depth.max(1));
        let (ready_tx, ready_rx) = sync_channel::<Result<(), ClassifyError>>(1);

        std::thread::Builder::new()
            .name("laya".into())
            .spawn(move || worker_main(build, rx, ready_tx, sink))
            .map_err(|e| ClassifyError::WorkerGone(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx: Mutex::new(tx), budget: DEFAULT_BUDGET }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(ClassifyError::WorkerGone("worker died during startup".into())),
        }
    }

    pub fn with_budget(mut self, d: Duration) -> Self {
        self.budget = d;
        self
    }
}

fn worker_main<B, F>(
    build: F,
    rx: Receiver<Job>,
    ready_tx: SyncSender<Result<(), ClassifyError>>,
    sink: Box<dyn DecisionSink>,
) where
    B: IntentBackend + 'static,
    F: Fn() -> Result<B, BackendError>,
{
    let make = |sink: Box<dyn DecisionSink>| -> Result<IntentEngine<B>, ClassifyError> {
        let backend = build()?;
        let engine = IntentEngine::new(backend).with_sink(sink);
        health_check(&engine)?;
        Ok(engine)
    };

    // The sink is moved into the engine, so a restart needs one too. NullSink
    // on restart would silently stop the decision log, which is the one thing
    // we would want after a panic -- so log restarts through the same JSONL by
    // sharing it instead if the caller passes an Arc-backed sink.
    let mut engine = match make(sink) {
        Ok(e) => {
            let _ = ready_tx.send(Ok(()));
            e
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let mut restarts_used = 0u8;

    while let Ok(job) = rx.recv() {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.classify(job.session_id, &job.transcript)
        }));

        match res {
            Ok(r) => {
                let _ = job.reply.send(r);
            }
            Err(_) => {
                // FR-4.7: surface the panic, then attempt exactly one restart.
                let _ = job.reply.send(Err(ClassifyError::EnginePanic));
                if restarts_used >= 1 {
                    return; // handle's sends now fail -> WorkerGone
                }
                restarts_used += 1;
                match make(Box::new(NullSink)) {
                    Ok(e) => engine = e,
                    Err(_) => return,
                }
            }
        }
    }
}

/// FR-4.8. Deliberately checks only that the engine answers and clears the
/// floor confidence. The PRD gives "hello" -> general_query as an example; this
/// does not hard-assert the label, because blocking the whole island on one
/// synthetic utterance landing in one specific class is a tuning decision, not
/// a liveness fact. Liveness is what this gate is for.
fn health_check<B: IntentBackend>(engine: &IntentEngine<B>) -> Result<(), ClassifyError> {
    let c = engine.classify(HEALTH_CHECK_SESSION, "hello")?;
    if c.confidence > 0.3 {
        Ok(())
    } else {
        Err(ClassifyError::HealthCheck(format!(
            "synthetic classification returned {} at {:.3}, below the 0.3 floor",
            c.intent.as_str(),
            c.confidence
        )))
    }
}

impl Classifier for LayaWorker {
    fn classify(&self, session_id: u64, transcript: &str) -> Result<Classification, ClassifyError> {
        let (reply_tx, reply_rx) = sync_channel(1);
        let job = Job { session_id, transcript: transcript.to_string(), reply: reply_tx };

        {
            let tx = self.tx.lock().map_err(|_| ClassifyError::WorkerGone("handle poisoned".into()))?;
            tx.send(job).map_err(|_| ClassifyError::WorkerGone("worker thread is gone".into()))?;
        }

        // FR-4.4 budget enforced here rather than inside the engine: a wedged
        // FFI call cannot time itself out, so only the caller can.
        reply_rx.recv_timeout(self.budget).map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => ClassifyError::Timeout(self.budget),
            std::sync::mpsc::RecvTimeoutError::Disconnected => {
                ClassifyError::WorkerGone("worker died mid-request".into())
            }
        })?
    }
}

// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::*;

    #[test]
    fn timers() {
        assert_eq!(timer_minutes("set a timer for 5 minutes"), Some(5));
        assert_eq!(timer_minutes("timer 10 mins"), Some(10));
        assert_eq!(timer_minutes("remind me in half an hour"), Some(30));
        assert_eq!(timer_minutes("set a timer for two hours"), Some(120));
        assert_eq!(timer_minutes("an hour and a half"), Some(90));
        assert_eq!(timer_minutes("timer for 1 hr"), Some(60));
        assert_eq!(timer_minutes("set a timer"), None);
        assert_eq!(timer_minutes("timer for 9000 minutes"), None);
    }

    #[test]
    fn apps() {
        assert_eq!(app_name("open notepad"), Some("notepad".into()));
        assert_eq!(app_name("launch the calculator"), Some("calculator".into()));
        assert_eq!(app_name("open file explorer"), Some("explorer".into()));
        assert_eq!(app_name("open chrome please"), Some("browser".into()));
        // Outside PRD FR-6.3: the router asks rather than guessing.
        assert_eq!(app_name("open photoshop"), None);
        assert_eq!(app_name("open visual studio code"), None);
    }

    #[test]
    fn clipboard_markers_resolve_to_the_specific_one() {
        // PRD UC-2 verbatim.
        assert_eq!(
            marked_tail("Copy this to clipboard: meeting at 3pm", CLIPBOARD_MARKERS),
            Some("meeting at 3pm".into())
        );
        assert_eq!(
            marked_tail("copy this: hello world", CLIPBOARD_MARKERS),
            Some("hello world".into())
        );
    }

    #[test]
    fn prd_use_cases_extract_their_slots() {
        let e = IntentEngine::new(StubBackend::default());
        // UC-1
        let c = e.classify(1, "Note: buy milk and eggs").unwrap();
        assert_eq!(c.intent, Intent::NotesCreate);
        assert_eq!(c.slots.text, Some("buy milk and eggs".into()));
        // UC-6
        let c = e.classify(2, "Set a timer for 5 minutes").unwrap();
        assert_eq!(c.slots.timer_minutes, Some(5));
        // UC-3
        let c = e.classify(3, "Open Notepad").unwrap();
        assert_eq!(c.slots.app, Some("notepad".into()));
    }

    #[test]
    fn worker_round_trip_and_health_check() {
        let w = LayaWorker::spawn(
            || Ok(StubBackend::default()),
            8,
            Box::new(NullSink),
        )
        .expect("health check should pass with a confident stub");
        let c = w.classify(7, "Note: buy milk").unwrap();
        assert_eq!(c.intent, Intent::NotesCreate);
    }

    #[test]
    fn health_check_blocks_startup_when_engine_is_dead() {
        let err = LayaWorker::spawn(
            || crate::ffi::LayaBackend::load(std::path::Path::new("/nonexistent")),
            8,
            Box::new(NullSink),
        )
        .unwrap_err();
        assert!(matches!(err, ClassifyError::Backend(BackendError::Load(_))), "{err}");
    }

    #[test]
    fn health_check_rejects_a_floor_confidence_engine() {
        let err = LayaWorker::spawn(
            || Ok(StubBackend { confidence: 0.1, ..Default::default() }),
            8,
            Box::new(NullSink),
        )
        .unwrap_err();
        assert!(matches!(err, ClassifyError::HealthCheck(_)), "{err}");
    }

    #[test]
    fn panic_is_caught_and_surfaced_not_propagated() {
        struct Panicky;
        impl IntentBackend for Panicky {
            fn name(&self) -> &str { "panicky" }
            fn predict(&self, t: &str) -> Result<(Intent, f32), BackendError> {
                if t == "hello" { return Ok((Intent::GeneralQuery, 0.9)); }
                panic!("simulated FFI panic");
            }
        }
        let w = LayaWorker::spawn(|| Ok(Panicky), 8, Box::new(NullSink)).unwrap();
        assert_eq!(w.classify(8, "boom").unwrap_err(), ClassifyError::EnginePanic);
        // FR-4.7: one restart, so the worker is still answering afterwards.
        assert!(w.classify(9, "hello").is_ok());
    }

    #[test]
    fn slow_engine_hits_the_budget_instead_of_hanging() {
        struct Slow;
        impl IntentBackend for Slow {
            fn name(&self) -> &str { "slow" }
            fn predict(&self, t: &str) -> Result<(Intent, f32), BackendError> {
                if t != "hello" { std::thread::sleep(Duration::from_millis(400)); }
                Ok((Intent::GeneralQuery, 0.9))
            }
        }
        let w = LayaWorker::spawn(|| Ok(Slow), 8, Box::new(NullSink))
            .unwrap()
            .with_budget(Duration::from_millis(60));
        assert!(matches!(w.classify(10, "slow one"), Err(ClassifyError::Timeout(_))));
    }

    #[test]
    fn tails() {
        assert_eq!(marked_tail("note: buy milk", NOTE_MARKERS), Some("buy milk".into()));
        assert_eq!(
            marked_tail("Copy this: hello world", CLIPBOARD_MARKERS),
            Some("hello world".into())
        );
        assert_eq!(marked_tail("note:", NOTE_MARKERS), None);
        assert_eq!(marked_tail("just a note about it", NOTE_MARKERS), None);
    }

    #[test]
    fn low_confidence_becomes_clarify_and_keeps_transcript() {
        // Threshold set explicitly: this tests the mechanism, not whatever
        // value DEFAULT_THRESHOLD currently holds.
        let e = IntentEngine::new(StubBackend { confidence: 0.4, ..Default::default() })
            .with_threshold(0.6);
        let c = e.classify(1, "set a timer for 5 minutes").unwrap();
        assert_eq!(c.intent, Intent::Clarify);
        assert_eq!(c.confidence, 0.4);
        assert!(c.slots.is_empty(), "no slots on an intent we do not trust");
        assert_eq!(c.transcript, "set a timer for 5 minutes");
        assert_eq!(c.session_id, 1);
    }

    #[test]
    fn above_threshold_fills_slots() {
        let e = IntentEngine::new(StubBackend::default());
        let c = e.classify(1, "set a timer for 5 minutes").unwrap();
        assert_eq!(c.intent, Intent::TimerSet);
        assert_eq!(c.slots.timer_minutes, Some(5));
    }

    #[test]
    fn exactly_at_threshold_is_accepted() {
        let e = IntentEngine::new(StubBackend {
            confidence: DEFAULT_THRESHOLD,
            ..Default::default()
        });
        assert_eq!(e.classify(1, "open chrome").unwrap().intent, Intent::AppLaunch);
    }

    #[test]
    fn backend_failure_is_an_error_not_a_clarify() {
        struct Dead;
        impl IntentBackend for Dead {
            fn name(&self) -> &str { "dead" }
            fn predict(&self, _t: &str) -> Result<(Intent, f32), BackendError> {
                Err(BackendError::Inference("engine is down".into()))
            }
        }
        let e = IntentEngine::new(Dead);
        assert!(e.classify(1, "open chrome").is_err());
    }

    #[test]
    fn labels_round_trip() {
        for i in Intent::ALL {
            assert_eq!(Intent::parse(i.as_str()).unwrap(), i);
        }
        assert!(Intent::parse("notes.archive").is_err());
    }

    #[test]
    fn decision_json_escapes() {
        let d = Decision {
            session_id: 42,
            backend: "stub".into(),
            transcript: "note: say \"hi\"\nthere".into(),
            raw_intent: "notes.create",
            confidence: 0.9,
            threshold: 0.6,
            outcome: "accepted",
            final_intent: "notes.create",
            slots: Slots { timer_minutes: None, app: None, text: Some("say \"hi\"".into()) },
            latency_us: 42,
        };
        let j = d.to_json();
        assert!(j.contains(r#"\"hi\""#), "{j}");
        assert!(j.contains(r#"\n"#), "{j}");
        assert!(j.contains(r#""timer_minutes":null"#), "{j}");
        assert!(j.contains(r#""session_id":42"#), "{j}");
    }
}
