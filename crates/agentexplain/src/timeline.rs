//! Works out the time around a session's responses: how long tools ran, and how
//! long nothing happened because it was the person's turn. What these can't tell
//! is written in the ontology and the semantic layer.

use std::collections::BTreeMap;

use crate::session::{LogUsage, ToolCall};

/// A start and an end, in milliseconds since 1970.
type Span = (u64, u64);

pub struct Timeline {
    pub tools: ToolTime,
    /// By the prompt's place in the session, for prompts that used tools.
    pub tools_by_prompt: BTreeMap<usize, ToolTime>,
    pub waiting: u64,
}

#[derive(Default)]
pub struct ToolTime {
    pub milliseconds: u64,
    pub calls: usize,
    /// Calls whose start or end isn't known. `milliseconds` leaves them out.
    pub untimed: usize,
}

/// `logs` holds the session's own log first, then those of its subagents.
pub fn timeline(logs: &[LogUsage]) -> Timeline {
    let calls: Vec<&ToolCall> = logs
        .iter()
        .flat_map(|log| log.tool_calls.values())
        .collect();
    let mut by_prompt: BTreeMap<usize, Vec<&ToolCall>> = BTreeMap::new();
    for log in logs {
        for call in log.tool_calls.values() {
            if let Some(prompt) = call.prompt {
                by_prompt.entry(prompt).or_default().push(call);
            }
        }
    }
    Timeline {
        tools: tool_time(&calls),
        tools_by_prompt: by_prompt
            .into_iter()
            .map(|(prompt, calls)| (prompt, tool_time(&calls)))
            .collect(),
        waiting: waiting(logs, &calls),
    }
}

fn tool_time(calls: &[&ToolCall]) -> ToolTime {
    let runs: Vec<Span> = calls.iter().filter_map(|call| ran(call)).collect();
    ToolTime {
        untimed: calls.len() - runs.len(),
        calls: calls.len(),
        milliseconds: covered(runs),
    }
}

fn ran(call: &ToolCall) -> Option<Span> {
    Some((call.started_at?, call.ended_at?))
}

/// The time before each prompt, and before each tool started, when no response
/// or tool was running. Without that last part, a tool waiting for another tool
/// would look like waiting for the person.
fn waiting(logs: &[LogUsage], calls: &[&ToolCall]) -> u64 {
    let mut busy: Vec<Span> = calls.iter().filter_map(|call| ran(call)).collect();
    for response in logs.iter().flat_map(|log| log.responses.values()) {
        if let (Some(start), Some(end)) = (response.requested_at, response.ended_at) {
            busy.push((start, end));
        }
    }
    let mut all = busy.clone();
    if let Some(session) = logs.first() {
        all.extend(before_prompts(session));
    }
    for call in calls {
        if let (Some(ready), Some(started)) = (call.ready_at, call.started_at) {
            all.push((ready, started));
        }
    }
    covered(all) - covered(busy)
}

/// From the last thing that ended before each prompt, to the prompt.
fn before_prompts(session: &LogUsage) -> Vec<Span> {
    let responses = session.responses.values().filter_map(|one| one.ended_at);
    let tools = session.tool_calls.values().filter_map(|call| call.ended_at);
    let mut ends: Vec<u64> = responses.chain(tools).collect();
    ends.sort();
    let mut spans = Vec::new();
    for prompt in &session.prompts {
        let ended_before = ends.partition_point(|end| *end <= prompt.sent_at);
        if let Some(last) = ended_before.checked_sub(1) {
            spans.push((ends[last], prompt.sent_at));
        }
    }
    spans
}

/// How much time these cover together. Where some overlap, it counts once.
fn covered(mut spans: Vec<Span>) -> u64 {
    spans.sort();
    let mut total = 0;
    let mut counted_to = 0;
    for (start, end) in spans {
        let start = start.max(counted_to);
        if end > start {
            total += end - start;
            counted_to = end;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_code::{METRICS, read_usage};
    use schema_checker::semantic;

    #[test]
    fn time_is_split_between_tools_and_the_person() {
        // Each line starts at this many seconds past 1 AM.
        let at = |second: u64| format!(r#""timestamp":"2026-12-24T01:00:{second:02}.000Z""#);
        let prompt = |second: u64| {
            let sent = 1_798_074_000_000 + second * 1000;
            format!(r#"{{"type":"user","sentAtMs":{sent}}}"#)
        };
        let started = |id: &str, second| {
            format!(
                r#"{{"type":"call-started",{},"toolUseId":"{id}"}}"#,
                at(second)
            )
        };
        let result = |id: &str, second| {
            format!(
                r#"{{"type":"user",{},"message":{{"content":[{{"tool_use_id":"{id}"}}]}}}}"#,
                at(second)
            )
        };
        let response = format!(
            r#"{{"type":"assistant",{},"message":{{"id":"a","model":"m","content":[{{"id":"t1"}},{{"id":"t2"}},{{"id":"t3"}}],"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0,"cache_creation":{{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}}}}}}}"#,
            at(5)
        );
        let log = [
            prompt(0),
            format!(r#"{{"type":"api-request",{}}}"#, at(1)),
            response,
            // 15 seconds to approve, then it runs for 10.
            started("t1", 20),
            result("t1", 30),
            // Ready since second 5, but from 20 to 30 it waits for t1.
            started("t2", 30),
            result("t2", 35),
            // Nothing says when this one started.
            result("t3", 36),
            // 20 seconds until the next prompt.
            prompt(56),
        ];
        let inputs = semantic::claude_code(&METRICS).unwrap();
        let usage = read_usage(log.join("\n").as_bytes(), &inputs).unwrap();
        let timeline = timeline(&[usage]);

        assert_eq!(timeline.tools.milliseconds, 15_000);
        assert_eq!((timeline.tools.calls, timeline.tools.untimed), (3, 1));
        assert_eq!(timeline.tools_by_prompt[&0].milliseconds, 15_000);
        assert_eq!(timeline.waiting, 15_000 + 20_000);
    }
}
