//! What was used in a session, whichever agent wrote the log.

use std::collections::BTreeMap;

/// Tokens by how they are priced.
#[derive(Clone, Default, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
}

impl Tokens {
    /// Everything sent to the model. Some models charge more when it is large.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_read + self.cache_write_5m + self.cache_write_1h
    }

    pub fn add(&mut self, other: &Tokens) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write_5m += other.cache_write_5m;
        self.cache_write_1h += other.cache_write_1h;
    }
}

/// One answer from a model.
pub struct Response {
    pub model: String,
    pub tokens: Tokens,
    pub is_fast_mode: bool,
    pub is_us_only: bool,
    pub web_searches: u64,
    /// When it was asked for and when it ended, in milliseconds since 1970.
    /// Empty if the log doesn't say in a way we can read.
    pub requested_at: Option<u64>,
    pub ended_at: Option<u64>,
    /// The prompt it answers, by its place in the session, starting at 0.
    pub prompt: Option<usize>,
}

impl Response {
    pub fn milliseconds(&self) -> Option<u64> {
        self.ended_at?.checked_sub(self.requested_at?)
    }
}

/// What some responses add up to.
#[derive(Default)]
pub struct Totals {
    pub responses: usize,
    pub tokens: Tokens,
    pub dollars: f64,
    /// Responses we have no price for. `dollars` leaves them out.
    pub unpriced: usize,
    pub milliseconds: u64,
    /// Responses whose time isn't known. `milliseconds` leaves them out.
    pub untimed: usize,
}

/// Something the person asked for.
pub struct Prompt {
    /// In milliseconds since 1970.
    pub sent_at: u64,
    /// When the last response or tool result before it ended, if there was one.
    pub idle_since: Option<u64>,
    /// Whether the person stopped it. It can still have responses from before.
    pub is_canceled: bool,
}

/// A response asking for a tool to be run. Times are in milliseconds since
/// 1970, and empty if they aren't known.
#[derive(Default)]
pub struct ToolCall {
    /// The prompt it was made for, by its place in the session.
    pub prompt: Option<usize>,
    pub ready_at: Option<u64>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
}

/// What one log says was used. Apart from IDs and model names, it holds no
/// text from the log.
#[derive(Default)]
pub struct LogUsage {
    pub session_id: Option<String>,
    /// Each response once, by its ID.
    pub responses: BTreeMap<String, Response>,
    /// In the order they were sent.
    pub prompts: Vec<Prompt>,
    /// By their IDs.
    pub tool_calls: BTreeMap<String, ToolCall>,
    /// For a subagent's log, the tool call that started it.
    pub started_by: Option<String>,
    /// Rows without something that cost depends on. They are left out, so a
    /// total can't be trusted if there are any.
    pub incomplete_rows: usize,
    pub unreadable_lines: Vec<usize>,
    pub line_count: usize,
    pub agent_figure: Option<AgentFigure>,
}

/// A subagent's log has no prompts of its own, so its responses belong to the
/// prompt whose tool call started it. `logs` holds the session's own log first.
pub fn link_subagents(logs: &mut [LogUsage]) {
    let Some((session, subagents)) = logs.split_first_mut() else {
        return;
    };
    for log in subagents {
        let started_by = log.started_by.as_ref();
        let call = started_by.and_then(|id| session.tool_calls.get(id));
        let prompt = call.and_then(|call| call.prompt);
        for response in log.responses.values_mut() {
            response.prompt = prompt;
        }
        for call in log.tool_calls.values_mut() {
            call.prompt = prompt;
        }
    }
}

/// The agent's own figures. They don't always cover the whole log.
pub struct AgentFigure {
    pub dollars: f64,
    pub milliseconds: u64,
    pub models: BTreeMap<String, AgentModelFigure>,
    /// The first and last moment it covers, in milliseconds since 1970.
    pub from: u64,
    pub to: u64,
}

pub struct AgentModelFigure {
    pub tokens: Tokens,
    pub dollars: f64,
}

impl AgentFigure {
    pub fn covers(&self, response: &Response) -> bool {
        response
            .ended_at
            .is_some_and(|time| self.from <= time && time <= self.to)
    }
}
