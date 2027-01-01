//! Saves what sessions used and would have cost, and gets it back.

use std::error::Error;

use rusqlite::{Connection, Transaction, params};
use schema_checker::versions::label;

use crate::known_keys::{KnownKeys, prompt_number};
use crate::session::{Cost, LogUsage, Problem, Prompt, Response, Tokens, ToolCall};
use crate::times::milliseconds;

/// Turns milliseconds since 1970 into text such as 2026-12-24T18:07:32.883Z.
const TIME: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', ? / 1000.0, 'unixepoch')";

/// Which log is being saved, by the keys of its rows.
pub struct LogRow {
    pub run: i64,
    pub agent: i64,
    pub session: i64,
    pub log: i64,
    pub is_subagent: bool,
}

/// Everything saved about what one log used.
pub fn load(
    connection: &Connection,
    log_key: i64,
    session_id: &str,
) -> Result<LogUsage, Box<dyn Error>> {
    let mut usage = LogUsage {
        session_id: Some(session_id.to_string()),
        ..LogUsage::default()
    };

    let mut query = connection.prepare_cached(
        "SELECT p.sent_at, p.is_canceled
         FROM dim_agent_log l
         JOIN dim_session s ON s.agent_key = l.agent_key AND s.agent_session_id = ?2
         JOIN dim_prompt p  ON p.session_key = s.session_key
         WHERE l.agent_log_key = ?1 AND l.is_subagent = 0
         ORDER BY p.prompt_number",
    )?;
    let mut rows = query.query(params![log_key, session_id])?;
    while let Some(row) = rows.next()? {
        let sent_at: String = row.get(0)?;
        usage.prompts.push(Prompt {
            sent_at: milliseconds(&sent_at).ok_or("a saved time can't be read")?,
            is_canceled: row.get(1)?,
        });
    }

    let mut query = connection.prepare_cached(
        "SELECT f.agent_response_id, m.model_name, f.input_tokens, f.output_tokens,
                f.cache_read_tokens, f.cache_write_5m_tokens, f.cache_write_1h_tokens,
                f.is_fast_mode, f.is_us_only, f.web_searches, f.requested_at, f.ended_at,
                p.prompt_number, v.agent_version, f.cost_usd, c.checked_on
         FROM fact_response f
         JOIN dim_model m         ON m.model_key = f.model_key
         JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
         JOIN dim_price_list c    ON c.price_list_key = f.price_list_key
         LEFT JOIN dim_prompt p   ON p.prompt_key = f.prompt_key
         WHERE f.agent_log_key = ?1",
    )?;
    let mut rows = query.query([log_key])?;
    while let Some(row) = rows.next()? {
        let count = |column: usize| -> Result<u64, Box<dyn Error>> {
            Ok(u64::try_from(row.get::<_, i64>(column)?)?)
        };
        let version: String = row.get(13)?;
        let response = Response {
            model: row.get(1)?,
            tokens: Tokens {
                input: count(2)?,
                output: count(3)?,
                cache_read: count(4)?,
                cache_write_5m: count(5)?,
                cache_write_1h: count(6)?,
            },
            is_fast_mode: row.get(7)?,
            is_us_only: row.get(8)?,
            web_searches: count(9)?,
            requested_at: time(row.get(10)?),
            ended_at: time(row.get(11)?),
            prompt: position(row.get(12)?)?,
            agent_version: (version != label(&[])).then_some(version),
            cost: Some(Cost {
                dollars: row.get(14)?,
                prices_checked_on: row.get(15)?,
            }),
        };
        usage.responses.insert(row.get(0)?, response);
    }

    let mut query = connection.prepare_cached(
        "SELECT f.agent_tool_call_id, p.prompt_number, f.ready_at, f.started_at, f.ended_at
         FROM fact_tool_call f
         LEFT JOIN dim_prompt p ON p.prompt_key = f.prompt_key
         WHERE f.agent_log_key = ?1",
    )?;
    let mut rows = query.query([log_key])?;
    while let Some(row) = rows.next()? {
        let call = ToolCall {
            prompt: position(row.get(1)?)?,
            ready_at: time(row.get(2)?),
            started_at: time(row.get(3)?),
            ended_at: time(row.get(4)?),
        };
        usage.tool_calls.insert(row.get(0)?, call);
    }

    let mut query = connection.prepare_cached(
        "SELECT line_number, problem FROM fact_log_problem WHERE agent_log_key = ?1",
    )?;
    let mut rows = query.query([log_key])?;
    while let Some(row) = rows.next()? {
        let line = usize::try_from(row.get::<_, i64>(0)?)?;
        let name: String = row.get(1)?;
        let problem = match name.as_str() {
            "unreadable" => Problem::Unreadable,
            "unfinished" => Problem::Unfinished,
            "incomplete" => Problem::Incomplete,
            "uncounted" => Problem::Uncounted,
            _ => return Err("unknown kind of problem in the database".into()),
        };
        usage.problems.insert(line, problem);
    }
    Ok(usage)
}

/// Saves only what differs from `saved`, which is what the database has now.
pub fn save(
    transaction: &Transaction,
    row: &LogRow,
    usage: &LogUsage,
    saved: &LogUsage,
    provider: &str,
    keys: &mut KnownKeys,
) -> Result<(), Box<dyn Error>> {
    if !row.is_subagent {
        save_prompts(transaction, row, usage, saved)?;
    }
    save_responses(transaction, row, usage, saved, provider, keys)?;
    save_tool_calls(transaction, row, usage, saved, keys)?;
    save_problems(transaction, row, usage, saved)
}

fn save_prompts(
    transaction: &Transaction,
    row: &LogRow,
    usage: &LogUsage,
    saved: &LogUsage,
) -> Result<(), Box<dyn Error>> {
    let mut insert = transaction.prepare_cached(&format!(
        "INSERT INTO dim_prompt (session_key, prompt_number, is_canceled, sent_at)
         VALUES (?, ?, ?, {TIME})
         ON CONFLICT (session_key, prompt_number)
         DO UPDATE SET is_canceled = excluded.is_canceled, sent_at = excluded.sent_at"
    ))?;
    for (position, prompt) in usage.prompts.iter().enumerate() {
        if saved.prompts.get(position) != Some(prompt) {
            insert.execute(params![
                row.session,
                prompt_number(position)?,
                prompt.is_canceled,
                whole(prompt.sent_at)?
            ])?;
        }
    }
    Ok(())
}

fn save_responses(
    transaction: &Transaction,
    row: &LogRow,
    usage: &LogUsage,
    saved: &LogUsage,
    provider: &str,
    keys: &mut KnownKeys,
) -> Result<(), Box<dyn Error>> {
    // A subagent's log read alone can't tell which prompt it belongs to, so a
    // prompt that is already known is kept.
    let mut insert = transaction.prepare_cached(&format!(
        "INSERT INTO fact_response
             (run_id, session_key, agent_log_key, agent_response_id, agent_version_key,
              prompt_key, model_key, price_list_key, input_tokens, output_tokens,
              cache_read_tokens, cache_write_5m_tokens, cache_write_1h_tokens, web_searches,
              is_fast_mode, is_us_only, cost_usd, requested_at, ended_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, {TIME}, {TIME})
         ON CONFLICT (agent_log_key, agent_response_id) DO UPDATE SET
             run_id = excluded.run_id,
             agent_version_key = excluded.agent_version_key,
             prompt_key = COALESCE(excluded.prompt_key, prompt_key),
             model_key = excluded.model_key,
             price_list_key = excluded.price_list_key,
             input_tokens = excluded.input_tokens,
             output_tokens = excluded.output_tokens,
             cache_read_tokens = excluded.cache_read_tokens,
             cache_write_5m_tokens = excluded.cache_write_5m_tokens,
             cache_write_1h_tokens = excluded.cache_write_1h_tokens,
             web_searches = excluded.web_searches,
             is_fast_mode = excluded.is_fast_mode,
             is_us_only = excluded.is_us_only,
             cost_usd = excluded.cost_usd,
             requested_at = excluded.requested_at,
             ended_at = excluded.ended_at"
    ))?;
    for (id, response) in &usage.responses {
        if saved.responses.get(id) == Some(response) {
            continue;
        }
        let cost = response.cost.as_ref().ok_or("a response has no cost yet")?;
        let version: Vec<String> = response.agent_version.iter().cloned().collect();
        let tokens = &response.tokens;
        insert.execute(params![
            row.run,
            row.session,
            row.log,
            id,
            keys.version(transaction, row.agent, label(&version))?,
            keys.prompt(transaction, row.session, response.prompt)?,
            keys.model(transaction, response.model.clone())?,
            keys.price_list(transaction, provider, &cost.prices_checked_on)?,
            whole(tokens.input)?,
            whole(tokens.output)?,
            whole(tokens.cache_read)?,
            whole(tokens.cache_write_5m)?,
            whole(tokens.cache_write_1h)?,
            whole(response.web_searches)?,
            response.is_fast_mode,
            response.is_us_only,
            cost.dollars,
            response.requested_at.map(whole).transpose()?,
            response.ended_at.map(whole).transpose()?
        ])?;
    }
    Ok(())
}

fn save_tool_calls(
    transaction: &Transaction,
    row: &LogRow,
    usage: &LogUsage,
    saved: &LogUsage,
    keys: &mut KnownKeys,
) -> Result<(), Box<dyn Error>> {
    let mut insert = transaction.prepare_cached(&format!(
        "INSERT INTO fact_tool_call
             (run_id, session_key, agent_log_key, agent_tool_call_id, prompt_key, ready_at,
              started_at, ended_at)
         VALUES (?, ?, ?, ?, ?, {TIME}, {TIME}, {TIME})
         ON CONFLICT (agent_log_key, agent_tool_call_id) DO UPDATE SET
             run_id = excluded.run_id,
             prompt_key = COALESCE(excluded.prompt_key, prompt_key),
             ready_at = excluded.ready_at,
             started_at = excluded.started_at,
             ended_at = excluded.ended_at"
    ))?;
    for (id, call) in &usage.tool_calls {
        if saved.tool_calls.get(id) == Some(call) {
            continue;
        }
        insert.execute(params![
            row.run,
            row.session,
            row.log,
            id,
            keys.prompt(transaction, row.session, call.prompt)?,
            call.ready_at.map(whole).transpose()?,
            call.started_at.map(whole).transpose()?,
            call.ended_at.map(whole).transpose()?
        ])?;
    }
    Ok(())
}

/// A problem can go away: a line that was still being written gets finished.
fn save_problems(
    transaction: &Transaction,
    row: &LogRow,
    usage: &LogUsage,
    saved: &LogUsage,
) -> Result<(), Box<dyn Error>> {
    for (line, problem) in &saved.problems {
        if usage.problems.get(line) != Some(problem) {
            transaction.execute(
                "DELETE FROM fact_log_problem WHERE agent_log_key = ?1 AND line_number = ?2",
                params![row.log, i64::try_from(*line)?],
            )?;
        }
    }
    for (line, problem) in &usage.problems {
        if saved.problems.get(line) != Some(problem) {
            let name = match problem {
                Problem::Unreadable => "unreadable",
                Problem::Unfinished => "unfinished",
                Problem::Incomplete => "incomplete",
                Problem::Uncounted => "uncounted",
            };
            transaction.execute(
                "INSERT INTO fact_log_problem (run_id, agent_log_key, line_number, problem)
                 VALUES (?1, ?2, ?3, ?4)",
                params![row.run, row.log, i64::try_from(*line)?, name],
            )?;
        }
    }
    Ok(())
}

fn time(text: Option<String>) -> Option<u64> {
    milliseconds(&text?)
}

/// The opposite of `prompt_number`.
fn position(number: Option<i64>) -> Result<Option<usize>, Box<dyn Error>> {
    Ok(number
        .map(|number| usize::try_from(number - 1))
        .transpose()?)
}

fn whole(number: u64) -> Result<i64, std::num::TryFromIntError> {
    i64::try_from(number)
}
