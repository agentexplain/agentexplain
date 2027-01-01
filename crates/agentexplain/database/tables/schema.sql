-- The record types and keys found in logs, for keeping the log schema up to date.

CREATE TABLE dim_record_type (
    record_type_key  INTEGER PRIMARY KEY,
    agent_key        INTEGER NOT NULL REFERENCES dim_agent (agent_key),
    record_type      TEXT NOT NULL,
    UNIQUE (agent_key, record_type)
);

-- One row for each key and type of value, such as text or number. in_schema is
-- 1 if the approved schema has it, and 0 if it is waiting to be approved.
-- approval_type is original load if the key came with the schema, or manual
-- approval if it was waiting and someone approved it. Only then is there a date.
CREATE TABLE dim_key (
    key_id           INTEGER PRIMARY KEY,
    record_type_key  INTEGER NOT NULL REFERENCES dim_record_type (record_type_key),
    key_path         TEXT NOT NULL,
    value_type       TEXT NOT NULL,
    in_schema        INTEGER NOT NULL DEFAULT 0 CHECK (in_schema IN (0, 1)),
    approval_type    TEXT CHECK (approval_type IN ('original load', 'manual approval')),
    approved_at      TEXT,
    UNIQUE (record_type_key, key_path, value_type)
);

-- records_added is the change since the log was last checked, so it can be
-- added up. It is negative if records moved to a different version.
CREATE TABLE fact_records_checked (
    records_checked_id  INTEGER PRIMARY KEY,
    run_id              INTEGER NOT NULL REFERENCES fact_run (run_id),
    session_key         INTEGER REFERENCES dim_session (session_key),
    agent_log_key       INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    agent_version_key   INTEGER NOT NULL REFERENCES dim_agent_version (agent_version_key),
    record_type_key     INTEGER NOT NULL REFERENCES dim_record_type (record_type_key),
    records_added       INTEGER NOT NULL,
    UNIQUE (run_id, agent_log_key, agent_version_key, record_type_key)
);

-- times_added works like records_added.
CREATE TABLE fact_keys_found (
    keys_found_id      INTEGER PRIMARY KEY,
    run_id             INTEGER NOT NULL REFERENCES fact_run (run_id),
    session_key        INTEGER REFERENCES dim_session (session_key),
    agent_log_key      INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    agent_version_key  INTEGER NOT NULL REFERENCES dim_agent_version (agent_version_key),
    key_id             INTEGER NOT NULL REFERENCES dim_key (key_id),
    times_added        INTEGER NOT NULL,
    UNIQUE (run_id, agent_log_key, agent_version_key, key_id)
);
