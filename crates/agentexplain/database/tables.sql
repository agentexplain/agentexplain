-- The tables in the local database, created the first time it is needed.
-- Dimensions describe things. Facts record what happened, one row per event.

-- Dimensions

-- build is normal or optimized. Optimized is much faster, so don't compare the
-- times of one with the other.
CREATE TABLE dim_command (
    command_key   INTEGER PRIMARY KEY,
    command_name  TEXT NOT NULL,
    app_version   TEXT NOT NULL,
    build         TEXT NOT NULL,
    UNIQUE (command_name, app_version, build)
);

CREATE TABLE dim_step (
    step_key   INTEGER PRIMARY KEY,
    step_name  TEXT NOT NULL UNIQUE
);

CREATE TABLE dim_agent (
    agent_key   INTEGER PRIMARY KEY,
    agent_name  TEXT NOT NULL UNIQUE
);

CREATE TABLE dim_session (
    session_key       INTEGER PRIMARY KEY,
    agent_key         INTEGER NOT NULL REFERENCES dim_agent (agent_key),
    agent_session_id  TEXT NOT NULL,
    UNIQUE (agent_key, agent_session_id)
);

CREATE TABLE dim_agent_log (
    agent_log_key  INTEGER PRIMARY KEY,
    agent_key      INTEGER NOT NULL REFERENCES dim_agent (agent_key),
    file_name      TEXT NOT NULL,
    file_path      TEXT NOT NULL,
    UNIQUE (agent_key, file_path)
);

-- A version such as 1.0|2.0 means it was one of them, but not which.
CREATE TABLE dim_agent_version (
    agent_version_key  INTEGER PRIMARY KEY,
    agent_key          INTEGER NOT NULL REFERENCES dim_agent (agent_key),
    agent_version      TEXT NOT NULL,
    UNIQUE (agent_key, agent_version)
);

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

-- Facts

-- duration_ms covers the whole run except saving the times themselves. It is
-- empty if the times couldn't be saved.
CREATE TABLE fact_run (
    run_id       INTEGER PRIMARY KEY,
    command_key  INTEGER NOT NULL REFERENCES dim_command (command_key),
    started_at   TEXT NOT NULL,
    duration_ms  INTEGER
);

CREATE TABLE fact_run_step (
    run_step_id  INTEGER PRIMARY KEY,
    run_id       INTEGER NOT NULL REFERENCES fact_run (run_id),
    step_key     INTEGER NOT NULL REFERENCES dim_step (step_key),
    duration_ms  INTEGER NOT NULL,
    UNIQUE (run_id, step_key)
);

-- session_key is empty if the log never names its session.
-- The file size and modified time are from just before the log was read.
-- Only part of a log is read if the rest was read before. read_from_byte and
-- read_to_byte say which part. sha256 is the hash of everything up to
-- read_to_byte, to check that it is still the same next time. resume_byte is
-- where to start then, and is empty if all of it must be read.
CREATE TABLE fact_log_read (
    log_read_id       INTEGER PRIMARY KEY,
    run_id            INTEGER NOT NULL REFERENCES fact_run (run_id),
    session_key       INTEGER REFERENCES dim_session (session_key),
    agent_log_key     INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    lines_read        INTEGER NOT NULL,
    file_size_bytes   INTEGER NOT NULL,
    file_modified_at  TEXT NOT NULL,
    read_from_byte    INTEGER NOT NULL,
    read_to_byte      INTEGER NOT NULL,
    resume_byte       INTEGER,
    sha256            TEXT NOT NULL,
    UNIQUE (run_id, agent_log_key)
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
