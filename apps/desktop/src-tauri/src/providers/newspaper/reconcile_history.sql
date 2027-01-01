-- Caller holds the database writer transaction. Keep the original events,
-- including lease expiry and restart failures, alongside the corrected outcome.
CREATE TEMP TABLE newspaper_repairs AS
SELECT r.id AS run_id, s.id AS step_id
FROM workflow_runs r
JOIN workflow_steps s ON s.run_id = r.id AND s.step_type = 'newspaper_execute'
JOIN newspaper_jobs j ON j.id = r.id AND j.output_dir = r.output_root
WHERE r.workflow_type = 'newspaper_download' AND r.provider = 'newspaper'
  AND j.status = 'completed' AND j.completed_at IS NOT NULL
  AND j.page_count > 0 AND j.completed_count = j.page_count AND j.failed_count = 0
  AND j.warning IS NULL AND j.paused = 0
  AND (SELECT COUNT(*) FROM newspaper_pages WHERE job_id = j.id AND status = 'completed') = j.page_count
  AND (SELECT COUNT(*) FROM workflow_steps WHERE run_id = r.id) = 1
  AND ((r.state = 'failed' AND s.state = 'failed' AND r.error_message IN
        ('Newspaper download finished with status optimizing',
         'Interrupted by an application restart', 'Workflow lease expired'))
       OR (r.state = 'succeeded_with_warnings' AND s.state = 'succeeded'
           AND EXISTS (SELECT 1 FROM workflow_events e WHERE e.run_id = r.id
                       AND e.event_type = 'run_succeeded'
                       AND json_extract(CASE WHEN json_valid(e.payload_json) THEN e.payload_json END, '$.status') = 'awaiting_release')))
  AND NOT EXISTS (SELECT 1 FROM workflow_events e WHERE e.run_id = r.id
                  AND e.event_type = 'newspaper_reconciled');

INSERT INTO workflow_events (run_id, step_id, sequence, event_type, payload_json, created_at)
SELECT r.id, s.id, (SELECT COALESCE(MAX(sequence), 0) + 1 FROM workflow_events WHERE run_id = r.id),
       'newspaper_reconciled',
       json_object('previousState', r.state, 'previousError', r.error_message,
                   'previousStepState', s.state, 'previousStepError', s.error_message,
                   'completedAt', j.completed_at, 'pages', j.page_count),
       unixepoch()
FROM newspaper_repairs x
JOIN workflow_runs r ON x.run_id = r.id
JOIN workflow_steps s ON x.step_id = s.id
JOIN newspaper_jobs j ON j.id = r.id;

UPDATE workflow_steps SET state = 'succeeded', error_message = NULL, updated_at = unixepoch()
WHERE state = 'failed' AND id IN (
    SELECT step_id FROM newspaper_repairs
);

UPDATE workflow_runs SET state = 'succeeded', error_message = NULL, updated_at = unixepoch(),
    completed_at = (SELECT completed_at FROM newspaper_jobs WHERE id = workflow_runs.id)
WHERE state IN ('failed', 'succeeded_with_warnings') AND id IN (
    SELECT run_id FROM newspaper_repairs
);

DROP TABLE temp.newspaper_repairs;

-- Never remove a batch referenced by a scheduled or unmaterialized workflow.
DELETE FROM newspaper_batches
WHERE status IN ('completed','queued') AND scheduled_at IS NULL
  AND NOT EXISTS (SELECT 1 FROM newspaper_jobs WHERE batch_id = newspaper_batches.id)
  AND NOT EXISTS (SELECT 1 FROM newspaper_events WHERE batch_id = newspaper_batches.id)
  AND NOT EXISTS (SELECT 1 FROM workflow_runs WHERE workflow_type = 'newspaper_download'
                  AND (CASE WHEN json_valid(request_json) THEN json_extract(request_json, '$.batchId') END IS NULL
                  OR json_extract(request_json, '$.batchId') = newspaper_batches.id));
