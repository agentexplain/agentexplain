-- Views show names in place of keys, for people to read. They hold no data, so
-- all of them are replaced whenever the tables change.

DROP VIEW IF EXISTS runs;
CREATE VIEW runs AS
SELECT r.run_id, r.started_at, c.command_name, c.app_version, c.build, r.duration_ms
FROM fact_run r
JOIN dim_command c ON c.command_key = r.command_key;

DROP VIEW IF EXISTS run_steps;
CREATE VIEW run_steps AS
SELECT r.run_id, r.started_at, r.command_name, r.app_version, r.build,
       s.step_name, f.duration_ms
FROM fact_run_step f
JOIN runs r     ON r.run_id = f.run_id
JOIN dim_step s ON s.step_key = f.step_key;

DROP VIEW IF EXISTS logs_read;
CREATE VIEW logs_read AS
SELECT r.run_id, r.started_at, r.command_name, a.agent_name, s.agent_session_id,
       l.file_name, l.file_path, f.lines_read, f.file_size_bytes, f.file_modified_at,
       f.read_from_byte, f.read_to_byte
FROM fact_log_read f
JOIN runs r             ON r.run_id = f.run_id
JOIN dim_agent_log l    ON l.agent_log_key = f.agent_log_key
JOIN dim_agent a        ON a.agent_key = l.agent_key
LEFT JOIN dim_session s ON s.session_key = f.session_key;

DROP VIEW IF EXISTS records_checked;
CREATE VIEW records_checked AS
SELECT r.run_id, r.started_at, r.command_name, a.agent_name, s.agent_session_id,
       l.file_name, v.agent_version, t.record_type, f.records_added
FROM fact_records_checked f
JOIN runs r              ON r.run_id = f.run_id
JOIN dim_agent_log l     ON l.agent_log_key = f.agent_log_key
JOIN dim_agent a         ON a.agent_key = l.agent_key
JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
JOIN dim_record_type t   ON t.record_type_key = f.record_type_key
LEFT JOIN dim_session s  ON s.session_key = f.session_key;

DROP VIEW IF EXISTS keys_found;
CREATE VIEW keys_found AS
SELECT r.run_id, r.started_at, r.command_name, a.agent_name, s.agent_session_id,
       l.file_name, v.agent_version, t.record_type, k.key_path, k.value_type,
       f.times_added
FROM fact_keys_found f
JOIN runs r              ON r.run_id = f.run_id
JOIN dim_agent_log l     ON l.agent_log_key = f.agent_log_key
JOIN dim_agent a         ON a.agent_key = l.agent_key
JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
JOIN dim_key k           ON k.key_id = f.key_id
JOIN dim_record_type t   ON t.record_type_key = k.record_type_key
LEFT JOIN dim_session s  ON s.session_key = f.session_key;

-- One row for each key and type of value: how often it was found, in how many
-- logs, and whether the approved schema has it.
DROP VIEW IF EXISTS key_status;
CREATE VIEW key_status AS
SELECT a.agent_name, t.record_type, k.key_path, k.value_type,
       CASE k.in_schema WHEN 1 THEN 'yes' ELSE 'no' END AS in_schema,
       k.approval_type, k.approved_at,
       COUNT(*) AS logs, SUM(f.times_found) AS times_found
FROM (
    SELECT key_id, agent_log_key, SUM(times_added) AS times_found
    FROM fact_keys_found
    GROUP BY key_id, agent_log_key
    HAVING SUM(times_added) > 0
) f
JOIN dim_key k         ON k.key_id = f.key_id
JOIN dim_record_type t ON t.record_type_key = k.record_type_key
JOIN dim_agent a       ON a.agent_key = t.agent_key
GROUP BY a.agent_name, t.record_type, k.key_path, k.value_type, k.in_schema,
         k.approval_type, k.approved_at;

DROP VIEW IF EXISTS responses;
CREATE VIEW responses AS
SELECT f.response_key, a.agent_name, s.agent_session_id, p.prompt_number, l.is_subagent,
       m.model_name, v.agent_version, f.requested_at, f.ended_at,
       f.input_tokens, f.output_tokens, f.cache_read_tokens, f.cache_write_5m_tokens,
       f.cache_write_1h_tokens, f.web_searches, f.is_fast_mode, f.is_us_only,
       f.cost_usd, c.checked_on AS prices_checked_on, f.run_id
FROM fact_response f
JOIN dim_session s       ON s.session_key = f.session_key
JOIN dim_agent a         ON a.agent_key = s.agent_key
JOIN dim_agent_log l     ON l.agent_log_key = f.agent_log_key
JOIN dim_agent_version v ON v.agent_version_key = f.agent_version_key
JOIN dim_model m         ON m.model_key = f.model_key
JOIN dim_price_list c    ON c.price_list_key = f.price_list_key
LEFT JOIN dim_prompt p   ON p.prompt_key = f.prompt_key;

DROP VIEW IF EXISTS tool_calls;
CREATE VIEW tool_calls AS
SELECT f.tool_call_key, a.agent_name, s.agent_session_id, p.prompt_number, l.is_subagent,
       f.ready_at, f.started_at, f.ended_at, f.run_id
FROM fact_tool_call f
JOIN dim_session s     ON s.session_key = f.session_key
JOIN dim_agent a       ON a.agent_key = s.agent_key
JOIN dim_agent_log l   ON l.agent_log_key = f.agent_log_key
LEFT JOIN dim_prompt p ON p.prompt_key = f.prompt_key;

DROP VIEW IF EXISTS log_problems;
CREATE VIEW log_problems AS
SELECT f.log_problem_key, a.agent_name, l.file_name, l.file_path, f.line_number, f.problem,
       f.run_id
FROM fact_log_problem f
JOIN dim_agent_log l ON l.agent_log_key = f.agent_log_key
JOIN dim_agent a     ON a.agent_key = l.agent_key;
