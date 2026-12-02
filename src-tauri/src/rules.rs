//! Rules engine: fast, deterministic routing for commands we can recognise
//! with regexes. If nothing matches, `route` returns `None` and the cascade
//! moves on to Laya.

use regex::{Match, Regex};
use serde_json::{json, Value};

use crate::dispatch_contract::DispatchDecision;
use crate::tools::app_launch::AllowedApp;

pub struct RulesEngine {
    open: Regex,
    close_app: Regex,
    close_tab: Regex,
    search: Regex,
    type_into: Regex,
    note: Regex,
    copy: Regex,
    timer_set: Regex,
    timer_cancel: Regex,
    read_screen: Regex,
    excel_new: Regex,
    scroll: Regex,
    read_page: Regex,
    click: Regex,
}

/// A decision plus where it was found in the transcript.
struct Hit {
    start: usize,
    end: usize,
    decision: DispatchDecision,
}

impl Hit {
    fn new(m: Match<'_>, tool: &str, args: Value) -> Self {
        Hit {
            start: m.start(),
            end: m.end(),
            decision: DispatchDecision {
                tool: tool.to_string(),
                args,
                matched: m.as_str().trim().to_string(),
            },
        }
    }
}

impl Default for RulesEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl RulesEngine {
    pub fn new() -> Self {
        let re = |pattern: &str| Regex::new(pattern).expect("invalid rules-engine pattern");
        Self {
            // "open notepad", "open the calculator", "open anti-gravity"
            open: re(
                r"(?i)\bopen\s+(?:the\s+)?(?P<app>[a-z][a-z0-9 &'+\-]*?)(?:\s+(?:and|then)\b|\s*[,;]|\s*[.!?](?:\s|$)|\s*$)",
            ),
            // "close chrome", "quit the calculator", "close the app"
            close_app: re(
                r"(?i)\b(?:close|quit|exit)\s+(?:the\s+|my\s+|that\s+|this\s+)?(?P<app>[a-z][a-z0-9 &'+\-]*?)(?:\s+(?:and|then)\b|\s*[,;]|\s*[.!?](?:\s|$)|\s*$)",
            ),
            // "close the tab", "close the browser tab", "close this Chrome tab"
            close_tab: re(
                r"(?i)\bclose\s+(?:(?:the|this|that|current)\s+)*(?:(?:browser|chrome|brave|edge|firefox)\s+)?tab\b",
            ),
            // "search for rust lifetimes", "search cats", "brave search for flights"
            search: re(
                r"(?i)\b(?:(?P<browser>chrome|brave|edge|firefox|browser)\s+)?search(?:\s+for)?\s+(?P<query>.+?)(?:\s+(?:and\s+then|then)\b|\s*;|\s*[.!?](?:\s|$)|\s*$)",
            ),
            // "type cheap flights in chrome", "write hello world on the opened notepad"
            type_into: re(
                r"(?i)\b(?:type|write|enter|put)\s+(?P<text>.+?)\s+(?:in|into|on)\s+(?:the\s+)?(?P<app>[a-z][a-z0-9 &'+\-]*?)(?:\s+(?:and|then)\b|\s*[,;]|\s*[.!?](?:\s|$)|\s*$)",
            ),
            // "note: buy milk" (takes the rest of the transcript)
            note: re(r"(?i)\bnote\s*:\s*(?P<text>.+)$"),
            // "copy this: hello" (takes the rest of the transcript)
            copy: re(r"(?i)\bcopy\s+this\s*:\s*(?P<text>.+)$"),
            // "timer for 10 minutes", "set a timer for 5 mins"
            timer_set: re(
                r"(?i)\b(?:(?:set|start)\s+(?:a\s+)?)?timer\s+for\s+(?P<minutes>\d{1,4})\s*(?:minutes?|mins?)\b",
            ),
            // "cancel timer", "delete the recent timer", "stop the timer"
            timer_cancel: re(
                r"(?i)\b(?:cancel|delete|remove|stop|end)\s+(?:(?:the|my|that|this|recent|last|latest|current|most|a|an)\s+)*timer\b",
            ),
            // "read my screen", "what's on my screen", "what is on the screen"
            read_screen: re(
                r"(?i)\b(?:read\s+(?:my|the|this)\s+screen|what(?:'s|\s+is)\s+on\s+(?:my|the|this)\s+screen)\b",
            ),
            // "open a workbook", "create a new spreadsheet in Excel"
            excel_new: re(
                r"(?i)\b(?:open|create|make|new|start)\s+(?:a\s+|an\s+|the\s+|new\s+|blank\s+|fresh\s+|empty\s+)*(?:excel\s+)?(?:workbook|spreadsheet|excel\s+sheet)\b",
            ),
            // "scroll down", "scroll up on the page", "scroll to the bottom"
            scroll: re(
                r"(?i)\bscroll\s+(?:to\s+the\s+)?(?P<direction>down|up|bottom|top)\b",
            ),
            // "read this page", "scrape the website", "what's on this page"
            read_page: re(
                r"(?i)\b(?:read|scrape|summari[sz]e|check|what(?:'s|\s+is)\s+on)\s+(?:the\s+|this\s+|that\s+|current\s+|my\s+)?(?:page|website|site|webpage|search\s+results?|google\s+results?)\b",
            ),
            // "click the first link", "click Docs", "tap the third result"
            click: re(
                r"(?i)\b(?:click|tap)\s+(?:on\s+)?(?:the\s+)?(?:(?P<ordinal>first|second|third|fourth|fifth|sixth|1st|2nd|3rd|4th|5th|6th|\d+)(?:\s+(?:result|results|link|button))?|(?P<target>[a-z][a-z0-9 '&:._-]{1,80}?)(?:\s+(?:link|button|result))?)\s*$",
            ),
        }
    }

    /// Returns one decision per command found, in the order spoken.
    /// Returns `None` if nothing matched.
    #[cfg(test)]
    pub fn route(&self, transcript: &str) -> Option<Vec<DispatchDecision>> {
        self.route_with(transcript, None)
    }

    /// Like `route`, but knows which app Island touched last. That is what
    /// makes "write hello world on it" mean the Notepad that is already open.
    #[cfg(test)]
    pub fn route_with(
        &self,
        transcript: &str,
        recent_app: Option<String>,
    ) -> Option<Vec<DispatchDecision>> {
        self.route_with_resolver(transcript, recent_app, |_| None)
    }

    /// Like `route_with`, but can also turn an installed app's spoken name into
    /// its canonical name (for example "vscode" -> "Visual Studio Code").
    pub fn route_with_resolver<F>(
        &self,
        transcript: &str,
        recent_app: Option<String>,
        resolve_installed: F,
    ) -> Option<Vec<DispatchDecision>>
    where
        F: Fn(&str) -> Option<String>,
    {
        // Collapse whitespace so the patterns only deal with single spaces.
        let text = transcript.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return None;
        }
        // These need the planner: a compound browse ("search then read the
        // results") or writing generated code into an app. Handling them as
        // literal typing would paste the request, not its answer.
        if requires_planner(&text) {
            return None;
        }

        let mut hits: Vec<Hit> = Vec::new();

        for caps in self.open.captures_iter(&text) {
            let raw_app = &caps["app"];
            let lower = raw_app.to_lowercase();
            // If the user said "open brave search for flights", split app and search
            if let Some(idx) = lower.find(" search ") {
                let app_str = clean_app(&raw_app[..idx]);
                let search_tail = raw_app[idx + 1..].trim(); // "search for flights..."
                if !app_str.is_empty() {
                    let app = AllowedApp::parse(&app_str)
                        .map(|allowed| allowed.canonical().to_string())
                        .or_else(|| resolve_installed(&app_str))
                        .unwrap_or(app_str);
                    hits.push(Hit {
                        start: caps.get(0).unwrap().start(),
                        end: caps.get(0).unwrap().start() + "open ".len() + idx,
                        decision: DispatchDecision {
                            tool: "app.launch".to_string(),
                            args: json!({ "app": app }),
                            matched: format!("open {}", &raw_app[..idx]),
                        },
                    });
                }
                if let Some(scaps) = self.search.captures(search_tail) {
                    let query = scaps["query"].trim();
                    if !query.is_empty() {
                        let search_start = caps.get(0).unwrap().start() + "open ".len() + idx + 1;
                        hits.push(Hit {
                            start: search_start,
                            end: caps.get(0).unwrap().end(),
                            decision: DispatchDecision {
                                tool: "search.web".to_string(),
                                args: json!({ "query": query }),
                                matched: search_tail.to_string(),
                            },
                        });
                    }
                }
                continue;
            }

            let app = clean_app(raw_app);
            // "open a workbook in Excel" is an Excel action, not a request to
            // launch an app called "a workbook in excel".
            if is_sheet_phrase(&app) {
                continue;
            }
            if !app.is_empty() {
                // Speech-to-text gives "note pad" and "google chrome". The
                // canonical name is what the schema enum and executor expect.
                let app = AllowedApp::parse(&app)
                    .map(|allowed| allowed.canonical().to_string())
                    .or_else(|| resolve_installed(&app))
                    .unwrap_or(app);
                hits.push(Hit::new(
                    caps.get(0).unwrap(),
                    "app.launch",
                    json!({ "app": app }),
                ));
            }
        }

        for caps in self.close_app.captures_iter(&text) {
            let app = clean_app(&caps["app"]);
            if let Some(app) = resolve_app(&app, recent_app.as_deref(), &resolve_installed) {
                hits.push(Hit::new(
                    caps.get(0).unwrap(),
                    "app.close",
                    json!({ "app": app }),
                ));
            }
        }

        for m in self.close_tab.find_iter(&text) {
            hits.push(Hit::new(m, "browser.close_tab", json!({})));
        }

        for caps in self.search.captures_iter(&text) {
            let query = caps["query"].trim();
            if !query.is_empty() {
                if let Some(browser) = caps.name("browser") {
                    let b = clean_app(browser.as_str());
                    let app = AllowedApp::parse(&b)
                        .map(|allowed| allowed.canonical().to_string())
                        .unwrap_or(b);
                    hits.push(Hit {
                        start: browser.start(),
                        end: browser.end(),
                        decision: DispatchDecision {
                            tool: "app.launch".to_string(),
                            args: json!({ "app": app }),
                            matched: browser.as_str().trim().to_string(),
                        },
                    });
                }
                let full_match = caps.get(0).unwrap();
                let search_start = if let Some(browser) = caps.name("browser") {
                    browser.end()
                } else {
                    full_match.start()
                };
                hits.push(Hit {
                    start: search_start,
                    end: full_match.end(),
                    decision: DispatchDecision {
                        tool: "search.web".to_string(),
                        args: json!({ "query": query }),
                        matched: text[search_start..full_match.end()].trim().to_string(),
                    },
                });
            }
        }

        for caps in self.type_into.captures_iter(&text) {
            let body = caps["text"].trim();
            let app = clean_app(&caps["app"]);
            // Sheet data goes through excel.write, never through keystrokes.
            if is_sheet_phrase(&app) {
                continue;
            }
            // Only treat this as a typing command when the target is an app we
            // can actually focus, or a word like "it" that refers to the app we
            // just used. That keeps "what type of car do you drive in London?"
            // from becoming a typing command.
            if body.is_empty() {
                continue;
            }
            if let Some(app) = resolve_app(&app, recent_app.as_deref(), &resolve_installed) {
                hits.push(Hit::new(
                    caps.get(0).unwrap(),
                    "keyboard.type",
                    json!({ "app": app, "text": body }),
                ));
            }
        }

        for caps in self.note.captures_iter(&text) {
            let body = caps["text"].trim();
            if !body.is_empty() {
                hits.push(Hit::new(
                    caps.get(0).unwrap(),
                    "notes.create",
                    json!({ "text": body }),
                ));
            }
        }

        for caps in self.copy.captures_iter(&text) {
            let body = caps["text"].trim();
            if !body.is_empty() {
                hits.push(Hit::new(
                    caps.get(0).unwrap(),
                    "clipboard.set",
                    json!({ "text": body }),
                ));
            }
        }

        for caps in self.timer_set.captures_iter(&text) {
            if let Ok(minutes) = caps["minutes"].parse::<u32>() {
                if minutes > 0 {
                    hits.push(Hit::new(
                        caps.get(0).unwrap(),
                        "timer.set",
                        json!({ "minutes": minutes, "label": null }),
                    ));
                }
            }
        }

        for m in self.timer_cancel.find_iter(&text) {
            // id = null means "the most recent timer"; the tool resolves it.
            hits.push(Hit::new(m, "timer.cancel", json!({ "id": null })));
        }

        for m in self.read_screen.find_iter(&text) {
            // window = null means "the window the user is looking at".
            hits.push(Hit::new(m, "screen.read_text", json!({ "window": null })));
        }

        for m in self.excel_new.find_iter(&text) {
            hits.push(Hit::new(m, "excel.open", json!({})));
        }

        for caps in self.scroll.captures_iter(&text) {
            let direction = match caps["direction"].to_ascii_lowercase().as_str() {
                "up" | "top" => "up",
                _ => "down",
            };
            hits.push(Hit::new(
                caps.get(0).unwrap(),
                "browser.scroll",
                json!({ "direction": direction, "pages": 1 }),
            ));
        }

        for m in self.read_page.find_iter(&text) {
            hits.push(Hit::new(m, "browser.read_page", json!({})));
        }

        for caps in self.click.captures_iter(&text) {
            if let Some(ordinal) = caps.name("ordinal") {
                if let Some(index) = ordinal_index(ordinal.as_str()) {
                    hits.push(Hit::new(
                        caps.get(0).unwrap(),
                        "browser.click",
                        json!({ "target": null, "index": index }),
                    ));
                }
            } else if let Some(target) = caps.name("target") {
                let target = clean_app(target.as_str());
                if !target.is_empty() {
                    hits.push(Hit::new(
                        caps.get(0).unwrap(),
                        "browser.click",
                        json!({ "target": target, "index": null }),
                    ));
                }
            }
        }

        // Speak order. If two matches overlap, the one that starts first wins.
        // That is why "search how to open jars" is one search, not search + open.
        hits.sort_by_key(|h| h.start);
        let mut decisions = Vec::new();
        let mut last_end = 0;
        let mut current = recent_app;
        for hit in hits {
            if hit.start < last_end {
                continue;
            }
            last_end = hit.end;
            let mut decision = hit.decision;
            let kind = decision.tool.clone();
            if kind == "app.launch" {
                // Remember the app the same way the dispatcher will receive it:
                // built-ins are canonical, discovered apps keep their name.
                if let Some(app) = decision.args.get("app").and_then(Value::as_str) {
                    current = Some(app.to_string());
                }
            } else if kind == "keyboard.type" {
                // "write hello on it" after Excel was opened must not become a
                // typing command. Excel data goes through excel.write.
                let app_name = decision
                    .args
                    .get("app")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if crate::tools::excel::is_spreadsheet_name(app_name) {
                    continue;
                }
                if app_name.is_empty() {
                    let Some(app) = current.as_deref() else {
                        continue;
                    };
                    if crate::tools::excel::is_spreadsheet_name(app) {
                        continue;
                    }
                    decision.args["app"] = json!(app);
                }
            } else if kind == "app.close" {
                let needs_context = decision.args.get("app").and_then(Value::as_str) == Some("");
                if needs_context {
                    let Some(app) = current.as_deref() else {
                        continue;
                    };
                    decision.args["app"] = json!(app);
                }
            }
            decisions.push(decision);
        }

        if decisions.is_empty() {
            None
        } else {
            Some(decisions)
        }
    }
}

/// A phrase that names sheet data rather than an app. "open a workbook in
/// Excel" must not become `app.launch("a workbook in excel")`. "open excel"
/// itself is still a normal app launch.
fn is_sheet_phrase(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("workbook")
        || lower.contains("spreadsheet")
        || lower.contains("excel sheet")
        || lower.contains("sheet in")
}

fn clean_app(raw: &str) -> String {
    let lowered = raw.trim().to_lowercase();
    let cleaned: String = lowered
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '&' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let cleaned = cleaned.trim();
    let cleaned = cleaned.strip_prefix("the ").unwrap_or(cleaned);
    let cleaned = cleaned.strip_suffix(" please").unwrap_or(cleaned);
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Turn the app words from a command into a canonical name.
///
/// An empty string is returned for "it", "that app" and similar. The caller
/// fills those in from the app used earlier in the same sentence, or from the
/// app used in the previous utterance. `None` means the words are not an app,
/// so the command is left for the LLM.
fn resolve_app<F>(raw: &str, recent_app: Option<&str>, resolve_installed: &F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    if raw.is_empty() {
        return None;
    }
    if let Some(app) = AllowedApp::parse(raw) {
        return Some(app.canonical().to_string());
    }
    if let Some(app) = resolve_installed(raw) {
        return Some(app);
    }
    if is_referential(raw) {
        return Some(recent_app.unwrap_or_default().to_string());
    }
    None
}

/// "first" / "1st" / "3" -> 1-based page position.
fn ordinal_index(value: &str) -> Option<u32> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "first" | "1st" | "1" => Some(1),
        "second" | "2nd" | "2" => Some(2),
        "third" | "3rd" | "3" => Some(3),
        "fourth" | "4th" | "4" => Some(4),
        "fifth" | "5th" | "5" => Some(5),
        "sixth" | "6th" | "6" => Some(6),
        other => other.parse::<u32>().ok().filter(|number| *number > 0),
    }
}

/// Requests that cannot be handled by the deterministic rules: a browse that
/// continues into reading/clicking, or generated code that must be written
/// into an app. The planner can choose the right tools and produce the text.
pub fn requires_planner(transcript: &str) -> bool {
    let lower = transcript.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));

    let browsy = has(&["read", "scrape", "summar", "click", "browse"]);
    let searching = has(&["search", "google", "find"]);
    let results = has(&["result", "results", "page", "site", "website", "link", "links"]);
    if browsy && searching && results {
        return true;
    }

    let writes = has(&["write", "type", "insert", "put", "paste"]);
    let app_target = has(&[
        "focused",
        "vscode",
        "vs code",
        "visual studio code",
        "notepad",
        "cursor",
        "excel",
        " word ",
        "powerpoint",
    ]);
    let generative = has(&[
        "python",
        "javascript",
        "typescript",
        "java",
        "code",
        "script",
        "program",
        "function",
        "table of",
        "sql",
        "html",
        "css",
        "algorithm",
        "markdown",
        "json",
    ]);
    if writes && app_target && generative {
        return true;
    }

    // "Write the code in Python to print the table of 12" names no app, but it
    // still needs the model to generate the program. The planner writes it into
    // the editor that is open instead of reading it out on the pill. Prose
    // requests (a note, a poem, an email) stay on the normal path.
    //
    // This branch compares whole words: "vscode" contains "code", but it is an
    // app name, not a request to write a program.
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let has_word = |choices: &[&str]| choices.iter().any(|word| words.contains(word));
    let prose = has_word(&[
        "note", "notes", "clipboard", "poem", "essay", "story", "letter", "email", "summary",
    ]);
    let asks_for_code = has_word(&[
        "write", "generate", "create", "make", "code", "script", "program", "print",
    ]);
    let code_subject = has_word(&[
        "python",
        "javascript",
        "typescript",
        "java",
        "code",
        "script",
        "program",
        "function",
        "sql",
        "html",
        "css",
        "algorithm",
        "markdown",
        "json",
    ]) || lower.contains("table of");
    asks_for_code && code_subject && !prose
}

/// True when the user asked for the content or a summary of a page, so the
/// rules-tier `browser.read_page` result should be answered by the LLM.
pub fn wants_page_answer(transcript: &str) -> bool {
    let lower = transcript.to_ascii_lowercase();
    [
        "what",
        "summar",
        "explain",
        "read",
        "scrape",
        "tell me",
        "describe",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

fn is_referential(app: &str) -> bool {
    matches!(
        app,
        "it" | "app"
            | "window"
            | "this"
            | "that"
            | "current app"
            | "same app"
            | "opened app"
            | "open app"
            | "this app"
            | "that app"
            | "the app"
            | "the window"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(s: &str) -> Option<Vec<DispatchDecision>> {
        RulesEngine::new().route(s)
    }

    fn one(s: &str) -> DispatchDecision {
        let decisions = route(s).expect("should match");
        assert_eq!(
            decisions.len(),
            1,
            "expected exactly one decision for {s:?}"
        );
        decisions.into_iter().next().unwrap()
    }

    #[test]
    fn open_app() {
        let d = one("open notepad");
        assert_eq!(d.tool, "app.launch");
        assert_eq!(d.args, json!({ "app": "notepad" }));
    }

    #[test]
    fn open_is_case_and_punctuation_tolerant() {
        let d = one("  OPEN the Calculator!  ");
        assert_eq!(d.args, json!({ "app": "calculator" }));
    }

    #[test]
    fn open_survives_speech_to_text_spacing_and_browsers() {
        for (phrase, app) in [
            ("open note pad", "notepad"),
            ("open notepad", "notepad"),
            ("open google chrome", "chrome"),
            ("open brave", "brave"),
            ("open brave browser", "brave"),
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "app.launch", "{phrase}");
            assert_eq!(d.args, json!({ "app": app }), "{phrase}");
        }
    }

    #[test]
    fn type_into_an_app() {
        let d = one("type cheap flights in chrome");
        assert_eq!(d.tool, "keyboard.type");
        assert_eq!(d.args, json!({ "app": "chrome", "text": "cheap flights" }));

        let d = one("type hello world into notepad");
        assert_eq!(d.args, json!({ "app": "notepad", "text": "hello world" }));

        let d = one("type the address on the browser");
        assert_eq!(d.args, json!({ "app": "browser", "text": "the address" }));
    }

    #[test]
    fn ordinary_sentences_that_use_the_word_type_are_not_typing_commands() {
        assert!(route("what type of car do you drive in London?").is_none());
        assert!(route("which type of coffee do you like in the morning?").is_none());
    }

    #[test]
    fn type_into_an_app_we_cannot_focus_is_not_routed() {
        assert!(route("type my password into powershell").is_none());
    }

    #[test]
    fn brave_search_routes_properly() {
        // "brave search for flights to udaipur" launches Brave and searches for flights
        let ds = route("brave search for flights to udaipur").unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].tool, "app.launch");
        assert_eq!(ds[0].args, json!({ "app": "brave" }));
        assert_eq!(ds[1].tool, "search.web");
        assert_eq!(ds[1].args, json!({ "query": "flights to udaipur" }));

        // "open brave search for flights to udaipur" also splits open brave + search
        let ds2 = route("open brave search for flights to udaipur").unwrap();
        assert_eq!(ds2.len(), 2);
        assert_eq!(ds2[0].tool, "app.launch");
        assert_eq!(ds2[0].args, json!({ "app": "brave" }));
        assert_eq!(ds2[1].tool, "search.web");
        assert_eq!(ds2[1].args, json!({ "query": "flights to udaipur" }));
    }

    #[test]
    fn search_query() {
        let d = one("search for rust lifetimes");
        assert_eq!(d.tool, "search.web");
        assert_eq!(d.args, json!({ "query": "rust lifetimes" }));
    }

    #[test]
    fn search_keeps_and_inside_the_query() {
        let d = one("search for salt and pepper recipes");
        assert_eq!(d.args, json!({ "query": "salt and pepper recipes" }));
    }

    #[test]
    fn search_swallows_open_inside_its_query() {
        let d = one("search how to open jars");
        assert_eq!(d.tool, "search.web");
        assert_eq!(d.args, json!({ "query": "how to open jars" }));
    }

    #[test]
    fn note_takes_the_rest() {
        let d = one("Note: buy milk");
        assert_eq!(d.tool, "notes.create");
        assert_eq!(d.args, json!({ "text": "buy milk" }));
    }

    #[test]
    fn note_swallows_commands_inside_its_text() {
        let d = one("note: remember to open the window");
        assert_eq!(d.args, json!({ "text": "remember to open the window" }));
    }

    #[test]
    fn copy_this() {
        let d = one("copy this: hello world");
        assert_eq!(d.tool, "clipboard.set");
        assert_eq!(d.args, json!({ "text": "hello world" }));
    }

    #[test]
    fn timer_set() {
        let d = one("set a timer for 10 minutes");
        assert_eq!(d.tool, "timer.set");
        assert_eq!(d.args, json!({ "minutes": 10, "label": null }));
        assert_eq!(
            one("timer for 1 minute").args,
            json!({ "minutes": 1, "label": null })
        );
        assert_eq!(
            one("start a timer for 5 mins").args,
            json!({ "minutes": 5, "label": null })
        );
    }

    #[test]
    fn zero_minute_timer_is_ignored() {
        assert!(route("timer for 0 minutes").is_none());
    }

    #[test]
    fn timer_cancel() {
        for phrase in ["cancel timer", "cancel the timer"] {
            let d = one(phrase);
            assert_eq!(d.tool, "timer.cancel");
            assert_eq!(d.args, json!({ "id": null }));
        }
    }

    #[test]
    fn timer_cancel_understands_delete_and_stop() {
        for phrase in [
            "cancel timer",
            "cancel the timer",
            "delete a recent timer",
            "delete the most recent timer",
            "remove the last timer",
            "stop my timer",
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "timer.cancel", "{phrase}");
            assert_eq!(d.args, json!({ "id": null }), "{phrase}");
        }
    }

    #[test]
    fn read_the_screen() {
        for phrase in [
            "read my screen",
            "read the screen",
            "what's on my screen?",
            "what is on the screen",
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "screen.read_text", "{phrase}");
            assert_eq!(d.args, json!({ "window": null }), "{phrase}");
        }
    }

    #[test]
    fn opening_a_workbook_is_an_excel_action() {
        for phrase in [
            "open a workbook",
            "open a workbook in excel",
            "create a new workbook",
            "create a new spreadsheet",
            "make a spreadsheet",
            "new excel workbook",
            "start a blank workbook",
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "excel.open", "{phrase}");
            assert_eq!(d.args, json!({}), "{phrase}");
        }
    }

    #[test]
    fn opening_excel_itself_still_launches_the_app() {
        for phrase in ["open excel", "open microsoft excel"] {
            let d = one(phrase);
            assert_eq!(d.tool, "app.launch", "{phrase}");
        }
    }

    #[test]
    fn opening_excel_then_a_workbook_gives_two_actions() {
        let decisions = route("open excel and create a new workbook").unwrap();
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].tool, "app.launch");
        assert_eq!(decisions[1].tool, "excel.open");
    }

    #[test]
    fn sheet_data_is_never_routed_to_the_keyboard() {
        // Excel is not a built-in typing target, so the LLM decides.
        assert!(route("write hello in excel").is_none());
        // Even after Excel was the recent app, "write ... on it" is not typing.
        assert!(RulesEngine::new()
            .route_with("write hello on it", Some("excel".to_string()))
            .is_none());
        assert!(route("write 1 2 3 in the excel sheet").is_none());
    }

    #[test]
    fn system_settings_and_new_apps_open() {
        assert_eq!(
            one("open system settings").args,
            json!({ "app": "settings" })
        );
        assert_eq!(
            one("open task manager").args,
            json!({ "app": "task_manager" })
        );
        assert_eq!(one("open paint").args, json!({ "app": "paint" }));
    }

    #[test]
    fn close_an_app() {
        for (phrase, app) in [
            ("close chrome", "chrome"),
            ("quit notepad", "notepad"),
            ("exit the calculator", "calculator"),
            ("close the system settings", "settings"),
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "app.close", "{phrase}");
            assert_eq!(d.args, json!({ "app": app }), "{phrase}");
        }
    }

    #[test]
    fn close_a_browser_tab() {
        for phrase in [
            "close the browser tab",
            "close this tab",
            "close the current tab",
            "close the chrome tab",
        ] {
            let d = one(phrase);
            assert_eq!(d.tool, "browser.close_tab", "{phrase}");
            assert_eq!(d.args, json!({}), "{phrase}");
        }
    }

    #[test]
    fn write_on_the_opened_notepad_names_notepad() {
        let d = one("write hello world on the opened notepad");
        assert_eq!(d.tool, "keyboard.type");
        assert_eq!(d.args, json!({ "app": "notepad", "text": "hello world" }));
    }

    #[test]
    fn a_reference_to_it_uses_the_app_from_the_last_utterance() {
        let rules = RulesEngine::new();
        let decisions = rules
            .route_with("write hello world on it", Some("notepad".to_string()))
            .expect("should match with context");
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].tool, "keyboard.type");
        assert_eq!(
            decisions[0].args,
            json!({ "app": "notepad", "text": "hello world" })
        );
    }

    #[test]
    fn an_app_discovered_on_this_pc_is_passed_through_by_name() {
        let d = one("open spotify");
        assert_eq!(d.tool, "app.launch");
        assert_eq!(d.args, json!({ "app": "spotify" }));
    }

    #[test]
    fn a_discovered_app_is_remembered_for_it_within_the_same_command() {
        let decisions = route("open spotify then write hello on it").unwrap();
        assert_eq!(decisions[0].tool, "app.launch");
        assert_eq!(decisions[0].args, json!({ "app": "spotify" }));
        assert_eq!(decisions[1].tool, "keyboard.type");
        assert_eq!(
            decisions[1].args,
            json!({ "app": "spotify", "text": "hello" })
        );
    }

    #[test]
    fn a_reference_without_context_is_left_for_the_llm() {
        assert!(route("write hello world on it").is_none());
        assert!(route("close it").is_none());
    }

    #[test]
    fn a_reference_inside_one_sentence_uses_the_app_it_just_opened() {
        let decisions = route("open notepad then write hello world on the opened notepad").unwrap();
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].tool, "app.launch");
        assert_eq!(decisions[1].tool, "keyboard.type");
        assert_eq!(
            decisions[1].args,
            json!({ "app": "notepad", "text": "hello world" })
        );
    }

    #[test]
    fn opening_and_closing_are_not_confused() {
        assert_eq!(one("open chrome").tool, "app.launch");
        assert_eq!(one("close chrome").tool, "app.close");
    }

    #[test]
    fn two_matches_give_two_decisions_in_order() {
        let ds = route("open notepad and set a timer for 5 minutes").unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].tool, "app.launch");
        assert_eq!(ds[0].args, json!({ "app": "notepad" }));
        assert_eq!(ds[1].tool, "timer.set");
        assert_eq!(ds[1].args, json!({ "minutes": 5, "label": null }));
    }

    #[test]
    fn comma_and_then_separate_commands() {
        let ds = route("open notepad, then search for cats").unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[1].args, json!({ "query": "cats" }));
    }

    #[test]
    fn command_then_note() {
        let ds = route("open notepad and note: buy milk").unwrap();
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].tool, "app.launch");
        assert_eq!(ds[1].tool, "notes.create");
    }

    #[test]
    fn nothing_matches_returns_none() {
        assert!(route("what's the weather like today").is_none());
        assert!(route("").is_none());
        assert!(route("   ").is_none());
    }

    #[test]
    fn scrolling_a_page_routes_to_the_browser() {
        let d = one("scroll down");
        assert_eq!(d.tool, "browser.scroll");
        assert_eq!(d.args, json!({ "direction": "down", "pages": 1 }));

        let up = one("scroll up on the page");
        assert_eq!(up.args, json!({ "direction": "up", "pages": 1 }));
    }

    #[test]
    fn reading_the_current_page_routes_to_the_browser() {
        for phrase in ["read this page", "scrape the website", "summarise the page"] {
            assert_eq!(one(phrase).tool, "browser.read_page", "{phrase}");
        }
    }

    #[test]
    fn clicking_a_link_by_position_or_name() {
        let first = one("click the first link");
        assert_eq!(first.tool, "browser.click");
        assert_eq!(first.args, json!({ "target": null, "index": 1 }));

        let named = one("click Docs");
        assert_eq!(named.tool, "browser.click");
        assert_eq!(named.args, json!({ "target": "docs", "index": null }));
    }

    #[test]
    fn compound_browsing_goes_to_the_planner() {
        assert!(requires_planner("search for rust lifetimes and read the results"));
        assert!(requires_planner("google flights then click the first link"));
        assert!(!requires_planner("search for rust lifetimes"));
        assert!(!requires_planner("scroll down"));
    }

    #[test]
    fn generated_code_written_into_an_app_goes_to_the_planner() {
        assert!(requires_planner(
            "write a table of 12 in python in the focused vscode app"
        ));
        assert!(requires_planner("write a python function in notepad"));
        assert!(!requires_planner("write hello world in notepad"));
    }

    #[test]
    fn generated_code_without_an_app_name_still_goes_to_the_planner() {
        // The editor that is open is the destination; answering on the pill
        // with the code would lose the request.
        assert!(requires_planner("write the code in python to print the table of 12"));
        assert!(requires_planner("write a python script that prints the table of 12"));
        // Notes and prose are not code and stay on the normal path.
        assert!(!requires_planner("note: buy python book"));
        assert!(!requires_planner("write a poem about code"));
    }

    #[test]
    fn installed_apps_are_resolved_to_their_canonical_names() {
        let engine = RulesEngine::new();
        let resolve = |name: &str| match name {
            "vscode" => Some("Visual Studio Code".to_string()),
            "anti-gravity" | "anti gravity" => Some("Antigravity".to_string()),
            "freebuf" => Some("Freebuff".to_string()),
            _ => None,
        };

        let decisions = engine
            .route_with_resolver("open vscode", None, resolve)
            .unwrap();
        assert_eq!(decisions[0].args, json!({ "app": "Visual Studio Code" }));

        let decisions = engine
            .route_with_resolver("open anti-gravity", None, resolve)
            .unwrap();
        assert_eq!(decisions[0].args, json!({ "app": "Antigravity" }));

        let decisions = engine
            .route_with_resolver("open freebuf", None, resolve)
            .unwrap();
        assert_eq!(decisions[0].args, json!({ "app": "Freebuff" }));
    }
}
