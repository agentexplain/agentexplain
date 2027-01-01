//! Reads logs, and only the new part of a log that has grown.

use std::fs::File;
use std::io::{self, BufReader, Read};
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
    /// Where to start next time: the last line that names its version. New
    /// lines can change which version the lines after it came from.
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

/// Reads several logs at the same time, one on each processor core.
pub fn read_together(waiting: Vec<WaitingLog>) -> io::Result<()> {
    let cores = thread::available_parallelism().map_or(1, |count| count.get());
    let thread_count = cores.min(waiting.len());
    let queue = Mutex::new(waiting);
    thread::scope(|scope| {
        let threads: Vec<_> = (0..thread_count)
            .map(|_| scope.spawn(|| read_from_queue(&queue)))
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
fn read_from_queue(queue: &Mutex<Vec<WaitingLog>>) -> io::Result<()> {
    loop {
        let next = match queue.lock() {
            Ok(mut waiting) => waiting.pop(),
            Err(_) => None,
        };
        let Some(log) = next else {
            return Ok(());
        };
        if let Some(saved) = log.saved {
            *log.reading = read_rest(File::open(log.path)?, &saved.place)?;
        }
        if log.reading.is_none() {
            *log.saved = None;
            *log.reading = Some(read_all(File::open(log.path)?)?);
        }
    }
}

pub fn read_all(log: impl Read) -> io::Result<Reading> {
    let mut log = HashingReader::new(log);
    let raw = read_log(BufReader::new(&mut log))?;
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
    let Some(from) = last.resume else {
        return Ok(None);
    };
    let Some(overlap_length) = last.to.checked_sub(from) else {
        return Ok(None);
    };
    let mut log = HashingReader::new(log);
    let skipped = log.by_ref().take(from);
    io::copy(
        &mut BufReader::with_capacity(64 * 1024, skipped),
        &mut io::sink(),
    )?;
    let mut overlap = Vec::new();
    log.by_ref()
        .take(overlap_length)
        .read_to_end(&mut overlap)?;
    if log.count != last.to || log.sha256() != last.sha256 {
        return Ok(None);
    }

    let already_saved = read_log(overlap.as_slice())?;
    let raw = read_log(BufReader::new(overlap.as_slice().chain(&mut log)))?;
    let resume = raw.last_version_at().map(|position| from + position);
    let place = log.place(from, resume);
    Ok(Some(Reading {
        raw,
        place,
        already_saved: Some(already_saved),
    }))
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
