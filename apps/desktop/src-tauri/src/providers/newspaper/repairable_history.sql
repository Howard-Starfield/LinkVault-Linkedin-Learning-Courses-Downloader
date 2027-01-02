SELECT r.id AS run_id, s.id AS step_id
FROM workflow_runs r
JOIN workflow_steps s ON s.run_id = r.id AND s.step_type = 'newspaper_execute'
JOIN newspaper_jobs j ON j.id = r.id AND j.output_dir = r.output_root
WHERE r.state IN ('failed','succeeded_with_warnings')
  AND r.workflow_type = 'newspaper_download' AND r.provider = 'newspaper'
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
                  AND e.event_type = 'newspaper_reconciled')
