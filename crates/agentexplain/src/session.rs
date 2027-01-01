//! What was used in a session, whichever agent wrote the log.

use std::collections::{BTreeMap, BTreeSet};

/// Tokens by how they are priced.
#[derive(Clone, Debug, Default, PartialEq)]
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

/// What something would have cost at API rates, and which prices that is from.
#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    /// Empty if there was no price for it.
    pub dollars: Option<f64>,
    pub prices_checked_on: String,
}

/// One answer from a model.
#[derive(Clone, Debug, PartialEq)]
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
    /// The version of the agent that saved it.
    pub agent_version: Option<String>,
    /// Empty until it has been worked out.
    pub cost: Option<Cost>,
}

impl Response {
    /// Whether both would cost the same at the same prices.
    pub fn used_the_same_as(&self, other: &Response) -> bool {
        self.model == other.model
            && self.tokens == other.tokens
            && self.is_fast_mode == other.is_fast_mode
            && self.is_us_only == other.is_us_only
            && self.web_searches == other.web_searches
    }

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
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    /// In milliseconds since 1970.
    pub sent_at: u64,
    /// Whether the person stopped it. It can still have responses from before.
    pub is_canceled: bool,
}

/// A response asking for a tool to be run. Times are in milliseconds since
/// 1970, and empty if they aren't known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCall {
    /// The prompt it was made for, by its place in the session.
    pub prompt: Option<usize>,
    pub ready_at: Option<u64>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
}

/// Something in a log that may hide a cost.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Problem {
    Unreadable,
    /// The last line can't be read. It may still have been being written.
    Unfinished,
    /// A response without something its cost depends on. It is left out.
    Incomplete,
    /// A response with something new among its tokens, which may not be counted.
    /// Only the first one in a log is noted.
    Uncounted,
}

/// What one log says was used. Apart from IDs and model names, it holds no
/// text from the log.
#[derive(Clone, Default)]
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
    /// By line number, counting from 1.
    pub problems: BTreeMap<usize, Problem>,
    /// The number of the last line read.
    pub line_count: usize,
    /// The byte where the last prompt's line starts.
    pub last_prompt_at: Option<u64>,
    pub agent_figure: Option<AgentFigure>,
}

/// A subagent's log has no prompts of its own, so its responses belong to the
/// prompt whose tool call started it. `logs` holds the session's own log first.
pub fn link_subagents(logs: &mut [LogUsage]) {
    let Some((session, subagents)) = logs.split_first_mut() else {
        return;
    };
    // A subagent's log can be looked at alone. Then its prompts aren't here.
    if session.prompts.is_empty() {
        set_prompt(session, None);
    }
    for log in subagents {
        let started_by = log.started_by.as_ref();
        let call = started_by.and_then(|id| session.tool_calls.get(id));
        if let Some(call) = call {
            set_prompt(log, call.prompt);
        }
    }
}

fn set_prompt(log: &mut LogUsage, prompt: Option<usize>) {
    for response in log.responses.values_mut() {
        response.prompt = prompt;
    }
    for call in log.tool_calls.values_mut() {
        call.prompt = prompt;
    }
}

impl LogUsage {
    /// When the first prompt was sent, or the first response was asked for.
    pub fn started_at(&self) -> Option<u64> {
        let prompts = self.prompts.iter().map(|prompt| prompt.sent_at);
        let responses = self.responses.values();
        prompts
            .chain(responses.filter_map(|response| response.requested_at))
            .min()
    }

    /// Prompts with no response, where the person didn't cancel. The last one
    /// doesn't count, because its response may still be coming.
    pub fn unanswered(&self) -> usize {
        let answered: BTreeSet<usize> = self
            .responses
            .values()
            .filter_map(|response| response.prompt)
            .collect();
        let before_last = self.prompts.len().saturating_sub(1);
        let prompts = self.prompts.iter().take(before_last).enumerate();
        prompts
            .filter(|(position, prompt)| !prompt.is_canceled && !answered.contains(position))
            .count()
    }

    pub fn has(&self, problem: Problem) -> bool {
        self.problems.values().any(|found| *found == problem)
    }
}

/// Why a cost may be too low, for the logs of one or more sessions.
pub struct Doubts {
    pub is_partly_unreadable: bool,
    pub has_uncounted: bool,
    pub unanswered: usize,
}

impl Doubts {
    pub fn about<'a>(logs: impl IntoIterator<Item = &'a LogUsage>) -> Doubts {
        let mut doubts = Doubts {
            is_partly_unreadable: false,
            has_uncounted: false,
            unanswered: 0,
        };
        for log in logs {
            doubts.is_partly_unreadable |= log.has(Problem::Unreadable);
            doubts.has_uncounted |= log.has(Problem::Uncounted);
            doubts.unanswered += log.unanswered();
        }
        doubts
    }

    pub fn any(&self) -> bool {
        self.is_partly_unreadable || self.has_uncounted || self.unanswered > 0
    }
}

/// The agent's own figures. They don't always cover the whole log.
#[derive(Clone)]
pub struct AgentFigure {
    pub dollars: f64,
    pub milliseconds: u64,
    pub models: BTreeMap<String, AgentModelFigure>,
    /// The first and last moment it covers, in milliseconds since 1970.
    pub from: u64,
    pub to: u64,
}

#[derive(Clone)]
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
