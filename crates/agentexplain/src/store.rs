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
use schema_checker::shape::Shape;
use schema_checker::versions::label;

use crate::timing::Timing;

/// Goes up by one each time the tables change.
const DATABASE_VERSION: i64 = 1;

const CREATE_TABLES: &str = include_str!("../database/tables.sql");
const CREATE_VIEWS: &str = include_str!("../database/views.sql");

/// The optimized build is the one made with `--release`.
const BUILD: &str = if cfg!(debug_assertions) {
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
    pub file: &'a FileDetails,
    pub shape: &'a Shape,
}

pub struct Store {
    connection: Connection,
}

impl Store {
    /// Opens the database, and creates it the first time.
    pub fn open() -> Result<Store, Box<dyn Error>> {
        let path = database_path()?;
        let is_new = !path.exists();
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let store = Store::prepare(Connection::open(&path)?)?;
        if is_new {
            eprintln!(
                "\nagentexplain is ready to remember.\n\n\
                 What it saves from your sessions lives in one file, on your machine:\n\
                 {}\n\n\
                 It's yours. Nothing leaves without your say-so.\n",
                path.display()
            );
        }
        Ok(store)
    }

    fn prepare(mut connection: Connection) -> Result<Store, Box<dyn Error>> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > DATABASE_VERSION {
            return Err("the database is from a newer version of agentexplain".into());
        }
        if version == 0 {
            let transaction = connection.transaction()?;
            transaction.execute_batch(CREATE_TABLES)?;
            transaction.execute_batch(CREATE_VIEWS)?;
            transaction.pragma_update(None, "user_version", DATABASE_VERSION)?;
            transaction.commit()?;
        }
        Ok(Store { connection })
    }

    /// Saves the run and every log it read, or nothing if any part fails.
    /// If the logs were compared with an approved schema, this also saves the
    /// records and keys found in them. Returns the run's ID.
    pub fn save(
        &mut self,
        command: &str,
        started_at: SystemTime,
        logs: &[LogRead],
        approved: Option<&Schema>,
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
        for log in logs {
            let keys = save_log(&transaction, run_id, log)?;
            if approved.is_some() {
                save_counts_added(&transaction, &keys, log.shape)?;
            }
        }
        if let Some(schema) = approved {
            update_in_schema(&transaction, schema)?;
        }
        transaction.commit()?;
        Ok(run_id)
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

/// Which log is being saved, in which run.
struct LogKeys {
    run: i64,
    agent: i64,
    session: Option<i64>,
    log: i64,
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
    let log_key: i64 = transaction.query_row(
        "INSERT INTO dim_agent_log (agent_key, file_name, file_path) VALUES (?1, ?2, ?3)
         ON CONFLICT (agent_key, file_path) DO UPDATE SET file_path = excluded.file_path
         RETURNING agent_log_key",
        params![agent, file_name, plain_path(log.path)],
        |row| row.get(0),
    )?;

    transaction.execute(
        "INSERT INTO fact_log_read
             (run_id, session_key, agent_log_key, lines_read, file_size_bytes, file_modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%dT%H:%M:%SZ', ?6, 'unixepoch'))",
        params![
            run_id,
            session,
            log_key,
            i64::try_from(log.shape.line_count)?,
            i64::try_from(log.file.size_bytes)?,
            unix_seconds(log.file.modified_at)?
        ],
    )?;
    Ok(LogKeys {
        run: run_id,
        agent,
        session,
        log: log_key,
    })
}

/// Saves how the counts for one log changed since it was last checked.
fn save_counts_added(
    transaction: &Transaction,
    keys: &LogKeys,
    shape: &Shape,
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
        let version_key: i64 = transaction.query_row(
            "INSERT INTO dim_agent_version (agent_key, agent_version) VALUES (?1, ?2)
             ON CONFLICT (agent_key, agent_version)
             DO UPDATE SET agent_version = excluded.agent_version
             RETURNING agent_version_key",
            params![keys.agent, label(&group_key.versions)],
            |row| row.get(0),
        )?;
        let record_type_key: i64 = transaction.query_row(
            "INSERT INTO dim_record_type (agent_key, record_type) VALUES (?1, ?2)
             ON CONFLICT (agent_key, record_type)
             DO UPDATE SET record_type = excluded.record_type
             RETURNING record_type_key",
            params![keys.agent, group_key.type_label()],
            |row| row.get(0),
        )?;
        let count = i64::try_from(group.record_count)?;
        records.insert((version_key, record_type_key), count);

        for (path, types) in &group.fields {
            for (value_type, count) in types {
                let key_id: i64 = add_key
                    .query_row(params![record_type_key, path, value_type], |row| row.get(0))?;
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
    let mut saved = transaction.prepare(select_saved)?;
    let mut rows = saved.query([keys.log])?;
    while let Some(row) = rows.next()? {
        let already_saved: i64 = row.get(2)?;
        *counts.entry((row.get(0)?, row.get(1)?)).or_default() -= already_saved;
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

/// Marks which keys the approved schema has. This covers every key ever found,
/// not only those in the logs just read.
fn update_in_schema(transaction: &Transaction, schema: &Schema) -> Result<(), Box<dyn Error>> {
    let mut keys = transaction.prepare(
        "SELECT k.key_id, t.record_type, k.key_path, k.value_type
         FROM dim_key k
         JOIN dim_record_type t ON t.record_type_key = k.record_type_key
         JOIN dim_agent a       ON a.agent_key = t.agent_key
         WHERE a.agent_name = ?1",
    )?;
    let mut update = transaction.prepare("UPDATE dim_key SET in_schema = ?1 WHERE key_id = ?2")?;
    let mut rows = keys.query([&schema.agent])?;
    let mut statuses: Vec<(bool, i64)> = Vec::new();
    while let Some(row) = rows.next()? {
        let (record_type, path, value_type): (String, String, String) =
            (row.get(1)?, row.get(2)?, row.get(3)?);
        let approved = schema.record_types.get(&record_type);
        let key = approved.and_then(|keys| keys.get(&path));
        let in_schema = key.is_some_and(|key| key.types.contains(&value_type));
        statuses.push((in_schema, row.get(0)?));
    }
    for (in_schema, key_id) in statuses {
        update.execute(params![in_schema, key_id])?;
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
    use schema_checker::shape::read_shape;
    use schema_checker::versions::read_versions;

    #[test]
    fn checking_a_growing_log_again_adds_only_what_is_new() {
        let mut store = Store::prepare(Connection::open_in_memory().unwrap()).unwrap();
        let first = r#"{"type":"user","version":"1.0"}
{"type":"mode"}"#;
        // The new line shows that "mode" could be from either version.
        let grown = format!(
            "{first}\n{}",
            r#"{"type":"user","version":"2.0","brandNew":1}"#
        );

        let mut approved = schema::claude_code().unwrap();

        // The last check finds nothing new.
        for log in [first, &grown, &grown] {
            let versions = read_versions(log.as_bytes()).unwrap();
            let shape = read_shape(log.as_bytes(), &versions, &Names::AsWritten).unwrap();
            let log = LogRead {
                agent: "claude-code",
                path: Path::new("logs/a.jsonl"),
                file: &FileDetails {
                    size_bytes: 1,
                    modified_at: SystemTime::now(),
                },
                shape: &shape,
            };
            let now = SystemTime::now();
            store
                .save("draft-schema", now, &[log], Some(&approved))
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

        let status = "SELECT key_path || ' ' || in_schema || ' ' || times_found
                      FROM key_status WHERE record_type = 'user' ORDER BY key_path";
        assert_eq!(
            lines(&store, status),
            ["brandNew no 1", "type yes 2", "version yes 2"]
        );

        // Approving a key updates it, even in a run that reads no logs.
        let key = Key {
            types: BTreeSet::from(["number".to_string()]),
            required: None,
            first_seen: Vec::new(),
            last_seen: None,
        };
        let user_keys = approved.record_types.get_mut("user").unwrap();
        user_keys.insert("brandNew".to_string(), key);
        let now = SystemTime::now();
        store
            .save("draft-schema", now, &[], Some(&approved))
            .unwrap();
        assert_eq!(lines(&store, status)[0], "brandNew yes 1");
        assert_eq!(
            lines(&store, "SELECT 'runs ' || COUNT(*) FROM runs"),
            ["runs 4"]
        );
    }

    fn lines(store: &Store, query: &str) -> Vec<String> {
        let mut query = store.connection.prepare(query).unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(|line| line.unwrap()).collect()
    }

    #[test]
    fn saved_paths_have_no_windows_prefix() {
        let plain = |path| plain_path(Path::new(path));
        assert_eq!(plain(r"\\?\C:\logs\a.jsonl"), r"C:\logs\a.jsonl");
        assert_eq!(plain(r"\\?\UNC\server\a.jsonl"), r"\\server\a.jsonl");
        assert_eq!(plain("/logs/a.jsonl"), "/logs/a.jsonl");
    }
}
