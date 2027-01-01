//! Finds the key of a row in a dimension, and adds the row if it is new. Most
//! rows of a run share a few of these, so each is only looked up once.

use std::collections::BTreeMap;
use std::error::Error;

use rusqlite::{Transaction, params};

/// What one run has looked up so far.
#[derive(Default)]
pub struct KnownKeys {
    versions: BTreeMap<(i64, String), i64>,
    record_types: BTreeMap<(i64, String), i64>,
    models: BTreeMap<String, i64>,
    price_lists: BTreeMap<(String, String), i64>,
    prompts: BTreeMap<(i64, usize), i64>,
}

// Updating a row to what it already says makes SQLite return its key, whether
// the row is new or not.
impl KnownKeys {
    pub fn version(
        &mut self,
        transaction: &Transaction,
        agent: i64,
        version: String,
    ) -> Result<i64, rusqlite::Error> {
        remember(&mut self.versions, (agent, version), |(agent, version)| {
            transaction.query_row(
                "INSERT INTO dim_agent_version (agent_key, agent_version) VALUES (?1, ?2)
                 ON CONFLICT (agent_key, agent_version)
                 DO UPDATE SET agent_version = excluded.agent_version
                 RETURNING agent_version_key",
                params![agent, version],
                |row| row.get(0),
            )
        })
    }

    pub fn record_type(
        &mut self,
        transaction: &Transaction,
        agent: i64,
        name: String,
    ) -> Result<i64, rusqlite::Error> {
        remember(&mut self.record_types, (agent, name), |(agent, name)| {
            transaction.query_row(
                "INSERT INTO dim_record_type (agent_key, record_type) VALUES (?1, ?2)
                 ON CONFLICT (agent_key, record_type)
                 DO UPDATE SET record_type = excluded.record_type
                 RETURNING record_type_key",
                params![agent, name],
                |row| row.get(0),
            )
        })
    }

    pub fn model(
        &mut self,
        transaction: &Transaction,
        name: String,
    ) -> Result<i64, rusqlite::Error> {
        remember(&mut self.models, name, |name| {
            transaction.query_row(
                "INSERT INTO dim_model (model_name) VALUES (?1)
                 ON CONFLICT (model_name) DO UPDATE SET model_name = excluded.model_name
                 RETURNING model_key",
                [name],
                |row| row.get(0),
            )
        })
    }

    pub fn price_list(
        &mut self,
        transaction: &Transaction,
        provider: &str,
        checked_on: &str,
    ) -> Result<i64, rusqlite::Error> {
        let list = (provider.to_string(), checked_on.to_string());
        remember(&mut self.price_lists, list, |(provider, checked_on)| {
            transaction.query_row(
                "INSERT INTO dim_price_list (provider, checked_on) VALUES (?1, ?2)
                 ON CONFLICT (provider, checked_on)
                 DO UPDATE SET checked_on = excluded.checked_on
                 RETURNING price_list_key",
                [provider, checked_on],
                |row| row.get(0),
            )
        })
    }

    /// Prompts are saved before anything that refers to them, so this only finds.
    pub fn prompt(
        &mut self,
        transaction: &Transaction,
        session: i64,
        position: Option<usize>,
    ) -> Result<Option<i64>, Box<dyn Error>> {
        let Some(position) = position else {
            return Ok(None);
        };
        let number = prompt_number(position)?;
        let key = remember(&mut self.prompts, (session, position), |(session, _)| {
            transaction.query_row(
                "SELECT prompt_key FROM dim_prompt WHERE session_key = ?1 AND prompt_number = ?2",
                params![session, number],
                |row| row.get(0),
            )
        })?;
        Ok(Some(key))
    }
}

fn remember<Name: Ord>(
    known: &mut BTreeMap<Name, i64>,
    name: Name,
    look_up: impl FnOnce(&Name) -> Result<i64, rusqlite::Error>,
) -> Result<i64, rusqlite::Error> {
    if let Some(key) = known.get(&name) {
        return Ok(*key);
    }
    let key = look_up(&name)?;
    known.insert(name, key);
    Ok(key)
}

/// Prompts are numbered from 1 for people, and from 0 in the code.
pub fn prompt_number(position: usize) -> Result<i64, Box<dyn Error>> {
    Ok(i64::try_from(position)? + 1)
}
