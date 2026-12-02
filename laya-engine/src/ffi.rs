//! LibLayaX binding -- the FFI seam (PRD §6, FR-4.1, FR-4.5).
//!
//! Written against the real `laya_c.h` from LibLayaX 1.0.15 (avx2, Windows
//! x64). The eleven exported functions are listed in `laya.def`; we use six.
//!
//! TWO DESIGN DECISIONS WORTH KNOWING
//!
//! 1. The DLL is loaded AT RUNTIME, not linked at build time. If it were
//!    linked, every teammate would need `laya.lib` present just to compile
//!    `src-tauri`, and the branch would stop building for everyone who has not
//!    downloaded it. Runtime loading means a missing DLL is a clear error
//!    message at startup instead of a broken build.
//!
//! 2. Intent classification is expressed as ONE `choice` question. Laya does
//!    not have a "classify into N labels" call; it answers typed questions
//!    (`noul` yes/no, `choice` one-of, `score` a level). Our tool names are the
//!    `criteria`, and the answer's `choice` field is the label.
//!
//! MEMORY RULES, FROM THE HEADER
//!
//! - `laya_predict` returns a heap string owned by the caller; it MUST be
//!   released with `laya_free_string`. `Owned` below does that on drop, so an
//!   early return cannot leak it.
//! - `laya_last_error` returns a string owned by the LIBRARY, valid only until
//!   the next `laya_*` call on the same thread -- so it is copied immediately.
//! - `laya_destroy` must not run while another thread is in a call. Rust
//!   ownership gives us that: `Drop` only runs when nothing holds a reference.
//!
//! THREADING
//!
//! The header states: "One agent may be shared between threads: calls on the
//! same agent are serialized inside the library." That is what makes the
//! `unsafe impl Send`/`Sync` below sound. In practice `LayaWorker` calls it
//! from a single dedicated thread anyway (FR-4.6).
//!
//! CONFIGURATION
//!
//!   ISLAND_LAYA_MODEL    model checkpoint folder (or .tar). Optional; default
//!                        is `laya` beside the executable, else the downloaded
//!                        `.laya-artifacts/model`.
//!   ISLAND_LAYA_DLL      path to laya.dll. Optional; default is beside the
//!                        executable, else `.laya-artifacts/runtime/*/laya.dll`,
//!                        else the normal OS search.
//!   ISLAND_LAYA_OPTIONS  options JSON. Default {"backend":"cpu"} per FR-4.5.
//!   ISLAND_LAYA_LOG_RAW  set to print the raw response JSON, for tuning.

use std::ffi::{c_char, c_int, CStr, CString};
use std::path::{Path, PathBuf};

use crate::contract::{BackendError, Intent, IntentBackend};

// ---------------------------------------------------------------------------
// Raw declarations, transcribed from laya_c.h. Do not edit without the header
// open beside you -- a wrong signature here compiles and then corrupts memory.
//
// On Win64 there is a single calling convention, so the header's LAYA_CALL
// (__cdecl) and Rust's `extern "C"` are the same thing.
// ---------------------------------------------------------------------------

/// Opaque: `typedef struct laya_agent laya_agent;`
#[repr(C)]
struct LayaAgent {
    _private: [u8; 0],
}

type FnCreate = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut LayaAgent;
type FnPredict = unsafe extern "C" fn(*mut LayaAgent, *const c_char) -> *mut c_char;
type FnFreeString = unsafe extern "C" fn(*mut c_char);
type FnDestroy = unsafe extern "C" fn(*mut LayaAgent);
type FnLastError = unsafe extern "C" fn() -> *const c_char;
type FnApiVersion = unsafe extern "C" fn() -> c_int;
type FnVersion = unsafe extern "C" fn() -> *const c_char;

/// The API version this file was written against (`LAYA_C_API_VERSION`).
const EXPECTED_API_VERSION: c_int = 1;

// ---------------------------------------------------------------------------

pub struct LayaBackend {
    agent: *mut LayaAgent,
    predict: FnPredict,
    free_string: FnFreeString,
    destroy: FnDestroy,
    last_error: FnLastError,
    /// Must outlive every function pointer above, so it is dropped last.
    _library: libloading::Library,
    /// For the decision log, e.g. "laya 1.0.15".
    name: String,
}

// SAFETY: laya_c.h -- "One agent may be shared between threads: calls on the
// same agent are serialized inside the library."
unsafe impl Send for LayaBackend {}
unsafe impl Sync for LayaBackend {}

impl Drop for LayaBackend {
    fn drop(&mut self) {
        // Runs before `_library` is dropped, so the function is still mapped.
        // laya_destroy is documented as safe with NULL.
        unsafe { (self.destroy)(self.agent) };
    }
}

/// A string owned by us and freed by the library. Exists so that an early
/// return on a parse failure cannot leak the response.
struct Owned {
    ptr: *mut c_char,
    free: FnFreeString,
}

impl Owned {
    fn as_str(&self) -> Result<&str, BackendError> {
        unsafe { CStr::from_ptr(self.ptr) }
            .to_str()
            .map_err(|e| BackendError::Inference(format!("response was not valid UTF-8: {e}")))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.free)(self.ptr) };
    }
}

/// The directory of the DLL and model downloaded into the repo. It is
/// gitignored (about 850 MB), so a checkout will not have it beside the binary:
/// we look for it by walking up from the working directory, the executable, and
/// this crate, which covers `cargo test -p laya-engine`, `laya-probe`, and a
/// `tauri dev` run whose binary lives in `src-tauri/target/...`.
fn downloaded_artifacts() -> Option<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            starts.push(parent.to_path_buf());
        }
    }
    starts.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));

    for start in starts {
        let mut current = Some(start.as_path());
        // Bounded: a misplaced cwd must not walk the whole drive.
        for _ in 0..6 {
            let Some(dir) = current else { break };
            let candidate = dir.join(".laya-artifacts");
            if candidate.is_dir() {
                return Some(candidate);
            }
            current = dir.parent();
        }
    }
    None
}

fn dll_file_name() -> &'static str {
    if cfg!(windows) {
        "laya.dll"
    } else {
        "liblaya.so"
    }
}

impl LayaBackend {
    /// The model checkpoint folder. `ISLAND_LAYA_MODEL`, else `laya` beside the
    /// executable (where FR-10.4 would bundle it), else the downloaded
    /// `.laya-artifacts/model` in the repo.
    pub fn default_artifact_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("ISLAND_LAYA_MODEL") {
            return Some(PathBuf::from(p));
        }
        let exe = std::env::current_exe().ok()?;
        let beside = exe.parent()?.join("laya");
        if beside.exists() {
            return Some(beside);
        }
        if let Some(root) = downloaded_artifacts() {
            let model = root.join("model");
            if model.exists() {
                return Some(model);
            }
            let tar = root.join("model.tar");
            if tar.is_file() {
                return Some(tar);
            }
        }
        // Not found anywhere; return the bundled location so the load error
        // names the path the user was expected to populate.
        Some(beside)
    }

    /// The DLL to load. `ISLAND_LAYA_DLL`, else beside the executable, else the
    /// `laya.dll` inside the downloaded `.laya-artifacts/runtime` package.
    fn resolve_dll() -> PathBuf {
        if let Some(p) = std::env::var_os("ISLAND_LAYA_DLL") {
            return PathBuf::from(p);
        }
        let name = dll_file_name();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let beside = parent.join(name);
                if beside.is_file() {
                    return beside;
                }
            }
        }
        if let Some(root) = downloaded_artifacts() {
            if let Ok(entries) = std::fs::read_dir(root.join("runtime")) {
                // Sorted so several packages resolve deterministically.
                let mut packages: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .filter(|path| path.is_dir())
                    .collect();
                packages.sort();
                for package in packages {
                    let candidate = package.join(name);
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
        // Let the OS search path have the last word, as before.
        PathBuf::from(name)
    }

    /// True when both the model and the DLL resolved to something on disk, so
    /// `install` can turn the real engine on without asking for environment
    /// variables: the artifacts are downloaded into `.laya-artifacts/` already.
    pub fn artifacts_available() -> bool {
        match (Self::default_artifact_path(), Self::resolve_dll()) {
            (Some(model), dll) => model.exists() && dll.is_file(),
            _ => false,
        }
    }

    pub fn load(model_dir: &Path) -> Result<Self, BackendError> {
        let dll = Self::resolve_dll();

        // SAFETY: loading a library runs its initialisers; we accept that, as
        // the path comes from our own configuration, not from user speech.
        let library = unsafe { libloading::Library::new(&dll) }.map_err(|e| {
            BackendError::Load(format!(
                "could not load {} ({e}). Put laya.dll beside the executable, \
                 or set ISLAND_LAYA_DLL to its full path.",
                dll.display()
            ))
        })?;

        unsafe {
            // Typed `get` rather than transmute: the compiler checks each
            // signature against the type alias, so a mistyped declaration is a
            // compile error instead of a corrupt call. The Symbol borrows
            // `library` only for the length of the statement; `*` copies out a
            // plain function pointer, which is why `library` can be moved into
            // Self below.
            macro_rules! sym {
                ($t:ty, $n:literal) => {
                    *library
                        .get::<$t>(concat!($n, "\0").as_bytes())
                        .map_err(|e| {
                            BackendError::Load(format!(
                                "{} does not export {} ({e}); is it really LibLayaX?",
                                dll.display(),
                                $n
                            ))
                        })?
                };
            }

            let api_version = sym!(FnApiVersion, "laya_api_version");
            let version = sym!(FnVersion, "laya_version");
            let create = sym!(FnCreate, "laya_create");
            let predict = sym!(FnPredict, "laya_predict");
            let free_string = sym!(FnFreeString, "laya_free_string");
            let destroy = sym!(FnDestroy, "laya_destroy");
            let last_error = sym!(FnLastError, "laya_last_error");

            // Fail loudly on an ABI we were not written against, rather than
            // calling into a different contract and finding out at runtime.
            let got = api_version();
            if got != EXPECTED_API_VERSION {
                return Err(BackendError::Load(format!(
                    "laya C API version {got}, expected {EXPECTED_API_VERSION}; \
                     laya-engine/src/ffi.rs needs updating against the new laya_c.h"
                )));
            }

            let banner = CStr::from_ptr(version()).to_string_lossy().into_owned();

            let dir = CString::new(model_dir.to_string_lossy().as_bytes()).map_err(|_| {
                BackendError::Load("model path contains an interior NUL byte".into())
            })?;
            let options = std::env::var("ISLAND_LAYA_OPTIONS")
                .unwrap_or_else(|_| r#"{"backend":"cpu"}"#.to_string());
            let options = CString::new(options).map_err(|_| {
                BackendError::Load("ISLAND_LAYA_OPTIONS contains an interior NUL byte".into())
            })?;

            let agent = create(dir.as_ptr(), options.as_ptr());
            if agent.is_null() {
                // Must be read before any other laya_* call on this thread.
                let why = CStr::from_ptr(last_error()).to_string_lossy().into_owned();
                return Err(BackendError::Load(format!(
                    "laya_create failed for {}: {why}",
                    model_dir.display()
                )));
            }

            Ok(Self {
                agent,
                predict,
                free_string,
                destroy,
                last_error,
                _library: library,
                name: banner,
            })
        }
    }

    fn last_error_string(&self) -> String {
        unsafe { CStr::from_ptr((self.last_error)()) }
            .to_string_lossy()
            .into_owned()
    }
}

// ---------------------------------------------------------------------------
// The one question we ask.
//
// `criteria` as an object gives the model a description per option. The answer
// still comes back as the option NAME, which is why these keys are exactly the
// strings `Intent::parse` accepts -- the tool names.
//
// `clarify` is deliberately NOT an option. It is our decision, made by the
// threshold in engine.rs, not the model's. Offering it here would let a
// confident "clarify" bypass the threshold entirely.
// ---------------------------------------------------------------------------

const QUESTION_ID: &str = "intent";

/// HARD LIMIT, discovered the hard way: LibLayaX rejects the whole request with
/// "exceeds option token budget (19 tokens per option)" if any option's text is
/// too long. That is the NAME plus its description, so descriptions have to be
/// about eight words. `descriptions_fit_the_token_budget` below guards it.
pub const MAX_WORDS_PER_OPTION: usize = 9;

// MEASURED, 2026-10-22, English model, "open the calculator":
//   notes.create 0.413 | timer.cancel 0.196 | timer.set 0.129 | app.launch 0.083
//
// The first descriptions called notes.create text "to remember for later",
// which describes nearly any spoken sentence, so it swallowed 13 of 25 corpus
// cases. serde_json sorts these keys alphabetically before they reach the
// model, so notes.create was FIFTH in the list and still won: never positional
// bias, just a description wide enough to match everything.
//
// Each option now names the shape of utterance that selects it, as tightly as
// the token budget allows. Widening one makes it a sink that eats the others,
// so re-run --corpus before and after any edit here.
const INSTRUCTIONS: &str =
    "The user spoke one short command to a desktop assistant. Which action did they ask for?";

const CRITERIA: &[(&str, &str)] = &[
    ("notes.create", "dictating text to save as a note"),
    ("notes.delete", "deleting a note saved earlier"),
    ("clipboard.set", "copying dictated text to the clipboard"),
    ("app.launch", "opening a program, like Notepad or Chrome"),
    ("timer.set", "starting a countdown for a duration"),
    ("timer.cancel", "stopping a timer already running"),
    ("general_query", "answering a factual question"),
    ("draft", "writing a message or email"),
    ("summarize", "condensing something the user refers to"),
];

fn build_request(transcript: &str) -> String {
    let criteria: serde_json::Map<String, serde_json::Value> = CRITERIA
        .iter()
        .map(|(name, desc)| ((*name).to_string(), serde_json::Value::from(*desc)))
        .collect();

    serde_json::json!({
        "state": transcript,
        "questions": {
            QUESTION_ID: {
                "type": "choice",
                "instructions": INSTRUCTIONS,
                "criteria": criteria,
            }
        }
    })
    .to_string()
}

/// Pull `(intent, confidence)` out of a choice answer.
///
/// WHICH NUMBER IS THE CONFIDENCE
///
/// The answer carries two candidates, and they mean different things:
///
///   `confidence`           how peaked the distribution is -- 1 when all the
///                          probability sits on one option, 0 when it is spread
///                          evenly across all of them.
///   `probabilities[choice]` the winning option's own probability.
///
/// Task 4 says "if the TOP INTENT is under threshold", which is the second one,
/// so that is what we return and what the 0.6 threshold is compared against.
/// `confidence` is kept only as a fallback if `probabilities` is ever absent.
fn parse_answer(json: &str) -> Result<(Intent, f32), BackendError> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| BackendError::Inference(format!("response was not valid JSON: {e}")))?;

    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
        return Err(BackendError::Inference(err.to_string()));
    }

    let answer = v
        .pointer(&format!("/results/0/answers/{QUESTION_ID}"))
        .ok_or_else(|| {
            BackendError::Inference(format!(
                "no answer for question '{QUESTION_ID}' in the response"
            ))
        })?;

    let choice = answer
        .get("choice")
        .and_then(|c| c.as_str())
        .ok_or_else(|| BackendError::Inference("answer has no 'choice' field".into()))?;

    let intent = Intent::parse(choice)?;

    let confidence = answer
        .get("probabilities")
        .and_then(|p| p.get(choice))
        .and_then(|p| p.as_f64())
        .or_else(|| answer.get("confidence").and_then(|c| c.as_f64()))
        .ok_or_else(|| {
            BackendError::Inference("answer carried neither 'probabilities' nor 'confidence'".into())
        })?;

    Ok((intent, confidence as f32))
}

impl IntentBackend for LayaBackend {
    fn name(&self) -> &str {
        &self.name
    }

    fn predict(&self, transcript: &str) -> Result<(Intent, f32), BackendError> {
        let request = CString::new(build_request(transcript)).map_err(|_| {
            // Only reachable if a transcript carries a NUL, which STT should
            // never produce -- but a panic here would take down the worker.
            BackendError::Inference("request contained an interior NUL byte".into())
        })?;

        let raw = unsafe { (self.predict)(self.agent, request.as_ptr()) };
        if raw.is_null() {
            // The header: NULL from laya_predict means allocation failure only.
            return Err(BackendError::Inference(format!(
                "laya_predict returned NULL (allocation failure): {}",
                self.last_error_string()
            )));
        }

        let owned = Owned { ptr: raw, free: self.free_string };
        let text = owned.as_str()?;

        if std::env::var_os("ISLAND_LAYA_LOG_RAW").is_some() {
            eprintln!("[laya] {text}");
        }

        parse_answer(text)
    }
}

// ---------------------------------------------------------------------------
// These run without the DLL: they test our half of the contract, which is the
// half we can get wrong on our own.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_is_the_shape_the_docs_describe() {
        let v: serde_json::Value = serde_json::from_str(&build_request("open notepad")).unwrap();
        assert_eq!(v["state"], "open notepad");
        assert_eq!(v["questions"][QUESTION_ID]["type"], "choice");
        let criteria = v["questions"][QUESTION_ID]["criteria"].as_object().unwrap();
        assert_eq!(criteria.len(), 9, "9 options, and clarify is not one of them");
        assert!(criteria.contains_key("timer.set"));
        assert!(!criteria.contains_key("clarify"));
    }


    #[test]
    fn descriptions_fit_the_token_budget() {
        // LibLayaX rejects the request outright past 19 tokens per option, and
        // the failure is total: every case in the corpus errors. Word count is
        // a proxy for tokens, deliberately conservative.
        for (name, desc) in CRITERIA {
            let words = desc.split_whitespace().count();
            assert!(
                words <= MAX_WORDS_PER_OPTION,
                "'{name}' description is {words} words; keep it to {MAX_WORDS_PER_OPTION} \
                 or LibLayaX rejects the whole request"
            );
        }
    }

    #[test]
    fn every_criterion_is_a_label_we_can_parse() {
        for (name, _) in CRITERIA {
            Intent::parse(name).expect("criteria must match the Intent label set exactly");
        }
    }

    #[test]
    fn parses_a_choice_answer() {
        // Shape taken from the LibLayaX docs' choice example.
        let json = r#"{"results":[{"answers":{"intent":{
            "type":"choice","confidence":0.8491,
            "action":{"act_probability":1.0},
            "choice":"timer.set",
            "probabilities":{"timer.set":0.9649,"draft":0.0047,"notes.create":0.0304}}}}],
            "elapsed_ms":42,"backend":"cpu","device":"cpu"}"#;
        let (intent, conf) = parse_answer(json).unwrap();
        assert_eq!(intent, Intent::TimerSet);
        // The winning option's probability, NOT the 0.8491 peakedness figure.
        assert!((conf - 0.9649).abs() < 1e-4, "got {conf}");
    }

    #[test]
    fn falls_back_to_confidence_when_probabilities_are_absent() {
        let json = r#"{"results":[{"answers":{"intent":{
            "type":"choice","confidence":0.72,"choice":"draft"}}}]}"#;
        let (intent, conf) = parse_answer(json).unwrap();
        assert_eq!(intent, Intent::Draft);
        assert!((conf - 0.72).abs() < 1e-4);
    }

    #[test]
    fn an_error_object_is_an_error() {
        let json = r#"{"error":"request too long"}"#;
        assert!(parse_answer(json).is_err());
    }

    #[test]
    fn an_unknown_label_is_an_error_not_a_silent_default() {
        let json = r#"{"results":[{"answers":{"intent":{
            "choice":"notes.archive","probabilities":{"notes.archive":0.9}}}}]}"#;
        assert!(parse_answer(json).is_err());
    }
}
