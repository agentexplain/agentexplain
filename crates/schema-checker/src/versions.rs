//! Works out which version wrote each line, because many records don't say.

use std::io::{self, BufRead};

use crate::claude_code;
use crate::lines::{Line, read_lines};

/// The versions that could have written a line. One means we know. Two mean it
/// was one of them. None means the log never names a version.
pub type Versions = Vec<String>;

/// Returns one entry for each line of the log.
pub fn read_versions(log: impl BufRead) -> io::Result<Vec<Versions>> {
    let mut named = Vec::new();
    read_lines(log, |line| {
        named.push(match line {
            Line::Record(record) => claude_code::version(&record),
            _ => None,
        });
    })?;
    Ok(work_out(named))
}

/// One version, or the possible ones separated by `|`.
pub fn label(versions: &[String]) -> String {
    if versions.is_empty() {
        "unknown".to_string()
    } else {
        versions.join("|")
    }
}

/// A log is written in order, so a line that names no version came from the
/// version around it. If the versions before and after differ, the program was
/// updated somewhere in between, and it could be either.
fn work_out(mut named: Vec<Option<String>>) -> Vec<Versions> {
    let before = latest_so_far(&named);
    named.reverse();
    let mut after = latest_so_far(&named);
    after.reverse();

    let mut all = Vec::new();
    for (before, after) in before.into_iter().zip(after) {
        let mut versions = Vec::new();
        versions.extend(before);
        versions.extend(after);
        versions.dedup();
        all.push(versions);
    }
    all
}

/// For each line, the most recent version named on it or on a line before it.
fn latest_so_far(named: &[Option<String>]) -> Vec<Option<String>> {
    let mut latest = None;
    let mut result = Vec::new();
    for version in named {
        if version.is_some() {
            latest = version.clone();
        }
        result.push(latest.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_without_a_version_gets_the_ones_around_it() {
        let log = r#"{"type":"mode"}
{"type":"user","version":"1.0"}
{"type":"mode"}
{"type":"user","version":"1.0"}
{"type":"mode"}
{"type":"user","version":"2.0"}
{"type":"mode"}"#;
        let versions = read_versions(log.as_bytes()).unwrap();
        let labels: Vec<String> = versions.iter().map(|v| label(v)).collect();

        assert_eq!(
            labels,
            ["1.0", "1.0", "1.0", "1.0", "1.0|2.0", "2.0", "2.0"]
        );
    }
}
