-- The executor may finish before optimization, or after the final job update.
-- Only close a batch once both queues agree that it has no outstanding work.
UPDATE newspaper_batches AS b
SET status = CASE WHEN EXISTS (
        SELECT 1 FROM newspaper_jobs WHERE batch_id = b.id
        AND status IN ('partial','failed','unavailable')
    ) THEN 'completed_with_warnings' ELSE 'completed' END,
    completed_at = COALESCE((SELECT MAX(completed_at) FROM newspaper_jobs WHERE batch_id = b.id), unixepoch()),
    updated_at = unixepoch()
WHERE b.status IN ('queued','active','scheduled')
  AND EXISTS (SELECT 1 FROM newspaper_jobs WHERE batch_id = b.id)
  AND NOT EXISTS (SELECT 1 FROM newspaper_jobs WHERE batch_id = b.id
                  AND status IN ('queued','active','optimizing'))
  AND NOT EXISTS (SELECT 1 FROM workflow_runs WHERE workflow_type = 'newspaper_download'
                  AND state IN ('queued','running','paused','retry_wait','cancelling')
                  AND (CASE WHEN json_valid(request_json) THEN json_extract(request_json, '$.batchId') END IS NULL
                  OR json_extract(request_json, '$.batchId') = b.id));
