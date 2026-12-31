//! Local-first newspaper reader queries and reading-progress persistence.
//!
//! This module returns metadata and protocol URLs only. It must not decode or scan
//! newspaper page files while opening the reader.

mod sync;
pub(crate) use sync::{key as reading_key, load_reading, reading_state, update_reading, Change};

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::app::database_diagnostics::DatabaseProvider;
use crate::app::database_writer::{DatabaseWriteContext, DatabaseWriter};

use super::{
    models::{NewspaperPage, NewspaperReadingProgress},
    thumbnails,
};

#[derive(Debug, thiserror::Error)]
enum ReadingProgressError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}")]
    Validation(String),
}

pub(crate) fn require_visible(db: &Connection, job: &str) -> Result<(), String> {
    db.query_row(
        "SELECT 1 FROM newspaper_jobs WHERE id=?1 AND dismissed=0
         AND status IN ('completed','partial') AND completed_count>0",
        [job],
        |_| Ok(()),
    )
    .map_err(|_| "Edition unavailable.".to_owned())
}

pub(super) fn manifest(db_path: &Path, job_id: &str) -> Result<Vec<NewspaperPage>, String> {
    let connection = crate::cache::open_runtime(db_path).map_err(|error| error.to_string())?;
    manifest_on(&connection, job_id)
}

pub(crate) fn manifest_on(
    connection: &Connection,
    job_id: &str,
) -> Result<Vec<NewspaperPage>, String> {
    let mut statement = connection
        .prepare(
            "SELECT id, job_id, page_number, section_name, source_url,
                    COALESCE(optimized_path, original_path), status, final_bytes, checksum, error,
                    pixel_width, pixel_height, media_version
             FROM newspaper_pages WHERE job_id = ?1 ORDER BY page_number",
        )
        .map_err(|error| error.to_string())?;
    let result = statement
        .query_map(params![job_id], |row| {
            let status = row.get::<_, String>(6)?;
            let page_id = row.get::<_, String>(0)?;
            let media_version = row.get::<_, i64>(12)?;
            Ok(NewspaperPage {
                id: page_id.clone(),
                job_id: row.get(1)?,
                page_number: row.get(2)?,
                section_name: row.get(3)?,
                source_url: row.get(4)?,
                display_path: row.get(5)?,
                status: status.clone(),
                final_bytes: row.get(7)?,
                checksum: row.get(8)?,
                error: row.get(9)?,
                canonical_index: 0,
                media_url: (status == "completed")
                    .then(|| thumbnails::page_url(&page_id, media_version)),
                pixel_width: row.get(10)?,
                pixel_height: row.get(11)?,
                media_version,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(result
        .into_iter()
        .enumerate()
        .map(|(index, mut page)| {
            page.canonical_index = index as u32;
            page
        })
        .collect())
}

pub(crate) fn save_progress(
    writer: &DatabaseWriter,
    job_id: &str,
    page_id: &str,
    updated_at: i64,
) -> Result<NewspaperReadingProgress, String> {
    let job_id = job_id.to_string();
    let page_id = page_id.to_string();
    // Preserve validation messages while allowing the writer to classify and
    // count SQLite failures from the entire read-mark/progress transaction.
    writer
        .execute_grouped(
            DatabaseWriteContext {
                operation: "save_newspaper_reading_progress",
                provider: DatabaseProvider::Newspaper,
                workflow_id: Some(job_id.clone()),
            },
            move |connection| match save_progress_with_connection(
                connection, &job_id, &page_id, updated_at,
            ) {
                Ok(progress) => Ok(Ok(progress)),
                Err(ReadingProgressError::Validation(message)) => Ok(Err(message)),
                Err(ReadingProgressError::Sqlite(error)) => Err(error.into()),
            },
        )
        .map_err(|error| error.to_string())?
}

fn mark_read(
    transaction: &Connection,
    job_id: &str,
    page_id: &str,
    updated_at: i64,
) -> Result<u32, ReadingProgressError> {
    let page_index: u32 = transaction
        .query_row(
            "SELECT (SELECT COUNT(*) FROM newspaper_pages earlier
                 WHERE earlier.job_id = p.job_id AND earlier.page_number < p.page_number)
         FROM newspaper_pages p WHERE p.id = ?2 AND p.job_id = ?1 AND p.status = 'completed'",
            params![job_id, page_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| {
            ReadingProgressError::Validation(
                "Reading progress can only be saved for a completed page in this newspaper."
                    .to_string(),
            )
        })?;
    transaction.execute(
        "INSERT OR IGNORE INTO newspaper_read_pages (job_id, page_id, page_index, viewed_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![job_id, page_id, page_index, updated_at],
    )?;
    Ok(page_index)
}

fn save_progress_with_connection(
    transaction: &Connection,
    job_id: &str,
    page_id: &str,
    updated_at: i64,
) -> Result<NewspaperReadingProgress, ReadingProgressError> {
    let page_index = mark_read(transaction, job_id, page_id, updated_at)?;
    // Preserve distinct coverage even when an earlier save arrives late.
    // Repeated flushes of the same position do not bump recency on every retry.
    transaction.execute(
        "INSERT INTO newspaper_reading_progress
          (job_id, last_page_id, last_page_index, furthest_page_index, updated_at)
         VALUES (?1, ?2, ?3, ?3, ?4)
         ON CONFLICT(job_id) DO UPDATE SET
            last_page_id = CASE WHEN excluded.updated_at >= updated_at
                                THEN excluded.last_page_id ELSE last_page_id END,
            last_page_index = CASE WHEN excluded.updated_at >= updated_at
                                   THEN excluded.last_page_index ELSE last_page_index END,
            furthest_page_index = MAX(furthest_page_index, excluded.furthest_page_index),
            updated_at = MAX(updated_at, excluded.updated_at)
         WHERE excluded.furthest_page_index > furthest_page_index
            OR (excluded.updated_at >= updated_at
                AND (last_page_id != excluded.last_page_id OR last_page_index != excluded.last_page_index
                     OR excluded.updated_at >= updated_at + 60))",
        params![job_id, page_id, page_index, updated_at],
    )?;
    progress_for_job(transaction, job_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows.into())
}

pub(super) fn list_progress(
    connection: &Connection,
) -> Result<Vec<NewspaperReadingProgress>, String> {
    let mut statement = connection
        .prepare(
            "SELECT p.job_id, p.last_page_id, p.last_page_index, p.furthest_page_index,
                    (SELECT COUNT(*) FROM newspaper_read_pages viewed WHERE viewed.job_id = p.job_id),
                    p.updated_at
             FROM newspaper_reading_progress p
             ORDER BY p.updated_at DESC",
        )
        .map_err(|error| error.to_string())?;
    let result = statement
        .query_map([], row_to_progress)
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string());
    result
}

fn progress_for_job(
    connection: &Connection,
    job_id: &str,
) -> rusqlite::Result<Option<NewspaperReadingProgress>> {
    connection
        .query_row(
            "SELECT p.job_id, p.last_page_id, p.last_page_index, p.furthest_page_index,
                    (SELECT COUNT(*) FROM newspaper_read_pages viewed WHERE viewed.job_id = p.job_id),
                    p.updated_at
             FROM newspaper_reading_progress p WHERE p.job_id = ?1",
            params![job_id],
            row_to_progress,
        )
        .optional()
}

fn row_to_progress(row: &rusqlite::Row<'_>) -> rusqlite::Result<NewspaperReadingProgress> {
    Ok(NewspaperReadingProgress {
        job_id: row.get(0)?,
        last_page_id: row.get(1)?,
        last_page_index: row.get(2)?,
        furthest_page_index: row.get(3)?,
        read_page_count: row.get(4)?,
        updated_at: row.get(5)?,
    })
}
