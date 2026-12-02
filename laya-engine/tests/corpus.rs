//! Table-driven tests over the fixture corpus.
//!
//! The slot test is the important one: it checks Kabir's own work (Task 3)
//! against the expected intent, so it is independent of how good any backend
//! is. The stub test is a much weaker claim -- it only says the keyword
//! placeholder is not obviously broken.

use laya_engine::contract::Classifier;
use laya_engine::corpus::CASES;
use laya_engine::engine::{extract_slots, IntentEngine, StubBackend};

#[test]
fn slot_extraction_matches_the_corpus() {
    let mut failures = Vec::new();
    for case in CASES {
        let got = extract_slots(case.intent, case.transcript);
        if !case.slots_match(&got) {
            failures.push(format!(
                "  [{}] {:?}\n      expected timer={:?} app={:?} text={:?}\n      got      timer={:?} app={:?} text={:?}",
                case.tag, case.transcript,
                case.timer_minutes, case.app, case.text,
                got.timer_minutes, got.app.as_deref(), got.text.as_deref(),
            ));
        }
    }
    assert!(failures.is_empty(), "slot mismatches:\n{}", failures.join("\n"));
}

#[test]
fn the_stub_is_not_obviously_broken() {
    let engine = IntentEngine::new(StubBackend::default());
    let mut failures = Vec::new();
    for case in CASES.iter().filter(|c| c.stub_gets_intent) {
        let got = engine.classify(0, case.transcript).unwrap();
        if got.intent != case.intent {
            failures.push(format!(
                "  [{}] {:?} -> {} (expected {})",
                case.tag, case.transcript, got.intent.as_str(), case.intent.as_str()
            ));
        }
    }
    assert!(failures.is_empty(), "stub intent mismatches:\n{}", failures.join("\n"));
}

/// A timer with no spoken duration must leave the slot empty. Defaulting here
/// would mean the app silently starts a timer the user never asked for.
#[test]
fn a_timer_without_a_duration_has_no_duration() {
    let got = extract_slots(laya_engine::Intent::TimerSet, "set a timer");
    assert_eq!(got.timer_minutes, None);
}

/// An app outside the FR-6.3 allowlist must not produce an app slot.
#[test]
fn an_unlisted_app_is_never_guessed() {
    let got = extract_slots(laya_engine::Intent::AppLaunch, "open photoshop");
    assert_eq!(got.app, None);
}
