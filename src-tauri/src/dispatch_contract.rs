//! Shared types for routing a spoken command to a tool.

use serde_json::Value;

/// One tool call that something upstream (the rules engine, Laya) wants made.
#[derive(Debug, Clone, PartialEq)]
pub struct DispatchDecision {
    /// Tool name, e.g. "notes.create".
    pub tool: String,
    /// Arguments for the tool. Always a JSON object with every field present;
    /// optional fields are `null`, so it fits the strict tool schemas.
    pub args: Value,
    /// The part of the transcript that triggered this decision.
    pub matched: String,
}
