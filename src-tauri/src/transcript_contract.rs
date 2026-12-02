use serde::Serialize;

pub const TRANSCRIPT_EVENT: &str = "island://transcript";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum TranscriptEvent {
    Partial {
        session_id: u64,
        text: String,
    },
    Final {
        session_id: u64,
        text: String,
    },
    Failed {
        session_id: Option<u64>,
        message: String,
    },
}
