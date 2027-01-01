-- Lets fact_log_problem hold one more kind of problem, uncounted. SQLite can't
-- change a CHECK rule, so the table is made again and its rows are copied over.

-- It uses the table, so it has to go first. All views are made again afterward.
DROP VIEW IF EXISTS log_problems;

ALTER TABLE fact_log_problem RENAME TO old_log_problem;

CREATE TABLE fact_log_problem (
    log_problem_key  INTEGER PRIMARY KEY,
    run_id           INTEGER NOT NULL REFERENCES fact_run (run_id),
    agent_log_key    INTEGER NOT NULL REFERENCES dim_agent_log (agent_log_key),
    line_number      INTEGER NOT NULL,
    problem          TEXT NOT NULL
                     CHECK (problem IN ('unreadable', 'unfinished', 'incomplete', 'uncounted')),
    UNIQUE (agent_log_key, line_number)
);

INSERT INTO fact_log_problem (log_problem_key, run_id, agent_log_key, line_number, problem)
SELECT log_problem_key, run_id, agent_log_key, line_number, problem
FROM old_log_problem;

DROP TABLE old_log_problem;
