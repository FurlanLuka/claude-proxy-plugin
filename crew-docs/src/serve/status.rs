//! What the server tells the page: shared between the check loop, which writes it, and the view,
//! which serves it as `/server.json`.

use std::sync::{Arc, Mutex};

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ServerStatus {
    pub sources: Vec<String>,
    pub budget_dollars: f64,
    /// The budget's month, `YYYY-MM`, UTC.
    pub month: String,
    pub month_spend: f64,
    /// A check is running now.
    pub checking: bool,
    pub last_check_ms: Option<u64>,
    pub next_check_ms: Option<u64>,
    /// One plain sentence on what the last check did.
    pub last_result: String,
    pub last_error: Option<String>,
    /// Sources that could not be fetched at the last check; the others still update.
    pub fetch_error: Option<String>,
    pub paused: Option<Paused>,
    pub commit_error: Option<String>,
    pub push_error: Option<String>,
    /// Map commits the docs remote does not have yet.
    pub unpushed: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Paused {
    /// What the refused step was estimated to cost.
    pub needs: f64,
    pub left: f64,
    /// First day the next month's budget applies, `YYYY-MM-DD`, UTC.
    pub resumes: String,
}

pub type SharedStatus = Arc<Mutex<ServerStatus>>;

pub fn shared(status: ServerStatus) -> SharedStatus {
    Arc::new(Mutex::new(status))
}

/// The status as JSON. A poisoned lock still holds the last status written, which is what the page
/// should show.
pub fn to_json(status: &SharedStatus) -> Vec<u8> {
    let guard = status.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    serde_json::to_vec(&*guard).unwrap_or_default()
}
