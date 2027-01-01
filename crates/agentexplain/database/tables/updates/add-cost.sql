-- Adds the tables in cost.sql, and is_subagent to dim_agent_log.

ALTER TABLE dim_agent_log
    ADD COLUMN is_subagent INTEGER NOT NULL DEFAULT 0 CHECK (is_subagent IN (0, 1));

UPDATE dim_agent_log
SET is_subagent = 1
WHERE replace(file_path, '\', '/') LIKE '%/subagents/%';

CREATE TABLE dim_model (
    model_key   INTEGER PRIMARY KEY,
    model_name  TEXT NOT NULL UNIQUE
);

CREATE TABLE dim_price_list (
    price_list_key  INTEGER PRIMARY KEY,
    provider        TEXT NOT NULL,
    checked_on      TEXT NOT NULL,
    UNIQUE (provider, checked_on)
);

CREATE TABLE dim_prompt (
    prompt_key     INTEGER PRIMARY KEY,
    session_key    INTEGER NOT NULL REFERENCES dim_session (session_key),
    prompt_number  INTEGER NOT NULL,
    sent_at        TEXT NOT NULL,
    is_canceled    INTEGER NOT NULL CHECK (is_canceled IN (0, 1)),
    UNIQUE (session_key, prompt_number)
);

CREATE TABLE fact_response (
    response_key           INTEGER PRIMARY KEY,
    run_id                 INTEGER NOT NULL REFERENCES fact_run (run_id),
    session_key            INTEGER NOT NULL REFERENCES dim_session (session_key),
    agent_log_key          INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    agent_version_key      INTEGER NOT NULL REFERENCES dim_agent_version (agent_version_key),
    prompt_key             INTEGER REFERENCES dim_prompt (prompt_key),
    model_key              INTEGER NOT NULL REFERENCES dim_model (model_key),
    price_list_key         INTEGER NOT NULL REFERENCES dim_price_list (price_list_key),
    agent_response_id      TEXT NOT NULL,
    requested_at           TEXT,
    ended_at               TEXT,
    input_tokens           INTEGER NOT NULL,
    output_tokens          INTEGER NOT NULL,
    cache_read_tokens      INTEGER NOT NULL,
    cache_write_5m_tokens  INTEGER NOT NULL,
    cache_write_1h_tokens  INTEGER NOT NULL,
    web_searches           INTEGER NOT NULL,
    is_fast_mode           INTEGER NOT NULL CHECK (is_fast_mode IN (0, 1)),
    is_us_only             INTEGER NOT NULL CHECK (is_us_only IN (0, 1)),
    cost_usd               REAL,
    UNIQUE (agent_log_key, agent_response_id)
);

CREATE TABLE fact_tool_call (
    tool_call_key       INTEGER PRIMARY KEY,
    run_id              INTEGER NOT NULL REFERENCES fact_run (run_id),
    session_key         INTEGER NOT NULL REFERENCES dim_session (session_key),
    agent_log_key       INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    prompt_key          INTEGER REFERENCES dim_prompt (prompt_key),
    agent_tool_call_id  TEXT NOT NULL,
    ready_at            TEXT,
    started_at          TEXT,
    ended_at            TEXT,
    UNIQUE (agent_log_key, agent_tool_call_id)
);

CREATE TABLE fact_log_problem (
    log_problem_key  INTEGER PRIMARY KEY,
    run_id           INTEGER NOT NULL REFERENCES fact_run (run_id),
    agent_log_key    INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    line_number      INTEGER NOT NULL,
    problem          TEXT NOT NULL CHECK (problem IN ('unreadable', 'unfinished', 'incomplete')),
    UNIQUE (agent_log_key, line_number)
);
