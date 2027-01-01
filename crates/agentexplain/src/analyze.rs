//! Gets what a session used: from the database where it is saved, and from the
//! logs only for what is new.

use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use schema_checker::semantic::Inputs;

use crate::claude_code::{read_on, read_usage};
use crate::reading::{HashingReader, Place, Rest, at_the_same_time};
use crate::session::LogUsage;
use crate::store::FileDetails;

/// What the database has from the last time a log was analyzed.
pub struct SavedUsage {
    pub usage: LogUsage,
    pub place: Place,
    /// Whether this version of the program saved it. If not, the log has to be
    /// read in full, in case more is collected now.
    pub is_current: bool,
    /// Whether the file's size and modified time are still the same.
    pub is_unchanged: bool,
}

/// One log of a session.
pub struct AnalyzedLog {
    pub path: PathBuf,
    pub file: FileDetails,
    pub usage: LogUsage,
    /// What the database has now. Empty if it has nothing.
    pub saved: LogUsage,
    /// Empty if nothing had to be read.
    pub reading: Option<LogReading>,
}

pub struct LogReading {
    pub place: Place,
    pub lines_read: usize,
}

/// `read_all` says which logs have to be read in full whatever is saved.
pub fn get_usage(
    logs: Vec<(PathBuf, FileDetails)>,
    saved: Vec<Option<SavedUsage>>,
    inputs: &Inputs,
    read_all: impl Fn(usize) -> bool,
) -> io::Result<Vec<AnalyzedLog>> {
    let mut analyzed = Vec::new();
    let mut usable = Vec::new();
    for (position, ((path, file), saved)) in logs.into_iter().zip(saved).enumerate() {
        let is_usable = saved
            .as_ref()
            .is_some_and(|saved| saved.is_current && !read_all(position));
        let (usage, continue_at) = match saved {
            Some(saved) if is_usable && saved.is_unchanged => (saved.usage, None),
            Some(saved) if is_usable => (saved.usage, Some(Some(saved.place))),
            Some(saved) => (saved.usage, Some(None)),
            None => (LogUsage::default(), Some(None)),
        };
        analyzed.push(AnalyzedLog {
            path,
            file,
            saved: usage.clone(),
            usage,
            reading: None,
        });
        usable.push(continue_at);
    }
    let mut waiting = Vec::new();
    for (log, continue_at) in analyzed.iter_mut().zip(usable) {
        if let Some(continue_at) = continue_at {
            waiting.push((log, continue_at));
        }
    }
    at_the_same_time(waiting, |(log, continue_at)| {
        let (usage, reading) = read(&log.path, &log.saved, continue_at.as_ref(), inputs)?;
        log.usage = usage;
        keep_costs(&mut log.usage, &log.saved);
        log.reading = Some(reading);
        Ok(())
    })?;
    Ok(analyzed)
}

fn read(
    path: &Path,
    saved: &LogUsage,
    continue_at: Option<&Place>,
    inputs: &Inputs,
) -> io::Result<(LogUsage, LogReading)> {
    if let Some(last) = continue_at
        && let Some(mut rest) = Rest::find(File::open(path)?, last)?
    {
        let (from, lines_before) = (rest.from, rest.lines_before);
        let usage = read_on(rest.reader(), inputs, saved.clone(), from, lines_before)?;
        let reading = LogReading {
            place: rest.place(usage.last_prompt_at),
            lines_read: usage.line_count - lines_before,
        };
        return Ok((usage, reading));
    }
    let mut log = HashingReader::new(File::open(path)?);
    let usage = read_usage(BufReader::new(&mut log), inputs)?;
    let reading = LogReading {
        // A subagent's log has no prompts, so it has no place to continue from.
        // It is read again in full if it grew. They are short, and soon done.
        place: log.place(0, usage.last_prompt_at),
        lines_read: usage.line_count,
    };
    Ok((usage, reading))
}

/// A response keeps the cost it was saved with, so an old session stays at the
/// prices of its day. It only changes if what it used did.
fn keep_costs(usage: &mut LogUsage, saved: &LogUsage) {
    for (id, response) in &mut usage.responses {
        if let Some(before) = saved.responses.get(id)
            && before.used_the_same_as(response)
        {
            response.cost = before.cost.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;
    use std::{env, fs, process};

    use schema_checker::semantic;
    use schema_checker::shape::Shape;

    use crate::claude_code::METRICS;
    use crate::pricing::anthropic;
    use crate::store::{Costs, LogRead, Store};

    /// Made-up: two prompts, a response saved as two rows, a tool call whose
    /// result comes after the next prompt, a canceled prompt, a broken line, and
    /// something new among the tokens.
    const LOG: &str = r#"{"type":"user","sessionId":"s","sentAtMs":1798074000000}
{"type":"api-request","timestamp":"2026-12-24T01:00:01.000Z"}
{"type":"assistant","version":"2.0","timestamp":"2026-12-24T01:00:02.500Z","message":{"id":"a","model":"claude-opus-5-6","content":[{"id":"t1"}],"usage":{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation":{"ephemeral_5m_input_tokens":4,"ephemeral_1h_input_tokens":5}}}}
{"type":"call-started","timestamp":"2026-12-24T01:00:03.001Z","toolUseId":"t1"}
{"type":"user","timestamp":"2026-12-24T01:00:03.100Z","message":{"content":"[Request interrupted by user]"}}
not JSON
{"type":"user","sentAtMs":1798074010000}
{"type":"user","timestamp":"2026-12-24T01:00:11.000Z","message":{"content":[{"tool_use_id":"t1"}]}}
{"type":"api-request","timestamp":"2026-12-24T01:00:12.000Z"}
{"type":"assistant","timestamp":"2026-12-24T01:00:13.000Z","message":{"id":"b","model":"claude-not-priced","content":[{"id":"t2"}],"usage":{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation":{"ephemeral_5m_input_tokens":4,"ephemeral_1h_input_tokens":5}}}}
{"type":"assistant","timestamp":"2026-12-24T01:00:14.000Z","message":{"id":"b","model":"claude-not-priced","content":[{"id":"t3"}],"usage":{"input_tokens":1,"brand_new":1,"output_tokens":9,"cache_read_input_tokens":3,"cache_creation":{"ephemeral_5m_input_tokens":4,"ephemeral_1h_input_tokens":5}}}}
"#;

    /// Does what the command does: look up, read what is new, and save.
    fn analyze(store: &mut Store, path: &Path, text: &str) -> AnalyzedLog {
        // Writing the same thing again would still change the modified time.
        if fs::read_to_string(path).ok().as_deref() != Some(text) {
            fs::write(path, text).unwrap();
        }
        let prices = anthropic().unwrap();
        let inputs = semantic::claude_code(&METRICS).unwrap();
        let files = vec![(path.to_path_buf(), FileDetails::of(path).unwrap())];
        let saved = store.saved_usage("claude-code", &files).unwrap();
        let mut logs = get_usage(files, saved, &inputs, |_| false).unwrap();
        prices.price(&mut logs[0].usage);
        let shape = Shape {
            session_id: logs[0].usage.session_id.clone(),
            ..Shape::default()
        };
        let mut read = Vec::new();
        if let Some(reading) = &logs[0].reading {
            read.push(LogRead {
                agent: "claude-code",
                path,
                is_subagent: false,
                file: &logs[0].file,
                shape: &shape,
                lines_read: reading.lines_read,
                place: &reading.place,
            });
        }
        let costs = Costs {
            logs: &logs,
            provider: "anthropic",
        };
        let now = SystemTime::now();
        store
            .save("analyze", now, &read, None, Some(&costs))
            .unwrap();
        logs.remove(0)
    }

    fn assert_same(one: &LogUsage, other: &LogUsage, stop: usize) {
        assert_eq!(one.responses, other.responses, "stopped at {stop}");
        assert_eq!(one.prompts, other.prompts, "stopped at {stop}");
        assert_eq!(one.tool_calls, other.tool_calls, "stopped at {stop}");
        assert_eq!(one.problems, other.problems, "stopped at {stop}");
    }

    #[test]
    fn continuing_from_what_is_saved_gives_the_same_as_reading_everything() {
        let folder = env::temp_dir().join(format!("agentexplain-analyze-{}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("s.jsonl");
        let everything = analyze(&mut Store::in_memory(), &path, LOG).usage;
        assert_eq!(
            (everything.responses.len(), everything.prompts.len()),
            (2, 2)
        );
        assert_eq!(everything.problems.len(), 2);

        let line_ends = LOG.match_indices('\n').map(|(end, _)| end + 1);
        let in_between = (0..LOG.len()).step_by(61);
        let mut continued = 0;
        for stop in line_ends.chain(in_between) {
            let mut store = Store::in_memory();
            analyze(&mut store, &path, &LOG[..stop]);
            let rest = analyze(&mut store, &path, LOG);
            assert_same(&rest.usage, &everything, stop);
            let was_continued = rest.reading.is_some_and(|reading| reading.place.from > 0);
            continued += usize::from(was_continued);

            // What was saved is the same too, and now nothing has to be read.
            let again = analyze(&mut store, &path, LOG);
            assert!(again.reading.is_none(), "stopped at {stop}");
            assert_same(&again.usage, &everything, stop);
        }
        assert!(continued > 10, "only {continued} were continued");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_saved_cost_stays_when_prices_change() {
        let read = |text: &str| {
            let inputs = semantic::claude_code(&METRICS).unwrap();
            read_usage(text.as_bytes(), &inputs).unwrap()
        };
        let old_cost = Some(crate::session::Cost {
            dollars: Some(99.0),
            prices_checked_on: "2020-01-01".to_string(),
        });
        let mut saved = read(LOG);
        saved.responses.get_mut("a").unwrap().cost = old_cost.clone();

        let price = |text: &str| {
            let mut usage = read(text);
            keep_costs(&mut usage, &saved);
            anthropic().unwrap().price(&mut usage);
            usage.responses["a"].cost.clone()
        };
        assert_eq!(price(LOG), old_cost);
        // It used something else after all, so the old cost is wrong.
        let changed = LOG.replacen("\"output_tokens\":2", "\"output_tokens\":3", 1);
        assert_ne!(price(&changed), old_cost);
    }
}
