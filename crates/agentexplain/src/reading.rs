//! Reads logs, and only the new part of a log that has grown.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::sync::Mutex;
use std::thread;

use schema_checker::shape::{RawShape, Shape, read_log};
use sha2::{Digest, Sha256};

/// What the database has about a log from the last time it was checked.
pub struct SavedLog {
    pub shape: Shape,
    /// Whether this version of the program saved it. If not, the log has to be
    /// read in full, in case more is collected now.
    pub is_current: bool,
    /// Whether the file's size and modified time are still the same.
    pub is_unchanged: bool,
    pub place: Place,
}

/// Which part of a log was read, in bytes from its start.
#[derive(Clone)]
pub struct Place {
    pub from: u64,
    pub to: u64,
    /// Where to start next time. Each feature decides: it is the last line that
    /// later lines can't change the meaning of.
    pub resume: Option<u64>,
    /// The hash of everything from the start of the log up to `to`.
    pub sha256: String,
}

pub struct Reading {
    pub raw: RawShape,
    pub place: Place,
    /// The part of `raw` that is already in the saved counts.
    pub already_saved: Option<RawShape>,
}

/// A log that has to be read, and where to put the result. `saved` is emptied
/// if the log had to be read in full.
pub struct WaitingLog<'a> {
    pub path: &'a Path,
    pub saved: &'a mut Option<SavedLog>,
    pub reading: &'a mut Option<Reading>,
}

pub fn read_together(waiting: Vec<WaitingLog>) -> io::Result<()> {
    at_the_same_time(waiting, |log| {
        if let Some(saved) = log.saved {
            *log.reading = read_rest(File::open(log.path)?, &saved.place)?;
        }
        if log.reading.is_none() {
            *log.saved = None;
            *log.reading = Some(read_all(File::open(log.path)?)?);
        }
        Ok(())
    })
}

/// Does this work for several logs at the same time, one on each processor core.
pub fn at_the_same_time<Log: Send>(
    logs: Vec<Log>,
    work: impl Fn(Log) -> io::Result<()> + Sync,
) -> io::Result<()> {
    let cores = thread::available_parallelism().map_or(1, |count| count.get());
    let thread_count = cores.min(logs.len());
    let queue = Mutex::new(logs);
    thread::scope(|scope| {
        let threads: Vec<_> = (0..thread_count)
            .map(|_| scope.spawn(|| work_through(&queue, &work)))
            .collect();
        for thread in threads {
            match thread.join() {
                Ok(result) => result?,
                Err(_) => return Err(io::Error::other("a log couldn't be read")),
            }
        }
        Ok(())
    })
}

/// Takes one log after another until none are left.
fn work_through<Log>(
    queue: &Mutex<Vec<Log>>,
    work: impl Fn(Log) -> io::Result<()>,
) -> io::Result<()> {
    loop {
        let next = match queue.lock() {
            Ok(mut waiting) => waiting.pop(),
            Err(_) => None,
        };
        let Some(log) = next else {
            return Ok(());
        };
        work(log)?;
    }
}

pub fn read_all(log: impl Read) -> io::Result<Reading> {
    let mut log = HashingReader::new(log);
    let raw = read_log(BufReader::new(&mut log))?;
    // New lines can change which version the lines after this one came from.
    let place = log.place(0, raw.last_version_at());
    Ok(Reading {
        raw,
        place,
        already_saved: None,
    })
}

/// Reads from where the last read can be continued. Returns nothing if the
/// part read before has changed, because then all of it must be read again.
fn read_rest(log: impl Read, last: &Place) -> io::Result<Option<Reading>> {
    let Some(mut rest) = Rest::find(log, last)? else {
        return Ok(None);
    };
    let already_saved = read_log(rest.read_before.as_slice())?;
    let raw = read_log(rest.reader())?;
    let resume = raw.last_version_at().map(|position| rest.from + position);
    Ok(Some(Reading {
        raw,
        place: rest.place(resume),
        already_saved: Some(already_saved),
    }))
}

/// A log from the place where its last read can be continued. What is counted in
/// it is up to each feature.
pub struct Rest<R> {
    log: HashingReader<R>,
    /// The byte to continue from, and how many lines come before it.
    pub from: u64,
    pub lines_before: usize,
    /// What was already read after that byte, and has to be read again.
    read_before: Vec<u8>,
}

impl<R: Read> Rest<R> {
    /// Returns nothing if the part read before has changed, or if the last read
    /// left no place to continue from.
    pub fn find(log: R, last: &Place) -> io::Result<Option<Rest<R>>> {
        let Some(from) = last.resume else {
            return Ok(None);
        };
        let Some(length) = last.to.checked_sub(from) else {
            return Ok(None);
        };
        let mut log = HashingReader::new(log);
        let mut lines_before = 0;
        let mut skipped = BufReader::with_capacity(64 * 1024, log.by_ref().take(from));
        loop {
            let part = skipped.fill_buf()?;
            if part.is_empty() {
                break;
            }
            lines_before += part.iter().filter(|byte| **byte == b'\n').count();
            let length = part.len();
            skipped.consume(length);
        }
        let mut read_before = Vec::new();
        log.by_ref().take(length).read_to_end(&mut read_before)?;
        if log.count != last.to || log.sha256() != last.sha256 {
            return Ok(None);
        }
        Ok(Some(Rest {
            log,
            from,
            lines_before,
            read_before,
        }))
    }

    pub fn reader(&mut self) -> impl BufRead {
        BufReader::new(self.read_before.as_slice().chain(&mut self.log))
    }

    /// Ask after reading to the end.
    pub fn place(&self, resume: Option<u64>) -> Place {
        self.log.place(self.from, resume)
    }
}

/// Hashes everything that is read through it.
pub struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
    count: u64,
}

impl<R: Read> HashingReader<R> {
    pub fn new(inner: R) -> HashingReader<R> {
        HashingReader {
            inner,
            hasher: Sha256::new(),
            count: 0,
        }
    }

    /// Which part was read: from the byte given, up to where reading stopped.
    pub fn place(&self, from: u64, resume: Option<u64>) -> Place {
        Place {
            from,
            to: self.count,
            resume,
            sha256: self.sha256(),
        }
    }

    /// The hash of everything read so far.
    fn sha256(&self) -> String {
        let hash = self.hasher.clone().finalize();
        hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = self.inner.read(buffer)?;
        self.hasher.update(&buffer[..length]);
        self.count += length as u64;
        Ok(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema_checker::names::Names;
    use schema_checker::versions::label;

    #[test]
    fn continuing_a_log_gives_the_same_counts_as_reading_all_of_it() {
        let log = r#"{"type":"user","version":"1.0"}
{"type":"mode"}
{"type":"user","version":"1.0","a":1}
{"type":"mode","b":[1,2]}
{"type":"user","version":"2.0"}
{"type":"mode"}
"#;
        let all = read_all(log.as_bytes()).unwrap();

        // Stop at every possible byte, even in the middle of a line.
        for stop in 0..=log.len() {
            let first = read_all(&log.as_bytes()[..stop]).unwrap();
            let Some(rest) = read_rest(log.as_bytes(), &first.place).unwrap() else {
                assert!(first.place.resume.is_none());
                continue;
            };
            let mut shape = first.raw.shape(&Names::AsWritten);
            let already_saved = rest.already_saved.unwrap().shape(&Names::AsWritten);
            assert!(shape.subtract(&already_saved));
            shape.add(&rest.raw.shape(&Names::AsWritten));
            assert_eq!(counts(&shape), counts(&all.raw.shape(&Names::AsWritten)));
            assert_eq!(rest.place.sha256, all.place.sha256);
            assert_eq!(rest.place.resume, all.place.resume);
        }
    }

    #[test]
    fn a_log_whose_earlier_part_changed_is_not_continued() {
        let log = "{\"type\":\"user\",\"version\":\"1.0\"}\n{\"type\":\"mode\"}\n";
        let first = read_all(log.as_bytes()).unwrap();
        let changed = format!("{}{{}}\n", log.replace("mode", "made"));
        let shorter = &log[..10];

        assert!(
            read_rest(changed.as_bytes(), &first.place)
                .unwrap()
                .is_none()
        );
        assert!(
            read_rest(shorter.as_bytes(), &first.place)
                .unwrap()
                .is_none()
        );
    }

    fn counts(shape: &Shape) -> Vec<String> {
        let groups = shape.groups.iter();
        groups
            .map(|(key, group)| {
                let version = label(&key.versions);
                format!(
                    "{} {version} {} {:?}",
                    key.type_label(),
                    group.record_count,
                    group.fields
                )
            })
            .collect()
    }
}
