//! Works out which version wrote a record, because many records don't say.

/// The versions that could have written a record. One means we know. Two mean
/// it was one of them. None means the log never names a version.
pub type Versions = Vec<String>;

/// One version, or the possible ones separated by `|`.
pub fn label(versions: &[String]) -> String {
    if versions.is_empty() {
        "unknown".to_string()
    } else {
        versions.join("|")
    }
}

/// The opposite of `label`.
pub fn from_label(label: &str) -> Versions {
    if label == "unknown" {
        Vec::new()
    } else {
        label
            .split('|')
            .map(|version| version.to_string())
            .collect()
    }
}

/// A log is written in order, so a record that names no version came from the
/// version around it. If the versions before and after differ, the program was
/// updated somewhere in between, and it could be either.
pub fn between(before: Option<&String>, after: Option<&String>) -> Versions {
    let mut versions = Vec::new();
    versions.extend(before.cloned());
    versions.extend(after.cloned());
    versions.dedup();
    versions
}
