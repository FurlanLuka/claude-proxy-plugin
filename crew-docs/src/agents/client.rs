use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::io::{BufRead, BufReader};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::{info, warn};

use crate::agents::llm::{Llm, LlmError, LlmRequest, LlmResponse, Usage};

pub const API_URL: &str = "https://api.anthropic.com/v1/messages";
pub const API_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const MAX_ATTEMPTS: u32 = 5;

/// Where the key comes from. Deliberately no `Debug`: a credential must never reach a log line.
enum Credential {
    ApiKey(String),
    Bearer(String),
    /// From `ant auth print-credentials`; short-lived, fetched again once on a 401.
    Ant(String),
}

impl Credential {
    fn resolve() -> Result<Self, LlmError> {
        if let Some(key) = std::env::var("ANTHROPIC_API_KEY").ok().filter(|k| !k.trim().is_empty()) {
            return Ok(Self::ApiKey(key.trim().to_string()));
        }

        if let Some(token) = std::env::var("ANTHROPIC_AUTH_TOKEN").ok().filter(|k| !k.trim().is_empty()) {
            return Ok(Self::Bearer(token.trim().to_string()));
        }

        ant_token().map(Self::Ant).ok_or_else(|| {
            LlmError::Auth(
                "no Anthropic credentials: set ANTHROPIC_API_KEY, or run `ant auth login`, or use --map-only".into(),
            )
        })
    }

    fn header(&self) -> (&'static str, String) {
        match self {
            Self::ApiKey(key) => ("x-api-key", key.clone()),
            Self::Bearer(token) | Self::Ant(token) => ("authorization", format!("Bearer {token}")),
        }
    }
}

fn ant_token() -> Option<String> {
    let output = Command::new("ant")
        .args(["auth", "print-credentials", "--access-token"])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!token.is_empty()).then_some(token)
}

pub type Sleeper = Arc<dyn Fn(Duration) + Send + Sync>;

/// Thin Messages API client: one streamed request with structured output per call, retries on
/// rate limits and overload, refusals and cut-offs surfaced as typed errors.
pub struct Client {
    agent: ureq::Agent,
    credential: Mutex<Credential>,
    url: String,
    sleep: Sleeper,
    throttled: AtomicU64,
}

impl Client {
    pub fn from_env() -> Result<Self, LlmError> {
        Ok(Self::new(Credential::resolve()?, API_URL.into(), Arc::new(std::thread::sleep)))
    }

    fn new(credential: Credential, url: String, sleep: Sleeper) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(600))
            .build();

        Self { agent, credential: Mutex::new(credential), url, sleep, throttled: AtomicU64::new(0) }
    }

    #[doc(hidden)]
    pub fn for_test(api_key: &str, url: &str, sleep: Sleeper) -> Self {
        Self::new(Credential::ApiKey(api_key.into()), url.into(), sleep)
    }

    #[allow(clippy::result_large_err)] // ureq's own error type
    fn send(&self, body: &str, fallbacks: bool) -> Result<ureq::Response, ureq::Error> {
        let (name, value) = self.credential.lock().expect("credential lock").header();
        let mut request = self
            .agent
            .post(&self.url)
            .set("content-type", "application/json")
            .set("anthropic-version", API_VERSION)
            .set(name, &value);

        if fallbacks {
            request = request.set("anthropic-beta", FALLBACK_BETA);
        }

        request.send_string(body)
    }

    fn refresh_ant_token(&self) -> bool {
        let mut credential = self.credential.lock().expect("credential lock");

        if !matches!(*credential, Credential::Ant(_)) {
            return false;
        }

        match ant_token() {
            Some(token) => {
                *credential = Credential::Ant(token);
                true
            }
            None => false,
        }
    }
}

/// Models with server-side refusal fallbacks.
pub fn supports_fallbacks(model: &str) -> bool {
    ["claude-opus-5", "claude-sonnet-5", "claude-fable-5", "claude-mythos-5"]
        .iter()
        .any(|prefix| model.starts_with(prefix))
}

pub fn request_body(request: &LlmRequest) -> Value {
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_tokens,
        "stream": true,
        "cache_control": { "type": "ephemeral" },
        "system": request.system,
        "messages": [{ "role": "user", "content": request.prompt }],
        "output_config": {
            "effort": request.effort.as_str(),
            "format": { "type": "json_schema", "schema": request.schema }
        }
    });

    if supports_fallbacks(&request.model) {
        body["fallbacks"] = json!("default");
    }

    body
}

/// How long to wait before retrying, or `None` when the failure is not worth retrying.
pub fn retry_delay(status: u16, retry_after: Option<&str>, attempt: u32) -> Option<Duration> {
    let retryable = matches!(status, 408 | 409 | 429) || (500..=599).contains(&status);

    if !retryable || attempt + 1 >= MAX_ATTEMPTS {
        return None;
    }

    let backoff = Duration::from_secs((1u64 << attempt.min(6)).min(60));
    let advised = retry_after
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| *s >= 0.0)
        .map(|s| Duration::from_secs_f64(s.min(120.0)));

    Some(advised.unwrap_or(backoff))
}

fn api_error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

/// Accumulates a streamed message: only text blocks count, and text produced before a server-side
/// fallback is dropped because the fallback model starts the answer over.
#[derive(Default, Debug)]
pub struct StreamState {
    text: String,
    text_blocks: HashMap<u64, bool>,
    stop_reason: Option<String>,
    refusal_category: Option<String>,
    usage: Usage,
    error: Option<(String, String)>,
}

impl StreamState {
    pub fn apply(&mut self, data: &str) {
        let Ok(event) = serde_json::from_str::<Value>(data) else { return };

        match event["type"].as_str().unwrap_or("") {
            "message_start" => {
                let usage = &event["message"]["usage"];
                self.usage.input += ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
                    .iter()
                    .map(|k| usage[k].as_u64().unwrap_or(0))
                    .sum::<u64>();
            }
            "content_block_start" => {
                let index = event["index"].as_u64().unwrap_or(0);
                let block_type = event["content_block"]["type"].as_str().unwrap_or("");

                if block_type == "fallback" {
                    self.text.clear();
                }

                self.text_blocks.insert(index, block_type == "text");
            }
            "content_block_delta" => {
                let index = event["index"].as_u64().unwrap_or(0);
                let is_text = self.text_blocks.get(&index).copied().unwrap_or(false);

                if is_text && event["delta"]["type"] == "text_delta" {
                    self.text.push_str(event["delta"]["text"].as_str().unwrap_or(""));
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.to_string());
                }

                if let Some(category) = event["delta"]["stop_details"]["category"].as_str() {
                    self.refusal_category = Some(category.to_string());
                }

                if let Some(output) = event["usage"]["output_tokens"].as_u64() {
                    self.usage.output = output;
                }
            }
            "error" => {
                self.error = Some((
                    event["error"]["type"].as_str().unwrap_or("").to_string(),
                    event["error"]["message"].as_str().unwrap_or("stream error").to_string(),
                ));
            }
            _ => {}
        }
    }

    pub fn finish(self) -> Result<LlmResponse, LlmError> {
        if let Some((kind, message)) = self.error {
            // An error mid-stream carries no HTTP status; map its type to one so retries apply.
            let status = match kind.as_str() {
                "overloaded_error" => 529,
                "rate_limit_error" => 429,
                "api_error" => 500,
                "timeout_error" => 504,
                _ => 400,
            };
            return Err(LlmError::Http { status, message });
        }

        match self.stop_reason.as_deref() {
            None => return Err(LlmError::Transport("the stream ended before the answer finished".into())),
            Some("refusal") => {
                return Err(LlmError::Refused(self.refusal_category.unwrap_or_else(|| "no category".into())))
            }
            Some("max_tokens") => return Err(LlmError::Truncated),
            _ => {}
        }

        let value: Value = serde_json::from_str(self.text.trim())
            .map_err(|e| LlmError::InvalidOutput(format!("not JSON: {e}")))?;

        Ok(LlmResponse { value, usage: self.usage })
    }
}

fn read_stream(response: ureq::Response) -> Result<StreamState, String> {
    let reader = BufReader::new(response.into_reader());
    let mut state = StreamState::default();

    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;

        if let Some(data) = line.strip_prefix("data:") {
            state.apply(data.trim());
        }
    }

    Ok(state)
}

impl Llm for Client {
    fn throttled(&self) -> u64 {
        self.throttled.load(Ordering::Relaxed)
    }

    fn call(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let body = request_body(request).to_string();
        let fallbacks = supports_fallbacks(&request.model);
        let started = Instant::now();
        let mut refreshed = false;

        info!(task = request.task.name(), key = %request.key, model = %request.model, prompt_chars = request.prompt.len(), "model call start");

        for attempt in 0..MAX_ATTEMPTS {
            let failure = match self.send(&body, fallbacks) {
                Ok(response) => match read_stream(response).map(StreamState::finish) {
                    Ok(Err(LlmError::Http { status, message })) if retry_delay(status, None, 0).is_some() => {
                        (Some(status), None, message)
                    }
                    Ok(Err(LlmError::Transport(message))) | Err(message) => (None, None, message),
                    Ok(result) => {
                        match &result {
                            Ok(r) => info!(task = request.task.name(), key = %request.key, input = r.usage.input, output = r.usage.output, ms = started.elapsed().as_millis() as u64, "model call done"),
                            Err(e) => warn!(task = request.task.name(), key = %request.key, error = %e, "model call failed"),
                        }

                        return result;
                    }
                },
                Err(ureq::Error::Status(status, response)) => {
                    let retry_after = response.header("retry-after").map(str::to_string);
                    let message = api_error_message(&response.into_string().unwrap_or_default());

                    if status == 401 {
                        if !refreshed && self.refresh_ant_token() {
                            refreshed = true;
                            continue;
                        }

                        return Err(LlmError::Auth(message));
                    }

                    (Some(status), retry_after, message)
                }
                Err(ureq::Error::Transport(transport)) => (None, None, transport.to_string()),
            };

            let (status, retry_after, message) = failure;

            if matches!(status, Some(429 | 529)) {
                self.throttled.fetch_add(1, Ordering::Relaxed);
            }
            let delay = match status {
                Some(code) => retry_delay(code, retry_after.as_deref(), attempt),
                None if attempt + 1 < MAX_ATTEMPTS => Some(Duration::from_secs((1u64 << attempt).min(60))),
                None => None,
            };

            match delay {
                Some(delay) => {
                    warn!(task = request.task.name(), key = %request.key, attempt, status = status.unwrap_or(0), delay_ms = delay.as_millis() as u64, error = %message, "retrying model call");
                    (self.sleep)(delay);
                }
                None => {
                    warn!(task = request.task.name(), key = %request.key, status = status.unwrap_or(0), error = %message, "model call gave up");

                    return Err(match status {
                        Some(code) => LlmError::Http { status: code, message },
                        None => LlmError::Transport(message),
                    });
                }
            }
        }

        Err(LlmError::Transport("retries exhausted".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::llm::{Effort, Task};

    fn request(model: &str) -> LlmRequest {
        LlmRequest {
            task: Task::Writer,
            key: "reminders".into(),
            model: model.into(),
            effort: Effort::Medium,
            system: "sys".into(),
            prompt: "hi".into(),
            schema: json!({"type": "object"}),
            max_tokens: 1000,
        }
    }

    fn sse(events: &[Value]) -> String {
        events.iter().map(|e| format!("event: x\ndata: {e}\n\n")).collect()
    }

    #[test]
    fn body_uses_structured_output_and_fallbacks_only_where_supported() {
        let opus = request_body(&request("claude-opus-5-5"));
        let haiku = request_body(&request("claude-haiku-5-5"));

        assert_eq!(opus["output_config"]["format"]["type"], "json_schema");
        assert_eq!(opus["output_config"]["effort"], "medium");
        assert_eq!(opus["fallbacks"], "default");
        assert!(haiku.get("fallbacks").is_none());
        assert!(opus.get("tool_choice").is_none());
    }

    #[test]
    fn retry_policy() {
        assert_eq!(retry_delay(429, Some("7"), 0), Some(Duration::from_secs(7)));
        assert_eq!(retry_delay(529, None, 2), Some(Duration::from_secs(4)));
        assert_eq!(retry_delay(500, None, 0), Some(Duration::from_secs(1)));
        assert_eq!(retry_delay(400, None, 0), None);
        assert_eq!(retry_delay(429, None, MAX_ATTEMPTS - 1), None);
        assert_eq!(retry_delay(429, Some("9999"), 0), Some(Duration::from_secs(120)));
    }

    #[test]
    fn stream_collects_text_usage_and_refusals() {
        let mut ok = StreamState::default();
        for event in [
            json!({"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"{\"a\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"1}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
        ] {
            ok.apply(&event.to_string());
        }
        let response = ok.finish().unwrap();
        assert_eq!(response.value, json!({"a": 1}));
        assert_eq!(response.usage, Usage { input: 15, output: 7 });

        let mut refused = StreamState::default();
        refused.apply(&json!({"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"category":"cyber"}}}).to_string());
        assert_eq!(refused.finish().unwrap_err(), LlmError::Refused("cyber".into()));

        let mut cut = StreamState::default();
        cut.apply(&json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}).to_string());
        assert_eq!(cut.finish().unwrap_err(), LlmError::Truncated);
    }

    #[test]
    fn text_before_a_fallback_is_dropped() {
        let mut state = StreamState::default();
        for event in [
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"{\"partial"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"fallback"}}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"text"}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"{\"b\":2}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
        ] {
            state.apply(&event.to_string());
        }

        assert_eq!(state.finish().unwrap().value, json!({"b": 2}));
    }

    type Canned = (u16, Vec<(&'static str, String)>, String);
    type SeenHeaders = Arc<Mutex<Vec<Vec<(String, String)>>>>;

    /// Serves canned responses in order on a local port and records each request's headers.
    fn fake_api(responses: Vec<Canned>) -> (String, SeenHeaders) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/messages", server.server_addr().to_ip().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in = seen.clone();

        std::thread::spawn(move || {
            for (status, headers, body) in responses {
                let Ok(mut req) = server.recv() else { return };
                let mut ignored = String::new();
                let _ = std::io::Read::read_to_string(req.as_reader(), &mut ignored);
                seen_in.lock().unwrap().push(
                    req.headers().iter().map(|h| (h.field.to_string().to_ascii_lowercase(), h.value.to_string())).collect(),
                );
                let mut response = tiny_http::Response::from_string(body).with_status_code(status);
                for (name, value) in headers {
                    response.add_header(tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap());
                }
                let _ = req.respond(response);
            }
        });

        (url, seen)
    }

    #[test]
    fn client_retries_rate_limits_then_parses_the_stream() {
        let ok_body = sse(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"{\"ok\":true}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        ]);
        let (url, seen) = fake_api(vec![
            (429, vec![("retry-after", "3".into())], r#"{"error":{"message":"slow down"}}"#.into()),
            (200, vec![("content-type", "text/event-stream".into())], ok_body),
        ]);
        let slept = Arc::new(Mutex::new(Vec::new()));
        let slept_in = slept.clone();
        let client = Client::for_test("test-key", &url, Arc::new(move |d| slept_in.lock().unwrap().push(d)));

        let response = client.call(&request("claude-sonnet-5-5")).unwrap();

        assert_eq!(response.value, json!({"ok": true}));
        assert_eq!(*slept.lock().unwrap(), vec![Duration::from_secs(3)]);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].contains(&("x-api-key".into(), "test-key".into())));
        assert!(seen[0].contains(&("anthropic-beta".into(), FALLBACK_BETA.into())));
    }

    #[test]
    fn overloaded_mid_stream_and_cut_streams_are_retried() {
        let overloaded = sse(&[json!({"type":"error","error":{"type":"overloaded_error","message":"busy"}})]);
        let cut = sse(&[json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}})]);
        let ok = sse(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"{}"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
        ]);
        let (url, seen) = fake_api(vec![(200, vec![], overloaded), (200, vec![], cut), (200, vec![], ok)]);
        let slept = Arc::new(Mutex::new(0));
        let slept_in = slept.clone();
        let client = Client::for_test("k", &url, Arc::new(move |_| *slept_in.lock().unwrap() += 1));

        assert_eq!(client.call(&request("claude-haiku-5-5")).unwrap().value, json!({}));
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(*slept.lock().unwrap(), 2);
    }

    #[test]
    fn retries_run_out_and_401_is_not_retried() {
        let busy: Vec<Canned> = (0..MAX_ATTEMPTS).map(|_| (529, vec![], r#"{"error":{"message":"busy"}}"#.to_string())).collect();
        let (url, seen) = fake_api(busy);
        let client = Client::for_test("k", &url, Arc::new(|_| {}));
        assert_eq!(client.call(&request("claude-haiku-5-5")).unwrap_err(), LlmError::Http { status: 529, message: "busy".into() });
        assert_eq!(seen.lock().unwrap().len(), MAX_ATTEMPTS as usize);

        let (url, seen) = fake_api(vec![(401, vec![], r#"{"error":{"message":"bad key"}}"#.into())]);
        let client = Client::for_test("k", &url, Arc::new(|_| {}));
        assert_eq!(client.call(&request("claude-haiku-5-5")).unwrap_err(), LlmError::Auth("bad key".into()));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn client_does_not_retry_bad_requests() {
        let (url, seen) = fake_api(vec![(400, vec![], r#"{"error":{"message":"bad schema"}}"#.into())]);
        let client = Client::for_test("k", &url, Arc::new(|_| {}));

        let error = client.call(&request("claude-haiku-5-5")).unwrap_err();

        assert_eq!(error, LlmError::Http { status: 400, message: "bad schema".into() });
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
