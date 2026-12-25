//! What the app and its agents have said to each other, for finding out what went wrong.
//!
//! The log of an agent outlives its connection, so that it can also be read if the agent did not
//! start. It is bounded by [`AcpDebugLog`]. Nothing leaves this module before [`LogFormatter`] has
//! hidden the secrets in it.

use super::debug_log::{
    AcpDebugLog, AcpDebugMessage, AcpDebugMessageContent, AcpDebugMessageDirection,
};
use chrono::{DateTime, Utc};
use collections::{HashMap, HashSet};
use context_server::secrets::{is_secret_name, redact, redact_args, secret_args};
use gpui::{App, Entity, EntityId, Global, SharedString};
use project::{AgentId, Project, agent_server_store::AgentServerCommand};
use regex::{Captures, Regex};
use serde_json::Value;
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

const MASK: &str = "•••";
/// How many runs of an agent are kept for a project. After a restart, the log of the one that has
/// failed is still there.
const MAX_RUNS: usize = 2;
/// The most text of a message that is shown and copied.
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_SUMMARY_CHARS: usize = 160;
/// A shorter value is more likely part of an ordinary word than a secret.
const MIN_SECRET_LENGTH: usize = 6;

/// One run of an agent.
#[derive(Clone)]
pub struct AgentRun {
    pub agent: AgentId,
    pub started_at: DateTime<Utc>,
    project: EntityId,
    log: AcpDebugLog,
    secrets: Arc<HashSet<String>>,
}

impl AgentRun {
    pub fn is_same_as(&self, other: &Self) -> bool {
        self.log.is_same_as(&other.log)
    }

    /// Reads the messages, starting with those that are still kept. Belongs on a background
    /// thread.
    pub fn read(&self) -> LogReader {
        LogReader {
            changes: self.log.changes(),
            log: self.log.clone(),
            next: 0,
            formatter: LogFormatter {
                secrets: self.secrets.iter().cloned().collect(),
                requests: HashMap::default(),
            },
        }
    }
}

pub struct LogReader {
    log: AcpDebugLog,
    changes: async_channel::Receiver<()>,
    next: u64,
    formatter: LogFormatter,
}

impl LogReader {
    /// Returns the messages since the last call. Waits if there are none yet.
    pub async fn next(&mut self) -> Option<Vec<LogEntry>> {
        loop {
            let messages = self.log.messages_since(self.next);
            if let Some((last, _)) = messages.last() {
                self.next = last + 1;
                let entries = messages
                    .into_iter()
                    .map(|(number, message)| self.formatter.format(number, message));
                return Some(entries.collect());
            }
            self.changes.recv().await.ok()?;
        }
    }
}

#[derive(Default)]
struct AgentRuns(Vec<AgentRun>);

impl Global for AgentRuns {}

/// The runs of an agent in a project whose messages are kept, the latest first.
pub fn agent_runs(agent: &AgentId, project: &Entity<Project>, cx: &App) -> Vec<AgentRun> {
    let project = project.entity_id();
    cx.try_global::<AgentRuns>()
        .into_iter()
        .flat_map(|runs| runs.0.iter().rev())
        .filter(|run| run.agent == *agent && run.project == project)
        .cloned()
        .collect()
}

/// Keeps the log of an agent that is being started, until its project is closed.
pub(super) fn keep_run(
    agent: AgentId,
    command: &AgentServerCommand,
    project: &Entity<Project>,
    log: AcpDebugLog,
    cx: &mut App,
) {
    let id = project.entity_id();
    if !cx
        .default_global::<AgentRuns>()
        .0
        .iter()
        .any(|run| run.project == id)
    {
        cx.observe_release(project, move |_, cx| {
            cx.default_global::<AgentRuns>()
                .0
                .retain(|run| run.project != id);
        })
        .detach();
    }
    let variables = command
        .env
        .iter()
        .flatten()
        .filter(|(name, _)| is_secret_name(name))
        .map(|(_, value)| value.as_str());
    let secrets = secret_args(&command.args)
        .chain(variables)
        .filter(|secret| secret.len() >= MIN_SECRET_LENGTH)
        .map(str::to_string)
        .collect();
    let runs = &mut cx.default_global::<AgentRuns>().0;
    let is_own = |run: &AgentRun| run.agent == agent && run.project == id;
    if runs.iter().filter(|run| is_own(run)).count() >= MAX_RUNS
        && let Some(oldest) = runs.iter().position(is_own)
    {
        runs.remove(oldest);
    }
    runs.push(AgentRun {
        agent,
        started_at: Utc::now(),
        project: id,
        log,
        secrets: Arc::new(secrets),
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogEntryKind {
    Request,
    Response,
    Notification,
    /// A line that the agent wrote to its error output.
    Output,
}

/// A message in a form that can be shown. Secrets are hidden.
#[derive(Clone, Debug)]
pub struct LogEntry {
    /// Counts the messages of a run.
    pub number: u64,
    pub time: DateTime<Utc>,
    pub is_from_agent: bool,
    pub kind: LogEntryKind,
    /// The method, also for a response.
    pub method: SharedString,
    /// What the message is about in a few words.
    pub summary: SharedString,
    pub is_error: bool,
    /// How long the answer took.
    pub duration: Option<Duration>,
    pub body: SharedString,
}

struct SentRequest {
    method: Arc<str>,
    time: DateTime<Utc>,
}

/// Turns messages into entries. An answer to a request that is not kept anymore is hidden, as it
/// can be one of the user. The messages have to come in order, because requests tell what the
/// responses are about and which values are secret.
struct LogFormatter {
    secrets: HashSet<String>,
    /// Requests that were not answered yet, by who has sent them and their ID.
    requests: HashMap<(bool, String), SentRequest>,
}

impl LogFormatter {
    fn format(&mut self, number: u64, message: AcpDebugMessage) -> LogEntry {
        let is_from_agent = message.direction != AcpDebugMessageDirection::Outgoing;
        let time = message.time;
        let mut entry = LogEntry {
            number,
            time,
            is_from_agent,
            kind: LogEntryKind::Notification,
            method: SharedString::default(),
            summary: SharedString::default(),
            is_error: false,
            duration: None,
            body: SharedString::default(),
        };
        match message.message {
            AcpDebugMessageContent::Request { id, method, params } => {
                let id = serde_json::to_string(&id).unwrap_or_default();
                let request = SentRequest {
                    method: method.clone(),
                    time,
                };
                self.requests.insert((is_from_agent, id), request);
                entry.kind = LogEntryKind::Request;
                self.fill(&mut entry, &method, params, false);
            }
            AcpDebugMessageContent::Notification { method, params } => {
                self.fill(&mut entry, &method, params, false);
            }
            AcpDebugMessageContent::Response { id, result } => {
                entry.kind = LogEntryKind::Response;
                let id = serde_json::to_string(&id).unwrap_or_default();
                let request = self.requests.remove(&(!is_from_agent, id));
                entry.duration = request
                    .as_ref()
                    .and_then(|request| (time - request.time).to_std().ok());
                let is_known = request.is_some();
                let method =
                    request.map_or_else(|| Arc::from("response"), |request| request.method);
                match result {
                    Ok(Some(mut result)) if !is_known => {
                        self.hide_all(&mut result);
                        mask_all(&mut result);
                        self.fill(&mut entry, &method, Some(result), true);
                    }
                    Ok(result) => self.fill(&mut entry, &method, result, true),
                    Err(error) => {
                        entry.is_error = true;
                        let message = self.hide_in_text(&error.message);
                        let error = serde_json::to_value(&error).ok();
                        self.fill(&mut entry, &method, error, true);
                        entry.summary = shorten(&message);
                    }
                }
            }
            AcpDebugMessageContent::Stderr { line } => {
                entry.kind = LogEntryKind::Output;
                entry.method = "error output".into();
                let line = self.hide_in_text(&line);
                entry.summary = shorten(&line);
                entry.body = limit(line).into();
            }
        }
        entry
    }

    fn fill(
        &mut self,
        entry: &mut LogEntry,
        method: &str,
        content: Option<Value>,
        is_answer: bool,
    ) {
        entry.method = method.to_string().into();
        let Some(mut content) = content else { return };
        self.hide_by_method(method, &mut content, is_answer);
        self.hide(&mut content);
        self.hide_known(&mut content);
        entry.summary = shorten(&summarize(&content));
        let body = serde_json::to_string_pretty(&content).unwrap_or_default();
        entry.body = limit(body).into();
    }

    /// Hides what is always about signing in or an answer of the user, whatever its fields are
    /// called.
    fn hide_by_method(&mut self, method: &str, content: &mut Value, is_answer: bool) {
        let name = method.trim_start_matches('_');
        if name == "authenticate" || name == "logout" || name.starts_with("auth/") {
            let Value::Object(fields) = content else {
                return self.hide_all(content);
            };
            for (field, value) in fields {
                if !matches!(field.as_str(), "methodId" | "state" | "code" | "message") {
                    self.hide_all(value);
                }
            }
        } else if name == "elicitation/create" {
            if is_answer {
                if let Some(answers) = content.get_mut("content") {
                    self.hide_all(answers);
                    mask_all(answers);
                }
            } else if let Some(Value::String(url)) = content.get_mut("url") {
                let end = url.find(['?', '#']).unwrap_or(url.len());
                if end < url.len() {
                    url.truncate(end);
                    url.push_str(&format!("?{MASK}"));
                }
            }
        }
    }

    /// Hides environment variables, headers and everything that is called like a secret.
    fn hide(&mut self, value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(|item| self.hide(item)),
            Value::Object(fields) => {
                let is_named_secret = fields
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(is_secret_name);
                for (name, value) in fields {
                    match name.as_str() {
                        "env" | "environment" | "headers" => self.hide_variables(value),
                        "args" | "arguments" if value.is_array() => self.hide_arguments(value),
                        "value" if is_named_secret => self.hide_all(value),
                        name if is_secret_name(name) => self.hide_all(value),
                        _ => self.hide(value),
                    }
                }
            }
            _ => {}
        }
    }

    /// Hides the values of a list of names and values, or of a map.
    fn hide_variables(&mut self, value: &mut Value) {
        match value {
            Value::Array(variables) => {
                for variable in variables {
                    let is_secret = variable
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(is_secret_name);
                    match variable.get_mut("value") {
                        Some(value) if is_secret => self.hide_all(value),
                        Some(value) => mask_all(value),
                        None => mask_all(variable),
                    }
                }
            }
            Value::Object(variables) => {
                for (name, value) in variables {
                    if is_secret_name(name) {
                        self.hide_all(value);
                    } else {
                        mask_all(value);
                    }
                }
            }
            _ => mask_all(value),
        }
    }

    fn hide_arguments(&mut self, value: &mut Value) {
        let arguments = value
            .as_array()
            .into_iter()
            .flatten()
            .map(|argument| argument.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>();
        match arguments {
            Some(arguments) => {
                for secret in secret_args(&arguments) {
                    self.learn(secret);
                }
                *value = redact_args(&arguments).into();
            }
            None => self.hide(value),
        }
    }

    /// Hides all text in a value, and remembers it, as it can come up again elsewhere.
    fn hide_all(&mut self, value: &mut Value) {
        match value {
            Value::String(text) => {
                self.learn(text);
                *text = MASK.to_string();
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.hide_all(item)),
            Value::Object(fields) => {
                fields.values_mut().for_each(|value| self.hide_all(value));
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {}
        }
    }

    fn learn(&mut self, secret: &str) {
        for part in secret.split_whitespace() {
            if part.len() >= MIN_SECRET_LENGTH && part != MASK {
                self.secrets.insert(part.to_string());
            }
        }
    }

    /// Hides secrets in the remaining text, where only their value or the text around gives them
    /// away.
    fn hide_known(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.hide_in_text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.hide_known(item)),
            Value::Object(fields) => {
                fields.values_mut().for_each(|value| self.hide_known(value));
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {}
        }
    }

    fn hide_in_text(&self, text: &str) -> String {
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b([Bb]earer|[Bb]asic)\s+[A-Za-z0-9._~+/=-]{8,}")
                .expect("the pattern should be valid")
        });
        static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"([A-Za-z_][A-Za-z0-9_-]*)(=|: )("[^"\n]*"|'[^'\n]*'|[^\s"',;&]+)"#)
                .expect("the pattern should be valid")
        });
        let text = redact(text, self.secrets.iter().map(String::as_str));
        let text = TOKEN.replace_all(&text, format!("$1 {MASK}"));
        ASSIGNMENT
            .replace_all(&text, |found: &Captures| {
                let (name, sign) = (&found[1], &found[2]);
                if is_secret_name(name) {
                    format!("{name}{sign}{MASK}")
                } else {
                    found[0].to_string()
                }
            })
            .into_owned()
    }
}

fn mask_all(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(mask_all),
        Value::Object(fields) => fields.values_mut().for_each(mask_all),
        Value::Null => {}
        Value::String(_) | Value::Number(_) | Value::Bool(_) => *value = MASK.into(),
    }
}

/// Picks the field that tells the most about a message.
fn summarize(content: &Value) -> String {
    let text = |value: &Value| value.as_str().map(str::to_string);
    if let Some(update) = content.get("update") {
        let kind = update.get("sessionUpdate").and_then(text);
        let detail = update.get("title").and_then(text).or_else(|| {
            let content = update.get("content")?;
            content.get("text").and_then(text)
        });
        return [kind, detail]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(": ");
    }
    if let Some(prompt) = content.get("prompt").and_then(Value::as_array) {
        let words = prompt
            .iter()
            .filter_map(|block| block.get("text")?.as_str());
        return words.collect::<Vec<_>>().join(" ");
    }
    let tool_call = content.get("toolCall").unwrap_or(content);
    [
        "message",
        "title",
        "stopReason",
        "path",
        "methodId",
        "sessionId",
    ]
    .iter()
    .find_map(|field| tool_call.get(field).and_then(text))
    .unwrap_or_default()
}

fn shorten(text: &str) -> SharedString {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    util::truncate_and_trailoff(line, MAX_SUMMARY_CHARS).into()
}

fn limit(mut body: String) -> String {
    let end = body.floor_char_boundary(MAX_BODY_BYTES);
    if end < body.len() {
        let rest = body.len() - end;
        body.truncate(end);
        body.push_str(&format!("\n[{rest} more bytes are left out]"));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entries(lines: &[(AcpDebugMessageDirection, Value)]) -> Vec<LogEntry> {
        let log = AcpDebugLog::default();
        for (direction, line) in lines {
            match line {
                Value::String(line) => log.record_line(*direction, line),
                line => log.record_line(*direction, &line.to_string()),
            }
        }
        let mut formatter = LogFormatter {
            secrets: HashSet::default(),
            requests: HashMap::default(),
        };
        log.messages_since(0)
            .into_iter()
            .map(|(number, message)| formatter.format(number, message))
            .collect()
    }

    #[test]
    fn hides_secrets_wherever_they_come_up() {
        use AcpDebugMessageDirection::{Incoming, Outgoing, Stderr};
        let entries = entries(&[
            (
                Outgoing,
                json!({"jsonrpc": "2.0", "id": 1, "method": "session/new", "params": {
                "cwd": "/project",
                "mcpServers": [
                    {"name": "a", "command": "run", "args": ["--token", "from-the-arguments"],
                     "env": [{"name": "API_KEY", "value": "from-the-environment"},
                             {"name": "MODE", "value": "private-mode"}]},
                    {"name": "b", "url": "https://example.com", "headers": [
                        {"name": "Authorization", "value": "Bearer from-the-header"}]}
                ]}}),
            ),
            (
                Outgoing,
                json!({"jsonrpc": "2.0", "id": 2, "method": "authenticate", "params": {
                    "methodId": "key", "_meta": {"anything": "from-signing-in"}}}),
            ),
            (
                Incoming,
                json!({"jsonrpc": "2.0", "id": 3, "method": "elicitation/create", "params": {
                    "mode": "url", "url": "https://example.com/login?state=from-the-address"}}),
            ),
            (
                Outgoing,
                json!({"jsonrpc": "2.0", "id": 3, "result": {
                    "action": "accept", "content": {"name": "from-the-answer"}}}),
            ),
            (
                Stderr,
                json!("failed with from-the-header, from-the-environment, OTHER_KEY=from-stderr"),
            ),
            (
                Incoming,
                json!({"jsonrpc": "2.0", "id": 1, "error": {
                    "code": -32603, "message": "bad key from-the-environment"}}),
            ),
        ]);
        for entry in &entries {
            for text in [&entry.body, &entry.summary] {
                assert!(!text.contains("from-"), "{text}");
                assert!(!text.contains("private-mode"), "{text}");
            }
        }
        assert!(entries[0].body.contains("/project"));
        assert!(entries[1].body.contains("\"key\""));
        assert!(entries[5].is_error);
        assert_eq!(entries[5].method, "session/new");
        assert!(entries[5].duration.is_some());
        assert_eq!(entries[3].method, "elicitation/create");
    }

    #[test]
    fn hides_answers_to_unknown_requests() {
        let entries = entries(&[(
            AcpDebugMessageDirection::Outgoing,
            json!({"jsonrpc": "2.0", "id": 9, "result": {"content": {"name": "typed-by-the-user"}}}),
        )]);
        assert!(!entries[0].body.contains("typed-by-the-user"));
    }

    #[test]
    fn leaves_ordinary_messages_readable() {
        use AcpDebugMessageDirection::Incoming;
        let entries = entries(&[(
            Incoming,
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "one",
                "update": {"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "The key idea: use a map"}},
                "usage": {"totalTokens": 12}}}),
        )]);
        assert_eq!(
            entries[0].summary,
            "agent_message_chunk: The key idea: use a map"
        );
        assert!(entries[0].body.contains("\"totalTokens\": 12"));
    }
}
