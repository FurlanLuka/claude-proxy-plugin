//! A decision model: given some state, how likely a statement is, or which of a few named options
//! fits. It answers with probabilities and writes no text, so it is used to check decisions, never
//! to make docs.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};
use thiserror::Error;

/// The option a checker picked, and how sure it is (0 to 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub option: String,
    pub confidence: f64,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CheckError {
    /// The key was refused. Every further question would be refused too.
    #[error("the decision model refused the key ({0})")]
    Denied(u16),
    #[error("{0}")]
    Failed(String),
}

pub trait Checker: Send + Sync {
    /// How likely `statement` is true of `state`, 0 to 1.
    fn probability(&self, state: &Value, statement: &str) -> Result<f64, CheckError>;

    /// Which of `options` (name → description) fits `state`.
    fn choose(&self, state: &Value, instructions: &str, options: &BTreeMap<String, String>) -> Result<Choice, CheckError>;
}

const URL: &str = "https://api.typesafe.ai/v1/systemone";
const MODEL: &str = "jev-latest";
pub const KEY_VARIABLE: &str = "TYPESAFE_API_KEY";
/// The most options one question may offer.
pub const MAX_OPTIONS: usize = 255;
const TRIES: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(30);
/// The longest wait the service may ask for before the next try.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

/// TypeSafe's Jev, over its HTTP API.
pub struct Jev {
    key: String,
    url: String,
    agent: ureq::Agent,
}

fn failed(message: impl std::fmt::Display) -> CheckError {
    CheckError::Failed(message.to_string())
}

impl Jev {
    /// `None` when no key is set.
    pub fn from_env() -> Option<Self> {
        let key = std::env::var(KEY_VARIABLE).ok().filter(|k| !k.trim().is_empty())?;

        Some(Self::at(URL, key))
    }

    /// The address is fixed outside tests: the key goes wherever this points.
    pub(crate) fn at(url: &str, key: String) -> Self {
        // No redirects: a bearer key must not follow one to another host.
        Self { key, url: url.to_string(), agent: ureq::AgentBuilder::new().timeout(TIMEOUT).redirects(0).build() }
    }

    fn ask(&self, state: &Value, question: Value) -> Result<Value, CheckError> {
        let body = json!({ "model": MODEL, "state": state, "questions": { "q": question } }).to_string();
        let mut last = failed("the decision model was not asked");

        for attempt in 1..=TRIES {
            let sent = self
                .agent
                .post(&self.url)
                .set("content-type", "application/json")
                .set("authorization", &format!("Bearer {}", self.key))
                .send_string(&body);

            match sent {
                Ok(response) => {
                    let text = response.into_string().map_err(failed)?;
                    let value: Value = serde_json::from_str(&text).map_err(|e| failed(format!("the decision model's answer is not JSON: {e}")))?;

                    return value.pointer("/answers/q").cloned().ok_or_else(|| failed("the decision model's answer has no answer in it"));
                }
                Err(ureq::Error::Status(status @ (401 | 403), _)) => return Err(CheckError::Denied(status)),
                // Told to slow down, or overloaded: wait as long as it says, within reason, and ask again.
                Err(ureq::Error::Status(status @ (429 | 529), response)) => {
                    let asked = response.header("retry-after").and_then(|v| v.parse::<u64>().ok()).map(Duration::from_secs);
                    std::thread::sleep(asked.unwrap_or(Duration::from_secs(u64::from(attempt))).min(LONGEST_WAIT));
                    last = failed(format!("the decision model answered {status} {attempt} times"));
                }
                Err(ureq::Error::Status(status, response)) => {
                    let detail: String = response.into_string().unwrap_or_default().chars().take(300).collect();
                    return Err(failed(format!("decision model error {status}: {detail}")));
                }
                Err(ureq::Error::Transport(e)) => {
                    last = failed(format!("decision model call failed: {e}"));
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }

        Err(last)
    }
}

impl Checker for Jev {
    fn probability(&self, state: &Value, statement: &str) -> Result<f64, CheckError> {
        let answer = self.ask(state, json!({ "type": "noul", "instructions": statement }))?;

        answer.get("noul").and_then(Value::as_f64).filter(|p| (0.0..=1.0).contains(p)).ok_or_else(|| failed("the decision model gave no probability"))
    }

    fn choose(&self, state: &Value, instructions: &str, options: &BTreeMap<String, String>) -> Result<Choice, CheckError> {
        if options.is_empty() || options.len() > MAX_OPTIONS {
            return Err(failed(format!("a choice needs 1 to {MAX_OPTIONS} options, got {}", options.len())));
        }

        let answer = self.ask(state, json!({ "type": "choice", "instructions": instructions, "criteria": options }))?;
        let option = answer.get("choice").and_then(Value::as_str).ok_or_else(|| failed("the decision model chose nothing"))?;

        // An option that was not offered is a slug nobody owns: never act on it.
        if !options.contains_key(option) {
            return Err(failed(format!("the decision model chose {option}, which was not offered")));
        }

        Ok(Choice { option: option.to_string(), confidence: answer.get("confidence").and_then(Value::as_f64).unwrap_or(0.0) })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// The (authorization header, body) of each request the stub received.
    type Seen = Arc<Mutex<Vec<(String, String)>>>;

    /// A local stand-in for the service: answers each request with the next scripted (status, body)
    /// and records what it was sent.
    fn stub(replies: Vec<(u16, &'static str)>) -> (String, Seen) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("stub server");
        let url = format!("http://{}/v1/systemone", server.server_addr().to_ip().expect("ip address"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();

        std::thread::spawn(move || {
            for (status, body) in replies {
                let Ok(mut request) = server.recv() else { return };
                let key = request.headers().iter().find(|h| h.field.equiv("authorization")).map(|h| h.value.to_string()).unwrap_or_default();
                let mut sent = String::new();
                let _ = request.as_reader().read_to_string(&mut sent);
                record.lock().expect("lock").push((key, sent));
                let reply = tiny_http::Response::from_string(body)
                    .with_status_code(status)
                    .with_header(tiny_http::Header::from_bytes("retry-after", "0").expect("header"));
                let _ = request.respond(reply);
            }
        });

        (url, seen)
    }

    fn options() -> BTreeMap<String, String> {
        [("billing".to_string(), "Invoices".to_string()), ("orders".to_string(), "Orders".to_string())].into()
    }

    #[test]
    fn a_question_carries_the_state_and_options_and_the_answer_is_read_back() {
        let (url, seen) = stub(vec![
            (200, r#"{"answers":{"q":{"type":"choice","choice":"billing","confidence":0.9}}}"#),
            (200, r#"{"answers":{"q":{"type":"noul","noul":0.25}}}"#),
        ]);
        let jev = Jev::at(&url, "k1".into());

        assert_eq!(jev.choose(&json!({"file": "refund.ts"}), "Where it belongs", &options()), Ok(Choice { option: "billing".into(), confidence: 0.9 }));
        assert_eq!(jev.probability(&json!({"a": 1}), "Same thing"), Ok(0.25));

        let seen = seen.lock().unwrap();
        let first: Value = serde_json::from_str(&seen[0].1).unwrap();

        assert_eq!(seen[0].0, "Bearer k1");
        assert_eq!(first["state"]["file"], "refund.ts");
        assert_eq!(first["questions"]["q"]["criteria"]["orders"], "Orders");
        assert_eq!(first["questions"]["q"]["type"], "choice");
    }

    #[test]
    fn slow_down_is_waited_out_a_refused_key_is_not_and_an_unoffered_option_is_an_error() {
        let (url, seen) = stub(vec![(429, "{}"), (200, r#"{"answers":{"q":{"type":"noul","noul":0.5}}}"#)]);
        assert_eq!(Jev::at(&url, "k".into()).probability(&json!({}), "x"), Ok(0.5));
        assert_eq!(seen.lock().unwrap().len(), 2);

        let (url, seen) = stub(vec![(401, "{}"), (200, "{}")]);
        assert_eq!(Jev::at(&url, "k".into()).probability(&json!({}), "x"), Err(CheckError::Denied(401)));
        assert_eq!(seen.lock().unwrap().len(), 1, "a refused key is not tried again");

        let (url, _) = stub(vec![(200, r#"{"answers":{"q":{"type":"choice","choice":"refunds","confidence":1.0}}}"#)]);
        assert!(matches!(Jev::at(&url, "k".into()).choose(&json!({}), "x", &options()), Err(CheckError::Failed(m)) if m.contains("not offered")));

        let (url, _) = stub(vec![(500, "boom")]);
        assert!(matches!(Jev::at(&url, "k".into()).probability(&json!({}), "x"), Err(CheckError::Failed(m)) if m.contains("500")));
    }
}
