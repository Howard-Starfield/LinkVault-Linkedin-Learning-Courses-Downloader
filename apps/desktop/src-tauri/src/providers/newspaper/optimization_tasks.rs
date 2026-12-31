//! Durable page-level optimization task state and crash reconciliation.

use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use rusqlite::{params, Connection, OptionalExtension, Result, Transaction, TransactionBehavior};

pub(super) const MAX_ATTEMPTS: u32 = 3;
const LEASE_SECONDS: i64 = 120;

#[derive(Debug, Clone)]
pub(super) struct ClaimedTask {
    pub page_id: String,
    pub source_path: PathBuf,
    pub attempts: u32,
    lease_owner: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FailureDisposition {
    RetryScheduled,
    Failed,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ReconcileStats {
    pub exhausted: Vec<String>,
    pub reset_leases: usize,
    pub adopted_outputs: usize,
    pub removed_parts: usize,
    pub removed_originals: usize,
}

pub(super) fn ensure_all(connection: &Connection, updated_at: i64) -> Result<usize> {
    let job_ids = connection
        .prepare(
            "SELECT DISTINCT p.job_id
             FROM newspaper_pages p
             JOIN newspaper_jobs j ON j.id = p.job_id
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE b.optimize_images = 1
               AND p.status = 'completed'
               AND p.original_path IS NOT NULL",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    let mut inserted = 0;
    for job_id in job_ids {
        inserted += ensure_for_job(connection, &job_id, updated_at)?;
    }
    Ok(inserted)
}

pub(super) fn ensure_for_job(
    connection: &Connection,
    job_id: &str,
    updated_at: i64,
) -> Result<usize> {
    // Schema backfill can already be inside the initialization transaction.
    let prepared = prepare_for_job(connection, job_id)?;
    let tx = connection
        .is_autocommit()
        .then(|| connection.unchecked_transaction())
        .transpose()?;
    let count = prepared
        .apply(connection, updated_at)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(count)
}

#[derive(PartialEq)]
struct Page {
    id: String,
    source: String,
    optimized: Option<String>,
    checksum: Option<String>,
    original_bytes: Option<i64>,
    final_bytes: Option<i64>,
    media_version: i64,
}

fn pages_for_job(connection: &Connection, job_id: &str) -> Result<Vec<Page>> {
    let mut statement = connection.prepare(
        "SELECT id, original_path, optimized_path, checksum, original_bytes, final_bytes, media_version
         FROM newspaper_pages WHERE job_id = ?1 AND status = 'completed'
           AND original_path IS NOT NULL ORDER BY id",
    )?;
    let rows = statement.query_map([job_id], |row| {
        Ok(Page {
            id: row.get(0)?,
            source: row.get(1)?,
            optimized: row.get(2)?,
            checksum: row.get(3)?,
            original_bytes: row.get(4)?,
            final_bytes: row.get(5)?,
            media_version: row.get(6)?,
        })
    })?;
    rows.collect()
}

pub(super) struct PreparedTasks {
    job_id: String,
    pages: Vec<Page>,
    identities: Vec<(Option<i64>, Option<i64>)>,
}

// Finish the query before touching files. A slow folder must not occupy the writer.
pub(super) fn prepare_for_job(connection: &Connection, job_id: &str) -> Result<PreparedTasks> {
    let pages = pages_for_job(connection, job_id)?;
    let identities = pages
        .iter()
        .map(|page| source_identity(Path::new(&page.source)))
        .collect();
    Ok(PreparedTasks {
        job_id: job_id.to_owned(),
        pages,
        identities,
    })
}

impl PreparedTasks {
    /// Called inside one transaction. Discard stale input before touching any task.
    pub(super) fn apply(self, connection: &Connection, updated_at: i64) -> Result<Option<usize>> {
        if pages_for_job(connection, &self.job_id)? != self.pages {
            return Ok(None);
        }
        let mut inserted = 0;
        for (page, identity) in self.pages.into_iter().zip(self.identities) {
            inserted += usize::from(ensure_page(
                connection,
                &self.job_id,
                page,
                identity,
                updated_at,
            )?);
        }
        Ok(Some(inserted))
    }
}

fn ensure_page(
    connection: &Connection,
    job_id: &str,
    page: Page,
    (source_size, source_modified_at): (Option<i64>, Option<i64>),
    updated_at: i64,
) -> Result<bool> {
    let Page {
        id: page_id,
        source,
        optimized,
        checksum,
        original_bytes,
        final_bytes,
        ..
    } = page;
    let source_path = Path::new(&source);
    let output_path = intended_output_path(source_path);
    let desired_status = match optimized.as_deref() {
        Some(path) if paths_equal(Path::new(path), source_path) => "kept_original",
        Some(_) => "succeeded",
        None => "pending",
    };
    let existing = connection
        .query_row(
            "SELECT status, source_checksum, source_size, source_modified_at
             FROM newspaper_optimization_tasks WHERE page_id = ?1",
            params![page_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;

    if let Some((existing_status, existing_checksum, existing_size, existing_modified_at)) =
        existing
    {
        let source_changed = existing_checksum != checksum
            || existing_size != source_size
            || existing_modified_at != source_modified_at;
        let reset_failed = existing_status == "failed" && source_changed && optimized.is_none();
        let terminal_page = desired_status != "pending";
        connection.execute(
            "UPDATE newspaper_optimization_tasks
             SET job_id = ?2,
                 status = CASE
                     WHEN ?3 = 1 THEN ?4
                     WHEN ?5 = 1 THEN 'pending'
                     ELSE status
                 END,
                 attempts = CASE WHEN ?5 = 1 THEN 0 ELSE attempts END,
                 lease_owner = CASE WHEN ?3 = 1 OR ?5 = 1 THEN NULL ELSE lease_owner END,
                 lease_expires_at = CASE WHEN ?3 = 1 OR ?5 = 1 THEN NULL ELSE lease_expires_at END,
                 retry_at = CASE WHEN ?3 = 1 OR ?5 = 1 THEN NULL ELSE retry_at END,
                 recovered = CASE WHEN ?5 = 1 THEN 0 ELSE recovered END,
                 completed_at = CASE WHEN ?3 = 1 THEN ?6 WHEN ?5 = 1 THEN NULL ELSE completed_at END,
                 source_path = ?7,
                 source_size = ?8,
                 source_modified_at = ?9,
                 source_checksum = ?10,
                 output_path = ?11,
                 source_bytes = COALESCE(?12, source_bytes),
                 output_bytes = CASE WHEN ?3 = 1 THEN COALESCE(?13, output_bytes) ELSE output_bytes END,
                 updated_at = ?6
             WHERE page_id = ?1 AND status != 'running'
               AND (job_id IS NOT ?2 OR source_path IS NOT ?7 OR source_size IS NOT ?8
                    OR source_modified_at IS NOT ?9 OR source_checksum IS NOT ?10
                    OR output_path IS NOT ?11 OR (?12 IS NOT NULL AND source_bytes IS NOT ?12)
                    OR ?5 OR (?3 AND (status IS NOT ?4 OR completed_at IS NULL
                        OR lease_owner IS NOT NULL OR lease_expires_at IS NOT NULL
                        OR retry_at IS NOT NULL OR (?13 IS NOT NULL AND output_bytes IS NOT ?13))))",
            params![
                page_id,
                job_id,
                terminal_page,
                desired_status,
                reset_failed,
                updated_at,
                source,
                source_size,
                source_modified_at,
                checksum,
                optimized.as_deref().unwrap_or_else(|| output_path.to_str().unwrap_or(&source)),
                original_bytes,
                final_bytes,
            ],
        )?;
        return Ok(false);
    }

    connection.execute(
        "INSERT INTO newspaper_optimization_tasks
         (page_id, job_id, status, attempts, source_path, source_size,
          source_modified_at, source_checksum, output_path, source_bytes,
          output_bytes, completed_at, updated_at)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                 CASE WHEN ?3 IN ('succeeded', 'kept_original') THEN ?11 END, ?11)",
        params![
            page_id,
            job_id,
            desired_status,
            source,
            source_size,
            source_modified_at,
            checksum,
            optimized
                .as_deref()
                .unwrap_or_else(|| output_path.to_str().unwrap_or(&source)),
            original_bytes,
            final_bytes,
            updated_at,
        ],
    )?;
    Ok(true)
}

pub(super) fn reconcile(connection: &Connection, updated_at: i64) -> Result<ReconcileStats> {
    // Startup recovery runs before the application writer starts.
    let stats = reconcile_files(connection, updated_at, None)?;
    for page_id in &stats.exhausted {
        finish_interrupted(connection, page_id, updated_at)?;
    }
    Ok(stats)
}

// Runtime recovery must leave other editions eligible for their own finalization.
pub(super) fn reconcile_files(
    connection: &Connection,
    updated_at: i64,
    job_id: Option<&str>,
) -> Result<ReconcileStats> {
    let reset_leases = connection.execute(
        "UPDATE newspaper_optimization_tasks
         SET status = 'pending', lease_owner = NULL, lease_expires_at = NULL,
             started_at = NULL, retry_at = NULL,
             recovered = 1,
             last_error = CASE
                 WHEN last_error IS NULL THEN 'Recovered after an interrupted optimization.'
                 ELSE last_error
             END,
             error_kind = 'interrupted', updated_at = ?1
         WHERE status = 'running'
           AND COALESCE(lease_expires_at, 0) <= ?1 AND (?2 IS NULL OR job_id = ?2)",
        params![updated_at, job_id],
    )?;
    let mut stats = ReconcileStats {
        reset_leases,
        ..ReconcileStats::default()
    };

    let tasks = connection
        .prepare(
            "SELECT t.page_id, t.status, t.source_path, t.output_path,
                    t.source_size, t.source_modified_at,
                    p.optimized_path, p.original_bytes,
                    b.keep_original_jpg, t.attempts
             FROM newspaper_optimization_tasks t
             JOIN newspaper_pages p ON p.id = t.page_id
             JOIN newspaper_jobs j ON j.id = t.job_id
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE t.status IN ('pending', 'succeeded') AND (?1 IS NULL OR t.job_id = ?1)",
        )?
        .query_map([job_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, bool>(8)?,
                row.get::<_, u32>(9)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;

    for (
        page_id,
        status,
        source,
        output,
        source_size,
        source_modified_at,
        committed_output,
        original_bytes,
        keep_original,
        attempts,
    ) in tasks
    {
        let source_path = PathBuf::from(&source);
        let output_path = output
            .map(PathBuf::from)
            .unwrap_or_else(|| intended_output_path(&source_path));

        if status == "pending" {
            let part = part_path(&output_path);
            if part.exists() && std::fs::remove_file(&part).is_ok() {
                stats.removed_parts += 1;
            }
            if let Some(committed) = committed_output {
                let terminal = if paths_equal(Path::new(&committed), &source_path) {
                    "kept_original"
                } else {
                    "succeeded"
                };
                connection.execute(
                    "UPDATE newspaper_optimization_tasks
                     SET status = ?2, output_path = ?3, lease_owner = NULL,
                         lease_expires_at = NULL, retry_at = NULL,
                         recovered = 1,
                         completed_at = ?4, last_error = NULL, error_kind = NULL,
                         updated_at = ?4
                     WHERE page_id = ?1",
                    params![page_id, terminal, committed, updated_at],
                )?;
                if terminal == "succeeded"
                    && cleanup_original(
                        connection,
                        &page_id,
                        &source_path,
                        Path::new(&committed),
                        keep_original,
                        updated_at,
                    )?
                {
                    stats.removed_originals += 1;
                }
                continue;
            }

            if valid_orphan_output(&source_path, &output_path, source_size, source_modified_at) {
                let output_bytes = std::fs::metadata(&output_path)
                    .map(|value| value.len() as i64)
                    .unwrap_or(0);
                commit_replaced_by_id(
                    connection,
                    &page_id,
                    &output_path,
                    original_bytes,
                    output_bytes,
                    0,
                    updated_at,
                    None,
                )?;
                connection.execute(
                    "UPDATE newspaper_optimization_tasks SET recovered = 1 WHERE page_id = ?1",
                    params![page_id],
                )?;
                stats.adopted_outputs += 1;
                if cleanup_original(
                    connection,
                    &page_id,
                    &source_path,
                    &output_path,
                    keep_original,
                    updated_at,
                )? {
                    stats.removed_originals += 1;
                }
            } else if attempts >= MAX_ATTEMPTS {
                stats.exhausted.push(page_id);
            }
        } else if status == "succeeded"
            && cleanup_original(
                connection,
                &page_id,
                &source_path,
                &output_path,
                keep_original,
                updated_at,
            )?
        {
            stats.removed_originals += 1;
        }
    }
    Ok(stats)
}

pub(super) fn claim_next(
    connection: &mut Connection,
    job_id: &str,
    lease_owner: &str,
    now: i64,
) -> Result<Option<ClaimedTask>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let candidate = transaction
        .query_row(
            "SELECT t.page_id, t.source_path, t.attempts
             FROM newspaper_optimization_tasks t
             JOIN newspaper_pages p ON p.id = t.page_id
             JOIN newspaper_jobs j ON j.id = t.job_id
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE t.job_id = ?1
               AND t.status = 'pending'
               AND t.attempts < ?2
               AND (t.retry_at IS NULL OR t.retry_at <= ?3)
               AND p.status = 'completed'
               AND p.optimized_path IS NULL
               AND j.paused = 0
               AND j.dismissed = 0
               AND j.status != 'cancelled'
               AND b.optimize_images = 1
               AND b.status NOT IN ('paused', 'cancelled')
             ORDER BY p.page_number
             LIMIT 1",
            params![job_id, MAX_ATTEMPTS, now],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((page_id, source_path, attempts)) = candidate else {
        transaction.commit()?;
        return Ok(None);
    };
    let attempts = attempts.saturating_add(1);
    let updated = transaction.execute(
        "UPDATE newspaper_optimization_tasks
         SET status = 'running', attempts = ?2, lease_owner = ?3,
             lease_expires_at = ?4, retry_at = NULL, started_at = ?5,
             completed_at = NULL, updated_at = ?5
         WHERE page_id = ?1 AND status = 'pending'",
        params![
            page_id,
            attempts,
            lease_owner,
            now.saturating_add(LEASE_SECONDS),
            now
        ],
    )?;
    if updated != 1 {
        transaction.commit()?;
        return Ok(None);
    }
    transaction.commit()?;
    Ok(Some(ClaimedTask {
        page_id,
        source_path: PathBuf::from(source_path),
        attempts,
        lease_owner: lease_owner.to_string(),
    }))
}

pub(super) fn complete_replaced(
    connection: &mut Connection,
    task: &ClaimedTask,
    output_path: &Path,
    output_bytes: u64,
    elapsed_ms: u64,
    updated_at: i64,
) -> Result<()> {
    commit_replaced_by_id(
        connection,
        &task.page_id,
        output_path,
        None,
        output_bytes as i64,
        elapsed_ms as i64,
        updated_at,
        Some(&task.lease_owner),
    )
}

pub(super) fn complete_kept_original(
    connection: &mut Connection,
    task: &ClaimedTask,
    bytes: u64,
    elapsed_ms: u64,
    updated_at: i64,
) -> Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_task_owner(&transaction, task)?;
    transaction.execute(
        "UPDATE newspaper_pages
         SET optimized_path = original_path, final_bytes = ?2, updated_at = ?3
         WHERE id = ?1",
        params![task.page_id, bytes, updated_at],
    )?;
    transaction.execute(
        "UPDATE newspaper_optimization_tasks
         SET status = 'kept_original', output_path = source_path,
             output_bytes = ?2, elapsed_ms = ?3, lease_owner = NULL,
             lease_expires_at = NULL, retry_at = NULL, completed_at = ?4,
             last_error = NULL, error_kind = NULL, updated_at = ?4
         WHERE page_id = ?1",
        params![task.page_id, bytes, elapsed_ms, updated_at],
    )?;
    transaction.commit()
}

pub(super) fn complete_failure(
    connection: &mut Connection,
    task: &ClaimedTask,
    message: &str,
    error_kind: &str,
    retryable: bool,
    elapsed_ms: u64,
    updated_at: i64,
) -> Result<FailureDisposition> {
    if retryable && task.attempts < MAX_ATTEMPTS {
        let retry_at = updated_at.saturating_add(i64::from(task.attempts) * 15);
        let updated = connection.execute(
            "UPDATE newspaper_optimization_tasks
             SET status = 'pending', lease_owner = NULL, lease_expires_at = NULL,
                 retry_at = ?2, elapsed_ms = ?3, last_error = ?4,
                 error_kind = ?5, updated_at = ?6
             WHERE page_id = ?1 AND status = 'running' AND lease_owner = ?7",
            params![
                task.page_id,
                retry_at,
                elapsed_ms,
                message,
                error_kind,
                updated_at,
                task.lease_owner,
            ],
        )?;
        if updated != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        return Ok(FailureDisposition::RetryScheduled);
    }

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    verify_task_owner(&transaction, task)?;
    record_failure(
        &transaction,
        &task.page_id,
        message,
        error_kind,
        elapsed_ms,
        updated_at,
    )?;
    transaction.commit()?;
    Ok(FailureDisposition::Failed)
}

pub(super) fn finish_interrupted(connection: &Connection, page_id: &str, now: i64) -> Result<()> {
    let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    // Recheck after the filesystem scan. An active lease or a committed output wins.
    let exhausted: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM newspaper_optimization_tasks t
         JOIN newspaper_pages p ON p.id = t.page_id
         WHERE t.page_id = ?1 AND t.status = 'pending' AND t.attempts >= ?2
           AND p.status = 'completed' AND p.optimized_path IS NULL)",
        params![page_id, MAX_ATTEMPTS],
        |row| row.get(0),
    )?;
    if exhausted {
        record_failure(
            &tx,
            page_id,
            "Final optimization attempt was interrupted. Kept the original image.",
            "interrupted",
            0,
            now,
        )?;
    }
    tx.commit()
}

fn record_failure(
    transaction: &Transaction<'_>,
    page_id: &str,
    message: &str,
    error_kind: &str,
    elapsed_ms: u64,
    updated_at: i64,
) -> Result<()> {
    transaction.execute(
        "UPDATE newspaper_pages
         SET optimized_path = original_path,
             final_bytes = COALESCE(original_bytes, final_bytes),
             error = ?2, updated_at = ?3
         WHERE id = ?1",
        params![page_id, message, updated_at],
    )?;
    transaction.execute(
        "UPDATE newspaper_optimization_tasks
         SET status = 'failed', output_path = NULL, elapsed_ms = ?2,
             lease_owner = NULL, lease_expires_at = NULL, retry_at = NULL,
             completed_at = ?3, last_error = ?4, error_kind = ?5,
             updated_at = ?3
         WHERE page_id = ?1",
        params![page_id, elapsed_ms, updated_at, message, error_kind],
    )?;
    Ok(())
}

pub(super) fn cleanup_completed_source(
    connection: &Connection,
    task: &ClaimedTask,
    output_path: &Path,
    keep_original: bool,
    updated_at: i64,
) -> Result<Option<String>> {
    if keep_original
        || paths_equal(&task.source_path, output_path)
        || !task.source_path.exists()
        || !output_path.is_file()
    {
        return Ok(None);
    }
    match std::fs::remove_file(&task.source_path) {
        Ok(()) => Ok(None),
        Err(error) => {
            connection.execute(
                "UPDATE newspaper_optimization_tasks
                 SET last_error = ?2, error_kind = 'cleanup', updated_at = ?3
                 WHERE page_id = ?1",
                params![task.page_id, error.to_string(), updated_at],
            )?;
            Ok(Some(format!(
                "Could not remove original {}: {error}",
                task.source_path.display()
            )))
        }
    }
}

#[allow(clippy::too_many_arguments)] // Keeps the file and lease checkpoint inputs explicit.
fn commit_replaced_by_id(
    connection: &Connection,
    page_id: &str,
    output_path: &Path,
    source_bytes: impl Into<Option<i64>>,
    output_bytes: i64,
    elapsed_ms: i64,
    updated_at: i64,
    expected_lease_owner: Option<&str>,
) -> Result<()> {
    let transaction = connection.unchecked_transaction()?;
    if let Some(lease_owner) = expected_lease_owner {
        let owned: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM newspaper_optimization_tasks
             WHERE page_id = ?1 AND status = 'running' AND lease_owner = ?2",
            params![page_id, lease_owner],
            |row| row.get(0),
        )?;
        if owned != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
    }
    transaction.execute(
        "UPDATE newspaper_pages
         SET optimized_path = ?2, final_bytes = ?3,
             media_version = media_version + 1, error = NULL, updated_at = ?4
         WHERE id = ?1",
        params![
            page_id,
            output_path.to_string_lossy(),
            output_bytes,
            updated_at
        ],
    )?;
    transaction.execute(
        "UPDATE newspaper_optimization_tasks
         SET status = 'succeeded', output_path = ?2,
             source_bytes = COALESCE(?3, source_bytes),
             output_bytes = ?4, elapsed_ms = ?5,
             lease_owner = NULL, lease_expires_at = NULL, retry_at = NULL,
             completed_at = ?6, last_error = NULL, error_kind = NULL,
             updated_at = ?6
         WHERE page_id = ?1",
        params![
            page_id,
            output_path.to_string_lossy(),
            source_bytes.into(),
            output_bytes,
            elapsed_ms,
            updated_at
        ],
    )?;
    transaction.commit()
}

fn verify_task_owner(transaction: &Transaction<'_>, task: &ClaimedTask) -> Result<()> {
    let owned: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM newspaper_optimization_tasks
         WHERE page_id = ?1 AND status = 'running' AND lease_owner = ?2",
        params![task.page_id, task.lease_owner],
        |row| row.get(0),
    )?;
    if owned == 1 {
        Ok(())
    } else {
        Err(rusqlite::Error::QueryReturnedNoRows)
    }
}

fn cleanup_original(
    connection: &Connection,
    page_id: &str,
    source_path: &Path,
    output_path: &Path,
    keep_original: bool,
    updated_at: i64,
) -> Result<bool> {
    if keep_original
        || paths_equal(source_path, output_path)
        || !source_path.exists()
        || !verified_replacement(source_path, output_path)
    {
        return Ok(false);
    }
    if let Err(error) = std::fs::remove_file(source_path) {
        connection.execute(
            "UPDATE newspaper_optimization_tasks
             SET last_error = ?2, error_kind = 'cleanup', updated_at = ?3
             WHERE page_id = ?1",
            params![page_id, error.to_string(), updated_at],
        )?;
        return Ok(false);
    }
    Ok(true)
}

fn valid_orphan_output(
    source_path: &Path,
    output_path: &Path,
    expected_source_size: Option<i64>,
    expected_source_modified_at: Option<i64>,
) -> bool {
    if paths_equal(source_path, output_path) || !source_path.is_file() || !output_path.is_file() {
        return false;
    }
    let (source_size, source_modified_at) = source_identity(source_path);
    if expected_source_size.is_some() && source_size != expected_source_size {
        return false;
    }
    if expected_source_modified_at.is_some() && source_modified_at != expected_source_modified_at {
        return false;
    }

    let Ok(output_size) = std::fs::metadata(output_path).map(|value| value.len() as i64) else {
        return false;
    };
    output_size > 0
        && source_size.is_some_and(|value| output_size < value)
        && verified_replacement(source_path, output_path)
}

// A header alone can survive an interrupted write. Decode the actual WebP
// and flush it before recovery or repair can discard the only good source.
pub(super) fn verified_replacement(source: &Path, output: &Path) -> bool {
    if !std::fs::symlink_metadata(output)
        .is_ok_and(|meta| meta.is_file() && !super::clipping_assets::is_symlink_or_reparse(&meta))
    {
        return false;
    }
    let Ok(dimensions) = image::image_dimensions(source) else {
        return false;
    };
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(output)
    else {
        return false;
    };
    let Ok(image) = image::load(std::io::BufReader::new(&file), image::ImageFormat::WebP) else {
        return false;
    };
    (image.width(), image.height()) == dimensions && file.sync_all().is_ok()
}

fn source_identity(path: &Path) -> (Option<i64>, Option<i64>) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return (None, None);
    };
    let size = i64::try_from(metadata.len()).ok();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
        .and_then(|value| i64::try_from(value.as_secs()).ok());
    (size, modified)
}

fn intended_output_path(source: &Path) -> PathBuf {
    source.with_extension("webp")
}

fn part_path(output: &Path) -> PathBuf {
    output.with_extension("webp.part")
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgb};
    use tempfile::TempDir;

    use super::*;

    struct Fixture {
        _directory: TempDir,
        connection: Connection,
        source: PathBuf,
        output: PathBuf,
    }

    fn fixture(keep_original: bool) -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("A01.jpg");
        let image = ImageBuffer::from_fn(480, 640, |x, y| {
            let value = ((x.wrapping_mul(31) + y.wrapping_mul(17)) % 255) as u8;
            Rgb([value, value.wrapping_add(40), value.wrapping_add(80)])
        });
        image
            .save_with_format(&source, image::ImageFormat::Jpeg)
            .unwrap();
        let source_bytes = std::fs::metadata(&source).unwrap().len();
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        crate::newspaper::storage::initialize(&connection).unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_editions
                 (code, name_zh, name_en, kind, schedule, source_url, updated_at)
                 VALUES ('TEST', 'Test', 'Test', 'daily', 'daily', 'test://edition', 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_batches
                 (id, status, destination, delay_minutes, delay_seconds,
                  optimize_images, optimization_profile, optimization_quality,
                  keep_original_jpg, created_at, updated_at)
                 VALUES ('batch', 'completed', ?1, 0, 0, 1, 'webp_balanced',
                         25, ?2, 1, 1)",
                params![directory.path().to_string_lossy(), keep_original],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_jobs
                 (id, batch_id, edition_code, publication_date, status, output_dir,
                  page_count, completed_count, created_at, updated_at)
                 VALUES ('job', 'batch', 'TEST', '2026-07-26', 'optimizing', ?1,
                         1, 1, 1, 1)",
                params![directory.path().to_string_lossy()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_pages
                 (id, job_id, page_number, source_url, original_path, status,
                  original_bytes, final_bytes, checksum, created_at, updated_at)
                 VALUES ('page', 'job', 'A01', 'test://page', ?1, 'completed',
                         ?2, ?2, 'checksum', 1, 1)",
                params![source.to_string_lossy(), source_bytes],
            )
            .unwrap();
        ensure_for_job(&connection, "job", 1).unwrap();
        let output = source.with_extension("webp");
        Fixture {
            _directory: directory,
            connection,
            source,
            output,
        }
    }

    #[test]
    fn persistence_gate_preparation_skips_unchanged_and_leased_tasks() {
        let fixture = fixture(true);
        let db = &fixture.connection;
        let assert_unchanged = || {
            let before = db.total_changes();
            assert_eq!(ensure_for_job(db, "job", 2).unwrap(), 0);
            assert_eq!(db.total_changes(), before);
        };
        assert_unchanged();
        let prepared = prepare_for_job(db, "job").unwrap();
        db.execute(
            "UPDATE newspaper_pages SET media_version = media_version + 1",
            [],
        )
        .unwrap();
        let tx = db.unchecked_transaction().unwrap();
        assert_eq!(prepared.apply(&tx, 2).unwrap(), None);
        tx.rollback().unwrap();

        db.execute_batch(
            "UPDATE newspaper_optimization_tasks SET status = 'running', lease_owner = 'worker',
                 lease_expires_at = 100, attempts = 2;
             UPDATE newspaper_pages SET checksum = 'replacement';",
        )
        .unwrap();
        assert_unchanged();
        db.execute(
            "UPDATE newspaper_optimization_tasks SET status = 'failed'",
            [],
        )
        .unwrap();
        ensure_for_job(db, "job", 3).unwrap();
        let reset: bool = db
            .query_row(
                "SELECT status = 'pending' AND attempts = 0 AND source_checksum = 'replacement'
             AND lease_owner IS NULL FROM newspaper_optimization_tasks",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(reset);
        db.execute(
            "UPDATE newspaper_pages SET optimized_path = original_path",
            [],
        )
        .unwrap();
        ensure_for_job(db, "job", 4).unwrap();
        assert_unchanged();
    }

    #[test]
    fn expired_lease_returns_to_pending_and_stale_part_is_removed() {
        let fixture = fixture(true);
        let part = part_path(&fixture.output);
        std::fs::write(&part, b"partial").unwrap();
        fixture
            .connection
            .execute(
                "UPDATE newspaper_optimization_tasks
                 SET status = 'running', lease_owner = 'dead-worker',
                     lease_expires_at = 5
                 WHERE page_id = 'page'",
                [],
            )
            .unwrap();

        let stats = reconcile(&fixture.connection, 10).unwrap();

        let state: (String, Option<String>, Option<i64>) = fixture
            .connection
            .query_row(
                "SELECT status, lease_owner, lease_expires_at
                 FROM newspaper_optimization_tasks WHERE page_id = 'page'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, ("pending".to_string(), None, None));
        assert!(!part.exists());
        assert_eq!(stats.reset_leases, 1);
        assert_eq!(stats.removed_parts, 1);
    }

    #[test]
    fn unexpired_lease_is_not_stolen_by_restart_reconciliation() {
        let fixture = fixture(true);
        fixture
            .connection
            .execute(
                "UPDATE newspaper_optimization_tasks
                 SET status = 'running', lease_owner = 'live-worker',
                     lease_expires_at = 100
                 WHERE page_id = 'page'",
                [],
            )
            .unwrap();

        let stats = reconcile(&fixture.connection, 50).unwrap();

        let state: (String, Option<String>) = fixture
            .connection
            .query_row(
                "SELECT status, lease_owner
                 FROM newspaper_optimization_tasks WHERE page_id = 'page'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            state,
            ("running".to_string(), Some("live-worker".to_string()))
        );
        assert_eq!(stats.reset_leases, 0);
    }

    #[test]
    fn persistence_gate_interrupted_final_attempt_keeps_original_on_failure_and_replay() {
        let fixture = fixture(false);
        let db = &fixture.connection;
        db.execute(
            "UPDATE newspaper_optimization_tasks SET status = 'running', lease_owner = 'crashed',
            lease_expires_at = 5, attempts = ?1",
            [MAX_ATTEMPTS],
        )
        .unwrap();
        std::fs::write(part_path(&fixture.output), b"torn write").unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_fallback BEFORE UPDATE OF optimized_path ON newspaper_pages
            BEGIN SELECT RAISE(ABORT, 'power loss'); END;",
        )
        .unwrap();
        reconcile_files(db, 10, Some("different-edition")).unwrap();
        assert!(part_path(&fixture.output).exists());
        assert!(reconcile(db, 10).is_err());
        assert!(fixture.source.is_file());
        assert!(!part_path(&fixture.output).exists());
        assert_eq!(
            db.query_row(
                "SELECT status FROM newspaper_optimization_tasks",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "pending"
        );
        db.execute_batch("DROP TRIGGER reject_fallback").unwrap();
        crate::newspaper::storage::reconcile_after_restart(db, 11).unwrap();
        reconcile(db, 12).unwrap();
        let fallback: bool = db.query_row("SELECT t.status = 'failed' AND t.attempts = ?1
            AND p.optimized_path = p.original_path AND j.status = 'completed' AND t.completed_at = 11
            FROM newspaper_optimization_tasks t JOIN newspaper_pages p ON p.id = t.page_id
            JOIN newspaper_jobs j ON j.id = p.job_id", [MAX_ATTEMPTS], |row| row.get(0)).unwrap();
        assert!(fallback);
        assert!(fixture.source.is_file());
    }

    #[test]
    fn persistence_gate_restart_never_deletes_original_for_damaged_webp() {
        let mut fixture = fixture(false);
        let task = claim_next(&mut fixture.connection, "job", "worker", 10)
            .unwrap()
            .unwrap();
        let bytes = crate::newspaper::clipping_assets::encode_test_webp(480, 640);
        std::fs::write(&fixture.output, &bytes).unwrap();
        complete_replaced(
            &mut fixture.connection,
            &task,
            &fixture.output,
            bytes.len() as u64,
            5,
            11,
        )
        .unwrap();
        std::fs::write(&fixture.output, vec![0; bytes.len()]).unwrap();
        let stats = reconcile(&fixture.connection, 12).unwrap();
        assert!(fixture.source.is_file());
        assert_eq!(stats.removed_originals, 0);
    }

    #[test]
    fn valid_output_left_before_database_commit_is_adopted() {
        let fixture = fixture(false);
        let outcome = crate::newspaper::optimizer::optimize_page(&fixture.source, 25).unwrap();
        assert!(matches!(
            outcome,
            crate::newspaper::optimizer::OptimizationOutcome::Replaced { .. }
        ));
        fixture
            .connection
            .execute(
                "UPDATE newspaper_optimization_tasks
                 SET status = 'running', lease_owner = 'crashed-worker',
                     attempts = ?1, lease_expires_at = 5
                 WHERE page_id = 'page'",
                [MAX_ATTEMPTS],
            )
            .unwrap();

        let stats = reconcile(&fixture.connection, 10).unwrap();

        let state: (String, Option<String>) = fixture
            .connection
            .query_row(
                "SELECT t.status, p.optimized_path
                 FROM newspaper_optimization_tasks t
                 JOIN newspaper_pages p ON p.id = t.page_id
                 WHERE t.page_id = 'page'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(state.0, "succeeded");
        assert_eq!(state.1.as_deref(), fixture.output.to_str());
        assert!(fixture.output.is_file());
        assert!(!fixture.source.exists());
        assert_eq!(stats.adopted_outputs, 1);
        assert_eq!(stats.removed_originals, 1);
    }

    #[test]
    fn restart_finishes_source_cleanup_after_database_commit() {
        let mut fixture = fixture(false);
        let task = claim_next(&mut fixture.connection, "job", "worker", 10)
            .unwrap()
            .unwrap();
        let outcome = crate::newspaper::optimizer::optimize_page(&fixture.source, 25).unwrap();
        let (path, bytes) = match outcome {
            crate::newspaper::optimizer::OptimizationOutcome::Replaced { path, bytes } => {
                (path, bytes)
            }
            crate::newspaper::optimizer::OptimizationOutcome::KeptOriginal { .. } => {
                panic!("fixture should produce a smaller WebP")
            }
        };
        complete_replaced(&mut fixture.connection, &task, &path, bytes, 5, 10).unwrap();
        assert!(fixture.source.is_file());

        let stats = reconcile(&fixture.connection, 11).unwrap();

        assert!(!fixture.source.exists());
        assert!(fixture.output.is_file());
        assert_eq!(stats.removed_originals, 1);
    }

    #[test]
    fn initialization_backfills_missing_tasks_for_existing_pages() {
        let fixture = fixture(true);
        fixture
            .connection
            .execute(
                "DELETE FROM newspaper_optimization_tasks WHERE page_id = 'page'",
                [],
            )
            .unwrap();

        crate::newspaper::storage::initialize(&fixture.connection).unwrap();

        let count: i64 = fixture
            .connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_optimization_tasks
                 WHERE page_id = 'page' AND status = 'pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn retryable_failure_waits_before_the_next_claim() {
        let mut fixture = fixture(true);
        let first = claim_next(&mut fixture.connection, "job", "worker", 10)
            .unwrap()
            .unwrap();
        assert_eq!(first.attempts, 1);
        assert_eq!(
            complete_failure(
                &mut fixture.connection,
                &first,
                "temporary error",
                "io",
                true,
                5,
                10,
            )
            .unwrap(),
            FailureDisposition::RetryScheduled
        );
        assert!(claim_next(&mut fixture.connection, "job", "worker", 20)
            .unwrap()
            .is_none());
        let second = claim_next(&mut fixture.connection, "job", "worker", 25)
            .unwrap()
            .unwrap();
        assert_eq!(second.attempts, 2);
    }

    #[test]
    fn stale_worker_cannot_commit_after_another_worker_reclaims_the_task() {
        let mut fixture = fixture(true);
        let stale = claim_next(&mut fixture.connection, "job", "worker-one", 10)
            .unwrap()
            .unwrap();
        fixture
            .connection
            .execute(
                "UPDATE newspaper_optimization_tasks SET lease_expires_at = 11
                 WHERE page_id = 'page'",
                [],
            )
            .unwrap();
        reconcile(&fixture.connection, 12).unwrap();
        let current = claim_next(&mut fixture.connection, "job", "worker-two", 12)
            .unwrap()
            .unwrap();

        assert!(complete_kept_original(&mut fixture.connection, &stale, 100, 1, 13).is_err());
        let optimized_path: Option<String> = fixture
            .connection
            .query_row(
                "SELECT optimized_path FROM newspaper_pages WHERE id = 'page'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(optimized_path.is_none());

        complete_kept_original(&mut fixture.connection, &current, 100, 1, 13).unwrap();
    }

    #[test]
    fn permanent_failure_preserves_the_original_as_reader_fallback() {
        let mut fixture = fixture(true);
        let task = claim_next(&mut fixture.connection, "job", "worker", 10)
            .unwrap()
            .unwrap();
        assert_eq!(
            complete_failure(
                &mut fixture.connection,
                &task,
                "invalid image",
                "invalid_image",
                false,
                5,
                10,
            )
            .unwrap(),
            FailureDisposition::Failed
        );
        let state: (String, Option<String>, Option<String>) = fixture
            .connection
            .query_row(
                "SELECT t.status, p.optimized_path, t.last_error
                 FROM newspaper_optimization_tasks t
                 JOIN newspaper_pages p ON p.id = t.page_id
                 WHERE t.page_id = 'page'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(state.0, "failed");
        assert_eq!(state.1.as_deref(), fixture.source.to_str());
        assert_eq!(state.2.as_deref(), Some("invalid image"));
        assert!(fixture.source.is_file());
    }
}
