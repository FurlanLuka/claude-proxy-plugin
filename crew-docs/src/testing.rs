//! A scripted stand-in for the model, used by the integration tests and the eval harness's own tests.
//! It answers every task deterministically from the prompt alone, records each call, and can be told
//! to fail specific calls.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::agents::llm::{Llm, LlmError, LlmRequest, LlmResponse, Task, Usage};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub task: Task,
    pub key: String,
    pub model: String,
    pub max_tokens: u32,
    pub prompt: String,
}

/// What a scripted failure returns instead of a good answer.
#[derive(Debug, Clone)]
pub enum Failure {
    Error(LlmError),
    /// A well-formed answer with the wrong content (for writers: names a function nobody owns; for a
    /// feature grouping: places a part the area does not have).
    BadAnswer,
    /// A good writer answer that also names this real function, owned by some other entry.
    NamesOtherCode(String),
    /// The normal answer. Takes a place in the queue, so a later call can be the one that fails.
    Answer,
    /// This exact answer.
    Reply(Value),
}

#[derive(Default)]
pub struct ScriptedLlm {
    calls: Mutex<Vec<Call>>,
    failures: Mutex<HashMap<(Task, String), VecDeque<Failure>>>,
}

impl ScriptedLlm {
    pub fn new() -> Self {
        Self::default()
    }

    /// The next `failures.len()` calls for this task and key fail in order; later calls succeed.
    pub fn fail(&self, task: Task, key: &str, failures: Vec<Failure>) {
        self.failures.lock().expect("lock").insert((task, key.to_string()), failures.into());
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("lock").clone()
    }

    pub fn clear_calls(&self) {
        self.calls.lock().expect("lock").clear();
    }

    pub fn marker(key: &str) -> String {
        format!("MARK[{key}]")
    }
}

impl Llm for ScriptedLlm {
    fn call(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.calls.lock().expect("lock").push(Call {
            task: request.task,
            key: request.key.clone(),
            model: request.model.clone(),
            max_tokens: request.max_tokens,
            prompt: request.prompt.clone(),
        });

        let failure = self
            .failures
            .lock()
            .expect("lock")
            .get_mut(&(request.task, request.key.clone()))
            .and_then(VecDeque::pop_front);
        let usage = Usage { input: request.prompt.len() as u64 / 4, output: 50 };

        let value = match failure {
            Some(Failure::Error(error)) => return Err(error),
            Some(Failure::BadAnswer) => bad_answer(request),
            Some(Failure::NamesOtherCode(name)) => json!({
                "what_it_does": format!("{} handles this part of the product.", ScriptedLlm::marker(&request.key)),
                "walkthrough": "Someone starts it, and it does one thing at a time.",
                "how_it_works": format!("It hands over to `{name}`."),
                "functions_mentioned": [name]
            }),
            Some(Failure::Reply(value)) => value,
            Some(Failure::Answer) | None => answer(request),
        };

        Ok(LlmResponse { value, usage })
    }
}

fn answer(request: &LlmRequest) -> Value {
    match request.task {
        Task::Lead => lead(&request.prompt),
        Task::Writer | Task::SmallWriter => json!({
            "what_it_does": format!("{} handles this part of the product.", ScriptedLlm::marker(&request.key)),
            "walkthrough": "Someone starts it, and it does one thing at a time.",
            "how_it_works": "It runs the code below in order.",
            "functions_mentioned": []
        }),
        Task::Rename => rename(&request.prompt),
        Task::Overview => json!({
            "summary": ScriptedLlm::marker("overview"),
            "how_it_connects": "Everything connects."
        }),
        Task::Taxonomy => {
            let slugs: Vec<Value> = prompt_lines(&request.prompt, "- slug: ")
                .map(|slug| json!({ "slug": slug, "area": "Core" }))
                .collect();
            json!({ "assignments": slugs })
        }
        Task::Features => features(&request.prompt),
        Task::FeaturePage => json!({
            "what_it_is": format!("{} is one thing people do with the product.", ScriptedLlm::marker(&request.key)),
            "how_it_works": "Someone opens it and follows it to the end.",
            "worth_knowing": ["Everyone can use it."]
        }),
        Task::Reconcile => json!({ "merges": [], "renames": [] }),
        Task::Area => json!({ "summary": format!("{} groups related features.", ScriptedLlm::marker(&request.key)) }),
    }
}

/// One feature per first word of a part's name, so parts that start alike share a feature. Words
/// that would land on the same page ("POST", "post") are one feature.
fn features(prompt: &str) -> Value {
    let mut by_word: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();

    for line in prompt.lines().filter_map(|l| l.strip_prefix("- id: ")) {
        let (id, rest) = line.split_once(" | ").unwrap_or((line, ""));
        let word = rest.split_whitespace().next().unwrap_or(id);
        let (_, parts) = by_word.entry(crate::util::slugify(word)).or_insert_with(|| (word.to_string(), Vec::new()));

        parts.push(id.to_string());
    }

    let features: Vec<Value> = by_word.into_values().map(|(name, parts)| json!({ "name": name, "parts": parts })).collect();
    json!({ "features": features })
}

/// The value after `prefix` on each prompt line that starts with it, up to the first " |".
fn prompt_lines<'a>(prompt: &'a str, prefix: &'a str) -> impl Iterator<Item = String> + 'a {
    prompt
        .lines()
        .filter_map(move |l| l.strip_prefix(prefix))
        .map(|rest| rest.split(" |").next().unwrap_or(rest).to_string())
}

fn bad_answer(request: &LlmRequest) -> Value {
    match request.task {
        Task::Writer | Task::SmallWriter => json!({
            "what_it_does": "Made up.",
            "how_it_works": "Calls `inventedFunction`.",
            "functions_mentioned": ["inventedFunction"]
        }),
        Task::Lead => json!({ "entries": [], "file_moves": [], "unassigned": [] }),
        // Places a part nobody has and none of the real ones.
        Task::Features => json!({ "features": [{ "name": "Everything", "parts": ["invented-part"] }] }),
        _ => json!({}),
    }
}

/// Places candidates the way the script would: attach on single-entry evidence, else one entry each.
fn lead(prompt: &str) -> Value {
    let payload = prompt
        .split_once("<map>")
        .and_then(|(_, rest)| rest.rsplit_once("</map>"))
        .and_then(|(json, _)| serde_json::from_str::<Value>(json).ok())
        .unwrap_or(Value::Null);
    let mut entries = Vec::new();
    let mut unassigned = Vec::new();

    for candidate in payload["candidates"].as_array().into_iter().flatten() {
        let id = candidate["id"].as_str().unwrap_or_default().to_string();
        let kind = match candidate["kind"].as_str() {
            Some("feature") => "feature",
            Some("system") => "system",
            _ => {
                unassigned.push(id);
                continue;
            }
        };
        let targets: BTreeSet<&str> = candidate["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["entry"].as_str())
            .collect();

        if targets.len() == 1 {
            let slug = targets.into_iter().next().unwrap_or_default();

            // Two groups joining the same entry are one decision about it, not two.
            match entries.iter_mut().find(|e: &&mut Value| e["existing"] == true && e["slug"] == slug) {
                Some(entry) => entry["candidates"].as_array_mut().expect("candidates").push(json!(id)),
                None => entries.push(json!({ "slug": slug, "name": slug, "kind": kind, "existing": true, "candidates": [id] })),
            }
        } else {
            let name = candidate["entry_points"][0]
                .as_str()
                .or(candidate["directory"].as_str())
                .unwrap_or(&id)
                .to_string();
            entries.push(json!({ "slug": format!("e-{id}"), "name": name, "kind": kind, "existing": false, "candidates": [id] }));
        }
    }

    json!({ "entries": entries, "file_moves": [], "unassigned": unassigned })
}

/// Pairs the n-th removed definition with the n-th new one.
fn rename(prompt: &str) -> Value {
    let (gone_part, new_part) = prompt.split_once("These definitions appeared").unwrap_or((prompt, ""));
    let ids = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| l.strip_prefix("- id "))
            .map(|rest| rest.split_whitespace().next().unwrap_or_default().to_string())
            .collect()
    };
    let pairs: Vec<Value> = ids(gone_part)
        .into_iter()
        .zip(ids(new_part))
        .map(|(old, new)| json!({ "old": old, "new": new }))
        .collect();

    json!({ "pairs": pairs })
}

/// A stand-in for the decision model. It places a file with the entry whose code mostly sits in the
/// file's folder, never finds two entries to be one, counts what it is asked, and can be told to
/// refuse its key.
#[derive(Default)]
pub struct ScriptedChecker {
    asked: std::sync::atomic::AtomicUsize,
    refuse: bool,
    /// Everything it was sent, as text: what would have left the machine.
    sent: std::sync::Mutex<Vec<String>>,
}

impl ScriptedChecker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refusing_its_key() -> Self {
        Self { refuse: true, ..Self::default() }
    }

    pub fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The states, instructions and options of every question so far.
    pub fn sent(&self) -> Vec<String> {
        self.sent.lock().expect("scripted checker lock").clone()
    }

    fn count(&self, state: &Value, text: &str, options: Option<&std::collections::BTreeMap<String, String>>) -> Result<(), crate::agents::checker::CheckError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.sent.lock().expect("scripted checker lock").push(format!("{state} {text} {options:?}"));

        match self.refuse {
            true => Err(crate::agents::checker::CheckError::Denied(401)),
            false => Ok(()),
        }
    }
}

impl crate::agents::checker::Checker for ScriptedChecker {
    fn probability(&self, state: &Value, statement: &str) -> Result<f64, crate::agents::checker::CheckError> {
        self.count(state, statement, None).map(|()| 0.0)
    }

    fn choose(
        &self,
        state: &Value,
        instructions: &str,
        options: &std::collections::BTreeMap<String, String>,
    ) -> Result<crate::agents::checker::Choice, crate::agents::checker::CheckError> {
        self.count(state, instructions, Some(options))?;
        let file = state["file"].as_str().unwrap_or("");
        let folder = format!(":{}", file.rsplit_once('/').map(|(folder, _)| folder).unwrap_or(""));
        // An entry's folders are listed largest first: the entry that lists this one earliest owns it.
        let place = |description: &str| description.split("Code in: ").nth(1).and_then(|listed| listed.split(", ").position(|f| f.ends_with(&folder)));
        let option = options
            .iter()
            .filter_map(|(slug, description)| Some((place(description)?, slug)))
            .min()
            .map(|(_, slug)| slug.clone())
            .or_else(|| options.keys().next().cloned())
            .expect("an option");

        Ok(crate::agents::checker::Choice { option, confidence: 0.95 })
    }
}
