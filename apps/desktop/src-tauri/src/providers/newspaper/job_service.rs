//! Job control mutations for retry, pause, reorder, and deletion.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use jiff::Timestamp;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{batch_service, clipping_repository, storage};

use crate::app::database_diagnostics::DatabaseProvider;
use crate::app::database_writer::{DatabaseWriteContext, DatabaseWriteError, DatabaseWriter};

pub(super) fn write<T: Send + 'static>(
    writer: &DatabaseWriter,
    operation: &'static str,
    change: impl FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let context = DatabaseWriteContext {
        operation,
        provider: DatabaseProvider::Newspaper,
        workflow_id: None,
    };
    writer
        .execute(context, move |db| {
            change(db).map_err(DatabaseWriteError::Rejected)
        })
        .map_err(|error| error.to_string())
}

pub(super) fn retry(writer: &DatabaseWriter, job_id: String) -> Result<usize, String> {
    write(writer, "retry_newspaper_job", move |db| {
        let tx = db.transaction().map_err(|error| error.to_string())?;
        let count = storage::retry_missing_pages(&tx, &job_id, Timestamp::now().as_second())
            .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(count)
    })
}

pub(super) fn set_pause(
    connection: &Connection,
    job_id: &str,
    paused: bool,
    updated_at: i64,
) -> Result<Option<String>, String> {
    let Some(status) = connection
        .query_row(
            "SELECT status FROM newspaper_jobs WHERE id = ?1 AND dismissed = 0",
            params![job_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    if matches!(
        status.as_str(),
        "completed" | "partial" | "failed" | "unavailable" | "cancelled"
    ) {
        return Err("Only queued or active downloads can be paused.".to_string());
    }
    connection
        .execute(
            "UPDATE newspaper_jobs
             SET paused = ?2,
                 status = CASE WHEN ?2 = 1 AND status = 'active' THEN 'queued' ELSE status END,
                 updated_at = ?3
             WHERE id = ?1",
            params![job_id, paused, updated_at],
        )
        .map_err(|error| error.to_string())?;
    Ok(Some(status))
}

pub(super) fn set_pause_for_job(
    writer: &DatabaseWriter,
    job_id: &str,
    paused: bool,
) -> Result<Option<String>, String> {
    let id = job_id.to_owned();
    write(writer, "set_newspaper_job_pause", move |db| {
        set_pause(db, &id, paused, Timestamp::now().as_second())
    })
}

/// Result of a bulk pause/resume mutation across the visible queue.
///
/// `triggered_cancel` is true when at least one job that was `active` or
/// `optimizing` had its `paused` flag flipped to `true`. The caller flips the
/// shared cooperative `cancelled` flag so the in-flight worker loop unwinds
/// at the next safe boundary (between jobs, between pages, between HTTP
/// requests, or after a failed page).
pub struct BulkPauseOutcome {
    pub updated: Vec<String>,
    pub triggered_cancel: bool,
}

pub(super) fn set_all_paused(
    connection: &mut Connection,
    paused: bool,
    updated_at: i64,
) -> Result<BulkPauseOutcome, String> {
    let mut targets: Vec<(String, String)> = connection
        .prepare(
            "SELECT id, status FROM newspaper_jobs
             WHERE status IN ('active', 'queued', 'optimizing')
               AND paused != ?1
               AND dismissed = 0",
        )
        .map_err(|error| error.to_string())?
        .query_map(params![paused], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| error.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|error| error.to_string())?;
    targets.sort_by(|left, right| left.0.cmp(&right.0));
    let updated: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    if updated.is_empty() {
        return Ok(BulkPauseOutcome {
            updated,
            triggered_cancel: false,
        });
    }
    let triggered_cancel = paused
        && targets
            .iter()
            .any(|(_, status)| matches!(status.as_str(), "active" | "optimizing"));
    let transaction = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    for job_id in &updated {
        transaction
            .execute(
                "UPDATE newspaper_jobs
                 SET paused = ?1,
                     status = CASE WHEN ?1 = 1 AND status = 'active' THEN 'queued' ELSE status END,
                     updated_at = ?2
                 WHERE id = ?3",
                params![paused, updated_at, job_id],
            )
            .map_err(|error| error.to_string())?;
    }
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(BulkPauseOutcome {
        updated,
        triggered_cancel,
    })
}

pub(super) fn reorder(
    connection: &mut Connection,
    job_ids: &[String],
    updated_at: i64,
) -> Result<(), String> {
    if job_ids.is_empty() {
        return Ok(());
    }
    let unique: HashSet<&String> = job_ids.iter().collect();
    if unique.len() != job_ids.len() {
        return Err("Queue order contains duplicate items.".to_string());
    }
    let transaction = connection
        .transaction()
        .map_err(|error| error.to_string())?;
    for (index, job_id) in job_ids.iter().enumerate() {
        let changed = transaction
            .execute(
                "UPDATE newspaper_jobs
                 SET queue_position = ?2, updated_at = ?3
                 WHERE id = ?1 AND status = 'queued' AND dismissed = 0",
                params![job_id, index as i64 + 1, updated_at],
            )
            .map_err(|error| error.to_string())?;
        if changed != 1 {
            return Err("Only visible queued downloads can be reordered.".to_string());
        }
    }
    // Promoting a job to the front (or any reorder) clears a future batch
    // schedule so scheduled rows never block immediate downloads the user
    // explicitly started.
    if let Some(first_job_id) = job_ids.first() {
        transaction
            .execute(
                "UPDATE newspaper_batches
                 SET scheduled_at = NULL,
                     status = CASE WHEN status = 'scheduled' THEN 'queued' ELSE status END,
                     updated_at = ?2
                 WHERE id = (SELECT batch_id FROM newspaper_jobs WHERE id = ?1)
                   AND scheduled_at IS NOT NULL
                   AND scheduled_at > ?2",
                params![first_job_id, updated_at],
            )
            .map_err(|error| error.to_string())?;
    }
    transaction.commit().map_err(|error| error.to_string())
}

/// Recursive cleanup belongs on the blocking command thread after commit.
pub(super) struct Removal {
    staged: Option<PathBuf>,
    thumbnail: Option<PathBuf>,
}

impl Removal {
    pub(super) fn finish(self) -> Result<(), String> {
        if let Some(dir) = self.staged {
            std::fs::remove_dir_all(&dir).map_err(|error| {
                format!(
                    "Removed the entry but could not clear {}: {error}",
                    dir.display()
                )
            })?;
        }
        if let Some(path) = self.thumbnail {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("Could not delete the newspaper thumbnail: {e}"))
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub(super) fn delete_with_connection(
    connection: &mut Connection,
    job_id: &str,
) -> Result<Option<Removal>, String> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    let Some((batch_id, status, output_dir, destination)) = transaction
        .query_row(
            "SELECT j.batch_id, j.status, j.output_dir, b.destination
             FROM newspaper_jobs j
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE j.id = ?1",
            params![job_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    if matches!(status.as_str(), "active" | "optimizing") {
        return Err("Pause the active newspaper download before deleting it.".to_string());
    }
    let thumbnail = cached_thumbnail(&transaction, job_id)?;
    clipping_repository::unlink_sources_for_job(&transaction, job_id)
        .map_err(|error| error.to_string())?;
    transaction
        .execute("DELETE FROM newspaper_jobs WHERE id = ?1", params![job_id])
        .map_err(|error| error.to_string())?;
    transaction
        .execute(
            "UPDATE newspaper_batches SET updated_at = ?2 WHERE id = ?1",
            params![batch_id, Timestamp::now().as_second()],
        )
        .map_err(|error| error.to_string())?;
    transaction
        .execute(
            "DELETE FROM newspaper_batches
             WHERE id = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM newspaper_jobs WHERE batch_id = newspaper_batches.id
               )
               AND NOT EXISTS (
                   SELECT 1 FROM workflow_runs WHERE workflow_type = 'newspaper_download'
                     AND id != ?2 AND state IN ('queued','running','retry_wait','paused','cancelling')
                     AND json_extract(request_json, '$.batchId') = ?1
               )",
            params![batch_id, job_id],
        )
        .map_err(|error| error.to_string())?;
    batch_service::finish_if_terminal(&transaction, &batch_id)?;

    // Only rename on this volume before commit. Retain the recovery path
    // if restoring the edition after a commit failure also fails.
    let original = Path::new(&output_dir);
    let staged = stage_output_directory(Path::new(&destination), original)?;
    if let Err(error) = transaction.commit() {
        if let Some(dir) = staged {
            std::fs::rename(dir.join("edition"), original).map_err(|restore| {
                format!(
                    "Commit failed ({error}). Restore {} manually: {restore}",
                    dir.display()
                )
            })?;
            let _ = std::fs::remove_dir(dir);
        }
        return Err(error.to_string());
    }
    Ok(Some(Removal { staged, thumbnail }))
}

fn cached_thumbnail(connection: &Connection, job_id: &str) -> Result<Option<PathBuf>, String> {
    let cache_path = connection
        .query_row(
            "SELECT cache_path FROM newspaper_thumbnail_cache WHERE job_id = ?1",
            params![job_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some(cache_path) = cache_path.map(PathBuf::from) else {
        return Ok(None);
    };
    if !cache_path.exists() {
        return Ok(None);
    }
    let database_path: String = connection
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name = 'main'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let cache_root = Path::new(&database_path)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("newspaper-thumbnails");
    let resolved_cache_root = std::fs::canonicalize(&cache_root)
        .map_err(|_| "The newspaper thumbnail cache could not be verified.".to_string())?;
    let resolved_cache_path = std::fs::canonicalize(&cache_path)
        .map_err(|_| "The newspaper thumbnail file could not be verified.".to_string())?;
    Ok(resolved_cache_path
        .starts_with(&resolved_cache_root)
        .then_some(cache_path))
}

fn stage_output_directory(
    destination: &Path,
    output_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    let metadata = match std::fs::symlink_metadata(output_dir) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not verify newspaper folder: {e}")),
    };
    if !metadata.is_dir() || crate::app::media_range::is_symlink_or_reparse(&metadata) {
        return Err("The newspaper output path is not a directory.".to_string());
    }
    let resolved_destination = std::fs::canonicalize(destination)
        .map_err(|_| "The newspaper destination could not be verified.".to_string())?;
    let resolved_output = std::fs::canonicalize(output_dir)
        .map_err(|_| "The newspaper output directory could not be verified.".to_string())?;
    if resolved_output == resolved_destination
        || !resolved_output.starts_with(&resolved_destination)
    {
        return Err(
            "Refusing to delete a newspaper folder outside its configured destination.".to_string(),
        );
    }
    let targets_snapshots = resolved_output
        .strip_prefix(&resolved_destination)
        .ok()
        .and_then(|relative| relative.components().next())
        .and_then(|component| match component {
            std::path::Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .is_some_and(|segment| {
            segment.eq_ignore_ascii_case(super::clipping_roots::SNAPSHOT_DIRECTORY_NAME)
        });
    if targets_snapshots {
        return Err("Refusing to delete the protected Newspaper snapshots folder.".to_string());
    }
    let parent = resolved_output
        .parent()
        .ok_or("Missing newspaper parent folder.")?;
    let stage = tempfile::Builder::new()
        .prefix(".linkedvault-removing-")
        .tempdir_in(parent)
        .map_err(|e| format!("Could not stage newspaper removal: {e}"))?;
    std::fs::rename(&resolved_output, stage.path().join("edition"))
        .map_err(|e| format!("Could not move newspaper for removal: {e}"))?;
    Ok(Some(stage.keep()))
}

/// Wipe the entire newspaper thumbnail cache directory.
///
/// Mirrors the safety pattern of `cached_thumbnail`: canonicalize the
/// candidate path and verify it lives under the database's parent directory
/// before recursing. The directory may not exist yet — that is treated as
/// success. The caller is responsible for pausing active downloads first.
pub fn clear_thumbnail_cache(db_path: &Path) -> Result<(), String> {
    let cache_root = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("newspaper-thumbnails");
    if !cache_root.exists() {
        return Ok(());
    }
    let resolved_db_parent = std::fs::canonicalize(
        db_path.parent().unwrap_or_else(|| Path::new(".")),
    )
    .map_err(|error| format!("The newspaper database folder could not be verified: {error}"))?;
    let resolved_cache_root = std::fs::canonicalize(&cache_root)
        .map_err(|error| format!("The newspaper thumbnail cache could not be verified: {error}"))?;
    if !resolved_cache_root.starts_with(&resolved_db_parent) {
        return Err(
            "Refusing to delete a newspaper thumbnail cache outside the database folder."
                .to_string(),
        );
    }
    std::fs::remove_dir_all(&resolved_cache_root)
        .map_err(|error| format!("Could not delete the newspaper thumbnail cache: {error}"))
}
