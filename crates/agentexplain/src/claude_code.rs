//! Reads what was used from a Claude Code log. Which keys to read comes from the
//! definition files, not from this code.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

use schema_checker::semantic::Inputs;
use serde_json::Value;

use crate::session::{AgentFigure, AgentModelFigure, LogUsage, Prompt, Response, Tokens};

/// The calculations in the semantic layer that this code reads for.
pub const METRICS: [&str; 8] = [
    "session_cost",
    "session_time",
    "prompt_cost",
    "prompt_time",
    "session_tool_time",
    "prompt_tool_time",
    "session_waiting_time",
    "agent_figure_check",
];

// What it reads, by the names in the ontology.
const PROMPT_SENT_AT: &str = "prompt.sent_at";
const PROMPT_IS_AUTOMATIC: &str = "prompt.is_automatic";
const TOOL_CALL_ID: &str = "tool_call.id";
const TOOL_STARTED_AT: &str = "tool_call.started_at";
const TOOL_ENDED_AT: &str = "tool_call.ended_at";
const RESPONSE_ID: &str = "response.id";
const RESPONSE_SAVED_AT: &str = "response.saved_at";
const SPEED: &str = "response.speed";
const REGION: &str = "response.region";
const WEB_SEARCHES: &str = "response.web_searches";
const REQUEST_SENT_AT: &str = "request.sent_at";
const MODEL_NAME: &str = "model.name";
const INPUT: &str = "token_usage.input";
const OUTPUT: &str = "token_usage.output";
const CACHE_READ: &str = "token_usage.cache_read";
const CACHE_WRITE_5M: &str = "token_usage.cache_write_5m";
const CACHE_WRITE_1H: &str = "token_usage.cache_write_1h";
const FIGURE_FROM: &str = "agent_figure.counted_from";
const FIGURE_COST: &str = "agent_figure.cost";
const FIGURE_TIME: &str = "agent_figure.response_time";
const FIGURE_MODEL_COST: &str = "agent_figure.model_cost";
const FIGURE_INPUT: &str = "agent_figure.model_input";
const FIGURE_OUTPUT: &str = "agent_figure.model_output";
const FIGURE_CACHE_READ: &str = "agent_figure.model_cache_read";
const FIGURE_CACHE_WRITE_5M: &str = "agent_figure.model_cache_write_5m";
const FIGURE_CACHE_WRITE_1H: &str = "agent_figure.model_cache_write_1h";

/// What Claude Code saves when the person stops a prompt. No key marks it every
/// time.
const CANCELED: &str = "[Request interrupted by user";

/// The folder that holds the logs of a session's subagents, if it has any.
pub fn subagent_folder(session_log: &Path) -> PathBuf {
    session_log.with_extension("").join("subagents")
}

/// The tool call that started a subagent. Claude Code saves it in a small file
/// beside the subagent's log.
pub fn started_by(subagent_log: &Path) -> Option<String> {
    let details = fs::read(subagent_log.with_extension("meta.json")).ok()?;
    let details: Value = serde_json::from_slice(&details).ok()?;
    text(&details, "/toolUseId")
}

/// Reads line by line. Fails only if the file itself can't be read.
pub fn read_usage(log: impl BufRead, inputs: &Inputs) -> io::Result<LogUsage> {
    let mut usage = LogUsage::default();
    let mut latest_time = 0;
    // When the latest request was sent, until a response answers it.
    let mut waiting_request = None;
    // When the latest response or tool result ended.
    let mut idle_since = None;
    for line in log.split(b'\n') {
        let line = line?;
        usage.line_count += 1;
        if line.trim_ascii().is_empty() {
            continue;
        }
        // The parser's own error is dropped because it can quote the line.
        let record: Value = serde_json::from_slice(&line).unwrap_or_default();
        if !record.is_object() {
            usage.unreadable_lines.push(usage.line_count);
            continue;
        }
        if usage.session_id.is_none() {
            usage.session_id = text(&record, "/sessionId");
        }
        let time = text(&record, "/timestamp").and_then(|time| milliseconds(&time));
        latest_time = latest_time.max(time.unwrap_or(0));

        let record_type = record["type"].as_str().unwrap_or_default();
        // Many `user` records are tool results. Only a prompt has a sent time.
        let sent_at = inputs.find(PROMPT_SENT_AT, &record).and_then(Value::as_u64);
        if let Some(sent_at) = sent_at {
            if inputs.find(PROMPT_IS_AUTOMATIC, &record) != Some(&Value::Bool(true)) {
                usage.prompts.push(Prompt {
                    sent_at,
                    idle_since,
                    is_canceled: false,
                });
            }
        } else if inputs.is_in(TOOL_ENDED_AT, record_type) {
            let ended_at = time_of(TOOL_ENDED_AT, &record, inputs);
            for id in tool_call_ids(&record, inputs) {
                usage.tool_calls.entry(id).or_default().ended_at = ended_at;
                idle_since = ended_at.or(idle_since);
            }
            if is_cancellation(&record)
                && let Some(prompt) = usage.prompts.last_mut()
            {
                prompt.is_canceled = true;
            }
        } else if inputs.is_in(TOOL_STARTED_AT, record_type) {
            let started_at = time_of(TOOL_STARTED_AT, &record, inputs);
            for id in tool_call_ids(&record, inputs) {
                usage.tool_calls.entry(id).or_default().started_at = started_at;
            }
        } else if inputs.is_in(REQUEST_SENT_AT, record_type) {
            waiting_request = time_of(REQUEST_SENT_AT, &record, inputs);
        } else if inputs.is_in(RESPONSE_ID, record_type) {
            let Some((id, mut response)) = read_response(&record, inputs) else {
                usage.incomplete_rows += 1;
                continue;
            };
            // The log is in order, so a response belongs to the latest prompt.
            response.prompt = usage.prompts.len().checked_sub(1);
            for id in tool_call_ids(&record, inputs) {
                let call = usage.tool_calls.entry(id).or_default();
                call.prompt = response.prompt;
                call.ready_at = call.ready_at.or(response.ended_at);
            }
            idle_since = response.ended_at.or(idle_since);
            // One response can be saved as several rows that repeat its counts, so
            // a later row replaces an earlier one and is never added to it.
            response.requested_at = match usage.responses.get(&id) {
                Some(earlier_row) => earlier_row.requested_at,
                None => waiting_request.take(),
            };
            usage.responses.insert(id, response);
        } else if inputs.is_in(FIGURE_COST, record_type) {
            // The agent's figure has no time of its own.
            usage.agent_figure = read_figure(&record, inputs, latest_time);
        }
    }
    Ok(usage)
}

fn tool_call_ids(record: &Value, inputs: &Inputs) -> Vec<String> {
    let ids = inputs.find_all(TOOL_CALL_ID, record).into_iter();
    ids.filter_map(|id| Some(id.as_str()?.to_string()))
        .collect()
}

fn is_cancellation(record: &Value) -> bool {
    let content = &record["message"]["content"];
    let text = content.as_str().or_else(|| content[0]["text"].as_str());
    text.is_some_and(|text| text.starts_with(CANCELED))
}

/// Gives nothing if anything cost depends on is missing, because a guess would
/// make the total wrong without anyone noticing.
fn read_response(record: &Value, inputs: &Inputs) -> Option<(String, Response)> {
    let words = |concept| inputs.find(concept, record)?.as_str();
    let count = |concept| inputs.find(concept, record)?.as_u64();
    let response = Response {
        model: words(MODEL_NAME)?.to_string(),
        tokens: Tokens {
            input: count(INPUT)?,
            output: count(OUTPUT)?,
            cache_read: count(CACHE_READ)?,
            cache_write_5m: count(CACHE_WRITE_5M)?,
            cache_write_1h: count(CACHE_WRITE_1H)?,
        },
        is_fast_mode: words(SPEED) == Some("fast"),
        is_us_only: words(REGION) == Some("us"),
        web_searches: count(WEB_SEARCHES).unwrap_or(0),
        requested_at: None,
        prompt: None,
        ended_at: time_of(RESPONSE_SAVED_AT, record, inputs),
    };
    Some((words(RESPONSE_ID)?.to_string(), response))
}

fn read_figure(record: &Value, inputs: &Inputs, latest_time: u64) -> Option<AgentFigure> {
    let each = |concept| inputs.find_each(concept, record);
    let input = each(FIGURE_INPUT);
    let output = each(FIGURE_OUTPUT);
    let cache_read = each(FIGURE_CACHE_READ);
    let cache_write_5m = each(FIGURE_CACHE_WRITE_5M);
    let cache_write_1h = each(FIGURE_CACHE_WRITE_1H);
    let mut models = BTreeMap::new();
    for (model, cost) in each(FIGURE_MODEL_COST) {
        let figure = AgentModelFigure {
            tokens: Tokens {
                input: input.get(model)?.as_u64()?,
                output: output.get(model)?.as_u64()?,
                cache_read: cache_read.get(model)?.as_u64()?,
                cache_write_5m: cache_write_5m.get(model)?.as_u64()?,
                cache_write_1h: cache_write_1h.get(model)?.as_u64()?,
            },
            dollars: cost.as_f64()?,
        };
        models.insert(model.to_string(), figure);
    }
    Some(AgentFigure {
        dollars: inputs.find(FIGURE_COST, record)?.as_f64()?,
        milliseconds: inputs.find(FIGURE_TIME, record)?.as_u64()?,
        models,
        from: inputs.find(FIGURE_FROM, record)?.as_u64()?,
        to: latest_time,
    })
}

fn time_of(concept: &str, record: &Value, inputs: &Inputs) -> Option<u64> {
    milliseconds(inputs.find(concept, record)?.as_str()?)
}

fn text(value: &Value, path: &str) -> Option<String> {
    Some(value.pointer(path)?.as_str()?.to_string())
}

/// Turns a time like 2026-12-24T18:07:32.883Z into milliseconds since 1970,
/// which is how `startTime` is written. Gives nothing for any other form.
fn milliseconds(time: &str) -> Option<u64> {
    let (date, clock) = time.strip_suffix('Z')?.split_once('T')?;
    let [year, month, day] = numbers(date.split('-'))?;
    let [hour, minute, second, millisecond] = numbers(clock.split([':', '.']))?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let is_leap = |year: u64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if is_leap(year) { 29 } else { 28 };
    let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut days = day - 1;
    for earlier_year in 1970..year {
        days += if is_leap(earlier_year) { 366 } else { 365 };
    }
    for (length, _) in months.into_iter().zip(1..month) {
        days += length;
    }
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millisecond)
}

/// Exactly `COUNT` numbers, or nothing.
fn numbers<'a, const COUNT: usize>(parts: impl Iterator<Item = &'a str>) -> Option<[u64; COUNT]> {
    let numbers: Option<Vec<u64>> = parts
        .map(|part| part.parse::<u32>().ok().map(u64::from))
        .collect();
    numbers?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use schema_checker::semantic;

    /// Fails if the semantic layer adds something to a calculation, such as a
    /// new kind of token, that this code would leave out.
    #[test]
    fn everything_the_metrics_use_is_read() {
        let read = [
            PROMPT_SENT_AT,
            PROMPT_IS_AUTOMATIC,
            TOOL_CALL_ID,
            TOOL_STARTED_AT,
            TOOL_ENDED_AT,
            RESPONSE_ID,
            RESPONSE_SAVED_AT,
            SPEED,
            REGION,
            WEB_SEARCHES,
            REQUEST_SENT_AT,
            MODEL_NAME,
            INPUT,
            OUTPUT,
            CACHE_READ,
            CACHE_WRITE_5M,
            CACHE_WRITE_1H,
            FIGURE_FROM,
            FIGURE_COST,
            FIGURE_TIME,
            FIGURE_MODEL_COST,
            FIGURE_INPUT,
            FIGURE_OUTPUT,
            FIGURE_CACHE_READ,
            FIGURE_CACHE_WRITE_5M,
            FIGURE_CACHE_WRITE_1H,
        ];
        let inputs = semantic::claude_code(&METRICS).unwrap();
        assert_eq!(inputs.concepts().collect::<BTreeSet<_>>(), read.into());
    }

    #[test]
    fn a_time_becomes_milliseconds_since_1970() {
        assert_eq!(milliseconds("1970-01-01T00:00:00.000Z"), Some(0));
        // The day after a leap day.
        assert_eq!(
            milliseconds("2024-03-01T00:00:00.000Z"),
            Some(1_709_251_200_000)
        );
        assert_eq!(
            milliseconds("2026-12-24T18:07:32.883Z"),
            Some(1_798_135_652_883)
        );
        assert_eq!(milliseconds("2026-12-24T18:07:32+01:00"), None);
        assert_eq!(milliseconds("yesterday"), None);
    }
}
