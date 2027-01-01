//! The text `analyze` prints for a folder: one line for each session, and what
//! they add up to.

use crate::cost_report::{
    MAY_HAVE_CHANGED, cost_text, counted, dollars, doubts_text, duration, price_dates, time_text,
    unique_responses,
};
use crate::pricing::{PriceList, totals_by};
use crate::session::{Doubts, LogUsage, Problem, Totals};

/// How much of a session's ID is shown. Claude Code names each session's file
/// after its ID, so this is enough to find it.
const ID_LENGTH: usize = 8;

/// One session: its own log first, then those of its subagents.
pub struct Session<'a> {
    pub logs: &'a [LogUsage],
    /// When it started, ready to print. Empty if that isn't known.
    pub started: Option<String>,
}

/// `sessions` should be in the order they are to be listed.
pub fn folder_report(sessions: &[Session], prices: &PriceList) -> String {
    let all: Vec<&LogUsage> = sessions.iter().flat_map(|session| session.logs).collect();
    let responses = unique_responses(all.iter().copied());
    if responses.is_empty() {
        let mut report = "No sessions with responses found\n".to_string();
        if Doubts::about(all.iter().copied()).unanswered > 0 {
            report.push_str(MAY_HAVE_CHANGED);
        }
        return report;
    }

    let mut report = format!(
        "{:<10}{:<28}{:>8}{:>11}{:>10}{:>18}\n",
        "Session", "Started", "Prompts", "Responses", "Time", "Cost"
    );
    let mut listed = 0;
    for session in sessions {
        let total = total_of(session.logs);
        let doubts = Doubts::about(session.logs);
        let is_unknown = is_incomplete(session.logs) || total.responses == 0;
        if is_unknown && !is_incomplete(session.logs) && doubts.unanswered == 0 {
            continue;
        }
        listed += 1;
        let id = session.logs[0].session_id.as_deref().unwrap_or("unknown");
        let cost = if is_unknown {
            "unknown".to_string()
        } else if doubts.any() && total.unpriced == 0 {
            format!("at least {}", cost_text(&total))
        } else {
            cost_text(&total)
        };
        report.push_str(&format!(
            "{:<10}{:<28}{:>8}{:>11}{:>10}{cost:>18}\n",
            id.chars().take(ID_LENGTH).collect::<String>(),
            session.started.as_deref().unwrap_or("unknown"),
            session.logs[0].prompts.len(),
            total.responses,
            time_text(&total),
        ));
    }

    let total = totals_by(responses.iter().copied(), |_| ())
        .remove(&())
        .unwrap_or_default();
    let has = |problem| all.iter().any(|log| log.has(problem));
    let doubts = Doubts::about(all.iter().copied());
    let is_partial = doubts.any() || has(Problem::Incomplete);
    let at_least = |is_partial| if is_partial { "at least " } else { "" };
    let these = if listed == 1 {
        "this session".to_string()
    } else {
        format!("these {listed} sessions")
    };
    report.push_str(&format!(
        "\nCost: {}{}, what {these} would have cost at API rates\n\
         Time: {}{}, what the model spent on its responses\n\n",
        at_least(is_partial || total.unpriced > 0),
        dollars(total.dollars),
        at_least(is_partial || total.untimed > 0),
        duration(total.milliseconds),
    ));
    if has(Problem::Incomplete) {
        report.push_str("Where the cost is unknown, something it depends on is missing.\n");
        report.push_str(MAY_HAVE_CHANGED);
    }
    if total.unpriced > 0 {
        report.push_str(&format!(
            "The cost leaves out {}, because we have no price for their model.\n",
            counted(total.unpriced, "response", "responses")
        ));
    }
    report.push_str(&doubts_text(&doubts));
    report.push_str(&format!(
        "On a plan, the cost isn't what you paid. Prices are from {}, checked {}.\n\
         To see more about one session, give its file instead of the folder.\n",
        prices.source,
        price_dates(&responses)
    ));
    report
}

fn total_of(logs: &[LogUsage]) -> Totals {
    totals_by(unique_responses(logs), |_| ())
        .remove(&())
        .unwrap_or_default()
}

fn is_incomplete(logs: &[LogUsage]) -> bool {
    logs.iter().any(|log| log.has(Problem::Incomplete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_code::{METRICS, read_usage};
    use crate::pricing::anthropic;
    use schema_checker::semantic;

    /// A session with one prompt and one response, which used a million input
    /// tokens, worth $4, and took 10 seconds.
    fn session(id: &str) -> String {
        format!(
            r#"{{"type":"user","sessionId":"{id}-SECRET","sentAtMs":1,"message":{{"content":"SECRET"}}}}
{{"type":"api-request","timestamp":"2026-12-24T01:00:00.000Z"}}
{{"type":"assistant","timestamp":"2026-12-24T01:00:10.000Z","message":{{"id":"{id}","model":"claude-opus-5-6","usage":{{"input_tokens":1000000,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation":{{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}}}}}}}"#
        )
    }

    fn report(sessions: &[Vec<String>]) -> String {
        let inputs = semantic::claude_code(&METRICS).unwrap();
        let prices = anthropic().unwrap();
        let mut usages: Vec<Vec<LogUsage>> = Vec::new();
        for logs in sessions {
            let read = |log: &String| read_usage(log.as_bytes(), &inputs).unwrap();
            usages.push(logs.iter().map(read).collect());
        }
        usages
            .iter_mut()
            .flatten()
            .for_each(|log| prices.price(log));
        let sessions: Vec<Session> = usages
            .iter()
            .map(|logs| Session {
                logs,
                started: Some("then".to_string()),
            })
            .collect();
        let report = folder_report(&sessions, &prices);
        assert!(!report.contains("SECRET"), "{report}");
        // How it works isn't something to show the person.
        assert!(!report.to_lowercase().contains("log"), "{report}");
        report
    }

    fn lines(report: &str) -> Vec<String> {
        let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
        report.lines().map(words).collect()
    }

    #[test]
    fn each_session_has_a_line_and_all_of_them_a_total() {
        // The second has a subagent, and the third has nothing in it yet.
        let other = session("cccccccc");
        let (_, subagent) = other.split_once('\n').unwrap();
        let report = report(&[
            vec![session("aaaaaaaa")],
            vec![session("bbbbbbbb"), subagent.to_string()],
            vec![r#"{"type":"mode","sessionId":"dddddddd"}"#.to_string()],
        ]);
        let lines = lines(&report);
        assert_eq!(lines[1], "aaaaaaaa then 1 1 10.0s $4.00");
        assert_eq!(lines[2], "bbbbbbbb then 1 2 20.0s $8.00");
        assert_eq!(lines[3], "");
        assert!(lines[4].starts_with("Cost: $12.00, what these 2 sessions"));
        assert!(lines[5].starts_with("Time: 30.0s,"));
    }

    #[test]
    fn one_bad_session_does_not_hide_the_others() {
        let renamed = session("bbbbbbbb").replace("output_tokens", "tokens_out");
        let report = report(&[vec![session("aaaaaaaa")], vec![renamed]]);
        let lines = lines(&report);
        assert_eq!(lines[1], "aaaaaaaa then 1 1 10.0s $4.00");
        assert_eq!(lines[2], "bbbbbbbb then 1 0 0.0s unknown");
        assert!(lines[4].starts_with("Cost: at least $4.00,"), "{report}");
    }
}
