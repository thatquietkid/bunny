//! laya-probe -- the standalone Task 1 harness.
//!
//! Loads the engine outside Tauri and classifies one transcript, so an FFI
//! crash happens here in a few lines of code rather than inside the desktop
//! app where it is unattributable.
//!
//!   cargo run -p laya-engine --bin laya-probe -- "set a timer for five minutes"
//!   cargo run -p laya-engine --bin laya-probe -- --stub "note: buy milk"
//!   cargo run -p laya-engine --bin laya-probe -- --raw "open notepad"
//!   cargo run -p laya-engine --bin laya-probe -- --corpus
//!
//! `--raw` disables the threshold, so the printed intent is the model's actual
//! choice rather than `clarify`. Use it to see what Laya thought, not what the
//! threshold did with it.
//!
//! `--corpus` is the threshold-tuning instrument: it runs every fixture case
//! through the backend and prints the intent it chose, the confidence it
//! scored, and whether that matched. Run it against real Laya and the
//! confidence column tells you where to put the FR-4.3 threshold.
//!
//! Exit codes: 0 classified, 1 engine unavailable, 2 bad usage.

use std::process::ExitCode;

use laya_engine::engine::{IntentEngine, NullSink, StubBackend, DEFAULT_THRESHOLD};
use laya_engine::ffi::LayaBackend;
use laya_engine::{Classification, Classifier};

const PROBE_SESSION: u64 = 0;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (use_stub, rest): (bool, Vec<&String>) = (
        args.iter().any(|a| a == "--stub"),
        args.iter().filter(|a| !a.starts_with("--")).collect(),
    );

    if args.iter().any(|a| a == "--corpus") {
        return run_corpus(use_stub);
    }

    if rest.is_empty() {
        eprintln!("usage: laya-probe [--stub] \"<transcript>\"");
        eprintln!("       laya-probe [--stub] --corpus");
        return ExitCode::from(2);
    }
    let transcript = rest
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    // --raw turns the threshold off so the model's own choice is visible.
    let threshold = if args.iter().any(|a| a == "--raw") { 0.0 } else { DEFAULT_THRESHOLD };

    let result = if use_stub {
        let engine = IntentEngine::new(StubBackend::default())
            .with_threshold(threshold)
            .with_sink(Box::new(NullSink));
        eprintln!("[probe] backend: stub");
        engine.classify(PROBE_SESSION, &transcript)
    } else {
        let path = match LayaBackend::default_artifact_path() {
            Some(p) => p,
            None => {
                eprintln!("[probe] could not resolve an artifact path");
                return ExitCode::from(1);
            }
        };
        eprintln!("[probe] backend: laya, artifact: {}", path.display());
        match LayaBackend::load(&path) {
            Ok(b) => {
                let engine = IntentEngine::new(b)
                    .with_threshold(threshold)
                    .with_sink(Box::new(NullSink));
                engine.classify(PROBE_SESSION, &transcript)
            }
            Err(e) => {
                eprintln!("[probe] FAILED TO LOAD: {e}");
                eprintln!("[probe] rerun with --stub to exercise everything downstream.");
                return ExitCode::from(1);
            }
        }
    };

    match result {
        Ok(c) => {
            print_classification(&c);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("[probe] classify failed: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_classification(c: &Classification) {
    println!("transcript : {}", c.transcript);
    println!("intent     : {}", c.intent.as_str());
    println!("confidence : {:.3}", c.confidence);
    print!("slots      :");
    let mut any = false;
    if let Some(m) = c.slots.timer_minutes {
        print!(" timer_minutes={m}");
        any = true;
    }
    if let Some(a) = &c.slots.app {
        print!(" app={a}");
        any = true;
    }
    if let Some(t) = &c.slots.text {
        print!(" text={t:?}");
        any = true;
    }
    if !any {
        print!(" (none)");
    }
    println!();
}

/// FR-4.3 tuning report over the whole fixture corpus.
///
/// Deliberately runs with the threshold DISABLED. With it on, every
/// low-confidence case prints as `clarify` and you cannot see whether the model
/// actually chose correctly -- which is the one thing this report exists to
/// show. So MODEL CHOSE is always Laya's own pick, and the threshold is applied
/// afterwards, on paper, in the summary.
fn run_corpus(use_stub: bool) -> ExitCode {
    use laya_engine::corpus::CASES;
    use laya_engine::Intent;

    let engine: Box<dyn Classifier> = if use_stub {
        eprintln!("[probe] backend: stub\n");
        Box::new(
            IntentEngine::new(StubBackend::default())
                .with_threshold(0.0)
                .with_sink(Box::new(NullSink)),
        )
    } else {
        let path = match LayaBackend::default_artifact_path() {
            Some(p) => p,
            None => {
                eprintln!("[probe] could not resolve a model path; set ISLAND_LAYA_MODEL");
                return ExitCode::from(1);
            }
        };
        match LayaBackend::load(&path) {
            Ok(b) => {
                eprintln!("[probe] backend: laya, model: {}\n", path.display());
                Box::new(
                    IntentEngine::new(b)
                        .with_threshold(0.0)
                        .with_sink(Box::new(NullSink)),
                )
            }
            Err(e) => {
                eprintln!("[probe] FAILED TO LOAD: {e}");
                eprintln!("[probe] rerun with --stub to report against the placeholder.");
                return ExitCode::from(1);
            }
        }
    };

    println!(
        "{:<24} {:<7} {:<16} {:<16} {:>7}",
        "CASE", "RESULT", "EXPECTED", "MODEL CHOSE", "CONF"
    );
    println!("{}", "-".repeat(76));

    let (mut hits, mut total) = (0usize, 0usize);
    // The two numbers that decide the threshold.
    let mut lowest_correct_action = f32::MAX; // must stay ABOVE the threshold
    let mut highest_should_clarify = 0.0f32; // must stay BELOW the threshold
    let mut punctuation_dependent = 0usize;

    for (i, case) in CASES.iter().enumerate() {
        let got = match engine.classify(i as u64, case.transcript) {
            Ok(c) => c,
            Err(e) => {
                println!("{:<24} {:<7} {e}", case.tag, "ERROR");
                total += 1;
                continue;
            }
        };
        total += 1;

        // A case expecting Clarify is not asking the model to answer "clarify"
        // -- it is asking for a LOW score, so the threshold catches it.
        let expects_clarify = case.intent == Intent::Clarify;
        let ok = if expects_clarify {
            got.confidence < DEFAULT_THRESHOLD
        } else {
            got.intent == case.intent
        };
        if ok {
            hits += 1;
        }

        if expects_clarify {
            highest_should_clarify = highest_should_clarify.max(got.confidence);
        } else if got.intent == case.intent {
            lowest_correct_action = lowest_correct_action.min(got.confidence);
        }

        if case.requires_punctuation {
            punctuation_dependent += 1;
        }

        let slots_ok = case.slots_match(&got.slots);
        println!(
            "{:<24} {:<7} {:<16} {:<16} {:>7.3}{}",
            case.tag,
            if ok { "ok" } else { "MISS" },
            if expects_clarify { "(low score)" } else { case.intent.as_str() },
            got.intent.as_str(),
            got.confidence,
            if slots_ok || expects_clarify { "" } else { "   <- slots differ" },
        );
    }

    println!("{}", "-".repeat(76));
    println!("intent accuracy: {hits}/{total}  (threshold disabled for this report)");
    println!();
    println!("THRESHOLD WINDOW");
    if lowest_correct_action < f32::MAX {
        println!("  lowest confidence on a correctly-classified action : {lowest_correct_action:.3}");
    }
    println!("  highest confidence on a should-be-ignored utterance : {highest_should_clarify:.3}");
    if lowest_correct_action < f32::MAX {
        if highest_should_clarify < lowest_correct_action {
            let mid = (highest_should_clarify + lowest_correct_action) / 2.0;
            println!("  -> any threshold between those two separates them cleanly; {mid:.3} is the midpoint.");
        } else {
            println!("  -> these OVERLAP: no single threshold separates real commands from noise");
            println!("     on this corpus. Better criteria descriptions matter more than the number.");
        }
    }
    println!("  (PRD FR-4.3 default is {DEFAULT_THRESHOLD:.2})");
    println!();
    println!("{punctuation_dependent} case(s) depend on the transcript carrying spoken punctuation;");
    println!("confirm what the STT worker actually emits before trusting their slots.");
    ExitCode::SUCCESS
}
