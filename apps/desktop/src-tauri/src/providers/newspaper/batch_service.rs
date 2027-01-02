//! Batch creation, listing, control, and terminal reconciliation.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use jiff::{civil::Date, Timestamp};
use rusqlite::{params, Connection, OptionalExtension};

use super::{
    catalog_service,
    models::{
        expand_dates, CreateNewspaperBatchRequest, CreateNewspaperBatchResponse, EditionKind,
        NewspaperBatch, NewspaperEdition, NewspaperJob,
    },
    naming,
    projection::NewspaperWorkflowRequest,
};
use crate::app::database_diagnostics::DatabaseProvider;
use crate::app::database_writer::{DatabaseWriteContext, DatabaseWriter};
use crate::workflow::domain::types::{NewWorkflowRun, NewWorkflowStep, StepType, WorkflowType};
use crate::workflow::infrastructure::sqlite_repository::SqliteWorkflowRepository;
use crate::workflow::ports::repository::WorkflowRepository;

#[derive(Debug, thiserror::Error)]
enum BatchCreationError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Workflow(#[from] crate::workflow::domain::errors::WorkflowError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Validation(String),
}

pub(super) fn create(
    writer: &DatabaseWriter,
    request: CreateNewspaperBatchRequest,
) -> Result<CreateNewspaperBatchResponse, String> {
    let completed_markers = preflight_completed_markers(writer, &request)?;
    writer
        .execute(
            DatabaseWriteContext {
                operation: "create_newspaper_batch",
                provider: DatabaseProvider::Newspaper,
                workflow_id: None,
            },
            move |connection| match create_with_origin(
                connection,
                request,
                None,
                true,
                Some(&completed_markers),
            ) {
                Ok(response) => Ok(Ok(response)),
                Err(BatchCreationError::Sqlite(error)) => Err(error.into()),
                Err(error) => Ok(Err(error.to_string())),
            },
        )
        .map_err(|error| error.to_string())?
}

fn preflight_completed_markers(
    writer: &DatabaseWriter,
    request: &CreateNewspaperBatchRequest,
) -> Result<HashSet<String>, String> {
    validate_request(request)?;
    let start = parse_date(&request.start_date)?;
    let end = request.end_date.as_deref().map(parse_date).transpose()?;
    let dates = expand_dates(request.date_mode, start, end).map_err(|error| error.to_string())?;
    let catalog = writer
        .execute(
            DatabaseWriteContext {
                operation: "plan_newspaper_batch",
                provider: DatabaseProvider::Newspaper,
                workflow_id: None,
            },
            |connection| Ok(catalog_service::list_with_connection(connection)),
        )
        .map_err(|error| error.to_string())??;
    let mut markers = HashSet::new();
    for edition in catalog.into_iter().filter(|edition| {
        request
            .edition_codes
            .iter()
            .any(|key| *key == naming::edition_key(edition))
    }) {
        let valid_dates: Vec<_> = if edition.kind == EditionKind::Special {
            edition.publication_date.into_iter().collect()
        } else {
            dates
                .iter()
                .copied()
                .filter(|date| edition.schedule.accepts(*date))
                .collect()
        };
        for date in valid_dates {
            let output_dir = Path::new(&request.destination)
                .join(naming::sanitize_segment(&format!(
                    "{} - {}",
                    edition.name_zh, edition.code
                )))
                .join(date.to_string());
            if output_dir.join(".complete").is_file() {
                markers.insert(output_dir.to_string_lossy().into_owned());
            }
        }
    }
    Ok(markers)
}

#[cfg(test)]
pub(super) fn create_with_connection(
    connection: &mut Connection,
    request: CreateNewspaperBatchRequest,
) -> Result<CreateNewspaperBatchResponse, String> {
    create_with_origin(connection, request, None, false, None).map_err(|error| error.to_string())
}

fn create_with_origin(
    connection: &mut Connection,
    request: CreateNewspaperBatchRequest,
    schedule_id: Option<&str>,
    workflow_enabled: bool,
    completed_markers: Option<&HashSet<String>>,
) -> Result<CreateNewspaperBatchResponse, BatchCreationError> {
    validate_request(&request).map_err(BatchCreationError::Validation)?;
    let start = parse_date(&request.start_date).map_err(BatchCreationError::Validation)?;
    let end = request
        .end_date
        .as_deref()
        .map(parse_date)
        .transpose()
        .map_err(BatchCreationError::Validation)?;
    let dates = expand_dates(request.date_mode, start, end)
        .map_err(|error| BatchCreationError::Validation(error.to_string()))?;
    let catalog = catalog_service::list_with_connection(connection)
        .map_err(BatchCreationError::Validation)?;
    let selected: Vec<NewspaperEdition> = catalog
        .into_iter()
        .filter(|edition| {
            request
                .edition_codes
                .iter()
                .any(|code| code == &naming::edition_key(edition))
        })
        .collect();
    if selected.is_empty() {
        return Err(BatchCreationError::Validation(
            "Select at least one supported newspaper edition.".to_string(),
        ));
    }

    let now = Timestamp::now().as_second();
    let batch_id = naming::unique_id("newspaper-batch");
    let scheduled = request.scheduled_at.filter(|timestamp| *timestamp > now);
    let batch_status = if scheduled.is_some() {
        "scheduled"
    } else {
        "queued"
    };
    let transaction = connection.transaction()?;
    let mut workflow_keys = HashSet::new();
    let mut detached = HashMap::new();
    let mut workflow_max_position = 0_i64;
    if workflow_enabled {
        let mut statement = transaction.prepare(
            "SELECT request_json, output_root, id, state FROM workflow_runs
             WHERE workflow_type = 'newspaper_download'",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let json: String = row.get(0)?;
            if let Ok(projected) = serde_json::from_str::<NewspaperWorkflowRequest>(&json) {
                workflow_max_position = workflow_max_position.max(projected.queue_position);
                let output_root: String = row.get(1)?;
                let key = (
                    projected.edition_code,
                    projected.publication_date,
                    output_root,
                );
                let state: String = row.get(3)?;
                if matches!(state.as_str(), "succeeded" | "succeeded_with_warnings") {
                    detached
                        .entry(key)
                        .or_insert_with(Vec::new)
                        .push(row.get::<_, String>(2)?);
                } else {
                    workflow_keys.insert(key);
                }
            }
        }
    }
    let mut next_queue_position = transaction.query_row(
        "SELECT COALESCE(MAX(queue_position), 0) + 1 FROM newspaper_jobs",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    next_queue_position = next_queue_position.max(workflow_max_position.saturating_add(1));
    transaction
        .execute(
            "INSERT INTO newspaper_batches
            (id, schedule_id, status, destination, scheduled_at, delay_minutes, delay_seconds, optimize_images,
             optimization_profile, optimization_quality, keep_original_jpg, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![
                batch_id,
                schedule_id,
                batch_status,
                request.destination,
                scheduled,
                request.delay_seconds,
                request.optimize_images,
                request.optimization_profile,
                request.optimization_quality,
                request.keep_original_jpg,
                now,
            ],
        )
        ?;

    let mut created = Vec::new();
    let mut pending_submits = Vec::new();
    let mut skipped_count = 0_u32;
    for edition in selected {
        let edition_publication_date = edition
            .publication_date
            .map(|value| value.to_string())
            .unwrap_or_default();
        let valid_dates: Vec<Date> = if edition.kind == EditionKind::Special {
            edition.publication_date.into_iter().collect()
        } else {
            dates
                .iter()
                .copied()
                .filter(|date| edition.schedule.accepts(*date))
                .collect()
        };
        for date in valid_dates {
            let date_string = date.to_string();
            let job_id = naming::unique_id("newspaper-job");
            let output_dir = Path::new(&request.destination)
                .join(naming::sanitize_segment(&format!(
                    "{} - {}",
                    edition.name_zh, edition.code
                )))
                .join(&date_string);
            let output_dir_string = output_dir.to_string_lossy().into_owned();
            let existing: Option<(String, String, String, bool)> = transaction
                .query_row(
                    "SELECT id, batch_id, status, dismissed FROM newspaper_jobs
                     WHERE edition_code = ?1 AND publication_date = ?2 AND output_dir = ?3",
                    params![edition.code, date_string, output_dir_string],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            if let Some((existing_job_id, existing_batch_id, existing_status, existing_dismissed)) =
                existing
            {
                skipped_count = skipped_count.saturating_add(1);
                let marker_missing = match completed_markers {
                    Some(markers) => !markers.contains(&output_dir_string),
                    None => !output_dir.join(".complete").is_file(),
                };
                let should_requeue = marker_missing
                    && matches!(
                        existing_status.as_str(),
                        "completed" | "failed" | "unavailable" | "partial" | "cancelled"
                    );
                let should_restore = existing_dismissed
                    && matches!(existing_status.as_str(), "completed" | "partial");
                if should_requeue {
                    transaction.execute(
                        "UPDATE newspaper_pages
                             SET status = 'pending', error = NULL, updated_at = ?2
                             WHERE job_id = ?1 AND status IN ('failed', 'cancelled')",
                        params![existing_job_id, now],
                    )?;
                }
                if should_requeue || should_restore {
                    transaction.execute(
                        "UPDATE newspaper_jobs
                             SET status = CASE WHEN ?4 THEN 'queued' ELSE status END,
                                 retry_at = CASE WHEN ?4 THEN NULL ELSE retry_at END,
                                 failed_count = CASE WHEN ?4 THEN 0 ELSE failed_count END,
                                 warning = CASE WHEN ?4 THEN NULL ELSE warning END,
                                 paused = CASE WHEN ?4 THEN 0 ELSE paused END,
                                 dismissed = 0,
                                 queue_position = CASE WHEN ?4 THEN ?3 ELSE queue_position END,
                                 completed_at = CASE WHEN ?4 THEN NULL ELSE completed_at END,
                                 updated_at = ?2
                             WHERE id = ?1",
                        params![existing_job_id, now, next_queue_position, should_requeue],
                    )?;
                }
                if should_requeue {
                    next_queue_position += 1;
                    transaction.execute(
                        "UPDATE newspaper_batches
                             SET status = 'queued', scheduled_at = NULL, completed_at = NULL,
                                 updated_at = ?2 WHERE id = ?1",
                        params![existing_batch_id, now],
                    )?;
                }
                continue;
            }
            if workflow_enabled {
                let key = (
                    edition.code.clone(),
                    date_string.clone(),
                    output_dir_string.clone(),
                );
                if workflow_keys.contains(&key) {
                    skipped_count = skipped_count.saturating_add(1);
                    continue;
                }
                // Older versions removed the job but retained successful workflows.
                // Replace only on explicit resubmission with neither job nor marker.
                if let Some(ids) = detached.remove(&key) {
                    let complete = match completed_markers {
                        Some(markers) => markers.contains(&output_dir_string),
                        None => output_dir.join(".complete").is_file(),
                    };
                    if complete {
                        skipped_count = skipped_count.saturating_add(1);
                        workflow_keys.insert(key);
                        continue;
                    }
                    for id in ids {
                        SqliteWorkflowRepository.delete_run_if_terminal(&transaction, &id)?;
                    }
                }
                workflow_keys.insert(key);
                let index = created.len() as i64;
                let ready_at = match scheduled {
                    Some(timestamp) => {
                        Some(timestamp.saturating_add(index * i64::from(request.delay_seconds)))
                    }
                    None if index > 0 && request.delay_seconds > 0 => {
                        Some(now.saturating_add(index * i64::from(request.delay_seconds)))
                    }
                    None => None,
                };
                let job = NewspaperJob {
                    id: job_id,
                    batch_id: batch_id.clone(),
                    edition_code: edition.code.clone(),
                    edition_name: edition.name_zh.clone(),
                    publication_date: date_string,
                    status: "queued".to_string(),
                    output_dir: output_dir_string,
                    page_count: 0,
                    completed_count: 0,
                    failed_count: 0,
                    retry_at: None,
                    retry_count: 0,
                    warning: None,
                    queue_position: next_queue_position,
                    paused: false,
                    dismissed: false,
                    created_at: now,
                    updated_at: now,
                    completed_at: None,
                };
                pending_submits.push((
                    job.clone(),
                    NewspaperWorkflowRequest {
                        schema_version: 1,
                        batch_id: batch_id.clone(),
                        edition_code: edition.code.clone(),
                        edition_name: edition.name_zh.clone(),
                        edition_publication_date: edition_publication_date.clone(),
                        publication_date: job.publication_date.clone(),
                        queue_position: next_queue_position,
                        delay_seconds: request.delay_seconds,
                        scheduled_at: scheduled,
                        optimize_images: request.optimize_images,
                    },
                    ready_at,
                ));
                created.push(job);
                next_queue_position += 1;
                continue;
            }
            transaction.execute(
                "INSERT INTO newspaper_jobs
                    (id, batch_id, edition_code, edition_publication_date, publication_date,
                     status, output_dir, queue_position, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?8)
                    ON CONFLICT(edition_code, publication_date, output_dir) DO NOTHING",
                params![
                    job_id,
                    batch_id,
                    edition.code,
                    edition_publication_date,
                    date_string,
                    output_dir_string,
                    next_queue_position,
                    now,
                ],
            )?;
            if transaction.changes() == 0 {
                skipped_count = skipped_count.saturating_add(1);
                continue;
            }
            created.push(NewspaperJob {
                id: job_id,
                batch_id: batch_id.clone(),
                edition_code: edition.code.clone(),
                edition_name: edition.name_zh.clone(),
                publication_date: date_string,
                status: "queued".to_string(),
                output_dir: output_dir_string,
                page_count: 0,
                completed_count: 0,
                failed_count: 0,
                retry_at: None,
                retry_count: 0,
                warning: None,
                queue_position: next_queue_position,
                paused: false,
                dismissed: false,
                created_at: now,
                updated_at: now,
                completed_at: None,
            });
            next_queue_position += 1;
        }
    }
    if created.is_empty() && skipped_count == 0 {
        return Err(BatchCreationError::Validation(
            "The selected editions do not publish on the chosen dates.".to_string(),
        ));
    }
    if created.is_empty() {
        // Existing jobs were reused in their original batches.
        transaction.execute(
            "DELETE FROM newspaper_batches WHERE id = ?1",
            params![batch_id],
        )?;
    }
    for (job, workflow_request, ready_at) in pending_submits {
        SqliteWorkflowRepository.insert_run_with_steps_and_event_in_transaction(
            &transaction,
            &NewWorkflowRun {
                id: job.id.clone(),
                workflow_type: WorkflowType::newspaper_download(),
                provider: "newspaper".to_string(),
                legacy_origin: None,
                legacy_id: None,
                request_json: serde_json::to_string(&workflow_request)?,
                output_root: job.output_dir,
                created_at: job.created_at,
                ready_at,
            },
            &[NewWorkflowStep {
                id: format!("{}-execute", job.id),
                step_key: workflow_request.edition_code,
                step_type: StepType::newspaper_execute(),
                created_at: job.created_at,
            }],
            "submitted",
            "{}",
        )?;
    }
    transaction.commit()?;
    let batch = NewspaperBatch {
        id: batch_id,
        status: if created.is_empty() {
            "completed".to_string()
        } else {
            batch_status.to_string()
        },
        destination: request.destination,
        scheduled_at: scheduled,
        delay_seconds: request.delay_seconds,
        optimize_images: request.optimize_images,
        optimization_profile: request.optimization_profile,
        optimization_quality: request.optimization_quality,
        keep_original_jpg: request.keep_original_jpg,
        created_at: now,
        updated_at: now,
    };
    Ok(CreateNewspaperBatchResponse {
        batch,
        jobs: created,
        skipped_count,
    })
}

pub(super) fn list(connection: &Connection) -> Result<Vec<NewspaperBatch>, String> {
    let mut statement = connection
        .prepare(
            "SELECT id, status, destination, scheduled_at, delay_seconds, optimize_images,
                optimization_profile, optimization_quality, keep_original_jpg, created_at, updated_at
         FROM newspaper_batches ORDER BY created_at DESC",
        )
        .map_err(|error| error.to_string())?;
    let result = statement
        .query_map([], |row| {
            Ok(NewspaperBatch {
                id: row.get(0)?,
                status: row.get(1)?,
                destination: row.get(2)?,
                scheduled_at: row.get(3)?,
                delay_seconds: row.get(4)?,
                optimize_images: row.get(5)?,
                optimization_profile: row.get(6)?,
                optimization_quality: row.get(7)?,
                keep_original_jpg: row.get(8)?,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string());
    result
}

pub(super) fn pause(writer: &DatabaseWriter, batch_id: &str, paused: bool) -> Result<(), String> {
    let batch_id = batch_id.to_string();
    writer
        .execute(
            DatabaseWriteContext {
                operation: "pause_newspaper_batch",
                provider: DatabaseProvider::Newspaper,
                workflow_id: Some(batch_id.clone()),
            },
            move |connection| {
                connection.execute(
                    "UPDATE newspaper_batches SET status = ?2, updated_at = ?3
             WHERE id = ?1 AND status IN ('queued', 'scheduled', 'active', 'paused')",
                    params![
                        batch_id,
                        if paused { "paused" } else { "queued" },
                        Timestamp::now().as_second()
                    ],
                )?;
                Ok(())
            },
        )
        .map_err(|error| error.to_string())
}

pub(super) fn cancel(writer: &DatabaseWriter, batch_id: &str) -> Result<(), String> {
    let batch_id = batch_id.to_string();
    writer.execute(DatabaseWriteContext { operation: "cancel_newspaper_batch", provider: DatabaseProvider::Newspaper, workflow_id: Some(batch_id.clone()) }, move |connection| {
        let now = Timestamp::now().as_second();
        let tx = connection.transaction()?;
        tx.execute("UPDATE newspaper_batches SET status = 'cancelled', updated_at = ?2 WHERE id = ?1", params![batch_id, now])?;
        tx.execute("UPDATE newspaper_jobs SET status = 'cancelled', updated_at = ?2 WHERE batch_id = ?1 AND status IN ('queued', 'active', 'optimizing')", params![batch_id, now])?;
        tx.commit()?;
        Ok(())
    }).map_err(|error| error.to_string())
}

pub(super) fn validate_request(request: &CreateNewspaperBatchRequest) -> Result<(), String> {
    if request.destination.trim().is_empty() {
        return Err("Choose a newspaper download folder.".to_string());
    }
    if request.delay_seconds > 3_600 {
        return Err("Delay must be between 0 and 3,600 seconds.".to_string());
    }
    if !matches!(
        request.optimization_profile.as_str(),
        "webp_high" | "webp_balanced"
    ) {
        return Err("Unsupported image optimization profile.".to_string());
    }
    if !(25..=95).contains(&request.optimization_quality) {
        return Err("Image quality must be between 25 and 95.".to_string());
    }
    Ok(())
}

pub(super) fn parse_date(value: &str) -> Result<Date, String> {
    Date::strptime("%Y-%m-%d", value).map_err(|_| format!("Invalid publication date: {value}"))
}

pub(super) fn finish_if_terminal(connection: &Connection, batch_id: &str) -> Result<(), String> {
    let remaining_jobs: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM newspaper_jobs
         WHERE batch_id = ?1 AND status IN ('queued', 'active', 'optimizing')",
            params![batch_id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let remaining_runs: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM workflow_runs
             WHERE workflow_type = 'newspaper_download'
               AND state IN ('queued', 'running', 'paused', 'retry_wait', 'cancelling')
               AND json_extract(request_json, '$.batchId') = ?1",
            params![batch_id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let remaining = remaining_jobs.saturating_add(remaining_runs);
    if remaining == 0 {
        let warnings: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_jobs
             WHERE batch_id = ?1 AND status IN ('partial', 'failed', 'unavailable')",
                params![batch_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        connection.execute(
            "UPDATE newspaper_batches SET status = ?2, completed_at = ?3, updated_at = ?3 WHERE id = ?1",
            params![
                batch_id,
                if warnings > 0 { "completed_with_warnings" } else { "completed" },
                Timestamp::now().as_second()
            ],
        ).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::database_diagnostics::DatabaseDiagnostics;
    use crate::app::database_writer::DatabaseWriter;
    use crate::newspaper::models::{CreateNewspaperBatchRequest, DateMode};
    use crate::workflow::application::runtime::WorkflowRuntime;
    use tempfile::tempdir;

    fn request(destination: &Path, date: &str) -> CreateNewspaperBatchRequest {
        CreateNewspaperBatchRequest {
            edition_codes: vec!["NY".to_string()],
            date_mode: DateMode::Single,
            start_date: date.to_string(),
            end_date: None,
            destination: destination.to_string_lossy().into_owned(),
            scheduled_at: None,
            delay_seconds: 15,
            optimize_images: true,
            optimization_profile: "webp_high".to_string(),
            optimization_quality: 92,
            keep_original_jpg: false,
        }
    }

    fn workflow_harness() -> (
        tempfile::TempDir,
        DatabaseWriter,
        WorkflowRuntime,
        std::path::PathBuf,
    ) {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = crate::cache::initialize_database(&db_path).unwrap();
        drop(connection);
        let writer =
            DatabaseWriter::start(db_path.clone(), DatabaseDiagnostics::default()).unwrap();
        (
            directory,
            writer.clone(),
            WorkflowRuntime::new(writer),
            db_path,
        )
    }

    #[test]
    fn duplicate_requests_leave_no_empty_batches() {
        let (dir, writer, _, path) = workflow_harness();
        let submit = || create(&writer, request(dir.path(), "2026-12-31")).unwrap();
        assert_eq!(submit().jobs.len(), 1);
        assert_eq!(submit().skipped_count, 1);
        let db = crate::cache::open_runtime(&path).unwrap();
        let batches: i64 = db
            .query_row("SELECT COUNT(*) FROM newspaper_batches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(batches, 1);
        writer.shutdown().unwrap();
    }

    #[test]
    fn production_create_writes_workflow_runs_not_newspaper_jobs() {
        let (directory, writer, runtime, db_path) = workflow_harness();
        let destination = directory.path().join("papers");
        let response = create(&writer, request(&destination, "2026-07-24")).unwrap();
        assert_eq!(response.jobs.len(), 1);
        assert_eq!(response.jobs[0].edition_code, "NY");
        assert_eq!(response.jobs[0].status, "queued");

        let connection = crate::cache::open_runtime(&db_path).unwrap();
        let job_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM newspaper_jobs", [], |row| row.get(0))
            .unwrap();
        let batch_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM newspaper_batches", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(job_count, 0);
        assert_eq!(batch_count, 1);

        let runs = runtime.list_newspaper_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, response.jobs[0].id);
        let parsed: NewspaperWorkflowRequest = serde_json::from_str(&runs[0].request_json).unwrap();
        assert_eq!(parsed.batch_id, response.batch.id);
        assert_eq!(parsed.edition_code, "NY");
        writer.shutdown().unwrap();
    }

    #[test]
    fn manual_retry_replaces_only_detached_successes_without_complete_files() {
        let (directory, writer, runtime, db_path) = workflow_harness();
        let destination = directory.path().join("papers");
        let connection = crate::cache::open_runtime(&db_path).unwrap();
        for (date, state) in [
            ("2026-12-31", "succeeded_with_warnings"),
            ("2027-01-01", "succeeded"),
        ] {
            let submit = || create(&writer, request(&destination, date)).unwrap();
            let original = submit().jobs.remove(0);
            assert_eq!(submit().skipped_count, 1);
            assert!(!runtime.delete_run_if_terminal(original.id.clone()).unwrap());
            connection
                .execute(
                    "UPDATE workflow_runs SET state = ?1 WHERE id = ?2",
                    params![state, original.id],
                )
                .unwrap();
            let output = Path::new(&original.output_dir);
            std::fs::create_dir_all(output).unwrap();
            let marker = output.join(".complete");
            std::fs::write(&marker, b"done").unwrap();
            assert_eq!(submit().skipped_count, 1);
            assert!(runtime.get_run(original.id.clone()).unwrap().is_some());
            std::fs::remove_file(marker).unwrap();

            let replacement = submit();
            assert_eq!(replacement.jobs.len(), 1);
            assert_ne!(replacement.jobs[0].id, original.id);
            assert!(runtime.get_run(original.id).unwrap().is_none());
            assert_eq!(submit().skipped_count, 1);
        }
        assert_eq!(runtime.list_newspaper_runs(10).unwrap().len(), 2);
        writer.shutdown().unwrap();
    }

    #[test]
    fn removing_release_wait_cleans_up_the_workflow() {
        let (directory, writer, runtime, db_path) = workflow_harness();
        let destination = directory.path().join("papers");
        let original = create(&writer, request(&destination, "2026-12-31")).unwrap();
        let id = original.jobs[0].id.clone();
        let connection = crate::cache::open_runtime(&db_path).unwrap();
        connection
            .execute(
                "UPDATE workflow_runs SET state = 'succeeded_with_warnings' WHERE id = ?1",
                [&id],
            )
            .unwrap();
        assert!(runtime.delete_run_if_terminal(id.clone()).unwrap());
        assert!(runtime.get_run(id).unwrap().is_none());
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM workflow_events", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        writer.shutdown().unwrap();
    }

    #[test]
    fn removing_the_first_job_keeps_unmaterialized_siblings() {
        let (dir, writer, _runtime, path) = workflow_harness();
        let destination = dir.path().join("papers");
        let mut input = request(&destination, "2026-12-31");
        input.edition_codes.push("LA".to_owned());
        let response = create(&writer, input).unwrap();
        assert_eq!(response.jobs.len(), 2);
        let job = &response.jobs[0];
        let mut db = crate::cache::open_runtime(&path).unwrap();
        db.execute(
            "INSERT INTO newspaper_jobs
             (id, batch_id, edition_code, publication_date, status, output_dir, created_at, updated_at)
             VALUES (?1,?2,?3,?4,'completed',?5,1,2)",
            params![job.id,job.batch_id,job.edition_code,job.publication_date,job.output_dir],
        ).unwrap();
        std::fs::create_dir_all(&job.output_dir).unwrap();
        super::super::job_service::delete_with_connection(&mut db, &job.id)
            .unwrap()
            .unwrap()
            .finish()
            .unwrap();
        let status: String = db
            .query_row(
                "SELECT status FROM newspaper_batches WHERE id=?1",
                [&job.batch_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "queued");
        writer.shutdown().unwrap();
    }

    #[test]
    fn finish_if_terminal_waits_for_pending_workflow_runs() {
        let (directory, writer, _runtime, db_path) = workflow_harness();
        let destination = directory.path().join("papers");
        let response = create(&writer, request(&destination, "2026-07-24")).unwrap();
        let connection = crate::cache::open_runtime(&db_path).unwrap();
        finish_if_terminal(&connection, &response.batch.id).unwrap();
        let status: String = connection
            .query_row(
                "SELECT status FROM newspaper_batches WHERE id = ?1",
                params![response.batch.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "queued");
        writer.shutdown().unwrap();
    }
}
