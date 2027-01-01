//! Reads a log one line at a time, so a large log never fills memory.

use std::io::{self, BufRead};

use serde_json::{Map, Value};

pub enum Line {
    Record(Map<String, Value>),
    Blank,
    /// Says what kind of problem it is, but never quotes the line.
    Unreadable(&'static str),
}

/// Calls `handle` once for each line, with the byte where the line starts.
/// Fails only if the file itself can't be read.
pub fn read_lines(log: impl BufRead, mut handle: impl FnMut(Line, u64)) -> io::Result<()> {
    let mut start = 0;
    for line in log.split(b'\n') {
        let line = line?;
        handle(parse(&line), start);
        start += line.len() as u64 + 1;
    }
    Ok(())
}

fn parse(line: &[u8]) -> Line {
    if line.trim_ascii().is_empty() {
        return Line::Blank;
    }
    // The parser's own error is dropped because it can quote the line.
    match serde_json::from_slice(line) {
        Ok(Value::Object(record)) => Line::Record(record),
        Ok(_) => Line::Unreadable("not a JSON object"),
        Err(_) => Line::Unreadable("not valid JSON"),
    }
}
