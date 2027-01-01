//! The text `analyze` prints: what each prompt and the whole session would have
//! cost at API rates, how long their responses took, and if asked, how that
//! compares with the agent's own figures.

use std::collections::{BTreeMap, BTreeSet};

use crate::pricing::{PriceList, totals_by};
use crate::session::{AgentFigure, Doubts, LogUsage, Problem, Prompt, Response, Tokens, Totals};
use crate::timeline::{Timeline, ToolTime, timeline};

pub const MAY_HAVE_CHANGED: &str =
    "An update to Claude Code may have changed something this depends on.\n";

/// What to show besides the session's totals.
pub struct Extras {
    pub details: bool,
    pub compare: bool,
}

/// `logs` holds the session's own log first, then those of its subagents.
/// `sent` says when each prompt was sent, ready to print.
pub fn cost_report(
    logs: &[LogUsage],
    sent: &[String],
    prices: &PriceList,
    extras: &Extras,
) -> String {
    let responses = unique_responses(logs);
    let is_incomplete = logs.iter().any(|log| log.has(Problem::Incomplete));

    let mut report = String::new();
    if is_incomplete {
        report.push_str(
            "The cost can't be trusted, so it isn't shown. Something it depends on is missing.\n",
        );
        report.push_str(MAY_HAVE_CHANGED);
    } else if responses.is_empty() {
        report.push_str("No responses found\n");
        if Doubts::about(logs).unanswered > 0 {
            report.push_str(MAY_HAVE_CHANGED);
        }
    } else {
        let timeline = timeline(logs);
        // The prompts come first, so the totals are what stays on screen.
        if extras.details {
            report.push_str(&prompt_totals(
                &responses,
                &logs[0].prompts,
                sent,
                &timeline,
            ));
        }
        report.push_str(&session_totals(&responses, logs, &timeline, prices));
        if !extras.details {
            report.push_str("To see every prompt, add --details.\n");
        }
        if extras.compare {
            report.push_str(
                &match logs.first().and_then(|log| log.agent_figure.as_ref()) {
                    Some(figure) => comparison(&responses, figure),
                    None => "\nClaude Code saved no cost for this session to compare with.\n"
                        .to_string(),
                },
            );
        }
    }
    // If no cost is shown, there is nothing to doubt.
    if !is_incomplete && !responses.is_empty() {
        report.push_str(&doubts_text(&Doubts::about(logs)));
    }
    if logs.iter().any(|log| log.has(Problem::Unfinished)) {
        report.push_str("The newest part is still being saved, so it isn't included yet.\n");
    }
    report
}

/// By ID across all the logs, so a response found in two is still counted once.
pub fn unique_responses<'a>(logs: impl IntoIterator<Item = &'a LogUsage>) -> Vec<&'a Response> {
    let mut by_id: BTreeMap<&String, &Response> = BTreeMap::new();
    for log in logs {
        by_id.extend(&log.responses);
    }
    by_id.into_values().collect()
}

fn prompt_totals(
    responses: &[&Response],
    prompts: &[Prompt],
    sent: &[String],
    timeline: &Timeline,
) -> String {
    let totals = totals_by(responses.iter().copied(), |response| response.prompt);
    let line = |number: &str, sent: &str, tools: Option<&ToolTime>, total: &Totals| {
        format!(
            "{number:<8}{sent:<28}{:>10}{:>10}{:>18}{:>10}\n",
            total.responses,
            time_text(total),
            tools.map_or("none".to_string(), tool_text),
            cost_text(total)
        )
    };
    let mut report = format!(
        "{:<8}{:<28}{:>10}{:>10}{:>18}{:>10}\n",
        "Prompt", "Sent", "Responses", "Time", "Tools", "Cost"
    );
    for (position, sent) in sent.iter().enumerate() {
        if let Some(total) = totals.get(&Some(position)) {
            report.push_str(&line(
                &(position + 1).to_string(),
                sent,
                timeline.tools_by_prompt.get(&position),
                total,
            ));
        }
    }
    if let Some(total) = totals.get(&None) {
        report.push_str(&line("none", "no prompt found", None, total));
    }
    let answered = |position: usize| totals.contains_key(&Some(position));
    let mut canceled = 0;
    let mut unexplained = 0;
    for (position, prompt) in prompts.iter().enumerate() {
        match (answered(position), prompt.is_canceled) {
            (true, _) => {}
            (false, true) => canceled += 1,
            (false, false) => unexplained += 1,
        }
    }
    report.push_str(&no_response_note(canceled, unexplained));
    report.push('\n');
    report
}

/// Says why, where the log does.
fn no_response_note(canceled: usize, unexplained: usize) -> String {
    let count = canceled + unexplained;
    let prompts = counted(count, "prompt", "prompts");
    let reasons = match (canceled, unexplained) {
        (0, 0) => return String::new(),
        (_, 0) => "canceled".to_string(),
        (0, _) => "reason unknown".to_string(),
        _ => format!("{canceled} canceled, {unexplained} unknown"),
    };
    format!("{prompts} got no response ({reasons}).\n")
}

fn session_totals(
    responses: &[&Response],
    logs: &[LogUsage],
    timeline: &Timeline,
    prices: &PriceList,
) -> String {
    let models = totals_by(responses.iter().copied(), |response| {
        response.model.as_str()
    });
    let total = total(&models);
    let lost = Doubts::about(logs).any();
    let at_least = |is_partial| if is_partial { "at least " } else { "" };
    let mut report = format!(
        "Cost: {}{}, what this session would have cost at API rates\n\
         Time: {}{}, what the model spent on its responses\n\
         Tools: {}, running commands, reading files and so on\n\
         You: about {}, between responses, including time away\n\n",
        at_least(lost || total.unpriced > 0),
        dollars(total.dollars),
        at_least(lost || total.untimed > 0),
        duration(total.milliseconds),
        tool_text(&timeline.tools),
        duration(timeline.waiting),
    );

    report.push_str(&heading());
    for (model, total) in &models {
        report.push_str(&row(model, total));
    }

    let subagents = &logs[1..];
    let by_subagents: usize = subagents.iter().map(|log| log.responses.len()).sum();
    let subagents = match subagents.len() {
        0 => String::new(),
        count => format!(
            ", {by_subagents} of them from {}",
            counted(count, "subagent", "subagents")
        ),
    };
    report.push_str(&format!(
        "\n{} and {}{subagents}.\n",
        counted(logs[0].prompts.len(), "prompt", "prompts"),
        counted(total.responses, "response", "responses")
    ));
    if total.unpriced > 0 {
        report.push_str(&format!(
            "The cost leaves out {} responses, because we have no price for their model.\n",
            total.unpriced
        ));
    }
    if total.untimed > 0 {
        report.push_str(&format!(
            "The time leaves out {} responses, because their start or end isn't known.\n",
            total.untimed
        ));
    }
    report.push_str(&format!(
        "Cost: on a plan, it isn't what you paid. Prices are from {}, checked {}.\n\
         Time: responses that ran at the same time are each counted in full.\n",
        prices.source,
        price_dates(responses)
    ));
    if timeline.tools.untimed > 0 {
        report.push_str(&format!(
            "Tools: leaves out {} of {} tool calls, because their start or end isn't known.\n",
            timeline.tools.untimed, timeline.tools.calls
        ));
    }
    report.push_str(
        "You: reading, typing, approving and being away can't be told apart, so treat it as rough.\n",
    );
    report
}

/// Compares only the responses the agent's figure covers. Comparing it with the
/// whole session would show a difference that isn't there.
fn comparison(responses: &[&Response], figure: &AgentFigure) -> String {
    let covered = responses
        .iter()
        .copied()
        .filter(|response| figure.covers(response));
    let models = totals_by(covered, |response| response.model.as_str());
    let ours = total(&models);

    let mut report = format!(
        "\nChecked against Claude Code's own figures, which cover {} of the {} responses:\n\n",
        ours.responses,
        responses.len()
    );
    report.push_str(&heading());
    let mut names: BTreeSet<&str> = models.keys().copied().collect();
    names.extend(figure.models.keys().map(String::as_str));
    let nothing = Totals::default();
    for name in names {
        report.push_str(&row(name, models.get(name).unwrap_or(&nothing)));
        if let Some(theirs) = figure.models.get(name) {
            let cost = dollars(theirs.dollars);
            report.push_str(&columns(
                "  Claude Code's count",
                "",
                &theirs.tokens,
                "",
                &cost,
            ));
        }
    }
    report.push_str(&format!(
        "\nCost: ours {}, Claude Code's {}, difference {}\n\
         Time: ours {}, Claude Code's {}\n\
         Claude Code also counts some calls that can't be seen here.\n",
        dollars(ours.dollars),
        dollars(figure.dollars),
        dollars(ours.dollars - figure.dollars),
        duration(ours.milliseconds),
        duration(figure.milliseconds)
    ));
    report
}

/// Why the cost may be too low. Doesn't say which lines or keys, because the
/// person can't do anything about them.
pub fn doubts_text(doubts: &Doubts) -> String {
    let mut report = String::new();
    if doubts.is_partly_unreadable {
        report.push_str("Part of this couldn't be read, so the cost and time may be too low.\n");
    }
    if doubts.has_uncounted {
        report.push_str(
            "Claude Code saved something new about tokens that isn't counted yet, so the cost may \
             be too low. An update to agentexplain may fix this.\n",
        );
    }
    if doubts.unanswered > 0 {
        report.push_str(&format!(
            "{} got no response, and it isn't known why, so the cost may be too low.\n",
            counted(doubts.unanswered, "prompt", "prompts")
        ));
    }
    report
}

/// Usually one date. There are more if prices changed during the session.
pub fn price_dates(responses: &[&Response]) -> String {
    let costs = responses
        .iter()
        .filter_map(|response| response.cost.as_ref());
    let dates: BTreeSet<&str> = costs.map(|cost| cost.prices_checked_on.as_str()).collect();
    dates.into_iter().collect::<Vec<_>>().join(" and ")
}

fn total(models: &BTreeMap<&str, Totals>) -> Totals {
    let mut total = Totals::default();
    for model in models.values() {
        total.responses += model.responses;
        total.tokens.add(&model.tokens);
        total.dollars += model.dollars;
        total.unpriced += model.unpriced;
        total.milliseconds += model.milliseconds;
        total.untimed += model.untimed;
    }
    total
}

fn heading() -> String {
    format!(
        "{:<24}{:>10}{:>10}{:>12}{:>15}{:>12}{:>12}{:>10}{:>10}\n",
        "Model",
        "Responses",
        "Input",
        "Output",
        "Cache read",
        "5m write",
        "1h write",
        "Time",
        "Cost"
    )
}

fn row(model: &str, total: &Totals) -> String {
    let cost = cost_text(total);
    let responses = total.responses.to_string();
    columns(model, &responses, &total.tokens, &time_text(total), &cost)
}

pub fn time_text(total: &Totals) -> String {
    if total.untimed > 0 {
        "unknown".to_string()
    } else {
        duration(total.milliseconds)
    }
}

fn tool_text(tools: &ToolTime) -> String {
    if tools.calls == 0 {
        "none".to_string()
    } else if tools.untimed == tools.calls {
        "unknown".to_string()
    } else if tools.untimed > 0 {
        format!("at least {}", duration(tools.milliseconds))
    } else {
        duration(tools.milliseconds)
    }
}

pub fn cost_text(total: &Totals) -> String {
    if total.unpriced > 0 {
        "no price".to_string()
    } else {
        dollars(total.dollars)
    }
}

fn columns(name: &str, responses: &str, tokens: &Tokens, time: &str, cost: &str) -> String {
    format!(
        "{name:<24}{responses:>10}{:>10}{:>12}{:>15}{:>12}{:>12}{time:>10}{cost:>10}\n",
        with_commas(tokens.input),
        with_commas(tokens.output),
        with_commas(tokens.cache_read),
        with_commas(tokens.cache_write_5m),
        with_commas(tokens.cache_write_1h),
    )
}

/// 4.2s, 3m 20s or 1h 15m.
pub fn duration(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    match seconds {
        0..60 => format!("{:.1}s", milliseconds as f64 / 1000.0),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

pub fn dollars(amount: f64) -> String {
    let sign = if amount <= -0.005 { "-" } else { "" };
    format!("{sign}${:.2}", amount.abs())
}

/// "1 response" or "2 responses".
pub fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// 1234567 becomes 1,234,567.
fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (position, digit) in digits.chars().enumerate() {
        if position > 0 && (digits.len() - position).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_code::{METRICS, read_usage};
    use crate::pricing::anthropic;
    use crate::session::link_subagents;
    use schema_checker::semantic;

    /// One `assistant` row that used a million input tokens, worth $4.
    fn response(id: &str, time: &str) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-12-24T{time}.000Z","cwd":"C:/SECRET","message":{{"id":"{id}","model":"claude-opus-5-6","content":"SECRET","usage":{{"input_tokens":1000000,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation":{{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}}}}}}}"#
        )
    }

    fn request(time: &str) -> String {
        format!(r#"{{"type":"api-request","timestamp":"2026-12-24T{time}.000Z"}}"#)
    }

    const ALL: Extras = Extras {
        details: true,
        compare: true,
    };

    fn prompt(sent_at: u64) -> String {
        format!(r#"{{"type":"user","sentAtMs":{sent_at},"message":{{"content":"SECRET"}}}}"#)
    }

    /// The line for one prompt, with single spaces.
    fn line_of<'a>(report: &'a str, start: &str) -> Vec<&'a str> {
        let line = report.lines().find(|line| line.starts_with(start));
        line.unwrap_or_default().split_whitespace().collect()
    }

    fn report(logs: &[String], extras: &Extras) -> String {
        let inputs = semantic::claude_code(&METRICS).unwrap();
        let mut logs: Vec<LogUsage> = logs
            .iter()
            .map(|log| read_usage(log.as_bytes(), &inputs).unwrap())
            .collect();
        for subagent in &mut logs[1..] {
            subagent.started_by = Some("toolu_1".to_string());
        }
        link_subagents(&mut logs);
        let prices = anthropic().unwrap();
        for log in &mut logs {
            prices.price(log);
        }
        let prompts = logs[0].prompts.iter();
        let sent: Vec<String> = prompts
            .map(|prompt| format!("at {}", prompt.sent_at))
            .collect();
        let report = cost_report(&logs, &sent, &prices, extras);
        // How it works isn't something to show the person.
        assert!(!report.to_lowercase().contains("log"), "{report}");
        report
    }

    fn assert_has(report: &str, text: &str) {
        assert!(report.contains(text), "no \"{text}\" in:\n{report}");
    }

    /// Claude Code's figures start after the first response and end before the
    /// last, so they can only be compared with the two in between.
    #[test]
    fn responses_are_counted_once_and_compared_only_where_covered() {
        let figure = r#"{"type":"cost-state","startTime":1798135652883,"totalCostUSD":8.5,"totalAPIDurationWithoutRetries":55000,"modelUsage":{"claude-opus-5-6":{"inputTokens":2125000,"outputTokens":0,"cacheReadInputTokens":0,"cacheCreationEphemeral5mInputTokens":0,"cacheCreationEphemeral1hInputTokens":0,"costUSD":8.5}}}"#;
        // A `user` record too, but nobody typed it.
        let tool_result = r#"{"type":"user","message":{"content":"SECRET"}}"#;
        let canceled = r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#;
        let session = [
            prompt(1),
            // 10 seconds.
            request("01:00:00"),
            response("a", "01:00:10"),
            prompt(2),
            tool_result.to_string(),
            // Tried twice, and saved as two rows: 20 seconds from the second try.
            request("18:59:00"),
            request("19:00:00"),
            response("b", "19:00:05"),
            response("b", "19:00:20").replace(
                r#""SECRET","usage""#,
                r#"[{"type":"tool_use","id":"toolu_1"}],"usage""#,
            ),
            figure.to_string(),
            prompt(3),
            canceled.to_string(),
            // Saved by a slash command, so it isn't a prompt.
            prompt(9).replace(r#""type":"user""#, r#""type":"user","isMeta":true"#),
            prompt(4),
            // Nothing says when this one was asked for.
            response("d", "20:00:00"),
            // Cut short.
            r#"{"SECRET"#.to_string(),
        ];
        // 30 seconds.
        let subagent = [request("18:30:00"), response("c", "18:30:30")];
        let logs = [session.join("\n"), subagent.join("\n")];

        let plain = Extras {
            details: false,
            compare: false,
        };
        let without = report(&logs, &plain);
        assert_has(&without, "Cost: $16.00,");
        assert_has(
            &without,
            "4 prompts and 4 responses, 1 of them from 1 subagent.",
        );
        assert!(!without.contains("Sent"), "{without}");

        let details = Extras {
            details: true,
            compare: false,
        };
        let without = report(&logs, &details);
        assert_has(&without, "Cost: $16.00,");
        assert_has(&without, "Time: at least 1m 0s,");
        assert_has(&without, "The time leaves out 1 responses");
        // The second prompt has its own response, and the subagent's.
        assert_eq!(
            line_of(&without, "1 "),
            ["1", "at", "1", "1", "10.0s", "none", "$4.00"]
        );
        assert_eq!(
            line_of(&without, "2 "),
            ["2", "at", "2", "2", "50.0s", "unknown", "$8.00"]
        );
        assert_eq!(
            line_of(&without, "4 "),
            ["4", "at", "4", "1", "unknown", "none", "$4.00"]
        );
        assert_has(&without, "\n1 prompt got no response (canceled).\n");
        assert_has(&without, "The newest part is still being saved");
        assert!(!without.contains("Claude Code"), "{without}");

        let with = report(&logs, &ALL);
        assert_has(&with, "cover 2 of the 4 responses");
        assert_has(
            &with,
            "Cost: ours $8.00, Claude Code's $8.50, difference -$0.50",
        );
        assert_has(&with, "Time: ours 50.0s, Claude Code's 55.0s");
        assert!(!with.contains("SECRET"), "{with}");
    }

    #[test]
    fn a_total_is_never_a_guess() {
        let good = response("a", "01:00:00");
        let renamed = response("b", "02:00:00").replace("output_tokens", "tokens_out");

        let missing = report(&[format!("{good}\n{renamed}")], &ALL);
        assert_has(&missing, "can't be trusted");
        assert!(!missing.contains('$'), "{missing}");

        let broken = report(&[format!("{good}\n{{\"SECRET\n{good}")], &ALL);
        assert_has(&broken, "Cost: at least $4.00,");
        assert_has(&broken, "Part of this couldn't be read");
        assert!(!broken.contains("SECRET"), "{broken}");
    }

    /// What an update to Claude Code could do without anyone noticing.
    #[test]
    fn a_change_that_could_hide_a_cost_is_mentioned() {
        let session = [
            prompt(1),
            response("a", "01:00:00"),
            prompt(2),
            response("b", "02:00:00"),
            prompt(3),
        ];
        let normal = session.join("\n");
        let plain = Extras {
            details: false,
            compare: false,
        };
        let fine = report(std::slice::from_ref(&normal), &plain);
        assert_has(&fine, "Cost: $8.00,");
        assert!(!fine.contains("too low"), "{fine}");

        let new_token = normal.replace("\"output_tokens\"", "\"new_tokens\":9,\"output_tokens\"");
        let new_token = report(&[new_token], &plain);
        assert_has(&new_token, "Cost: at least $8.00,");
        assert_has(&new_token, "something new about tokens");

        // From some point on, responses are saved under another name.
        let half = session[3].replace("assistant", "model-turn");
        let half = report(&[normal.replace(&session[3], &half)], &plain);
        assert_has(&half, "Cost: at least $4.00,");
        assert_has(&half, "1 prompt got no response, and it isn't known why");

        let none = report(&[normal.replace("assistant", "model-turn")], &plain);
        assert_has(&none, "No responses found");
        assert_has(&none, "may have changed");
    }
}
