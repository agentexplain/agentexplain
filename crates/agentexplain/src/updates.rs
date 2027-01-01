//! Creates the database, and brings an existing one up to date without losing
//! what is in it. This knows nothing about our tables. It is given them.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, TransactionBehavior};

/// SQL scripts, in the order they run.
pub struct Design<'a> {
    /// What the tables look like now. Only a new database runs these.
    pub tables: &'a [&'a str],
    /// What changed since the first version, oldest first. An existing database
    /// runs the ones it hasn't had, however many that is. Once released, never
    /// edit, move or remove one.
    pub updates: &'a [&'a str],
    /// Run after any change. Views hold no data, so they are simply replaced.
    pub views: &'a str,
}

impl Design<'_> {
    /// The first version is 1, and each update adds one.
    fn newest_version(&self) -> usize {
        self.updates.len() + 1
    }
}

/// Either all of it works, or nothing changes. If the database already has
/// something in it, a copy is saved beside it first.
pub fn bring_up_to_date(
    connection: &mut Connection,
    path: &Path,
    design: &Design,
) -> Result<(), Box<dyn Error>> {
    let newest = design.newest_version();
    let version = version_of(connection)?;
    if version > newest {
        return Err("the database is from a newer version of agentexplain".into());
    }
    // Almost every run ends here, after reading one number.
    if version == newest {
        return Ok(());
    }

    let copy = if version > 0 {
        Some(save_copy(connection, path)?)
    } else {
        None
    };
    // SQLite can't rebuild a table that others refer to while this is on. The
    // references are checked at the end instead.
    connection.pragma_update(None, "foreign_keys", false)?;
    let result = run(connection, design);
    connection.pragma_update(None, "foreign_keys", true)?;
    result.map_err(|error| match copy {
        Some(copy) => format!(
            "the database couldn't be updated, so it was left as it was. \
             There is also a copy at {}. The problem: {error}",
            copy.display()
        )
        .into(),
        None => error,
    })
}

fn run(connection: &mut Connection, design: &Design) -> Result<(), Box<dyn Error>> {
    // Taking the lock first means two runs can't do this at the same time. The
    // version is read again, in case another run finished while this one waited.
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let missing = match version_of(&transaction)? {
        0 => design.tables,
        version => design.updates.get(version - 1..).unwrap_or_default(),
    };
    for script in missing {
        transaction.execute_batch(script)?;
    }
    transaction.execute_batch(design.views)?;
    let has_broken_reference = transaction
        .prepare("PRAGMA foreign_key_check")?
        .exists([])?;
    if has_broken_reference {
        return Err("a row refers to another row that isn't there".into());
    }
    let newest = i64::try_from(design.newest_version())?;
    transaction.pragma_update(None, "user_version", newest)?;
    transaction.commit()?;
    Ok(())
}

/// 0 for a database with nothing in it yet.
fn version_of(connection: &Connection) -> Result<usize, Box<dyn Error>> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(usize::try_from(version)?)
}

/// Keeps one copy, from before the latest update. The old copy is only replaced
/// once the new one is complete.
fn save_copy(connection: &Connection, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let copy = path.with_extension("before-update.db");
    let unfinished = path.with_extension("before-update.unfinished");
    if unfinished.exists() {
        fs::remove_file(&unfinished)?;
    }
    connection.execute("VACUUM INTO ?1", [unfinished.to_string_lossy()])?;
    fs::rename(&unfinished, &copy)?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process;

    const FIRST: &str = "CREATE TABLE fruit (id INTEGER PRIMARY KEY, name TEXT);
                         CREATE TABLE basket (fruit_id INTEGER REFERENCES fruit (id));";
    const ADD_COLOR: &str = "ALTER TABLE fruit ADD COLUMN color TEXT NOT NULL DEFAULT 'green';";
    const ADD_SHOPS: &str = "CREATE TABLE shop (id INTEGER PRIMARY KEY, city TEXT);";
    const ADD_OWNER: &str = "ALTER TABLE shop ADD COLUMN owner TEXT;";
    const VIEWS: &str = "DROP VIEW IF EXISTS names;
                         CREATE VIEW names AS SELECT name FROM fruit;";

    /// An empty folder of its own for each test, removed when the test ends.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let folder = env::temp_dir().join(format!("agentexplain-{name}-{}", process::id()));
            fs::create_dir_all(&folder).unwrap();
            Folder(folder)
        }

        fn database(&self) -> PathBuf {
            self.0.join("test.db")
        }

        fn copy(&self) -> PathBuf {
            self.0.join("test.before-update.db")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn open(path: &Path, updates: &[&str]) -> Result<Connection, Box<dyn Error>> {
        let mut connection = Connection::open(path)?;
        let design = Design {
            tables: &[FIRST],
            updates,
            views: VIEWS,
        };
        bring_up_to_date(&mut connection, path, &design)?;
        Ok(connection)
    }

    /// A database from the first version, with something in it.
    fn first_version(path: &Path) {
        let first = open(path, &[]).unwrap();
        first
            .execute("INSERT INTO fruit (name) VALUES ('apple')", [])
            .unwrap();
    }

    fn text(path: &Path, query: &str) -> String {
        let connection = Connection::open(path).unwrap();
        connection.query_row(query, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_database_several_versions_behind_gets_every_update() {
        let folder = Folder::new("update");
        let path = folder.database();
        first_version(&path);
        assert!(!folder.copy().exists(), "a new database needs no copy");

        // A new column, a whole new table, and a change to that new table.
        let updates = [ADD_COLOR, ADD_SHOPS, ADD_OWNER];
        drop(open(&path, &updates).unwrap());
        assert_eq!(text(&path, "SELECT name || color FROM fruit"), "applegreen");
        assert_eq!(text(&path, "SELECT name FROM names"), "apple");
        let shop = "SELECT group_concat(name) FROM pragma_table_info('shop')";
        assert_eq!(text(&path, shop), "id,city,owner");
        assert_eq!(version(&path), 4);
        // The copy is the database as it was.
        assert_eq!(text(&folder.copy(), "SELECT name FROM fruit"), "apple");
        assert_eq!(version(&folder.copy()), 1);

        // Nothing is missing now, so nothing runs and no copy is made.
        fs::remove_file(folder.copy()).unwrap();
        drop(open(&path, &updates).unwrap());
        assert!(!folder.copy().exists());

        assert!(open(&path, &[ADD_COLOR]).is_err(), "it is too new for this");
    }

    #[test]
    fn a_failed_update_changes_nothing() {
        let folder = Folder::new("failed-update");
        let path = folder.database();
        first_version(&path);

        // Each works at first and then fails: one in its SQL, and one by leaving
        // a row that refers to nothing.
        let mistake = "DELETE FROM fruit; CREATE TABLE oops (";
        let broken_reference = "INSERT INTO basket VALUES (99);";
        for script in [mistake, broken_reference] {
            let error = open(&path, &[ADD_COLOR, script]).err().unwrap();
            assert!(error.to_string().contains("left as it was"), "{error}");
            assert_eq!(text(&path, "SELECT name FROM fruit"), "apple");
            assert_eq!(version(&path), 1);
            let columns = "SELECT group_concat(name) FROM pragma_table_info('fruit')";
            assert_eq!(text(&path, columns), "id,name");
        }
    }

    fn version(path: &Path) -> usize {
        version_of(&Connection::open(path).unwrap()).unwrap()
    }
}
