//! Bounded plans for the Tier 2 agent loop.
//!
//! A plan is a small DAG of tool calls. The planner may emit at most
//! [`MAX_STEPS`] steps, and no step may depend on another step that itself has
//! a dependency ([`MAX_DEPTH`] = 2). Anything larger is rejected and the
//! orchestrator falls back to a clarification question instead of running a
//! partial plan.
//!
//! This module is deliberately pure: it has no network, no tools and no Tauri
//! types. That keeps the bounds, the dependency graph and the placeholder
//! rules easy to test.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// The most steps a planner may put in one plan.
pub const MAX_STEPS: usize = 4;

/// The deepest dependency chain allowed. A root step is depth 1; a step that
/// depends on a root is depth 2. A step at depth 3 is rejected.
pub const MAX_DEPTH: usize = 2;

/// One tool call in a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStep {
    /// Stable id used by `depends_on` and by `{{id}}` placeholders.
    pub id: String,
    /// Tool name, e.g. `clipboard.read`.
    pub tool: String,
    /// Arguments, always a JSON object. Optional fields use `null`.
    pub args: Value,
    /// Ids of steps that must finish before this step can run.
    pub depends_on: Vec<String>,
}

/// A bounded set of steps plus the option to answer after they run.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub steps: Vec<PlanStep>,
    /// Ask the model for a short final answer after the steps run. This is how
    /// "read my clipboard and summarise it" gets a sentence, not just the raw
    /// tool output.
    pub respond: bool,
}

/// What a finished step left behind for later steps.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOutput {
    /// Short line already shown in the pill.
    pub display: String,
    /// Extra text for the model (clipboard contents, OCR text).
    pub context: Option<String>,
}

impl StepOutput {
    /// The value a plain `{{id}}` placeholder resolves to. Prefer the context
    /// because that is the useful payload; fall back to the display line.
    pub fn value(&self) -> &str {
        match self.context.as_deref() {
            Some(context) if !context.is_empty() => context,
            _ => &self.display,
        }
    }
}

/// What the planner decided to do with a transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum PlannerDecision {
    /// One tool call, no dependencies.
    SingleTool { tool: String, args: Value },
    /// A bounded DAG of tool calls.
    Plan(Plan),
    /// Answer directly, without running any tool.
    Answer(String),
    /// Ask the user a question instead of guessing.
    Clarify(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Placeholder {
    id: String,
    field: Option<String>,
}

impl Plan {
    /// Check every bound and every reference. Returns a human-readable reason
    /// so the orchestrator can log it and fall back to clarify.
    pub fn validate(&self) -> Result<(), String> {
        if self.steps.is_empty() {
            return Err("a plan needs at least one step".into());
        }
        if self.steps.len() > MAX_STEPS {
            return Err(format!(
                "a plan can have at most {MAX_STEPS} steps (the planner sent {})",
                self.steps.len()
            ));
        }

        let mut by_id: HashMap<&str, &PlanStep> = HashMap::new();
        for step in &self.steps {
            let id = step.id.trim();
            if id.is_empty() {
                return Err("every step needs an id".into());
            }
            if !is_valid_id(id) {
                return Err(format!(
                    "step id '{id}' may only use letters, numbers, '_' or '-'"
                ));
            }
            if step.tool.trim().is_empty() {
                return Err(format!("step '{id}' needs a tool"));
            }
            if !step.args.is_object() {
                return Err(format!("step '{id}' arguments must be a JSON object"));
            }
            if by_id.insert(id, step).is_some() {
                return Err(format!("duplicate step id '{id}'"));
            }
        }

        let dependencies = self.dependencies(&by_id);
        let depths = self.depths(&dependencies)?;
        for (id, depth) in &depths {
            if *depth > MAX_DEPTH {
                return Err(format!(
                    "step '{id}' is {depth} levels deep; the limit is {MAX_DEPTH}"
                ));
            }
        }

        for step in &self.steps {
            let mut seen = HashSet::new();
            for dependency in &step.depends_on {
                if dependency == &step.id {
                    return Err(format!("step '{}' cannot depend on itself", step.id));
                }
                if !by_id.contains_key(dependency.as_str()) {
                    return Err(format!(
                        "step '{}' depends on unknown step '{}'",
                        step.id, dependency
                    ));
                }
                if !seen.insert(dependency.as_str()) {
                    return Err(format!(
                        "step '{}' lists dependency '{}' twice",
                        step.id, dependency
                    ));
                }
            }
            for reference in placeholders_in(&step.args) {
                if let Some(field) = reference.field.as_deref() {
                    if field != "display" && field != "context" {
                        return Err(format!(
                            "step '{}' uses an unknown placeholder field '{field}'",
                            step.id
                        ));
                    }
                }
                if !step.depends_on.iter().any(|dep| dep == &reference.id) {
                    return Err(format!(
                        "step '{}' uses {{{{{}}}}} but does not depend on '{}'",
                        step.id, reference.id, reference.id
                    ));
                }
            }
        }

        Ok(())
    }

    /// Topological batches, roots first. Steps in the same batch are
    /// independent and may run in parallel. The result is ordered by the
    /// plan's declaration order so logs and UI events stay predictable.
    pub fn batches(&self) -> Result<Vec<Vec<&PlanStep>>, String> {
        self.validate()?;
        let mut by_id: HashMap<&str, &PlanStep> = HashMap::new();
        for step in &self.steps {
            by_id.insert(step.id.as_str(), step);
        }
        let dependencies = self.dependencies(&by_id);
        let depths = self.depths(&dependencies)?;

        let mut levels: HashMap<usize, Vec<&PlanStep>> = HashMap::new();
        for step in &self.steps {
            let depth = *depths.get(step.id.as_str()).unwrap_or(&1);
            levels.entry(depth).or_default().push(step);
        }
        let mut keys: Vec<usize> = levels.keys().copied().collect();
        keys.sort_unstable();
        Ok(keys
            .into_iter()
            .map(|key| levels.remove(&key).unwrap_or_default())
            .collect())
    }

    fn dependencies<'a>(
        &'a self,
        by_id: &HashMap<&'a str, &'a PlanStep>,
    ) -> HashMap<&'a str, Vec<&'a str>> {
        self.steps
            .iter()
            .filter(|step| by_id.contains_key(step.id.as_str()))
            .map(|step| {
                (
                    step.id.as_str(),
                    step.depends_on.iter().map(String::as_str).collect(),
                )
            })
            .collect()
    }

    fn depths<'a>(
        &'a self,
        dependencies: &HashMap<&'a str, Vec<&'a str>>,
    ) -> Result<HashMap<&'a str, usize>, String> {
        let mut depths = HashMap::new();
        let mut visiting = HashSet::new();
        for step in &self.steps {
            depth_of(step.id.as_str(), dependencies, &mut depths, &mut visiting)?;
        }
        Ok(depths)
    }
}

fn depth_of<'a>(
    id: &'a str,
    dependencies: &HashMap<&'a str, Vec<&'a str>>,
    depths: &mut HashMap<&'a str, usize>,
    visiting: &mut HashSet<&'a str>,
) -> Result<usize, String> {
    if let Some(depth) = depths.get(id) {
        return Ok(*depth);
    }
    if !visiting.insert(id) {
        return Err(format!("the plan has a cycle at step '{id}'"));
    }
    let mut deepest = 0;
    for dependency in dependencies.get(id).cloned().unwrap_or_default() {
        deepest = deepest.max(depth_of(dependency, dependencies, depths, visiting)?);
    }
    visiting.remove(id);
    let depth = deepest + 1;
    depths.insert(id, depth);
    Ok(depth)
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Replace `{{id}}`, `{{id.display}}` and `{{id.context}}` in an argument
/// tree. A value that is exactly one placeholder keeps the resolved JSON type
/// when that text parses as JSON; everything else becomes a string.
pub fn substitute(
    args: &Value,
    outputs: &HashMap<String, StepOutput>,
) -> Result<Value, String> {
    substitute_value(args, outputs)
}

fn substitute_value(
    value: &Value,
    outputs: &HashMap<String, StepOutput>,
) -> Result<Value, String> {
    match value {
        Value::String(text) => substitute_string(text, outputs),
        Value::Array(items) => items
            .iter()
            .map(|item| substitute_value(item, outputs))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => {
            let mut resolved = serde_json::Map::new();
            for (key, item) in map {
                resolved.insert(key.clone(), substitute_value(item, outputs)?);
            }
            Ok(Value::Object(resolved))
        }
        other => Ok(other.clone()),
    }
}

fn substitute_string(
    text: &str,
    outputs: &HashMap<String, StepOutput>,
) -> Result<Value, String> {
    if let Some(placeholder) = single_placeholder(text) {
        let resolved = resolve(&placeholder, outputs)?;
        if let Ok(value) = serde_json::from_str::<Value>(&resolved) {
            return Ok(value);
        }
        return Ok(Value::String(resolved));
    }

    let mut resolved = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        resolved.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            resolved.push_str(&rest[start..]);
            return Ok(Value::String(resolved));
        };
        let inner = after[..end].trim();
        let placeholder = parse_one(inner)
            .ok_or_else(|| format!("invalid placeholder '{{{{{inner}}}}}'"))?;
        resolved.push_str(&resolve(&placeholder, outputs)?);
        rest = &after[end + 2..];
    }
    resolved.push_str(rest);
    Ok(Value::String(resolved))
}

fn resolve(
    placeholder: &Placeholder,
    outputs: &HashMap<String, StepOutput>,
) -> Result<String, String> {
    let output = outputs
        .get(&placeholder.id)
        .ok_or_else(|| format!("step '{}' has not produced a result yet", placeholder.id))?;
    match placeholder.field.as_deref() {
        None => Ok(output.value().to_string()),
        Some("display") => Ok(output.display.clone()),
        Some("context") => output.context.clone().ok_or_else(|| {
            format!("step '{}' did not produce any extra context", placeholder.id)
        }),
        Some(other) => Err(format!("unknown placeholder field '{other}'")),
    }
}

fn single_placeholder(text: &str) -> Option<Placeholder> {
    let trimmed = text.trim();
    if !trimmed.starts_with("{{") || !trimmed.ends_with("}}") {
        return None;
    }
    let inner = trimmed[2..trimmed.len() - 2].trim();
    if inner.contains("{{") || inner.contains("}}") {
        return None;
    }
    parse_one(inner)
}

fn parse_one(inner: &str) -> Option<Placeholder> {
    let mut parts = inner.split('.');
    let id = parts.next()?.trim();
    if id.is_empty() {
        return None;
    }
    let field = parts.next().map(str::trim).filter(|field| !field.is_empty());
    if parts.next().is_some() {
        return None;
    }
    Some(Placeholder {
        id: id.to_string(),
        field: field.map(str::to_string),
    })
}

fn placeholders_in(value: &Value) -> Vec<Placeholder> {
    let mut found = Vec::new();
    collect_placeholders(value, &mut found);
    found
}

fn collect_placeholders(value: &Value, found: &mut Vec<Placeholder>) {
    match value {
        Value::String(text) => found.extend(parse_placeholders(text)),
        Value::Array(items) => {
            for item in items {
                collect_placeholders(item, found);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_placeholders(item, found);
            }
        }
        _ => {}
    }
}

fn parse_placeholders(text: &str) -> Vec<Placeholder> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        if let Some(placeholder) = parse_one(after[..end].trim()) {
            found.push(placeholder);
        }
        rest = &after[end + 2..];
    }
    found
}

/// Parse the planner's response. The prompt asks for JSON, but small models
/// sometimes wrap it in a Markdown fence or add a sentence first, so this is
/// deliberately forgiving about the wrapper and strict about the contents.
pub fn parse_planner_decision(raw: &str) -> Result<PlannerDecision, String> {
    let value = extract_json(raw)?;
    let object = value
        .as_object()
        .ok_or_else(|| "the planner did not return a JSON object".to_string())?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match action.as_str() {
        "answer" => {
            let answer = object
                .get("answer")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if answer.is_empty() {
                return Err("the planner returned an empty answer".into());
            }
            Ok(PlannerDecision::Answer(answer.to_string()))
        }
        "clarify" => {
            let question = object
                .get("question")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if question.is_empty() {
                return Err("the planner returned an empty clarification question".into());
            }
            Ok(PlannerDecision::Clarify(question.to_string()))
        }
        "single_tool" => {
            let tool = object
                .get("tool")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if tool.is_empty() {
                return Err("the planner chose single_tool without a tool".into());
            }
            let args = object
                .get("args")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            if !args.is_object() {
                return Err("single_tool args must be a JSON object".into());
            }
            Ok(PlannerDecision::SingleTool {
                tool: tool.to_string(),
                args,
            })
        }
        "multi_step" | "plan" => {
            let steps = object
                .get("steps")
                .and_then(Value::as_array)
                .ok_or_else(|| "the planner chose multi_step without a steps array".to_string())?;
            let plan = Plan {
                steps: steps
                    .iter()
                    .map(parse_step)
                    .collect::<Result<Vec<_>, _>>()?,
                respond: object
                    .get("respond")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            plan.validate()?;
            Ok(PlannerDecision::Plan(plan))
        }
        "" => {
            if let Some(steps) = object.get("steps").and_then(Value::as_array) {
                let plan = Plan {
                    steps: steps
                        .iter()
                        .map(parse_step)
                        .collect::<Result<Vec<_>, _>>()?,
                    respond: object
                        .get("respond")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                plan.validate()?;
                return Ok(PlannerDecision::Plan(plan));
            }
            if let Some(tool) = object.get("tool").and_then(Value::as_str) {
                let args = object
                    .get("args")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Default::default()));
                return Ok(PlannerDecision::SingleTool {
                    tool: tool.to_string(),
                    args,
                });
            }
            Err("the planner did not choose an action".into())
        }
        other => Err(format!("unknown planner action '{other}'")),
    }
}

fn parse_step(value: &Value) -> Result<PlanStep, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "every plan step must be a JSON object".to_string())?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if id.is_empty() {
        return Err("every plan step needs an id".into());
    }
    let tool = object
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tool.is_empty() {
        return Err(format!("step '{id}' needs a tool"));
    }
    let args = object
        .get("args")
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()));
    if !args.is_object() {
        return Err(format!("step '{id}' arguments must be a JSON object"));
    }
    let depends_on = match object.get("depends_on") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("step '{id}' has a non-string dependency"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(format!("step '{id}' depends_on must be an array")),
    };
    Ok(PlanStep {
        id: id.to_string(),
        tool: tool.to_string(),
        args,
        depends_on,
    })
}

fn extract_json(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    let unfenced = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        let rest = rest.trim_start();
        rest.strip_suffix("```").unwrap_or(rest).trim()
    } else {
        trimmed
    };
    if let Ok(value) = serde_json::from_str(unfenced) {
        return Ok(value);
    }
    let start = unfenced
        .find('{')
        .ok_or_else(|| "the planner returned no JSON object".to_string())?;
    let end = unfenced
        .rfind('}')
        .ok_or_else(|| "the planner returned no complete JSON object".to_string())?;
    if end <= start {
        return Err("the planner returned no complete JSON object".into());
    }
    serde_json::from_str(&unfenced[start..=end])
        .map_err(|error| format!("the planner returned invalid JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(id: &str, tool: &str, depends_on: &[&str]) -> PlanStep {
        PlanStep {
            id: id.to_string(),
            tool: tool.to_string(),
            args: json!({}),
            depends_on: depends_on.iter().map(|dep| dep.to_string()).collect(),
        }
    }

    fn outputs() -> HashMap<String, StepOutput> {
        let mut outputs = HashMap::new();
        outputs.insert(
            "s1".to_string(),
            StepOutput {
                display: "Read 12 characters".to_string(),
                context: Some("hello from the clipboard".to_string()),
            },
        );
        outputs.insert(
            "s2".to_string(),
            StepOutput {
                display: "42".to_string(),
                context: None,
            },
        );
        outputs
    }

    #[test]
    fn accepts_four_independent_steps() {
        let plan = Plan {
            steps: vec![
                step("s1", "a", &[]),
                step("s2", "b", &[]),
                step("s3", "c", &[]),
                step("s4", "d", &[]),
            ],
            respond: false,
        };
        assert!(plan.validate().is_ok());
        assert_eq!(plan.batches().unwrap().len(), 1);
    }

    #[test]
    fn rejects_five_steps() {
        let plan = Plan {
            steps: vec![
                step("s1", "a", &[]),
                step("s2", "b", &[]),
                step("s3", "c", &[]),
                step("s4", "d", &[]),
                step("s5", "e", &[]),
            ],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("at most 4 steps"), "{error}");
    }

    #[test]
    fn accepts_a_depth_two_chain() {
        let plan = Plan {
            steps: vec![step("s1", "a", &[]), step("s2", "b", &["s1"])],
            respond: true,
        };
        assert!(plan.validate().is_ok());
        let batches = plan.batches().unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0][0].id, "s1");
        assert_eq!(batches[1][0].id, "s2");
    }

    #[test]
    fn rejects_a_depth_three_chain() {
        let plan = Plan {
            steps: vec![
                step("s1", "a", &[]),
                step("s2", "b", &["s1"]),
                step("s3", "c", &["s2"]),
            ],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("3 levels deep"), "{error}");
    }

    #[test]
    fn rejects_a_cycle() {
        let plan = Plan {
            steps: vec![step("s1", "a", &["s2"]), step("s2", "b", &["s1"])],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("cycle"), "{error}");
    }

    #[test]
    fn rejects_an_unknown_dependency() {
        let plan = Plan {
            steps: vec![step("s1", "a", &["s9"])],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("unknown step 's9'"), "{error}");
    }

    #[test]
    fn rejects_duplicate_ids() {
        let plan = Plan {
            steps: vec![step("s1", "a", &[]), step("s1", "b", &[])],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("duplicate step id"), "{error}");
    }

    #[test]
    fn rejects_a_placeholder_without_a_dependency() {
        let plan = Plan {
            steps: vec![
                step("s1", "a", &[]),
                PlanStep {
                    id: "s2".to_string(),
                    tool: "b".to_string(),
                    args: json!({ "text": "{{s1}}" }),
                    depends_on: vec![],
                },
            ],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("does not depend on 's1'"), "{error}");
    }

    #[test]
    fn rejects_an_unknown_placeholder_field() {
        let plan = Plan {
            steps: vec![
                step("s1", "a", &[]),
                PlanStep {
                    id: "s2".to_string(),
                    tool: "b".to_string(),
                    args: json!({ "text": "{{s1.nope}}" }),
                    depends_on: vec!["s1".to_string()],
                },
            ],
            respond: false,
        };
        let error = plan.validate().unwrap_err();
        assert!(error.contains("unknown placeholder field"), "{error}");
    }

    #[test]
    fn substitution_uses_context_for_a_plain_placeholder() {
        let args = json!({ "text": "{{s1}}" });
        let resolved = substitute(&args, &outputs()).unwrap();
        assert_eq!(resolved, json!({ "text": "hello from the clipboard" }));
    }

    #[test]
    fn substitution_can_pick_display_or_context() {
        let args = json!({
            "a": "{{s1.display}}",
            "b": "{{s1.context}}",
            "whole": "prefix {{s1.display}} suffix",
        });
        let resolved = substitute(&args, &outputs()).unwrap();
        assert_eq!(
            resolved,
            json!({
                "a": "Read 12 characters",
                "b": "hello from the clipboard",
                "whole": "prefix Read 12 characters suffix",
            })
        );
    }

    #[test]
    fn substitution_preserves_json_types_for_a_whole_placeholder() {
        let args = json!({ "minutes": "{{s2}}" });
        let resolved = substitute(&args, &outputs()).unwrap();
        assert_eq!(resolved, json!({ "minutes": 42 }));
    }

    #[test]
    fn substitution_fails_when_a_dependency_has_not_run() {
        let error = substitute(&json!({ "text": "{{s9}}" }), &outputs()).unwrap_err();
        assert!(error.contains("has not produced a result"), "{error}");
    }

    #[test]
    fn parses_a_plain_multi_step_plan() {
        let raw = r#"{
            "action": "multi_step",
            "respond": true,
            "steps": [
                {"id": "s1", "tool": "clipboard.read", "args": {}, "depends_on": []},
                {"id": "s2", "tool": "notes.create", "args": {"text": "{{s1}}"}, "depends_on": ["s1"]}
            ]
        }"#;
        match parse_planner_decision(raw).unwrap() {
            PlannerDecision::Plan(plan) => {
                assert_eq!(plan.steps.len(), 2);
                assert!(plan.respond);
                assert_eq!(plan.steps[1].depends_on, vec!["s1".to_string()]);
            }
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    #[test]
    fn parses_a_fenced_plan_with_leading_prose() {
        let raw = "Here is the plan:\n```json\n{\"action\":\"multi_step\",\"steps\":[{\"id\":\"s1\",\"tool\":\"a\",\"args\":{},\"depends_on\":[]}]}\n```";
        match parse_planner_decision(raw).unwrap() {
            PlannerDecision::Plan(plan) => assert_eq!(plan.steps.len(), 1),
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    #[test]
    fn parses_single_tool_answer_and_clarify() {
        assert_eq!(
            parse_planner_decision(r#"{"action":"single_tool","tool":"app.launch","args":{"app":"notepad"}}"#)
                .unwrap(),
            PlannerDecision::SingleTool {
                tool: "app.launch".to_string(),
                args: json!({ "app": "notepad" }),
            }
        );
        assert_eq!(
            parse_planner_decision(r#"{"action":"answer","answer":"Lima"}"#).unwrap(),
            PlannerDecision::Answer("Lima".to_string())
        );
        assert_eq!(
            parse_planner_decision(r#"{"action":"clarify","question":"Which app?"}"#).unwrap(),
            PlannerDecision::Clarify("Which app?".to_string())
        );
    }

    #[test]
    fn rejects_an_oversized_plan_from_the_model() {
        let raw = r#"{
            "action": "multi_step",
            "steps": [
                {"id":"s1","tool":"a","args":{}},
                {"id":"s2","tool":"b","args":{}},
                {"id":"s3","tool":"c","args":{}},
                {"id":"s4","tool":"d","args":{}},
                {"id":"s5","tool":"e","args":{}}
            ]
        }"#;
        let error = parse_planner_decision(raw).unwrap_err();
        assert!(error.contains("at most 4 steps"), "{error}");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_planner_decision("I cannot help with that.").is_err());
        assert!(parse_planner_decision("{}").is_err());
    }
}
