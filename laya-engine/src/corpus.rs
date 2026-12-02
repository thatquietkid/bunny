//! The fixture corpus: transcripts with the decision we expect for each.
//!
//! WHY THIS EXISTS
//!
//! Nothing else in this crate can tell you whether Laya is any good. The unit
//! tests prove the machinery works; this table is the measurement. The day
//! LibLayaX lands, `laya-probe --corpus` runs every case through the real
//! engine and prints accuracy plus the confidence each case scored. That is
//! what turns the 0.6 threshold (FR-4.3) from a guess into a number somebody
//! chose on evidence.
//!
//! HOW TO EXTEND IT
//!
//! Add a case whenever you find an utterance Laya gets wrong. The corpus is
//! supposed to grow toward the things that actually break, not stay a tidy
//! copy of the PRD.
//!
//! THE PUNCTUATION CAVEAT -- READ BEFORE TRUSTING THE SLOT NUMBERS
//!
//! `requires_punctuation: true` marks a case whose slot extraction depends on
//! the final transcript literally containing "note:" or "copy this to
//! clipboard:". Whether the STT worker emits punctuation at all is UNVERIFIED
//! as of this commit. The unpunctuated twins below record what happens today
//! if it does not: the intent is still right, the slot comes back empty, and
//! the tool has nothing to act on. If the worker turns out not to punctuate,
//! that is a product decision (change the markers, or post-process), not a bug
//! in this file.

use crate::contract::Intent;

pub struct Case {
    /// What the STT worker would hand us.
    pub transcript: &'static str,
    /// PRD use case, or a short tag for cases we added ourselves.
    pub tag: &'static str,
    pub intent: Intent,
    pub timer_minutes: Option<u32>,
    pub app: Option<&'static str>,
    pub text: Option<&'static str>,
    /// Slot extraction depends on spoken punctuation surviving STT.
    pub requires_punctuation: bool,
    /// Whether the keyword StubBackend is expected to get the intent right.
    /// False means the stub is too dumb for it -- not that Laya will be.
    pub stub_gets_intent: bool,
}

const fn c(
    transcript: &'static str,
    tag: &'static str,
    intent: Intent,
    stub_gets_intent: bool,
) -> Case {
    Case {
        transcript,
        tag,
        intent,
        timer_minutes: None,
        app: None,
        text: None,
        requires_punctuation: false,
        stub_gets_intent,
    }
}

pub const CASES: &[Case] = &[
    // ---- PRD §3 core use cases, verbatim -------------------------------
    Case {
        text: Some("buy milk and eggs"),
        requires_punctuation: true,
        ..c("Note: buy milk and eggs", "UC-1", Intent::NotesCreate, true)
    },
    Case {
        text: Some("meeting at 3pm"),
        requires_punctuation: true,
        ..c("Copy this to clipboard: meeting at 3pm", "UC-2", Intent::ClipboardSet, true)
    },
    Case { app: Some("notepad"), ..c("Open Notepad", "UC-3", Intent::AppLaunch, true) },
    c("Summarize the last thing I copied", "UC-4", Intent::Summarize, true),
    c("What's the capital of Peru?", "UC-5", Intent::GeneralQuery, true),
    Case { timer_minutes: Some(5), ..c("Set a timer for 5 minutes", "UC-6", Intent::TimerSet, true) },
    c("Draft an email to my landlord about the leak", "UC-7", Intent::Draft, true),
    c("Delete my last note", "UC-8", Intent::NotesDelete, true),

    // ---- The unpunctuated twins. See the caveat at the top. ------------
    Case {
        text: None,
        ..c("note buy milk and eggs", "UC-1/no-punct", Intent::NotesCreate, false)
    },
    Case {
        text: None,
        ..c("copy this to clipboard meeting at 3pm", "UC-2/no-punct", Intent::ClipboardSet, true)
    },

    // ---- Timer phrasings -----------------------------------------------
    Case { timer_minutes: Some(10), ..c("timer for 10 mins", "timer/abbrev", Intent::TimerSet, true) },
    Case { timer_minutes: Some(30), ..c("remind me in half an hour", "timer/phrase", Intent::TimerSet, true) },
    Case { timer_minutes: Some(120), ..c("set a timer for two hours", "timer/words", Intent::TimerSet, true) },
    Case { timer_minutes: Some(90), ..c("set a timer for an hour and a half", "timer/compound", Intent::TimerSet, true) },
    // No duration spoken: the slot must be None so the router can ask,
    // rather than silently starting some default timer.
    c("set a timer", "timer/no-duration", Intent::TimerSet, true),
    c("cancel the timer", "timer/cancel", Intent::TimerCancel, true),

    // ---- App launch ----------------------------------------------------
    Case { app: Some("calculator"), ..c("open the calculator", "app/calc", Intent::AppLaunch, true) },
    Case { app: Some("explorer"), ..c("open file explorer", "app/explorer", Intent::AppLaunch, true) },
    Case { app: Some("browser"), ..c("launch chrome", "app/browser", Intent::AppLaunch, true) },
    // Outside the FR-6.3 allowlist: intent is right, slot is empty, and the
    // router must ask instead of guessing at an executable name.
    c("open photoshop", "app/not-allowlisted", Intent::AppLaunch, true),

    // ---- Things that should NOT fire a destructive tool -----------------
    c("", "edge/empty", Intent::Clarify, false),
    c("umm", "edge/filler", Intent::Clarify, false),
    c("uh what was I saying", "edge/false-start", Intent::Clarify, false),
    // Mentions a note but asks nothing of it.
    c("that was a good note", "edge/incidental-note", Intent::GeneralQuery, false),
    // "notepad" contains "note" -- the collision that broke the stub once.
    Case { app: Some("notepad"), ..c("open notepad please", "edge/notepad-collision", Intent::AppLaunch, true) },
];

impl Case {
    pub fn slots_match(&self, got: &crate::contract::Slots) -> bool {
        got.timer_minutes == self.timer_minutes
            && got.app.as_deref() == self.app
            && got.text.as_deref() == self.text
    }
}
