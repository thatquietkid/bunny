//! Strict JSON schemas for every tool, in the OpenAI function-calling format.
//!
//! The rules (from the task):
//! * `"strict": true` on every tool.
//! * `"additionalProperties": false` on every `parameters` object.
//! * Every field is listed in `"required"`.
//! * A field that is optional in practice is still required, but its type
//!   allows `null`, e.g. `["integer", "null"]`.
//!
//! The tests below hold these schemas and `ToolCall::from_decision` (the code
//! that actually checks arguments) to each other, so they cannot drift apart.
//! If a schema is ever rejected, fix the schema here. Do not loosen the
//! dispatcher or `from_decision`.
//!
//! Shape: the flat "Responses API" form. For the older Chat Completions API,
//! put `name`, `description`, `parameters` and `strict` inside a `"function"`
//! key instead (`chat_completions_tools()` does that for you).

// Nothing calls this yet (the provider / prompt builder will), so silence
// "never used" warnings for now. Remove this line once it is wired in.
#![allow(dead_code)]

use serde_json::{json, Value};

/// The well-known apps that keep their original aliases and special launch
/// rules. The schemas accept any installed app by name; this list is used by
/// tests and the diagnostics panel.
pub const APP_NAMES: [&str; 13] = [
    "notepad",
    "calculator",
    "browser",
    "chrome",
    "brave",
    "edge",
    "firefox",
    "explorer",
    "clock",
    "settings",
    "camera",
    "task_manager",
    "paint",
];

fn tool(name: &str, description: &str, properties: Value) -> Value {
    let required: Vec<String> = properties
        .as_object()
        .map(|props| props.keys().cloned().collect())
        .unwrap_or_default();
    let mut parameters = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false
    });
    // Some OpenAI-compatible providers (Groq) reject a `required` array when
    // there are no properties. With no fields the schema is already fully
    // constrained, so omitting `required` is equivalent.
    if !required.is_empty() {
        parameters["required"] = json!(required);
    }
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": parameters,
        "strict": true
    })
}

/// Every tool, in the flat Responses API format. Attach this array as `tools`.
pub fn tools() -> Vec<Value> {
    vec![
        tool(
            "notes.create",
            "Save a new note. Use when the user wants to remember or write something down.",
            json!({
                "text": {
                    "type": "string",
                    "description": "The note text, at most 10000 characters."
                }
            }),
        ),
        tool(
            "notes.delete",
            "Delete a saved note. The user is asked to confirm before it happens.",
            json!({
                "id": {
                    "type": ["integer", "null"],
                    "description": "The note number to delete, or null for the most recent note."
                }
            }),
        ),
        tool(
            "notes.delete_last",
            "Delete the most recent note. The user is asked to confirm before it happens.",
            json!({}),
        ),
        tool(
            "clipboard.set",
            "Replace the clipboard text. The user is asked to confirm before it happens.",
            json!({
                "text": {
                    "type": "string",
                    "description": "The text to put on the clipboard, at most 100000 characters."
                }
            }),
        ),
        tool(
            "clipboard.read",
            "Read the text on the clipboard, such as an email the user copied. Use it when the user asks you to summarise, explain or rewrite something they have copied.",
            json!({}),
        ),
        tool(
            "screen.read_text",
            "Read the text that is visible in a window, with on-device OCR. Use this when the user asks what is on their screen, asks you to read a page, an email or a document on screen, or when you need the visible text before you answer. The text is masked before the model sees it.",
            json!({
                "window": {
                    "type": ["string", "null"],
                    "description": "Part of the window title to read, or null for the window the user is looking at."
                }
            }),
        ),
        tool(
            "app.launch",
            "Open an app installed on this PC (anything in the Start Menu, such as Spotify, Visual Studio Code or Notepad). If the app is already open, its window is focused instead of opening a second copy.",
            json!({
                "app": {
                    "type": "string",
                    "description": "Name of the installed app to open, as the user said it."
                }
            }),
        ),
        tool(
            "app.close",
            "Close an installed app that is running, like clicking its X button. Use when the user asks to close, quit or exit an app. Unsaved work still prompts to save.",
            json!({
                "app": {
                    "type": "string",
                    "description": "Name of the installed app to close."
                }
            }),
        ),
        tool(
            "browser.close_tab",
            "Close the current tab in the most recently used browser window. Use when the user asks to close a browser tab.",
            json!({}),
        ),
        tool(
            "browser.read_page",
            "Read the text of the page currently open in the browser. Use when the user asks to read, scrape or summarise the current website or search results. Returns the page text so you can answer.",
            json!({}),
        ),
        tool(
            "browser.scroll",
            "Scroll the page in the current browser window. Use when the user says to scroll down or up on a website.",
            json!({
                "direction": {
                    "type": "string",
                    "enum": ["up", "down"],
                    "description": "Which way to scroll."
                },
                "pages": {
                    "type": "integer",
                    "description": "How many page-like steps to scroll, from 1 to 10."
                }
            }),
        ),
        tool(
            "browser.click",
            "Click a link or button on the page in the current browser window. Give the visible link text, or a 1-based position on the page.",
            json!({
                "target": {
                    "type": ["string", "null"],
                    "description": "Visible text of the link or button, or null when using index."
                },
                "index": {
                    "type": ["integer", "null"],
                    "description": "1-based position among the page's links, or null when using target."
                }
            }),
        ),
        tool(
            "search.web",
            "Search the web with Google. Opens the results in the default browser.",
            json!({
                "query": {
                    "type": "string",
                    "description": "What to search for, at most 500 characters."
                }
            }),
        ),
        tool(
            "keyboard.type",
            "Type text into an installed app on the user's behalf. Opens or focuses the app first, then types. Use for requests like 'type cheap flights in Chrome'.",
            json!({
                "app": {
                    "type": "string",
                    "description": "Name of the installed app to type into."
                },
                "text": {
                    "type": "string",
                    "description": "The text to type, at most 2000 characters."
                }
            }),
        ),
        tool(
            "excel.open",
            "Open a new workbook in Microsoft Excel, or focus the workbook that is already open. Use when the user asks to open, create, make or start a workbook or spreadsheet.",
            json!({}),
        ),
        tool(
            "excel.write",
            "Write plain text and numbers into a Microsoft Excel sheet. Separate columns with tab characters and rows with new lines. Formulas are rejected. Use this instead of keyboard.type for spreadsheet data.",
            json!({
                "text": {
                    "type": "string",
                    "description": "Tab-separated rows: columns separated by tabs and rows by new lines, at most 40000 characters."
                },
                "start_cell": {
                    "type": ["string", "null"],
                    "description": "Top-left cell in A1 form, such as \"A1\" or \"B3\", or null to start at A1."
                },
                "sheet": {
                    "type": ["string", "null"],
                    "description": "Worksheet name, or null for the active sheet."
                }
            }),
        ),
        tool(
            "timer.set",
            "Start a timer in the Windows Clock app. Use this for every request to time something.",
            json!({
                "minutes": {
                    "type": "integer",
                    "description": "Whole minutes, from 1 to 1440."
                },
                "label": {
                    "type": ["string", "null"],
                    "description": "A short name for the timer (at most 100 characters), or null for none."
                }
            }),
        ),
        tool(
            "timer.cancel",
            "Cancel a running timer. The user is asked to confirm before it happens.",
            json!({
                "id": {
                    "type": ["integer", "null"],
                    "description": "The timer number to cancel, or null for the most recent timer."
                }
            }),
        ),
    ]
}

/// One tool's schema by name.
pub fn schema_for(name: &str) -> Option<Value> {
    tools().into_iter().find(|t| t["name"] == name)
}

/// The same tools in the Chat Completions format (`function` key wrapper), for
/// providers that only speak that older API.
pub fn chat_completions_tools() -> Vec<Value> {
    tools()
        .into_iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t["name"],
                    "description": t["description"],
                    "parameters": t["parameters"],
                    "strict": true
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch_contract::DispatchDecision;
    use crate::executor::ToolCall;
    use crate::rules::RulesEngine;
    use crate::tools::app_launch::AllowedApp;
    use std::collections::BTreeSet;

    // ---- a tiny checker for the part of JSON Schema we use -------------------

    fn type_names(schema: &Value) -> Vec<&str> {
        match &schema["type"] {
            Value::String(s) => vec![s.as_str()],
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        }
    }

    fn matches_type(value: &Value, name: &str) -> bool {
        match name {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "null" => value.is_null(),
            "object" => value.is_object(),
            _ => false,
        }
    }

    /// Does `args` satisfy `parameters`? Returns the first problem found.
    fn check(parameters: &Value, args: &Value) -> Result<(), String> {
        let map = args.as_object().ok_or("arguments are not an object")?;
        let props = parameters["properties"].as_object().ok_or("no properties")?;
        let required: BTreeSet<&str> = parameters["required"]
            .as_array()
            .map(|fields| fields.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for name in &required {
            if !map.contains_key(*name) {
                return Err(format!("missing {name}"));
            }
        }
        for (key, value) in map {
            let prop = props.get(key).ok_or(format!("unexpected {key}"))?;
            if !type_names(prop).iter().any(|t| matches_type(value, t)) {
                return Err(format!("{key} has the wrong type"));
            }
            if let Some(options) = prop["enum"].as_array() {
                if !options.contains(value) {
                    return Err(format!("{key} is not one of the allowed values"));
                }
            }
        }
        Ok(())
    }

    fn parameters_of(name: &str) -> Value {
        schema_for(name).unwrap()["parameters"].clone()
    }

    // ---- shape: the strict-mode rules -------------------------------------------

    #[test]
    fn there_is_one_schema_per_tool_and_names_are_unique() {
        let names: Vec<String> = tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let unique: BTreeSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "duplicate tool name");
        assert_eq!(
            names,
            [
                "notes.create",
                "notes.delete",
                "notes.delete_last",
                "clipboard.set",
                "clipboard.read",
                "screen.read_text",
                "app.launch",
                "app.close",
                "browser.close_tab",
                "browser.read_page",
                "browser.scroll",
                "browser.click",
                "search.web",
                "keyboard.type",
                "excel.open",
                "excel.write",
                "timer.set",
                "timer.cancel"
            ]
        );
    }

    #[test]
    fn every_tool_is_strict_and_closed() {
        for t in tools() {
            let name = t["name"].as_str().unwrap();
            assert_eq!(t["type"], "function", "{name}");
            assert_eq!(t["strict"], true, "{name}: strict must be on");
            assert!(
                !t["description"].as_str().unwrap_or("").trim().is_empty(),
                "{name}: needs a description"
            );
            let p = &t["parameters"];
            assert_eq!(p["type"], "object", "{name}");
            assert_eq!(
                p["additionalProperties"],
                Value::Bool(false),
                "{name}: additionalProperties must be false"
            );
        }
    }

    #[test]
    fn every_field_is_required() {
        for t in tools() {
            let name = t["name"].as_str().unwrap();
            let props: BTreeSet<&str> = t["parameters"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            let required: BTreeSet<&str> = t["parameters"]["required"]
                .as_array()
                .map(|fields| fields.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            assert_eq!(props, required, "{name}: required must list every property");
        }
    }

    #[test]
    fn optional_fields_are_nullable_and_the_rest_are_not() {
        let optional: BTreeSet<(&str, &str)> = [
            ("notes.delete", "id"),
            ("timer.set", "label"),
            ("timer.cancel", "id"),
            ("screen.read_text", "window"),
            ("browser.click", "target"),
            ("browser.click", "index"),
            ("excel.write", "start_cell"),
            ("excel.write", "sheet"),
        ]
        .into_iter()
        .collect();

        for t in tools() {
            let name = t["name"].as_str().unwrap();
            for (field, prop) in t["parameters"]["properties"].as_object().unwrap() {
                let nullable = type_names(prop).contains(&"null");
                let should_be = optional.contains(&(name, field.as_str()));
                assert_eq!(nullable, should_be, "{name}.{field}");
                assert!(
                    !prop["description"].as_str().unwrap_or("").is_empty(),
                    "{name}.{field}: needs a description"
                );
            }
        }
    }

    #[test]
    fn no_unsupported_keywords_are_used() {
        // Strict mode only supports a subset of JSON Schema. Stay inside it.
        let banned = ["minimum", "maximum", "minLength", "maxLength", "pattern", "format", "oneOf", "default"];
        for t in tools() {
            let name = t["name"].as_str().unwrap();
            for (field, prop) in t["parameters"]["properties"].as_object().unwrap() {
                for key in banned {
                    assert!(prop.get(key).is_none(), "{name}.{field} uses '{key}'");
                }
            }
        }
    }

    #[test]
    fn the_chat_completions_form_wraps_the_same_schemas() {
        let flat = tools();
        let wrapped = chat_completions_tools();
        assert_eq!(flat.len(), wrapped.len());
        for (a, b) in flat.iter().zip(&wrapped) {
            assert_eq!(b["type"], "function");
            assert_eq!(b["function"]["name"], a["name"]);
            assert_eq!(b["function"]["parameters"], a["parameters"]);
            assert_eq!(b["function"]["strict"], true);
            assert!(b.get("name").is_none(), "name belongs inside 'function'");
        }
    }

    // ---- the schemas and the real argument checker agree -----------------------------

    /// Build a valid example from a schema: the first enum value, "x", 1, or
    /// (for nullable fields, when `use_null` is true) null.
    fn example(parameters: &Value, use_null: bool) -> Value {
        let mut args = serde_json::Map::new();
        for (field, prop) in parameters["properties"].as_object().unwrap() {
            let types = type_names(prop);
            let value = if use_null && types.contains(&"null") {
                Value::Null
            } else if let Some(options) = prop["enum"].as_array() {
                options[0].clone()
            } else if types.contains(&"string") {
                json!("x")
            } else if types.contains(&"integer") {
                json!(1)
            } else {
                panic!("no example for {field}");
            };
            args.insert(field.clone(), value);
        }
        Value::Object(args)
    }

    fn decision(name: &str, args: Value) -> DispatchDecision {
        DispatchDecision {
            tool: name.to_string(),
            args,
            matched: String::new(),
        }
    }

    #[test]
    fn arguments_built_from_each_schema_pass_the_real_checker() {
        for t in tools() {
            let name = t["name"].as_str().unwrap();
            for use_null in [false, true] {
                let args = example(&t["parameters"], use_null);
                assert!(check(&t["parameters"], &args).is_ok(), "{name} {args}");
                let parsed = ToolCall::from_decision(&decision(name, args.clone()));
                assert!(parsed.is_ok(), "{name} {args}: {parsed:?}");
            }
        }
    }

    #[test]
    fn what_the_schema_rejects_the_real_checker_rejects_too() {
        for t in tools() {
            let name = t["name"].as_str().unwrap();
            let good = example(&t["parameters"], false);

            // An extra field.
            let mut extra = good.clone();
            extra["surprise"] = json!(true);
            assert!(check(&t["parameters"], &extra).is_err(), "{name}");
            assert!(ToolCall::from_decision(&decision(name, extra)).is_err(), "{name}");

            // Each field missing, and each field with the wrong type.
            for field in good.as_object().unwrap().keys() {
                let mut missing = good.clone();
                missing.as_object_mut().unwrap().remove(field);
                assert!(check(&t["parameters"], &missing).is_err(), "{name}.{field}");
                assert!(
                    ToolCall::from_decision(&decision(name, missing)).is_err(),
                    "{name}.{field} missing"
                );

                let mut wrong = good.clone();
                wrong[field] = json!([1, 2]);
                assert!(check(&t["parameters"], &wrong).is_err(), "{name}.{field}");
                assert!(
                    ToolCall::from_decision(&decision(name, wrong)).is_err(),
                    "{name}.{field} wrong type"
                );
            }
        }
    }

    #[test]
    fn a_null_in_a_required_non_nullable_field_is_rejected_by_both() {
        for (name, field) in [
            ("notes.create", "text"),
            ("clipboard.set", "text"),
            ("app.launch", "app"),
            ("timer.set", "minutes"),
            ("excel.write", "text"),
        ] {
            let mut args = example(&parameters_of(name), false);
            args[field] = Value::Null;
            assert!(check(&parameters_of(name), &args).is_err(), "{name}.{field}");
            assert!(ToolCall::from_decision(&decision(name, args)).is_err(), "{name}.{field}");
        }
    }

    #[test]
    fn app_names_are_free_form_so_apps_discovered_on_this_pc_work() {
        for tool in ["app.launch", "app.close", "keyboard.type"] {
            let app = &parameters_of(tool)["properties"]["app"];
            assert_eq!(app["type"], "string", "{tool}");
            assert!(
                app.get("enum").is_none(),
                "{tool} must accept any installed app, not a fixed list"
            );
            let description = app["description"].as_str().unwrap().to_lowercase();
            assert!(
                description.contains("installed"),
                "{tool} should say it accepts installed apps: {description}"
            );
        }
        // The well-known apps keep their aliases.
        for app in APP_NAMES {
            assert!(AllowedApp::parse(app).is_some(), "{app} is not allowed");
        }
    }

    #[test]
    fn the_timer_range_in_the_description_matches_the_tool() {
        let description = parameters_of("timer.set")["properties"]["minutes"]["description"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(description.contains("1 to 1440"), "{description}");
    }

    // ---- the rules engine's output fits the schemas ---------------------------------------

    #[test]
    fn everything_the_rules_engine_produces_matches_a_schema() {
        let rules = RulesEngine::new();
        let phrases = [
            "open notepad",
            "open note pad",
            "open chrome",
            "open brave",
            "open calculator",
            "note: buy milk",
            "copy this: hello",
            "timer for 10 minutes",
            "cancel timer",
            "search for cheap flights",
            "type cheap flights in chrome",
            "open a workbook in excel",
            "create a new spreadsheet",
        ];
        for phrase in phrases {
            for d in rules.route(phrase).expect(phrase) {
                let schema = schema_for(&d.tool).unwrap_or_else(|| panic!("no schema for {}", d.tool));
                assert!(
                    check(&schema["parameters"], &d.args).is_ok(),
                    "{phrase}: {} {}",
                    d.tool,
                    d.args
                );
            }
        }
    }

    #[test]
    fn search_typing_and_clipboard_reading_have_schemas() {
        assert!(schema_for("search.web").is_some());
        assert!(schema_for("keyboard.type").is_some());
        assert!(schema_for("clipboard.read").is_some());
        assert!(schema_for("screen.read_text").is_some());
        assert!(schema_for("excel.open").is_some());
        assert!(schema_for("excel.write").is_some());
        let d = RulesEngine::new().route("search cats").unwrap();
        assert_eq!(d[0].tool, "search.web");
    }
}
