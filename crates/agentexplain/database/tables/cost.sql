-- What sessions used, and what that would have cost.

CREATE TABLE dim_model (
    model_key   INTEGER PRIMARY KEY,
    model_name  TEXT NOT NULL UNIQUE
);

-- Which published prices a cost was worked out with.
CREATE TABLE dim_price_list (
    price_list_key  INTEGER PRIMARY KEY,
    provider        TEXT NOT NULL,
    checked_on      TEXT NOT NULL,
    UNIQUE (provider, checked_on)
);

-- prompt_number counts from 1 within a session. The prompt's text is never saved.
CREATE TABLE dim_prompt (
    prompt_key     INTEGER PRIMARY KEY,
    session_key    INTEGER NOT NULL REFERENCES dim_session (session_key),
    prompt_number  INTEGER NOT NULL,
    sent_at        TEXT NOT NULL,
    is_canceled    INTEGER NOT NULL CHECK (is_canceled IN (0, 1)),
    UNIQUE (session_key, prompt_number)
);

-- run_id is the run that last changed the row: a response can still be in
-- progress when it is first read. cost_usd is what it would have cost at API
-- rates, and stays as it was when prices change later. It is empty if there was
-- no price. prompt_key and the times are empty if they aren't known.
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

-- Times are empty if they aren't known. ready_at is when the response asked for
-- the tool, which can be long before it started.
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

-- Lines that may hide a cost. unreadable: it can't be read. unfinished: the same,
-- but it was the last line, so it may still have been being written. incomplete:
-- a response without something its cost depends on. uncounted: the first response
-- in the log with something new among its tokens.
CREATE TABLE fact_log_problem (
    log_problem_key  INTEGER PRIMARY KEY,
    run_id           INTEGER NOT NULL REFERENCES fact_run (run_id),
    agent_log_key    INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    line_number      INTEGER NOT NULL,
    problem          TEXT NOT NULL
                     CHECK (problem IN ('unreadable', 'unfinished', 'incomplete', 'uncounted')),
    UNIQUE (agent_log_key, line_number)
);
