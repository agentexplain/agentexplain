//! Keeps a record of each run, and of what was checked, in a local database.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Transaction, params};
use schema_checker::schema::Schema;
use schema_checker::shape::{GroupKey, Shape, value_type};
use schema_checker::versions::label;

use crate::analyze::{AnalyzedLog, SavedUsage};
use crate::cost_store::{self, LogRow};
use crate::known_keys::KnownKeys;
use crate::reading::{Place, SavedLog};
use crate::timing::Timing;
use crate::updates::{Design, bring_up_to_date};

/// To change the tables, edit the files in `tables`, and add a script to
/// `tables/updates` that makes the same change to an existing database.
const DESIGN: Design = Design {
    tables: &[
        include_str!("../database/tables/core.sql"),
        include_str!("../database/tables/schema.sql"),
        include_str!("../database/tables/cost.sql"),
    ],
    updates: &[
        include_str!("../database/tables/updates/add-cost.sql"),
        include_str!("../database/tables/updates/add-uncounted.sql"),
    ],
    views: include_str!("../database/views/views.sql"),
};

/// The schema a run compared its logs with. `now` has more in it than `before`
/// if the run approved changes.
pub struct Approved<'a> {
    pub before: &'a Schema,
    pub now: &'a Schema,
}

/// The optimized build is the one made with `--release`.
pub const BUILD: &str = if cfg!(debug_assertions) {
    "normal"
} else {
    "optimized"
};

/// What the system says about a log file, without opening it.
pub struct FileDetails {
    size_bytes: u64,
    modified_at: SystemTime,
}

impl FileDetails {
    /// Ask before reading the log. If it grows while being read, its details
    /// will then look out of date, which is the safe way to be wrong.
    pub fn of(path: &Path) -> io::Result<FileDetails> {
        let details = fs::metadata(path)?;
        Ok(FileDetails {
            size_bytes: details.len(),
            modified_at: details.modified()?,
        })
    }
}

/// One log that a run read, and what was found in it.
pub struct LogRead<'a> {
    pub agent: &'a str,
    pub path: &'a Path,
    pub is_subagent: bool,
    pub file: &'a FileDetails,
    pub shape: &'a Shape,
    pub lines_read: usize,
    pub place: &'a Place,
}

/// What a run worked out about a session's costs.
pub struct Costs<'a> {
    pub logs: &'a [AnalyzedLog],
    /// Whose prices they are.
    pub provider: &'a str,
}

/// The last time a command read a log.
struct LastRead {
    log_key: i64,
    place: Place,
    is_unchanged: bool,
    is_current: bool,
    session_id: Option<String>,
}

pub struct Store {
    connection: Connection,
    path: PathBuf,
}

impl Store {
    /// Opens the database, and creates it the first time.
    pub fn open() -> Result<Store, Box<dyn Error>> {
        let path = database_path()?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        Store::prepare(Connection::open(&path)?, path)
    }

    #[cfg(test)]
    pub fn in_memory() -> Store {
        Store::prepare(Connection::open_in_memory().unwrap(), PathBuf::new()).unwrap()
    }

    /// Shown once, when the first run is saved.
    pub fn welcome(&self) -> String {
        format!(
            "\nagentexplain is ready to remember.\n\n\
             What it saves from your sessions lives in one file, on your machine:\n\
             {}\n\n\
             It's yours. Nothing leaves without your say-so.\n",
            self.path.display()
        )
    }

    pub fn has_no_runs(&self) -> Result<bool, Box<dyn Error>> {
        let count: i64 = self
            .connection
            .query_row("SELECT COUNT(*) FROM fact_run", [], |row| row.get(0))?;
        Ok(count == 0)
    }

    fn prepare(mut connection: Connection, path: PathBuf) -> Result<Store, Box<dyn Error>> {
        connection.pragma_update(None, "foreign_keys", true)?;
        bring_up_to_date(&mut connection, &path, &DESIGN)?;
        Ok(Store { connection, path })
    }

    /// Saves the run and every log it read, or nothing if any part fails.
    /// If the logs were compared with an approved schema, this also saves the
    /// records and keys found in them. Costs are saved if there are any. Returns
    /// the run's ID.
    pub fn save(
        &mut self,
        command: &str,
        started_at: SystemTime,
        logs: &[LogRead],
        approved: Option<&Approved>,
        costs: Option<&Costs>,
    ) -> Result<i64, Box<dyn Error>> {
        let transaction = self.connection.transaction()?;
        let command_key: i64 = transaction.query_row(
            "INSERT INTO dim_command (command_name, app_version, build) VALUES (?1, ?2, ?3)
             ON CONFLICT (command_name, app_version, build)
             DO UPDATE SET command_name = excluded.command_name
             RETURNING command_key",
            params![command, env!("CARGO_PKG_VERSION"), BUILD],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO fact_run (command_key, started_at)
             VALUES (?1, strftime('%Y-%m-%dT%H:%M:%SZ', ?2, 'unixepoch'))",
            params![command_key, unix_seconds(started_at)?,],
        )?;
        let run_id = transaction.last_insert_rowid();
        let mut key_ids = KeyIds::new();
        let mut known = KnownKeys::default();
        for log in logs {
            let keys = save_log(&transaction, run_id, log)?;
            if approved.is_some() {
                save_counts_added(&transaction, &keys, log.shape, &mut key_ids, &mut known)?;
            }
        }
        if let Some(approved) = approved {
            update_approval(&transaction, run_id, approved)?;
        }
        if let Some(costs) = costs {
            save_costs(&transaction, run_id, costs, &mut known)?;
        }
        transaction.commit()?;
        Ok(run_id)
    }

    /// For each log, what is already saved about it, if it was checked before.
    pub fn saved(
        &self,
        agent: &str,
        logs: &[(PathBuf, FileDetails)],
    ) -> Result<Vec<Option<SavedLog>>, Box<dyn Error>> {
        let last_reads = self.last_reads("draft-schema", agent, logs)?;
        let mut shapes: BTreeMap<i64, Shape> = BTreeMap::new();
        for last in last_reads.iter().flatten() {
            let shape = Shape {
                session_id: last.session_id.clone(),
                ..Shape::default()
            };
            shapes.insert(last.log_key, shape);
        }
        if !shapes.is_empty() {
            self.load_counts(&mut shapes)?;
        }
        let mut saved = Vec::new();
        for last in last_reads {
            saved.push(last.and_then(|last| {
                Some(SavedLog {
                    shape: shapes.remove(&last.log_key)?,
                    is_current: last.is_current,
                    is_unchanged: last.is_unchanged,
                    place: last.place,
                })
            }));
        }
        Ok(saved)
    }

    /// For each log, what it used, if that was saved before.
    pub fn saved_usage(
        &self,
        agent: &str,
        logs: &[(PathBuf, FileDetails)],
    ) -> Result<Vec<Option<SavedUsage>>, Box<dyn Error>> {
        let mut saved = Vec::new();
        for last in self.last_reads("analyze", agent, logs)? {
            let Some(last) = last else {
                saved.push(None);
                continue;
            };
            let Some(session_id) = &last.session_id else {
                saved.push(None);
                continue;
            };
            let usage = cost_store::load(&self.connection, last.log_key, session_id)?;
            // Early versions of `analyze` read logs without saving what they used.
            let has_usage = !usage.responses.is_empty();
            saved.push(Some(SavedUsage {
                usage,
                place: last.place,
                is_current: last.is_current && has_usage,
                is_unchanged: last.is_unchanged,
            }));
        }
        Ok(saved)
    }

    /// Each feature has its own last read, because it is about what that feature
    /// saved.
    fn last_reads(
        &self,
        command: &str,
        agent: &str,
        logs: &[(PathBuf, FileDetails)],
    ) -> Result<Vec<Option<LastRead>>, Box<dyn Error>> {
        let mut query = self.connection.prepare(
            "SELECT l.agent_log_key, f.read_from_byte, f.read_to_byte, f.resume_byte, f.sha256,
                    f.file_size_bytes = ?3
                    AND f.file_modified_at = strftime('%Y-%m-%dT%H:%M:%SZ', ?4, 'unixepoch'),
                    s.agent_session_id, r.app_version = ?5
             FROM fact_log_read f
             JOIN dim_agent_log l ON l.agent_log_key = f.agent_log_key
             JOIN dim_agent a     ON a.agent_key = l.agent_key
             JOIN runs r          ON r.run_id = f.run_id
             LEFT JOIN dim_session s ON s.session_key = f.session_key
             WHERE a.agent_name = ?1 AND l.file_path = ?2
               AND f.run_id = (
                   SELECT MAX(checked.run_id)
                   FROM fact_log_read checked
                   JOIN runs USING (run_id)
                   WHERE checked.agent_log_key = l.agent_log_key
                     AND command_name = ?6
               )",
        )?;
        let mut last_reads = Vec::new();
        for (path, file) in logs {
            let mut rows = query.query(params![
                agent,
                plain_path(path),
                i64::try_from(file.size_bytes)?,
                unix_seconds(file.modified_at)?,
                env!("CARGO_PKG_VERSION"),
                command
            ])?;
            let Some(row) = rows.next()? else {
                last_reads.push(None);
                continue;
            };
            let resume: Option<i64> = row.get(3)?;
            last_reads.push(Some(LastRead {
                log_key: row.get(0)?,
                place: Place {
                    from: u64::try_from(row.get::<_, i64>(1)?)?,
                    to: u64::try_from(row.get::<_, i64>(2)?)?,
                    resume: resume.map(u64::try_from).transpose()?,
                    sha256: row.get(4)?,
                },
                is_unchanged: row.get(5)?,
                session_id: row.get(6)?,
                is_current: row.get(7)?,
            }));
        }
        Ok(last_reads)
    }

    /// Fills in the saved records and keys of these logs, by log key.
    fn load_counts(&self, shapes: &mut BTreeMap<i64, Shape>) -> Result<(), Box<dyn Error>> {
        let mut records = self.connection.prepare(
            "SELECT f.agent_log_key, t.record_type, v.agent_version, SUM(f.records_added)
             FROM fact_records_checked f
             JOIN dim_record_type t   ON t.record_type_key = f.record_type_key
             JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
             GROUP BY f.agent_log_key, f.record_type_key, f.agent_version_key
             HAVING SUM(f.records_added) > 0",
        )?;
        let mut rows = records.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(shape) = shapes.get_mut(&row.get(0)?) {
                let (record_type, version): (String, String) = (row.get(1)?, row.get(2)?);
                let key = GroupKey::from_labels(&record_type, &version);
                let count: i64 = row.get(3)?;
                shape.groups.entry(key).or_default().record_count = usize::try_from(count)?;
            }
        }

        let mut keys = self.connection.prepare(
            "SELECT f.agent_log_key, t.record_type, v.agent_version, k.key_path, k.value_type,
                    SUM(f.times_added)
             FROM fact_keys_found f
             JOIN dim_key k           ON k.key_id = f.key_id
             JOIN dim_record_type t   ON t.record_type_key = k.record_type_key
             JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
             GROUP BY f.agent_log_key, f.key_id, f.agent_version_key
             HAVING SUM(f.times_added) > 0",
        )?;
        let mut rows = keys.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(shape) = shapes.get_mut(&row.get(0)?) {
                let (record_type, version): (String, String) = (row.get(1)?, row.get(2)?);
                let type_name: String = row.get(4)?;
                let value_type =
                    value_type(&type_name).ok_or("unknown value type in the database")?;
                let count: i64 = row.get(5)?;
                let group = shape
                    .groups
                    .entry(GroupKey::from_labels(&record_type, &version))
                    .or_default();
                let types = group.fields.entry(row.get(3)?).or_default();
                types.insert(value_type, usize::try_from(count)?);
            }
        }
        Ok(())
    }

    /// Saved separately, because saving the run is one of the steps timed.
    pub fn save_timing(&mut self, run_id: i64, timing: &Timing) -> Result<(), Box<dyn Error>> {
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE fact_run SET duration_ms = ?1 WHERE run_id = ?2",
            params![i64::try_from(timing.total().as_millis())?, run_id],
        )?;
        for (name, duration) in &timing.steps {
            let step_key: i64 = transaction.query_row(
                "INSERT INTO dim_step (step_name) VALUES (?1)
                 ON CONFLICT (step_name) DO UPDATE SET step_name = excluded.step_name
                 RETURNING step_key",
                [name],
                |row| row.get(0),
            )?;
            transaction.execute(
                "INSERT INTO fact_run_step (run_id, step_key, duration_ms) VALUES (?1, ?2, ?3)",
                params![run_id, step_key, i64::try_from(duration.as_millis())?],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }
}

/// A count for each version and each thing counted, by their keys.
type Counts = BTreeMap<(i64, i64), i64>;

/// The IDs already looked up in this run, by record type, path and value type.
/// Most logs have the same keys, so this saves asking the database again.
type KeyIds<'a> = BTreeMap<(i64, &'a str, &'static str), i64>;

/// Which log is being saved, in which run.
struct LogKeys {
    run: i64,
    agent: i64,
    session: Option<i64>,
    log: i64,
    /// A new log has nothing saved yet, so there is no need to search for it.
    is_new: bool,
}

fn save_log(
    transaction: &Transaction,
    run_id: i64,
    log: &LogRead,
) -> Result<LogKeys, Box<dyn Error>> {
    // Updating a row to what it already says makes SQLite return its key,
    // whether the row is new or not. The other dimensions do the same.
    let agent: i64 = transaction.query_row(
        "INSERT INTO dim_agent (agent_name) VALUES (?1)
         ON CONFLICT (agent_name) DO UPDATE SET agent_name = excluded.agent_name
         RETURNING agent_key",
        [log.agent],
        |row| row.get(0),
    )?;
    let session = match &log.shape.session_id {
        Some(id) => Some(transaction.query_row(
            "INSERT INTO dim_session (agent_key, agent_session_id) VALUES (?1, ?2)
             ON CONFLICT (agent_key, agent_session_id)
             DO UPDATE SET agent_session_id = excluded.agent_session_id
             RETURNING session_key",
            params![agent, id],
            |row| row.get(0),
        )?),
        None => None,
    };
    let file_name = log.path.file_name().unwrap_or_default().to_string_lossy();
    let path = plain_path(log.path);
    let is_known: bool = transaction.query_row(
        "SELECT EXISTS (SELECT 1 FROM dim_agent_log WHERE agent_key = ?1 AND file_path = ?2)",
        params![agent, path],
        |row| row.get(0),
    )?;
    let log_key: i64 = transaction.query_row(
        "INSERT INTO dim_agent_log (agent_key, file_name, file_path, is_subagent)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (agent_key, file_path) DO UPDATE SET file_path = excluded.file_path
         RETURNING agent_log_key",
        params![agent, file_name, path, log.is_subagent],
        |row| row.get(0),
    )?;

    transaction.execute(
        "INSERT INTO fact_log_read
             (run_id, session_key, agent_log_key, lines_read, file_size_bytes, file_modified_at,
              read_from_byte, read_to_byte, resume_byte, sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%dT%H:%M:%SZ', ?6, 'unixepoch'),
                 ?7, ?8, ?9, ?10)",
        params![
            run_id,
            session,
            log_key,
            i64::try_from(log.lines_read)?,
            i64::try_from(log.file.size_bytes)?,
            unix_seconds(log.file.modified_at)?,
            i64::try_from(log.place.from)?,
            i64::try_from(log.place.to)?,
            log.place.resume.map(i64::try_from).transpose()?,
            log.place.sha256
        ],
    )?;
    Ok(LogKeys {
        run: run_id,
        agent,
        session,
        log: log_key,
        is_new: !is_known,
    })
}

/// A log that wasn't read can still have changes: a subagent's prompt may only be
/// known once the session's own log has been read further.
fn save_costs(
    transaction: &Transaction,
    run_id: i64,
    costs: &Costs,
    known: &mut KnownKeys,
) -> Result<(), Box<dyn Error>> {
    for log in costs.logs {
        // Without a session there is nothing to save it under.
        let Some(session_id) = &log.usage.session_id else {
            continue;
        };
        let row = transaction.query_row(
            "SELECT l.agent_key, s.session_key, l.agent_log_key, l.is_subagent
             FROM dim_agent_log l
             JOIN dim_session s ON s.agent_key = l.agent_key AND s.agent_session_id = ?2
             WHERE l.file_path = ?1",
            params![plain_path(&log.path), session_id],
            |row| {
                Ok(LogRow {
                    run: run_id,
                    agent: row.get(0)?,
                    session: row.get(1)?,
                    log: row.get(2)?,
                    is_subagent: row.get(3)?,
                })
            },
        )?;
        cost_store::save(
            transaction,
            &row,
            &log.usage,
            &log.saved,
            costs.provider,
            known,
        )?;
    }
    Ok(())
}

/// Saves how the counts for one log changed since it was last checked.
fn save_counts_added<'a>(
    transaction: &Transaction,
    keys: &LogKeys,
    shape: &'a Shape,
    key_ids: &mut KeyIds<'a>,
    known: &mut KnownKeys,
) -> Result<(), Box<dyn Error>> {
    let mut records: Counts = BTreeMap::new();
    let mut keys_found: Counts = BTreeMap::new();
    let mut add_key = transaction.prepare(
        "INSERT INTO dim_key (record_type_key, key_path, value_type) VALUES (?1, ?2, ?3)
         ON CONFLICT (record_type_key, key_path, value_type)
         DO UPDATE SET key_path = excluded.key_path
         RETURNING key_id",
    )?;
    for (group_key, group) in &shape.groups {
        let version = label(&group_key.versions);
        let version_key = known.version(transaction, keys.agent, version)?;
        let record_type = group_key.type_label();
        let record_type_key = known.record_type(transaction, keys.agent, record_type)?;
        let count = i64::try_from(group.record_count)?;
        records.insert((version_key, record_type_key), count);

        for (path, types) in &group.fields {
            for (value_type, count) in types {
                let key = (record_type_key, path.as_str(), *value_type);
                let key_id = match key_ids.get(&key) {
                    Some(id) => *id,
                    None => {
                        let id =
                            add_key.query_row(params![key.0, key.1, key.2], |row| row.get(0))?;
                        key_ids.insert(key, id);
                        id
                    }
                };
                keys_found.insert((version_key, key_id), i64::try_from(*count)?);
            }
        }
    }

    save_changes(
        transaction,
        keys,
        records,
        "SELECT agent_version_key, record_type_key, SUM(records_added)
         FROM fact_records_checked
         WHERE agent_log_key = ?1
         GROUP BY agent_version_key, record_type_key",
        "INSERT INTO fact_records_checked
             (run_id, session_key, agent_log_key, agent_version_key, record_type_key,
              records_added)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    save_changes(
        transaction,
        keys,
        keys_found,
        "SELECT agent_version_key, key_id, SUM(times_added)
         FROM fact_keys_found
         WHERE agent_log_key = ?1
         GROUP BY agent_version_key, key_id",
        "INSERT INTO fact_keys_found
             (run_id, session_key, agent_log_key, agent_version_key, key_id, times_added)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
}

/// Takes away what is already saved for this log from what is there now, and
/// saves what remains.
fn save_changes(
    transaction: &Transaction,
    keys: &LogKeys,
    mut counts: Counts,
    select_saved: &str,
    insert_change: &str,
) -> Result<(), Box<dyn Error>> {
    if !keys.is_new {
        let mut saved = transaction.prepare(select_saved)?;
        let mut rows = saved.query([keys.log])?;
        while let Some(row) = rows.next()? {
            let already_saved: i64 = row.get(2)?;
            *counts.entry((row.get(0)?, row.get(1)?)).or_default() -= already_saved;
        }
    }
    let mut insert = transaction.prepare(insert_change)?;
    for ((version_key, counted_key), change) in counts {
        if change != 0 {
            insert.execute(params![
                keys.run,
                keys.session,
                keys.log,
                version_key,
                counted_key,
                change
            ])?;
        }
    }
    Ok(())
}

/// Marks which keys the approved schema has, and how each one got there. This
/// covers every key ever found, not only those in the logs just read.
fn update_approval(
    transaction: &Transaction,
    run_id: i64,
    approved: &Approved,
) -> Result<(), Box<dyn Error>> {
    let mut keys = transaction.prepare(
        "SELECT k.key_id, t.record_type, k.key_path, k.value_type
         FROM dim_key k
         JOIN dim_record_type t ON t.record_type_key = k.record_type_key
         JOIN dim_agent a       ON a.agent_key = t.agent_key
         WHERE a.agent_name = ?1",
    )?;
    let mut rows = keys.query([&approved.now.agent])?;
    let mut statuses: Vec<(i64, Option<&str>)> = Vec::new();
    while let Some(row) = rows.next()? {
        let (record_type, path, value_type): (String, String, String) =
            (row.get(1)?, row.get(2)?, row.get(3)?);
        let is_in = |schema: &Schema| {
            let keys = schema.record_types.get(&record_type);
            let key = keys.and_then(|keys| keys.get(&path));
            key.is_some_and(|key| key.types.contains(&value_type))
        };
        let approval_type = if !is_in(approved.now) {
            None
        } else if is_in(approved.before) {
            Some("original load")
        } else {
            Some("manual approval")
        };
        statuses.push((row.get(0)?, approval_type));
    }

    // A key that is already approved keeps the type and date it has.
    let mut approve = transaction.prepare(
        "UPDATE dim_key
         SET in_schema = 1, approval_type = ?1,
             approved_at = CASE ?1 WHEN 'manual approval'
                 THEN (SELECT started_at FROM fact_run WHERE run_id = ?2) END
         WHERE key_id = ?3 AND in_schema = 0",
    )?;
    let mut remove = transaction.prepare(
        "UPDATE dim_key SET in_schema = 0, approval_type = NULL, approved_at = NULL
         WHERE key_id = ?1 AND in_schema = 1",
    )?;
    for (key_id, approval_type) in statuses {
        match approval_type {
            Some(approval_type) => approve.execute(params![approval_type, run_id, key_id])?,
            None => remove.execute([key_id])?,
        };
    }
    Ok(())
}

fn unix_seconds(time: SystemTime) -> Result<i64, Box<dyn Error>> {
    Ok(i64::try_from(time.duration_since(UNIX_EPOCH)?.as_secs())?)
}

/// Windows puts `\\?\` in front of a full path. This takes it off.
fn plain_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(network_path) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{network_path}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    }
}

/// The usual place for a program's data on this system.
fn database_path() -> Result<PathBuf, Box<dyn Error>> {
    let folder = if let Some(folder) = env::var_os("LOCALAPPDATA") {
        PathBuf::from(folder)
    } else if let Some(folder) = env::var_os("XDG_DATA_HOME") {
        PathBuf::from(folder)
    } else if let Some(home) = env::var_os("HOME") {
        PathBuf::from(home).join(".local").join("share")
    } else {
        return Err("couldn't find a folder for the database".into());
    };
    Ok(folder.join("agentexplain").join("agentexplain.db"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use schema_checker::names::Names;
    use schema_checker::schema::{self, Key};

    use crate::reading::read_all;

    #[test]
    fn checking_a_growing_log_again_adds_only_what_is_new() {
        let mut store =
            Store::prepare(Connection::open_in_memory().unwrap(), PathBuf::new()).unwrap();
        let first = r#"{"type":"user","version":"1.0"}
{"type":"mode"}"#;
        // The new line shows that "mode" could be from either version.
        let grown = format!(
            "{first}\n{}",
            r#"{"type":"user","version":"2.0","brandNew":1}"#
        );

        let original = schema::claude_code().unwrap();
        let unchanged = Approved {
            before: &original,
            now: &original,
        };

        // The last check finds nothing new.
        for log in [first, &grown, &grown] {
            let reading = read_all(log.as_bytes()).unwrap();
            let shape = reading.raw.shape(&Names::AsWritten);
            let log = LogRead {
                agent: "claude-code",
                path: Path::new("logs/a.jsonl"),
                is_subagent: false,
                file: &FileDetails {
                    size_bytes: 1,
                    modified_at: UNIX_EPOCH,
                },
                shape: &shape,
                lines_read: reading.raw.line_count(),
                place: &reading.place,
            };
            let now = SystemTime::now();
            store
                .save("draft-schema", now, &[log], Some(&unchanged), None)
                .unwrap();
        }

        let totals = lines(
            &store,
            "SELECT agent_version || ' ' || record_type || ' ' || SUM(records_added)
                 FROM records_checked
                 GROUP BY agent_version, record_type
                 HAVING SUM(records_added) <> 0
                 ORDER BY agent_version, record_type",
        );
        assert_eq!(totals, ["1.0 user 1", "1.0|2.0 mode 1", "2.0 user 1"]);

        // What is saved matches the log, and only while the file is the same.
        let details = |size_bytes| FileDetails {
            size_bytes,
            modified_at: UNIX_EPOCH,
        };
        let path = PathBuf::from("logs/a.jsonl");
        let saved = store
            .saved("claude-code", &[(path.clone(), details(1))])
            .unwrap();
        let read = read_all(grown.as_bytes())
            .unwrap()
            .raw
            .shape(&Names::AsWritten);
        let counts = |shape: &Shape| -> Vec<String> {
            let groups = shape.groups.iter();
            groups
                .map(|(key, group)| {
                    let name = format!("{} {}", key.type_label(), label(&key.versions));
                    format!("{name} {} {:?}", group.record_count, group.fields)
                })
                .collect()
        };
        let saved = saved[0].as_ref().unwrap();
        assert!(saved.is_unchanged);
        assert_eq!(counts(&saved.shape), counts(&read));
        let changed = store.saved("claude-code", &[(path, details(2))]).unwrap();
        assert!(!changed[0].as_ref().unwrap().is_unchanged);

        let status = "SELECT key_path || ' ' || in_schema || ' ' || times_found || ' '
                             || COALESCE(approval_type, 'waiting')
                             || CASE WHEN approved_at IS NULL THEN '' ELSE ', dated' END
                      FROM key_status WHERE record_type = 'user' ORDER BY key_path";
        let waiting = [
            "brandNew no 1 waiting",
            "type yes 2 original load",
            "version yes 2 original load",
        ];
        assert_eq!(lines(&store, status), waiting);

        let key = Key {
            types: BTreeSet::from(["number".to_string()]),
            required: None,
            first_seen: Vec::new(),
            last_seen: None,
        };
        let mut with_new_key = original.clone();
        let user_keys = with_new_key.record_types.get_mut("user").unwrap();
        user_keys.insert("brandNew".to_string(), key);

        // Approving a key updates it, even in a run that reads no logs. Later
        // runs, where the key is part of the schema, keep what was recorded.
        for before in [&original, &with_new_key] {
            let approved = Approved {
                before,
                now: &with_new_key,
            };
            let now = SystemTime::now();
            store
                .save("draft-schema", now, &[], Some(&approved), None)
                .unwrap();
            assert_eq!(
                lines(&store, status),
                [
                    "brandNew yes 1 manual approval, dated",
                    "type yes 2 original load",
                    "version yes 2 original load",
                ]
            );
        }

        // Undoing the approval makes the key wait again.
        let now = SystemTime::now();
        store
            .save("draft-schema", now, &[], Some(&unchanged), None)
            .unwrap();
        assert_eq!(lines(&store, status), waiting);
        assert_eq!(
            lines(&store, "SELECT 'runs ' || COUNT(*) FROM runs"),
            ["runs 6"]
        );
    }

    fn lines(store: &Store, query: &str) -> Vec<String> {
        let mut query = store.connection.prepare(query).unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(|line| line.unwrap()).collect()
    }

    /// Every change to the tables is written twice: in `tables` for a new
    /// database, and in `updates` for an existing one. This fails if they differ.
    #[test]
    fn an_updated_database_ends_up_the_same_as_a_new_one() {
        let start = include_str!("../database/for-tests/first-version.sql");
        let old = Connection::open_in_memory().unwrap();
        for script in [start].iter().chain(DESIGN.updates).chain([&DESIGN.views]) {
            old.execute_batch(script).unwrap();
        }
        let new = Store::prepare(Connection::open_in_memory().unwrap(), PathBuf::new()).unwrap();

        let (old, new) = (description(&old), description(&new.connection));
        assert!(new.len() > 100, "{new:?}");
        assert_eq!(old, new);
    }

    /// Every table and view, with its columns, references, unique columns and rules.
    /// The order of the columns is left out, because an update can only add to
    /// the end, and our code always names the columns it wants.
    fn description(connection: &Connection) -> BTreeSet<String> {
        let parts = [
            "SELECT m.type, m.name, c.name, c.type, c.\"notnull\", c.dflt_value, c.pk
             FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type IN ('table', 'view')",
            "SELECT 'reference', m.name, r.\"from\", r.\"table\", r.\"to\", NULL, NULL
             FROM sqlite_master m, pragma_foreign_key_list(m.name) r WHERE m.type = 'table'",
            "SELECT 'index', m.name, group_concat(c.name ORDER BY c.seqno), i.\"unique\", NULL, NULL, NULL
             FROM sqlite_master m, pragma_index_list(m.name) i, pragma_index_info(i.name) c
             WHERE m.type = 'table' GROUP BY m.name, i.name",
        ];
        let mut found = BTreeSet::new();
        for part in parts {
            let mut query = connection.prepare(part).unwrap();
            let mut rows = query.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let values: Vec<String> = (0..7)
                    .map(|column| format!("{:?}", row.get_ref(column).unwrap()))
                    .collect();
                found.insert(values.join(" "));
            }
        }
        // CHECK rules can only be found in the text the table was made with.
        let mut query = connection
            .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table'")
            .unwrap();
        let mut rows = query.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let (name, sql): (String, String) = (row.get(0).unwrap(), row.get(1).unwrap());
            for rule in sql.split("CHECK (").skip(1) {
                let rule = rule.split("))").next().unwrap();
                let words: Vec<&str> = rule.split_whitespace().collect();
                found.insert(format!("rule {name} {}", words.join(" ")));
            }
        }
        found
    }

    #[test]
    fn saved_paths_have_no_windows_prefix() {
        let plain = |path| plain_path(Path::new(path));
        assert_eq!(plain(r"\\?\C:\logs\a.jsonl"), r"C:\logs\a.jsonl");
        assert_eq!(plain(r"\\?\UNC\server\a.jsonl"), r"\\server\a.jsonl");
        assert_eq!(plain("/logs/a.jsonl"), "/logs/a.jsonl");
    }
}
