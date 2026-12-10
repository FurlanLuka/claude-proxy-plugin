use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Task {
    Lead,
    Writer,
    SmallWriter,
    Rename,
    Overview,
    Area,
    Taxonomy,
    /// Grouping one area's entries into features.
    Features,
    FeaturePage,
    Reconcile,
}

impl Task {
    pub fn name(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Writer => "writer",
            Self::SmallWriter => "small_writer",
            Self::Rename => "rename",
            Self::Overview => "overview",
            Self::Area => "area",
            Self::Taxonomy => "taxonomy",
            Self::Features => "features",
            Self::FeaturePage => "feature_page",
            Self::Reconcile => "reconcile",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// One structured call: a prompt in, JSON matching `schema` out.
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub task: Task,
    /// What the call is about (entry slug, source name), for logs and for test fakes.
    pub key: String,
    pub model: String,
    pub effort: Effort,
    pub system: String,
    pub prompt: String,
    pub schema: Value,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub value: Value,
    pub usage: Usage,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum LlmError {
    #[error("the model declined ({0})")]
    Refused(String),
    #[error("the model's answer was not valid: {0}")]
    InvalidOutput(String),
    #[error("the answer was cut off at the token limit")]
    Truncated,
    #[error("API error {status}: {message}")]
    Http { status: u16, message: String },
    #[error("network error: {0}")]
    Transport(String),
    #[error("authentication failed: {0}")]
    Auth(String),
}

pub trait Llm: Send + Sync {
    fn call(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError>;

    /// How many times the service has so far said "slow down" (rate limit, overload). A caller running
    /// many calls side by side watches this to find how many the account can take.
    fn throttled(&self) -> u64 {
        0
    }
}
