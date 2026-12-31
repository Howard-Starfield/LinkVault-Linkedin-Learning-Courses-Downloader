//! Shared application database lifecycle and runtime connection policy.
//!
//! Startup owns version checks, verified pre-migration backups, provider
//! schema installation, WAL activation and integrity checks. Ordinary runtime
//! connections apply policy only and never execute schema work. The serialized
//! writer boundary remains a separate Phase 1 checkpoint.

use crate::app::database_diagnostics::{
    DatabaseDiagnosticInput, DatabaseDiagnosticKind, DatabaseDiagnosticOutcome,
    DatabaseDiagnostics, DatabaseErrorClass, DatabaseProvider,
};
use crate::app::database_writer::{DatabaseWriteContext, DatabaseWriteError, DatabaseWriter};
use rusqlite::{
    backup::Backup, params, Connection, OptionalExtension, Result, TransactionBehavior,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

// Bump this whenever any provider-owned schema changes. Provider migrations run
// only while advancing this global version, so leaving it unchanged would make
// existing installations skip new columns that fresh databases already have.
pub const CURRENT_SCHEMA_VERSION: i32 = 18;
const DATABASE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const BACKUP_PAGES_PER_STEP: i32 = 128;
const BACKUP_STEP_PAUSE: Duration = Duration::from_millis(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseInitialization {
    pub from_version: i32,
    pub to_version: i32,
    pub backup_path: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum DatabaseLifecycleError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(
        "UNSUPPORTED_SCHEMA_VERSION: database version {found} is newer than supported version {supported}"
    )]
    UnsupportedSchemaVersion { found: i32, supported: i32 },
    #[error("BACKUP_INTEGRITY_FAILED: backup at {path} returned {result}")]
    BackupIntegrityFailed { path: PathBuf, result: String },
    #[error("DATABASE_INTEGRITY_FAILED: database returned {0}")]
    DatabaseIntegrityFailed(String),
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS course_cache (
    course_slug TEXT PRIMARY KEY NOT NULL,
    source_url TEXT NOT NULL,
    title TEXT,
    payload_json TEXT NOT NULL,
    fetched_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY NOT NULL,
    course_slug TEXT NOT NULL,
    source_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('queued', 'active', 'completed', 'failed', 'cancelled')),
    selected_quality TEXT NOT NULL,
    download_videos INTEGER NOT NULL,
    download_exercises INTEGER NOT NULL,
    download_subtitles INTEGER NOT NULL,
    download_quizzes INTEGER NOT NULL DEFAULT 1,
    quiz_hints_json TEXT NOT NULL DEFAULT '[]',
    output_dir TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0,
    scheduled_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS job_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    message TEXT NOT NULL,
    payload_json TEXT,
    created_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES jobs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL,
    artifact_type TEXT NOT NULL CHECK (artifact_type IN ('video', 'subtitle', 'quiz', 'study_guide', 'exercise_zip', 'exercise_file')),
    path TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'active', 'completed', 'failed', 'cancelled', 'skipped')),
    size_bytes INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES jobs(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status);
CREATE INDEX IF NOT EXISTS idx_job_events_job ON job_events(job_id);
CREATE INDEX IF NOT EXISTS idx_artifacts_job ON artifacts(job_id);
CREATE INDEX IF NOT EXISTS idx_job_events_recent
    ON job_events(created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS coursera_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    class_name TEXT NOT NULL,
    status TEXT NOT NULL,
    options_json TEXT NOT NULL,
    output_dir TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    counts_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS coursera_job_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES coursera_jobs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS coursera_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_coursera_jobs_status ON coursera_jobs(status);
CREATE INDEX IF NOT EXISTS idx_coursera_events_job ON coursera_job_events(job_id);

CREATE TABLE IF NOT EXISTS youtube_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    source_url TEXT NOT NULL,
    video_id TEXT NOT NULL,
    title TEXT,
    status TEXT NOT NULL,
    output_dir TEXT NOT NULL,
    warning TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_youtube_jobs_status ON youtube_jobs(status);
"#;

pub fn initialize_database(
    path: &Path,
) -> std::result::Result<(Connection, DatabaseInitialization), DatabaseLifecycleError> {
    initialize_database_with_diagnostics(path, &DatabaseDiagnostics::default())
}

pub fn initialize_database_with_diagnostics(
    path: &Path,
    diagnostics: &DatabaseDiagnostics,
) -> std::result::Result<(Connection, DatabaseInitialization), DatabaseLifecycleError> {
    let started = std::time::Instant::now();
    let result = initialize_database_inner(path, diagnostics);
    diagnostics.record(DatabaseDiagnosticInput {
        kind: DatabaseDiagnosticKind::Initialization,
        operation: "initialize_database",
        provider: DatabaseProvider::App,
        workflow_id: None,
        elapsed: started.elapsed(),
        queue_depth: 0,
        outcome: if result.is_ok() {
            DatabaseDiagnosticOutcome::Ok
        } else {
            DatabaseDiagnosticOutcome::Error
        },
        error_class: result
            .as_ref()
            .err()
            .map(DatabaseLifecycleError::diagnostic_class),
    });
    result
}

fn initialize_database_inner(
    path: &Path,
    diagnostics: &DatabaseDiagnostics,
) -> std::result::Result<(Connection, DatabaseInitialization), DatabaseLifecycleError> {
    let connection = Connection::open(path)?;
    configure_connection(&connection)?;

    let from_version = schema_version(&connection)?;
    if from_version > CURRENT_SCHEMA_VERSION {
        return Err(DatabaseLifecycleError::UnsupportedSchemaVersion {
            found: from_version,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }

    let backup_path =
        if from_version < CURRENT_SCHEMA_VERSION && database_has_application_tables(&connection)? {
            let started = std::time::Instant::now();
            let result =
                create_migration_backup(&connection, path, from_version, CURRENT_SCHEMA_VERSION);
            diagnostics.record(DatabaseDiagnosticInput {
                kind: DatabaseDiagnosticKind::Backup,
                operation: "create_migration_backup",
                provider: DatabaseProvider::App,
                workflow_id: None,
                elapsed: started.elapsed(),
                queue_depth: 0,
                outcome: if result.is_ok() {
                    DatabaseDiagnosticOutcome::Ok
                } else {
                    DatabaseDiagnosticOutcome::Error
                },
                error_class: result
                    .as_ref()
                    .err()
                    .map(DatabaseLifecycleError::diagnostic_class),
            });
            Some(result?)
        } else {
            None
        };

    if from_version < CURRENT_SCHEMA_VERSION {
        let started = std::time::Instant::now();
        let result = (|| {
            initialize(&connection)?;
            connection.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
            Ok::<(), rusqlite::Error>(())
        })();
        diagnostics.record(DatabaseDiagnosticInput {
            kind: DatabaseDiagnosticKind::Migration,
            operation: "migrate_database",
            provider: DatabaseProvider::App,
            workflow_id: None,
            elapsed: started.elapsed(),
            queue_depth: 0,
            outcome: if result.is_ok() {
                DatabaseDiagnosticOutcome::Ok
            } else {
                DatabaseDiagnosticOutcome::Error
            },
            error_class: result.as_ref().err().map(|_| DatabaseErrorClass::Migration),
        });
        result?;
    }

    set_wal_mode(&connection)?;
    verify_database_integrity(&connection)?;

    Ok((
        connection,
        DatabaseInitialization {
            from_version,
            to_version: CURRENT_SCHEMA_VERSION,
            backup_path,
        },
    ))
}

impl DatabaseLifecycleError {
    fn diagnostic_class(&self) -> DatabaseErrorClass {
        match self {
            Self::Sqlite(rusqlite::Error::SqliteFailure(code, _)) => match code.code {
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                    DatabaseErrorClass::Busy
                }
                _ => DatabaseErrorClass::Sqlite,
            },
            Self::Sqlite(_) => DatabaseErrorClass::Sqlite,
            Self::Io(_) => DatabaseErrorClass::Io,
            Self::UnsupportedSchemaVersion { .. } => DatabaseErrorClass::UnsupportedSchema,
            Self::BackupIntegrityFailed { .. } => DatabaseErrorClass::BackupIntegrity,
            Self::DatabaseIntegrityFailed(_) => DatabaseErrorClass::DatabaseIntegrity,
        }
    }
}

pub fn open_runtime(path: &Path) -> Result<Connection> {
    let connection = Connection::open(path)?;
    configure_connection(&connection)?;
    Ok(connection)
}

fn configure_connection(connection: &Connection) -> Result<()> {
    connection.busy_timeout(DATABASE_BUSY_TIMEOUT)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

pub(crate) fn schema_version(connection: &Connection) -> Result<i32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn database_has_application_tables(connection: &Connection) -> Result<bool> {
    connection.query_row(
        "SELECT EXISTS(
            SELECT 1
            FROM sqlite_master
            WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
        )",
        [],
        |row| row.get(0),
    )
}

fn create_migration_backup(
    source: &Connection,
    source_path: &Path,
    from_version: i32,
    to_version: i32,
) -> std::result::Result<PathBuf, DatabaseLifecycleError> {
    let backup_path = unique_backup_path(source_path, from_version, to_version)?;
    let mut destination = Connection::open(&backup_path)?;

    {
        let backup = Backup::new(source, &mut destination)?;
        backup.run_to_completion(BACKUP_PAGES_PER_STEP, BACKUP_STEP_PAUSE, None)?;
    }
    drop(destination);
    verify_backup_file_integrity(&backup_path)?;

    Ok(backup_path)
}

fn unique_backup_path(
    source_path: &Path,
    from_version: i32,
    to_version: i32,
) -> std::result::Result<PathBuf, std::io::Error> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    unique_backup_path_with_nonce(source_path, from_version, to_version, nonce)
}

fn unique_backup_path_with_nonce(
    source_path: &Path,
    from_version: i32,
    to_version: i32,
    nonce: u128,
) -> std::result::Result<PathBuf, std::io::Error> {
    let file_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("linkvault.sqlite3");
    for suffix in 0..100_u32 {
        let candidate = source_path.with_file_name(format!(
            "{file_name}.pre-migration-v{from_version}-to-v{to_version}-{nonce}-{suffix}.bak"
        ));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique migration backup path",
    ))
}

fn verify_backup_file_integrity(
    backup_path: &Path,
) -> std::result::Result<(), DatabaseLifecycleError> {
    let unreadable = || DatabaseLifecycleError::BackupIntegrityFailed {
        path: backup_path.to_path_buf(),
        result: "unreadable".to_string(),
    };
    let connection =
        Connection::open_with_flags(backup_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| unreadable())?;
    let integrity: String = connection
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .map_err(|_| unreadable())?;
    if integrity == "ok" {
        Ok(())
    } else {
        Err(DatabaseLifecycleError::BackupIntegrityFailed {
            path: backup_path.to_path_buf(),
            result: integrity,
        })
    }
}

fn set_wal_mode(connection: &Connection) -> Result<()> {
    let mode: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if mode.eq_ignore_ascii_case("wal") || mode.eq_ignore_ascii_case("memory") {
        return Ok(());
    }
    Err(rusqlite::Error::ExecuteReturnedResults)
}

fn verify_database_integrity(
    connection: &Connection,
) -> std::result::Result<(), DatabaseLifecycleError> {
    let integrity: String = connection.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    if integrity == "ok" {
        Ok(())
    } else {
        Err(DatabaseLifecycleError::DatabaseIntegrityFailed(integrity))
    }
}

pub fn initialize(connection: &Connection) -> Result<()> {
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.execute_batch(SCHEMA)?;
    crate::newspaper::storage::initialize(connection)?;
    connection.execute_batch(include_str!("database_migrations/collections_v16.sql"))?;
    if !connection
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folders'")?
        .exists([])?
    {
        let migration = connection.unchecked_transaction()?;
        migration.execute_batch(include_str!("database_migrations/discovery_v17.sql"))?;
        migration.commit()?;
    }
    connection.execute_batch(include_str!("database_migrations/ocr_v18.sql"))?;
    crate::app::database_migrations::migrate(connection)?;
    migrate_jobs_download_quizzes(connection)?;
    migrate_jobs_source_url(connection)?;
    migrate_jobs_quiz_hints(connection)?;
    migrate_jobs_paused(connection)?;
    migrate_jobs_scheduled_at(connection)?;
    migrate_artifacts_known_types(connection)?;
    // Runs last: the legacy `artifacts` rebuild above drops that table and with
    // it every index attached to it.
    crate::app::database_migrations::install_query_indexes(connection)?;
    Ok(())
}

fn migrate_jobs_download_quizzes(connection: &Connection) -> Result<()> {
    let has_column = connection
        .prepare("PRAGMA table_info(jobs)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "download_quizzes");

    if !has_column {
        connection.execute(
            "ALTER TABLE jobs ADD COLUMN download_quizzes INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }

    Ok(())
}

fn migrate_jobs_source_url(connection: &Connection) -> Result<()> {
    if !table_has_column(connection, "jobs", "source_url")? {
        connection.execute(
            "ALTER TABLE jobs ADD COLUMN source_url TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }

    Ok(())
}

fn migrate_jobs_quiz_hints(connection: &Connection) -> Result<()> {
    if !table_has_column(connection, "jobs", "quiz_hints_json")? {
        connection.execute(
            "ALTER TABLE jobs ADD COLUMN quiz_hints_json TEXT NOT NULL DEFAULT '[]'",
            [],
        )?;
    }

    Ok(())
}

fn migrate_jobs_scheduled_at(connection: &Connection) -> Result<()> {
    if !table_has_column(connection, "jobs", "scheduled_at")? {
        connection.execute("ALTER TABLE jobs ADD COLUMN scheduled_at INTEGER", [])?;
    }

    Ok(())
}

fn migrate_jobs_paused(connection: &Connection) -> Result<()> {
    if !table_has_column(connection, "jobs", "paused")? {
        connection.execute(
            "ALTER TABLE jobs ADD COLUMN paused INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    Ok(())
}

fn table_has_column(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(connection
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>>>()?
        .iter()
        .any(|name| name == column))
}

fn migrate_artifacts_known_types(connection: &Connection) -> Result<()> {
    let create_sql: String = connection.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'artifacts'",
        [],
        |row| row.get(0),
    )?;
    if create_sql.contains("'quiz'") && create_sql.contains("'study_guide'") {
        return Ok(());
    }

    connection.execute_batch(
        r#"
        PRAGMA foreign_keys = OFF;

        CREATE TABLE artifacts_new (
            id TEXT PRIMARY KEY NOT NULL,
            job_id TEXT NOT NULL,
            artifact_type TEXT NOT NULL CHECK (artifact_type IN ('video', 'subtitle', 'quiz', 'study_guide', 'exercise_zip', 'exercise_file')),
            path TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN ('pending', 'active', 'completed', 'failed', 'cancelled', 'skipped')),
            size_bytes INTEGER,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            FOREIGN KEY (job_id) REFERENCES jobs(id) ON DELETE CASCADE
        );

        INSERT INTO artifacts_new (
            id,
            job_id,
            artifact_type,
            path,
            status,
            size_bytes,
            created_at,
            updated_at
        )
        SELECT
            id,
            job_id,
            artifact_type,
            path,
            status,
            size_bytes,
            created_at,
            updated_at
        FROM artifacts;

        DROP TABLE artifacts;
        ALTER TABLE artifacts_new RENAME TO artifacts;

        PRAGMA foreign_keys = ON;
        "#,
    )?;

    Ok(())
}

#[derive(Debug, Error)]
pub enum CacheError {
    #[error(transparent)]
    Writer(#[from] DatabaseWriteError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("setting key may contain secret material and must not be stored in SQLite: {0}")]
    SecretSettingKey(String),
    #[error("invalid job transition from {from} to {to}")]
    InvalidJobTransition { from: String, to: String },
    #[error("job cannot be removed while status is {status}")]
    JobRemovalBlocked { status: String },
    #[error("job cannot be paused or resumed while status is {status}")]
    JobPauseBlocked { status: String },
    #[error("job not found: {0}")]
    JobNotFound(String),
}

type CacheResult<T> = std::result::Result<T, CacheError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingRecord {
    pub key: String,
    pub value_json: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CourseCacheEntry {
    pub course_slug: String,
    pub source_url: String,
    pub title: Option<String>,
    pub payload_json: String,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobRecord {
    pub id: String,
    pub course_slug: String,
    pub source_url: String,
    pub status: String,
    pub selected_quality: String,
    pub download_videos: bool,
    pub download_exercises: bool,
    pub download_subtitles: bool,
    pub download_quizzes: bool,
    pub quiz_hints_json: String,
    pub output_dir: String,
    pub paused: bool,
    pub scheduled_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobEventRecord {
    pub id: i64,
    pub job_id: String,
    pub event_type: String,
    pub message: String,
    pub payload_json: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewJobEvent {
    pub job_id: String,
    pub event_type: String,
    pub message: String,
    pub payload_json: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtifactRecord {
    pub id: String,
    pub job_id: String,
    pub artifact_type: String,
    pub path: String,
    pub status: String,
    pub size_bytes: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadHistoryEntry {
    pub job_id: String,
    pub course_slug: String,
    pub source_url: String,
    pub course_title: String,
    pub output_dir: String,
    pub completed_at: i64,
}

pub fn upsert_setting_json(
    connection: &Connection,
    key: &str,
    value_json: &str,
    updated_at: i64,
) -> CacheResult<()> {
    ensure_non_secret_setting_key(key)?;
    connection.execute(
        r#"
        INSERT INTO settings (key, value_json, updated_at)
        VALUES (?1, ?2, ?3)
        ON CONFLICT(key) DO UPDATE SET
            value_json = excluded.value_json,
            updated_at = excluded.updated_at
        WHERE settings.value_json != excluded.value_json
        "#,
        params![key, value_json, updated_at],
    )?;
    Ok(())
}

pub fn get_setting(connection: &Connection, key: &str) -> CacheResult<Option<SettingRecord>> {
    ensure_non_secret_setting_key(key)?;
    let record = connection
        .query_row(
            "SELECT key, value_json, updated_at FROM settings WHERE key = ?1",
            params![key],
            |row| {
                Ok(SettingRecord {
                    key: row.get(0)?,
                    value_json: row.get(1)?,
                    updated_at: row.get(2)?,
                })
            },
        )
        .optional()?;
    Ok(record)
}

pub fn upsert_course_cache_entry(
    connection: &Connection,
    entry: &CourseCacheEntry,
) -> CacheResult<()> {
    connection.execute(
        r#"
        INSERT INTO course_cache (course_slug, source_url, title, payload_json, fetched_at)
        VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(course_slug) DO UPDATE SET
            source_url = excluded.source_url,
            title = excluded.title,
            payload_json = excluded.payload_json,
            fetched_at = excluded.fetched_at
        "#,
        params![
            &entry.course_slug,
            &entry.source_url,
            &entry.title,
            &entry.payload_json,
            entry.fetched_at
        ],
    )?;
    Ok(())
}

pub fn get_course_cache_entry(
    connection: &Connection,
    course_slug: &str,
) -> CacheResult<Option<CourseCacheEntry>> {
    let entry = connection
        .query_row(
            r#"
            SELECT course_slug, source_url, title, payload_json, fetched_at
            FROM course_cache
            WHERE course_slug = ?1
            "#,
            params![course_slug],
            |row| {
                Ok(CourseCacheEntry {
                    course_slug: row.get(0)?,
                    source_url: row.get(1)?,
                    title: row.get(2)?,
                    payload_json: row.get(3)?,
                    fetched_at: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(entry)
}

pub fn insert_job(connection: &Connection, job: &JobRecord) -> CacheResult<()> {
    connection.execute(
        r#"
        INSERT INTO jobs (
            id,
            course_slug,
            source_url,
            status,
            selected_quality,
            download_videos,
            download_exercises,
            download_subtitles,
            download_quizzes,
            quiz_hints_json,
            output_dir,
            paused,
            scheduled_at,
            created_at,
            updated_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        "#,
        params![
            &job.id,
            &job.course_slug,
            &job.source_url,
            &job.status,
            &job.selected_quality,
            job.download_videos,
            job.download_exercises,
            job.download_subtitles,
            job.download_quizzes,
            &job.quiz_hints_json,
            &job.output_dir,
            job.paused,
            job.scheduled_at,
            job.created_at,
            job.updated_at
        ],
    )?;
    Ok(())
}

pub fn update_job_status(
    connection: &Connection,
    job_id: &str,
    status: &str,
    updated_at: i64,
) -> CacheResult<()> {
    transition_job_status(connection, job_id, status, updated_at, None).map(|_| ())
}

pub fn transition_job_status(
    connection: &Connection,
    job_id: &str,
    next_status: &str,
    updated_at: i64,
    event_message: Option<&str>,
) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if !is_allowed_job_transition(&current.status, next_status) {
        return Err(CacheError::InvalidJobTransition {
            from: current.status,
            to: next_status.to_string(),
        });
    }

    connection.execute(
        "UPDATE jobs SET status = ?2, scheduled_at = CASE WHEN ?2 = 'active' THEN NULL ELSE scheduled_at END, updated_at = ?3 WHERE id = ?1",
        params![job_id, next_status, updated_at],
    )?;
    let updated =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;

    if let Some(message) = event_message {
        append_job_event(
            connection,
            &NewJobEvent {
                job_id: job_id.to_string(),
                event_type: format!("job.{next_status}"),
                message: message.to_string(),
                payload_json: None,
                created_at: updated_at,
            },
        )?;
    }

    Ok(updated)
}

pub fn reconcile_active_jobs_after_restart(
    connection: &Connection,
    restarted_at: i64,
) -> CacheResult<usize> {
    let active_jobs = list_jobs_by_status(connection, "active")?;
    let mut reconciled = 0;

    for job in active_jobs {
        if job.paused {
            connection.execute(
                "UPDATE jobs SET status = 'queued', updated_at = ?2 WHERE id = ?1",
                params![&job.id, restarted_at],
            )?;
            connection.execute(
                r#"
                UPDATE artifacts
                SET status = 'pending', updated_at = ?2
                WHERE job_id = ?1 AND status = 'active'
                "#,
                params![&job.id, restarted_at],
            )?;
            append_job_event(
                connection,
                &NewJobEvent {
                    job_id: job.id.clone(),
                    event_type: "job.pause.recovered".to_string(),
                    message: "Paused download was safely restored to the queue after restart."
                        .to_string(),
                    payload_json: None,
                    created_at: restarted_at,
                },
            )?;
        } else {
            fail_interrupted_job(
                connection,
                &job.id,
                restarted_at,
                "Job was active when LinkedVault restarted and was marked failed for recovery.",
            )?;
        }
        reconciled += 1;
    }

    Ok(reconciled)
}

pub(crate) fn record_interrupted_job(
    writer: &DatabaseWriter,
    job_id: String,
    timestamp: i64,
    message: String,
) -> CacheResult<()> {
    let context = DatabaseWriteContext {
        operation: "fail_interrupted_job",
        provider: DatabaseProvider::Linkedin,
        workflow_id: Some(job_id.clone()),
    };
    writer.execute(context, move |connection| {
        match fail_interrupted_job(connection, &job_id, timestamp, &message) {
            Err(CacheError::Sql(error)) => Err(error.into()),
            result => Ok(result),
        }
    })?
}

/// Quit and restart recovery must agree on the job and all unfinished artifacts.
fn fail_interrupted_job(
    connection: &Connection,
    job_id: &str,
    timestamp: i64,
    message: &str,
) -> CacheResult<()> {
    // Acquire the write lock before reading the job. A deferred read-to-write
    // upgrade can return SQLITE_BUSY immediately instead of waiting for the writer.
    let tx = rusqlite::Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    transition_job_status(&tx, job_id, "failed", timestamp, Some(message))?;
    tx.execute(
        "UPDATE artifacts SET status = 'failed', updated_at = ?2
         WHERE job_id = ?1 AND status IN ('pending', 'active')",
        params![job_id, timestamp],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn retry_failed_job(
    connection: &Connection,
    job_id: &str,
    retried_at: i64,
) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if current.status != "failed" {
        return Err(CacheError::InvalidJobTransition {
            from: current.status,
            to: "queued".to_string(),
        });
    }

    connection.execute(
        "UPDATE jobs SET status = 'queued', scheduled_at = NULL, updated_at = ?2 WHERE id = ?1",
        params![job_id, retried_at],
    )?;
    append_job_event(
        connection,
        &NewJobEvent {
            job_id: job_id.to_string(),
            event_type: "job.retry".to_string(),
            message: "Retry requested; completed artifacts will be reused when present."
                .to_string(),
            payload_json: None,
            created_at: retried_at,
        },
    )?;

    get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))
}

pub fn clear_failed_jobs(connection: &Connection) -> CacheResult<usize> {
    connection
        .execute(
            "DELETE FROM jobs WHERE status IN ('failed', 'cancelled')",
            [],
        )
        .map_err(CacheError::from)
}

pub fn remove_download_job(connection: &Connection, job_id: &str) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if current.status == "active" || current.status == "completed" {
        return Err(CacheError::JobRemovalBlocked {
            status: current.status,
        });
    }

    connection.execute("DELETE FROM jobs WHERE id = ?1", params![job_id])?;
    Ok(current)
}

pub fn remove_completed_download_job(
    connection: &Connection,
    job_id: &str,
) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if current.status != "completed" {
        return Err(CacheError::JobRemovalBlocked {
            status: current.status,
        });
    }

    connection.execute("DELETE FROM jobs WHERE id = ?1", params![job_id])?;
    Ok(current)
}

pub fn clear_job_schedule(
    connection: &Connection,
    job_id: &str,
    updated_at: i64,
) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if current.status != "queued" || current.scheduled_at.is_none() {
        return Err(CacheError::InvalidJobTransition {
            from: current.status,
            to: "queued-now".to_string(),
        });
    }

    connection.execute(
        "UPDATE jobs SET scheduled_at = NULL, updated_at = ?2 WHERE id = ?1",
        params![job_id, updated_at],
    )?;
    append_job_event(
        connection,
        &NewJobEvent {
            job_id: job_id.to_string(),
            event_type: "job.schedule.override".to_string(),
            message: "Scheduled course was moved to the immediate download queue.".to_string(),
            payload_json: None,
            created_at: updated_at,
        },
    )?;

    get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))
}

pub fn set_download_job_paused(
    connection: &Connection,
    job_id: &str,
    paused: bool,
    updated_at: i64,
) -> CacheResult<JobRecord> {
    let current =
        get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))?;
    if current.status != "queued" && current.status != "active" {
        return Err(CacheError::JobPauseBlocked {
            status: current.status,
        });
    }

    connection.execute(
        "UPDATE jobs SET paused = ?2, updated_at = ?3 WHERE id = ?1",
        params![job_id, paused, updated_at],
    )?;
    append_job_event(
        connection,
        &NewJobEvent {
            job_id: job_id.to_string(),
            event_type: if paused {
                "job.paused".to_string()
            } else {
                "job.resumed".to_string()
            },
            message: if paused {
                "Download paused by user.".to_string()
            } else {
                "Download resumed by user.".to_string()
            },
            payload_json: None,
            created_at: updated_at,
        },
    )?;

    get_job(connection, job_id)?.ok_or_else(|| CacheError::JobNotFound(job_id.to_string()))
}

pub fn set_all_download_jobs_paused(
    connection: &Connection,
    paused: bool,
    updated_at: i64,
) -> CacheResult<usize> {
    let jobs = ["active", "queued"]
        .into_iter()
        .map(|status| list_jobs_by_status(connection, status))
        .collect::<CacheResult<Vec<_>>>()?
        .into_iter()
        .flatten()
        .filter(|job| job.paused != paused)
        .collect::<Vec<_>>();

    for job in &jobs {
        set_download_job_paused(connection, &job.id, paused, updated_at)?;
    }

    Ok(jobs.len())
}

/// Per-table row counts that a provider reset removed. Returned to the caller
/// so the Settings UI can present a clear "X jobs, Y artifacts, Z events
/// cleared" confirmation without having to re-query the database.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct ProviderResetCounts {
    pub jobs: usize,
    pub artifacts: usize,
    pub job_events: usize,
    pub course_cache: usize,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct CourseraResetCounts {
    pub jobs: usize,
    pub events: usize,
    pub settings: usize,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct NewspaperResetCounts {
    /// Clipping rows intentionally preserved by the reset. Reported as
    /// `clippingsPreserved` semantics (FR-RESET-003): additive information,
    /// never counted as removed data.
    #[serde(rename = "clippingsPreserved")]
    pub clippings_preserved: usize,
    pub batches: usize,
    pub jobs: usize,
    pub pages: usize,
    pub thumbnail_cache: usize,
    pub optimization_tasks: usize,
    pub reading_progress: usize,
    pub read_pages: usize,
    pub schedules: usize,
    pub events: usize,
    pub settings: usize,
}

/// Wipe the LinkedIn provider's data while keeping the schema, foreign-key
/// relationships, and shared `settings` rows intact. Runs in a single
/// transaction so the UI never sees a half-wiped state.
///
/// The caller is responsible for pausing the queue first (via
/// `set_all_download_jobs_paused`) and for resetting the in-memory
/// `LinkVaultState` flags afterwards. This helper touches only the database.
pub fn clear_linkedin_provider_data(connection: &Connection) -> CacheResult<ProviderResetCounts> {
    let transaction = connection.unchecked_transaction()?;
    // FKs use ON DELETE CASCADE on job_events.job_id → jobs.id, but
    // artifacts.job_id → jobs.id does not. Delete the dependent rows first to
    // keep the wipe robust regardless of foreign_keys pragma state.
    let job_events = transaction.execute("DELETE FROM job_events", [])?;
    let artifacts = transaction.execute("DELETE FROM artifacts", [])?;
    let jobs = transaction.execute("DELETE FROM jobs", [])?;
    let course_cache = transaction.execute("DELETE FROM course_cache", [])?;
    transaction.commit()?;
    Ok(ProviderResetCounts {
        jobs,
        artifacts,
        job_events,
        course_cache,
    })
}

/// Wipe the Coursera provider's data while keeping the schema intact.
/// Runs in a single transaction.
pub fn clear_coursera_provider_data(connection: &Connection) -> CacheResult<CourseraResetCounts> {
    let transaction = connection.unchecked_transaction()?;
    let events = transaction.execute("DELETE FROM coursera_job_events", [])?;
    let jobs = transaction.execute("DELETE FROM coursera_jobs", [])?;
    let settings = transaction.execute("DELETE FROM coursera_settings", [])?;
    transaction.commit()?;
    Ok(CourseraResetCounts {
        jobs,
        events,
        settings,
    })
}

/// Wipe the World Journal provider's data while keeping the schema intact.
/// Runs in a single transaction. The on-disk thumbnail cache directory is
/// the caller's responsibility — see `newspaper::job_service::delete` for the
/// path-resolution pattern.
///
/// The reset deliberately leaves `newspaper_editions` untouched. The 13
/// built-in editions (10 daily regions, 3 weeklies) and any specials the
/// user has previously discovered are application-owned data that the
/// Settings UI cannot edit, and `seed_built_in_catalog` only runs once at
/// database initialization. Wiping the catalog here would orphan the
/// regions until the next `refresh_newspaper_catalog` happened to rediscover
/// them — and most days the world journal site only surfaces specials, so
/// the regions would never come back on their own.
pub fn clear_newspaper_provider_data(connection: &Connection) -> CacheResult<NewspaperResetCounts> {
    let transaction = connection.unchecked_transaction()?;
    // Newspaper clippings are durable user data (ADR-002, D-016). Reset only
    // unlinks their source references; rows, notes, and managed assets are
    // preserved. The explicit unlink keeps preservation deterministic even on
    // connections whose foreign_keys pragma is disabled (FR-SOURCE-DELETE-001).
    let clippings_preserved: usize = transaction
        .query_row("SELECT COUNT(*) FROM newspaper_clippings", [], |row| {
            row.get(0)
        })
        .unwrap_or(0);
    transaction.execute(
        "UPDATE newspaper_clippings
         SET source_page_id = NULL,
             source_job_id = NULL
         WHERE source_page_id IS NOT NULL
            OR source_job_id IS NOT NULL",
        [],
    )?;
    // Dependent rows first to keep the wipe robust regardless of
    // foreign_keys pragma state.
    let read_pages = transaction.execute("DELETE FROM newspaper_read_pages", [])?;
    let reading_progress = transaction.execute("DELETE FROM newspaper_reading_progress", [])?;
    let optimization_tasks = transaction.execute("DELETE FROM newspaper_optimization_tasks", [])?;
    let thumbnail_cache = transaction.execute("DELETE FROM newspaper_thumbnail_cache", [])?;
    let pages = transaction.execute("DELETE FROM newspaper_pages", [])?;
    let events = transaction.execute("DELETE FROM newspaper_events", [])?;
    let schedules = transaction.execute("DELETE FROM newspaper_schedules", [])?;
    let settings = transaction.execute("DELETE FROM newspaper_settings", [])?;
    let jobs = transaction.execute("DELETE FROM newspaper_jobs", [])?;
    let batches = transaction.execute("DELETE FROM newspaper_batches", [])?;
    // Intentionally NOT deleting from newspaper_editions — see the doc
    // comment above. The newspaper_editions table holds the built-in
    // catalog plus any previously-discovered specials, all of which the
    // app re-seeds / re-discovers automatically. Touching it here is what
    // caused v0.2.7 to wipe the regions on reset.
    transaction.commit()?;
    Ok(NewspaperResetCounts {
        clippings_preserved,
        batches,
        jobs,
        pages,
        thumbnail_cache,
        optimization_tasks,
        reading_progress,
        read_pages,
        schedules,
        events,
        settings,
    })
}

/// Remove a recurring newspaper schedule and atomically retire only the
/// unfinished work that originated from it. Completed history remains intact.
pub fn delete_newspaper_schedule_and_cancel_owned_work(
    connection: &mut Connection,
    schedule_id: &str,
    now: i64,
) -> CacheResult<bool> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let interrupted_active_work = transaction.query_row(
        "SELECT EXISTS(
             SELECT 1
             FROM newspaper_jobs j
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE b.schedule_id = ?1
               AND j.status IN ('active', 'optimizing')
         )",
        params![schedule_id],
        |row| row.get(0),
    )?;
    transaction.execute(
        "UPDATE newspaper_jobs
         SET status = 'cancelled', retry_at = NULL,
             warning = 'Daily schedule removed. Automatic retry stopped.',
             updated_at = ?2
         WHERE batch_id IN (
             SELECT id FROM newspaper_batches WHERE schedule_id = ?1
         )
           AND status IN ('queued', 'active', 'optimizing')",
        params![schedule_id, now],
    )?;
    transaction.execute(
        "UPDATE newspaper_batches
         SET status = 'cancelled', scheduled_at = NULL,
             completed_at = ?2, updated_at = ?2
         WHERE schedule_id = ?1
           AND status IN ('queued', 'scheduled', 'active', 'paused')",
        params![schedule_id, now],
    )?;
    transaction.execute(
        "DELETE FROM newspaper_schedules WHERE id = ?1",
        params![schedule_id],
    )?;
    transaction.commit()?;
    Ok(interrupted_active_work)
}

pub fn get_job(connection: &Connection, job_id: &str) -> CacheResult<Option<JobRecord>> {
    let job = connection
        .query_row(
            r#"
            SELECT
                id,
                course_slug,
                source_url,
                status,
                selected_quality,
                download_videos,
                download_exercises,
                download_subtitles,
                download_quizzes,
                quiz_hints_json,
                output_dir,
                paused,
                scheduled_at,
                created_at,
                updated_at
            FROM jobs
            WHERE id = ?1
            "#,
            params![job_id],
            job_from_row,
        )
        .optional()?;
    Ok(job)
}

pub fn list_jobs_by_status(connection: &Connection, status: &str) -> CacheResult<Vec<JobRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT
            id,
            course_slug,
            source_url,
            status,
            selected_quality,
            download_videos,
            download_exercises,
            download_subtitles,
            download_quizzes,
            quiz_hints_json,
            output_dir,
            paused,
            scheduled_at,
            created_at,
            updated_at
        FROM jobs
        WHERE status = ?1
        ORDER BY created_at, id
        "#,
    )?;
    let jobs = statement
        .query_map(params![status], job_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(jobs)
}

pub fn list_recent_jobs(connection: &Connection, limit: usize) -> CacheResult<Vec<JobRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT
            id,
            course_slug,
            source_url,
            status,
            selected_quality,
            download_videos,
            download_exercises,
            download_subtitles,
            download_quizzes,
            quiz_hints_json,
            output_dir,
            paused,
            scheduled_at,
            created_at,
            updated_at
        FROM jobs
        ORDER BY updated_at DESC, created_at DESC, id
        LIMIT ?1
        "#,
    )?;
    let jobs = statement
        .query_map(params![limit as i64], job_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(jobs)
}

pub fn list_ready_queued_jobs(
    connection: &Connection,
    ready_at: i64,
) -> CacheResult<Vec<JobRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT
            id,
            course_slug,
            source_url,
            status,
            selected_quality,
            download_videos,
            download_exercises,
            download_subtitles,
            download_quizzes,
            quiz_hints_json,
            output_dir,
            paused,
            scheduled_at,
            created_at,
            updated_at
        FROM jobs
        WHERE status = 'queued' AND paused = 0 AND (scheduled_at IS NULL OR scheduled_at <= ?1)
        ORDER BY COALESCE(scheduled_at, created_at), created_at, id
        "#,
    )?;
    let jobs = statement
        .query_map(params![ready_at], job_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(jobs)
}

pub fn list_download_history(connection: &Connection) -> CacheResult<Vec<DownloadHistoryEntry>> {
    let mut statement = connection.prepare(
        r#"
        SELECT
            jobs.id,
            jobs.course_slug,
            jobs.source_url,
            COALESCE(NULLIF(course_cache.title, ''), jobs.course_slug),
            jobs.output_dir,
            jobs.updated_at
        FROM jobs
        LEFT JOIN course_cache ON course_cache.course_slug = jobs.course_slug
        WHERE jobs.status = 'completed'
        ORDER BY jobs.updated_at DESC, jobs.created_at DESC, jobs.id
        "#,
    )?;
    let entries = statement
        .query_map([], |row| {
            Ok(DownloadHistoryEntry {
                job_id: row.get(0)?,
                course_slug: row.get(1)?,
                source_url: row.get(2)?,
                course_title: row.get(3)?,
                output_dir: row.get(4)?,
                completed_at: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    Ok(entries)
}

pub fn append_job_event(connection: &Connection, event: &NewJobEvent) -> CacheResult<i64> {
    connection.execute(
        r#"
        INSERT INTO job_events (job_id, event_type, message, payload_json, created_at)
        VALUES (?1, ?2, ?3, ?4, ?5)
        "#,
        params![
            &event.job_id,
            &event.event_type,
            &event.message,
            &event.payload_json,
            event.created_at
        ],
    )?;
    Ok(connection.last_insert_rowid())
}

pub fn list_job_events(connection: &Connection, job_id: &str) -> CacheResult<Vec<JobEventRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT id, job_id, event_type, message, payload_json, created_at
        FROM job_events
        WHERE job_id = ?1
        ORDER BY id
        "#,
    )?;
    let events = statement
        .query_map(params![job_id], job_event_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(events)
}

/// Returns the newest `limit` job events across every job in one query.
///
/// Ordering is `created_at` descending then `id` descending, which is the
/// comparator `load_bootstrap_state` applies in
/// `providers/linkedin/commands.rs` before truncating the merged N+1 result to
/// 20 events. `id` is the `job_events` rowid, so the ordering is total and the
/// first `limit` rows of this query are exactly the rows that comparator keeps.
///
/// `idx_job_events_recent` is declared in the same order, so this reads only
/// `limit` index rows instead of sorting the whole event log on every call.
pub fn list_recent_job_events(
    connection: &Connection,
    limit: usize,
) -> CacheResult<Vec<JobEventRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT id, job_id, event_type, message, payload_json, created_at
        FROM job_events
        ORDER BY created_at DESC, id DESC
        LIMIT ?1
        "#,
    )?;
    let events = statement
        .query_map(params![limit as i64], job_event_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(events)
}

pub fn upsert_artifact(connection: &Connection, artifact: &ArtifactRecord) -> CacheResult<()> {
    connection.execute(
        r#"
        INSERT INTO artifacts (
            id,
            job_id,
            artifact_type,
            path,
            status,
            size_bytes,
            created_at,
            updated_at
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        ON CONFLICT(id) DO UPDATE SET
            job_id = excluded.job_id,
            artifact_type = excluded.artifact_type,
            path = excluded.path,
            status = CASE
                WHEN artifacts.status = 'completed' AND excluded.status = 'pending' THEN artifacts.status
                ELSE excluded.status
            END,
            size_bytes = CASE
                WHEN artifacts.status = 'completed' AND excluded.status = 'pending' THEN artifacts.size_bytes
                ELSE excluded.size_bytes
            END,
            updated_at = excluded.updated_at
        "#,
        params![
            &artifact.id,
            &artifact.job_id,
            &artifact.artifact_type,
            &artifact.path,
            &artifact.status,
            &artifact.size_bytes,
            artifact.created_at,
            artifact.updated_at
        ],
    )?;
    Ok(())
}

pub fn update_artifact_status(
    connection: &Connection,
    artifact_id: &str,
    status: &str,
    size_bytes: Option<i64>,
    updated_at: i64,
) -> CacheResult<()> {
    connection.execute(
        r#"
        UPDATE artifacts
        SET status = ?2, size_bytes = ?3, updated_at = ?4
        WHERE id = ?1
        "#,
        params![artifact_id, status, size_bytes, updated_at],
    )?;
    Ok(())
}

pub fn list_artifacts_for_job(
    connection: &Connection,
    job_id: &str,
) -> CacheResult<Vec<ArtifactRecord>> {
    let mut statement = connection.prepare(
        r#"
        SELECT id, job_id, artifact_type, path, status, size_bytes, created_at, updated_at
        FROM artifacts
        WHERE job_id = ?1
        ORDER BY created_at, id
        "#,
    )?;
    let artifacts = statement
        .query_map(params![job_id], artifact_from_row)?
        .collect::<Result<Vec<_>>>()?;
    Ok(artifacts)
}

fn job_from_row(row: &rusqlite::Row<'_>) -> Result<JobRecord> {
    Ok(JobRecord {
        id: row.get(0)?,
        course_slug: row.get(1)?,
        source_url: row.get(2)?,
        status: row.get(3)?,
        selected_quality: row.get(4)?,
        download_videos: row.get(5)?,
        download_exercises: row.get(6)?,
        download_subtitles: row.get(7)?,
        download_quizzes: row.get(8)?,
        quiz_hints_json: row.get(9)?,
        output_dir: row.get(10)?,
        paused: row.get(11)?,
        scheduled_at: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn job_event_from_row(row: &rusqlite::Row<'_>) -> Result<JobEventRecord> {
    Ok(JobEventRecord {
        id: row.get(0)?,
        job_id: row.get(1)?,
        event_type: row.get(2)?,
        message: row.get(3)?,
        payload_json: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn artifact_from_row(row: &rusqlite::Row<'_>) -> Result<ArtifactRecord> {
    Ok(ArtifactRecord {
        id: row.get(0)?,
        job_id: row.get(1)?,
        artifact_type: row.get(2)?,
        path: row.get(3)?,
        status: row.get(4)?,
        size_bytes: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn ensure_non_secret_setting_key(key: &str) -> CacheResult<()> {
    let normalized = key.to_ascii_lowercase();
    let forbidden = ["li_at", "token", "cookie", "authorization"];
    if forbidden.iter().any(|needle| normalized.contains(needle)) {
        return Err(CacheError::SecretSettingKey(key.to_string()));
    }
    Ok(())
}

fn is_allowed_job_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("queued", "active")
            | ("queued", "cancelled")
            | ("active", "completed")
            | ("active", "failed")
            | ("active", "cancelled")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;
    use tempfile::tempdir;

    fn initialized_connection() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        initialize(&connection).unwrap();
        connection
    }

    fn drop_clipping_search_derived_fixture(connection: &Connection) {
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS newspaper_clippings_fts_ai;
                 DROP TRIGGER IF EXISTS newspaper_clippings_fts_ad;
                 DROP TRIGGER IF EXISTS newspaper_clippings_fts_au;
                 DROP TABLE IF EXISTS newspaper_clippings_fts;
                 DROP TABLE IF EXISTS newspaper_clippings_normalized_fts;
                 DROP TABLE IF EXISTS newspaper_clipping_search_metadata;",
            )
            .unwrap();
    }

    #[test]
    fn persistence_gate_v16_folder_catalog_preserves_provider_labels_and_backup() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        db.execute_batch("DROP TABLE library_files; DROP TABLE library_folders;
            DROP TABLE library_labels;
            CREATE TABLE library_labels(media TEXT,item_id TEXT,kind TEXT,name TEXT);
            INSERT INTO library_labels VALUES ('youtube','video','tag','Design');
            PRAGMA user_version=16;").unwrap();
        drop(db);
        let (db, result) = initialize_database(&path).unwrap();
        let backup = Connection::open(result.backup_path.unwrap()).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 16);
        assert!(backup.prepare("SELECT * FROM library_folders").is_err());
        assert_eq!(db.query_row("SELECT name FROM library_labels", [], |r| r.get::<_,String>(0)).unwrap(), "Design");
        db.execute("INSERT INTO library_labels VALUES ('file','sample','tag','Work')", []).unwrap();
        initialize(&db).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM library_labels", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
    }

    #[test]
    fn persistence_gate_v15_clipping_collections_survive_upgrade() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        insert_representative_provider_rows(&db);
        let id = "22222222-2222-4222-8222-222222222222";
        insert_test_clipping(&db, id, "ready", None);
        db.execute_batch("DROP TRIGGER library_register_clipping_collection;
            DROP TABLE library_files; DROP TABLE library_folders;
            DROP TABLE library_labels; DROP TABLE library_collections; PRAGMA user_version=15;").unwrap();
        db.execute("INSERT INTO newspaper_clipping_labels VALUES (?1,'collection','Reading'),(?1,'tag','Transit')", [id]).unwrap();
        drop(db);
        let (db, result) = initialize_database(&path).unwrap();
        let backup = Connection::open(result.backup_path.unwrap()).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 15);
        assert!(backup.prepare("SELECT name FROM library_collections").is_err());
        assert_eq!(db.query_row("SELECT name FROM library_collections", [], |r| r.get::<_,String>(0)).unwrap(), "Reading");
        assert_eq!(db.query_row("SELECT count(*) FROM newspaper_clipping_labels", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
        db.execute("INSERT INTO newspaper_clipping_labels VALUES (?1,'collection','New')", [id]).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM library_collections", [], |r| r.get::<_,i64>(0)).unwrap(), 2);
    }

    #[test]
    fn persistence_gate_v13_library_survives_upgrade_and_second_startup() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        insert_representative_provider_rows(&db);
        insert_test_clipping(&db, "22222222-2222-4222-8222-222222222222", "ready", None);
        // Match the last published schema, including a valid downloaded page
        // so startup runs its normal on-disk verification.
        let page = dir.path().join("A01.jpg");
        fs::write(&page, [1u8; 100]).unwrap();
        db.execute("UPDATE newspaper_batches SET optimize_images=0", [])
            .unwrap();
        db.execute(
            "UPDATE newspaper_jobs SET output_dir=?1, completed_at=11, updated_at=12",
            [dir.path().to_string_lossy()],
        )
        .unwrap();
        db.execute(
            "UPDATE newspaper_pages SET original_path=?1",
            [page.to_string_lossy()],
        )
        .unwrap();
        db.execute_batch(
            "DROP TABLE library_ocr;
             DROP TABLE library_files;
             DROP TABLE library_folders;
             DROP TRIGGER library_register_clipping_collection;
             DROP TABLE library_labels;
             DROP TABLE library_collections;
             DROP TABLE newspaper_clipping_labels;
             DROP INDEX idx_workflow_terminal_history;
             PRAGMA user_version=13;",
        )
        .unwrap();
        drop(db);

        let check = |db: &Connection| {
            let intact: bool = db.query_row(
                "SELECT j.created_at=10 AND j.updated_at=12 AND j.completed_at=11
                    AND j.status='completed' AND p.last_page_id='np-page' AND p.furthest_page_index=3
                    AND EXISTS (SELECT 1 FROM settings WHERE key='app.pref' AND updated_at=10)
                    AND EXISTS (SELECT 1 FROM newspaper_clippings WHERE note_markdown='note body')
                 FROM newspaper_jobs j JOIN newspaper_reading_progress p ON p.job_id=j.id
                 WHERE j.id='np-job'",
                [],
                |row| row.get(0),
            ).unwrap();
            assert!(intact);
            assert!(!db
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap());
        };
        for now in [20, 30] {
            let (db, result) = initialize_database(&path).unwrap();
            assert_eq!(schema_version(&db).unwrap(), CURRENT_SCHEMA_VERSION);
            if now == 20 {
                let backup = Connection::open(result.backup_path.unwrap()).unwrap();
                assert_eq!(schema_version(&backup).unwrap(), 13);
                assert!(backup.prepare("SELECT * FROM library_files").is_err());
                check(&backup);
            } else {
                assert!(result.backup_path.is_none());
            }
            crate::newspaper::storage::reconcile_after_restart(&db, now).unwrap();
            check(&db);
        }
    }

    #[test]
    fn persistence_gate_v14_upgrade_adds_clipping_labels_and_keeps_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        db.execute_batch("DROP TABLE newspaper_clipping_labels; PRAGMA user_version=14;").unwrap();
        drop(db);
        let (db, result) = initialize_database(&path).unwrap();
        let backup = Connection::open(result.backup_path.unwrap()).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 14);
        assert!(backup.prepare("SELECT name FROM newspaper_clipping_labels").is_err());
        assert_eq!(schema_version(&db).unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(db.query_row("SELECT count(*) FROM newspaper_clipping_labels", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert!(db.execute("INSERT INTO newspaper_clipping_labels VALUES ('absent','tag','news')", []).is_err());
    }

    #[test]
    fn persistence_gate_new_database_initializes_without_backup() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 0);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(initialization.backup_path, None);
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        assert!(database_has_application_tables(&connection).unwrap());
        let backup_count = fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert_eq!(backup_count, 0);
    }

    #[test]
    fn persistence_gate_ocr_upgrade_preserves_v17_library_and_backup() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("linkvault.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        db.execute_batch(
            "DROP TABLE library_ocr;
             INSERT INTO library_collections(name) VALUES('Before OCR');
             PRAGMA user_version=17;",
        )
        .unwrap();
        drop(db);
        let (db, upgrade) = initialize_database(&path).unwrap();
        assert!(db.prepare("SELECT text FROM library_ocr").is_ok());
        let old = Connection::open(upgrade.backup_path.unwrap()).unwrap();
        assert_eq!(schema_version(&old).unwrap(), 17);
        assert!(old.prepare("SELECT text FROM library_ocr").is_err());
        for connection in [&db, &old] {
            assert!(connection
                .prepare("SELECT 1 FROM library_collections WHERE name='Before OCR'")
                .unwrap()
                .exists([])
                .unwrap());
        }
    }

    #[test]
    fn persistence_gate_legacy_database_is_backed_up_before_migration() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let legacy = Connection::open(&db_path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE legacy_probe (value TEXT NOT NULL);
                 INSERT INTO legacy_probe (value) VALUES ('preserve-me');",
            )
            .unwrap();
        drop(legacy);

        let (connection, initialization) = initialize_database(&db_path).unwrap();
        let backup_path = initialization
            .backup_path
            .expect("populated legacy database must be backed up");

        assert!(backup_path.is_file());
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        let backup = Connection::open(backup_path).unwrap();
        let integrity: String = backup
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        let preserved: String = backup
            .query_row("SELECT value FROM legacy_probe", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        assert_eq!(preserved, "preserve-me");
        assert_eq!(schema_version(&backup).unwrap(), 0);
    }

    #[test]
    fn persistence_gate_v1_newspaper_schema_receives_schedule_columns() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let legacy = Connection::open(&db_path).unwrap();
        legacy
            .execute_batch(
                r#"
                CREATE TABLE newspaper_batches (
                    id TEXT PRIMARY KEY NOT NULL,
                    status TEXT NOT NULL,
                    destination TEXT NOT NULL,
                    scheduled_at INTEGER,
                    delay_minutes INTEGER NOT NULL,
                    delay_seconds INTEGER NOT NULL DEFAULT 15,
                    optimize_images INTEGER NOT NULL,
                    optimization_profile TEXT NOT NULL,
                    optimization_quality INTEGER NOT NULL DEFAULT 86
                        CHECK (optimization_quality BETWEEN 25 AND 95),
                    keep_original_jpg INTEGER NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    completed_at INTEGER
                );
                INSERT INTO newspaper_batches
                    (id, status, destination, scheduled_at, delay_minutes, delay_seconds,
                     optimize_images, optimization_profile, optimization_quality,
                     keep_original_jpg, created_at, updated_at, completed_at)
                VALUES
                    ('legacy-batch', 'completed', 'C:\Papers', NULL, 0, 15,
                     1, 'webp_high', 92, 0, 1, 2, 2);

                CREATE TABLE newspaper_schedules (
                    id TEXT PRIMARY KEY NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    cron_time TEXT NOT NULL,
                    destination TEXT NOT NULL,
                    edition_codes_json TEXT NOT NULL,
                    delay_seconds INTEGER NOT NULL DEFAULT 15,
                    optimize_images INTEGER NOT NULL,
                    optimization_profile TEXT NOT NULL,
                    optimization_quality INTEGER NOT NULL DEFAULT 86
                        CHECK (optimization_quality BETWEEN 25 AND 95),
                    keep_original_jpg INTEGER NOT NULL,
                    last_run_date TEXT,
                    last_error TEXT,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                INSERT INTO newspaper_schedules
                    (id, enabled, cron_time, destination, edition_codes_json, delay_seconds,
                     optimize_images, optimization_profile, optimization_quality,
                     keep_original_jpg, last_run_date, last_error, created_at, updated_at)
                VALUES
                    ('legacy-schedule', 1, '06:30', 'C:\Papers', '["NY"]', 15,
                     1, 'webp_high', 92, 0, NULL, NULL, 1, 2);

                PRAGMA user_version = 1;
                "#,
            )
            .unwrap();
        drop(legacy);

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 1);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        let backup_path = initialization
            .backup_path
            .expect("the populated v1 database must be backed up");
        let batch_columns = connection
            .prepare("PRAGMA table_info(newspaper_batches)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let schedule_columns = connection
            .prepare("PRAGMA table_info(newspaper_schedules)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert!(batch_columns.contains(&"schedule_id".to_string()));
        assert!(schedule_columns.contains(&"date_mode".to_string()));
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(
            connection
                .query_row(
                    "SELECT status, destination, schedule_id FROM newspaper_batches WHERE id = 'legacy-batch'",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?)),
                )
                .unwrap(),
            ("completed".to_string(), r"C:\Papers".to_string(), None)
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT cron_time, date_mode FROM newspaper_schedules WHERE id = 'legacy-schedule'",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .unwrap(),
            ("06:30".to_string(), "single".to_string())
        );

        let backup = Connection::open(backup_path).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 1);
        let backup_batch_columns = backup
            .prepare("PRAGMA table_info(newspaper_batches)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert!(!backup_batch_columns.contains(&"schedule_id".to_string()));
    }

    #[test]
    fn persistence_gate_runtime_open_does_not_modify_database() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(connection);
        let before = fs::read(&db_path).unwrap();

        let runtime = open_runtime(&db_path).unwrap();
        assert_eq!(schema_version(&runtime).unwrap(), CURRENT_SCHEMA_VERSION);
        let table_count: i64 = runtime
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(table_count > 0);
        drop(runtime);

        let after = fs::read(&db_path).unwrap();
        assert_eq!(after, before);
    }

    #[test]
    fn persistence_gate_future_schema_is_rejected() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let future = Connection::open(&db_path).unwrap();
        let future_version = CURRENT_SCHEMA_VERSION + 1;
        future
            .execute_batch(
                "CREATE TABLE future_probe (value TEXT NOT NULL);
                 INSERT INTO future_probe (value) VALUES ('untouched');",
            )
            .unwrap();
        future
            .pragma_update(None, "user_version", future_version)
            .unwrap();
        drop(future);
        let before = fs::read(&db_path).unwrap();

        let error = initialize_database(&db_path).unwrap_err();

        assert!(matches!(
            error,
            DatabaseLifecycleError::UnsupportedSchemaVersion {
                found,
                supported: CURRENT_SCHEMA_VERSION
            } if found == future_version
        ));
        assert_eq!(fs::read(&db_path).unwrap(), before);
        let backup_count = fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert_eq!(backup_count, 0);
    }

    #[test]
    fn persistence_gate_connection_policy_is_consistent() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        drop(connection);

        let runtime = open_runtime(&db_path).unwrap();
        let foreign_keys: i64 = runtime
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        let busy_timeout: i64 = runtime
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = runtime
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        let journal_mode: String = runtime
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();

        assert_eq!(foreign_keys, 1);
        assert_eq!(busy_timeout, 5_000);
        assert_eq!(synchronous, 2);
        assert_eq!(journal_mode, "wal");
    }

    #[test]
    fn persistence_gate_unusable_database_path_preserves_the_blocking_file() {
        let directory = tempdir().unwrap();
        let blocking_file = directory.path().join("not-a-directory");
        fs::write(&blocking_file, b"preserve-me").unwrap();
        let db_path = blocking_file.join("linkvault.sqlite3");

        assert!(initialize_database(&db_path).is_err());
        assert_eq!(fs::read(&blocking_file).unwrap(), b"preserve-me");
        assert!(!db_path.exists());
    }

    #[test]
    fn persistence_gate_backup_allocation_never_overwrites_existing_candidates() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let nonce = 42_u128;
        for suffix in 0..100_u32 {
            let candidate = db_path.with_file_name(format!(
                "linkvault.sqlite3.pre-migration-v0-to-v1-{nonce}-{suffix}.bak"
            ));
            fs::write(candidate, format!("backup-{suffix}")).unwrap();
        }

        let error = unique_backup_path_with_nonce(&db_path, 0, 1, nonce).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        for suffix in 0..100_u32 {
            let candidate = db_path.with_file_name(format!(
                "linkvault.sqlite3.pre-migration-v0-to-v1-{nonce}-{suffix}.bak"
            ));
            assert_eq!(
                fs::read_to_string(candidate).unwrap(),
                format!("backup-{suffix}")
            );
        }
    }

    #[test]
    fn persistence_gate_corrupt_backup_reports_safe_integrity_failure() {
        let directory = tempdir().unwrap();
        let backup_path = directory.path().join("corrupt.bak");
        fs::write(&backup_path, b"not-a-sqlite-database").unwrap();

        let error = verify_backup_file_integrity(&backup_path).unwrap_err();

        assert!(matches!(
            error,
            DatabaseLifecycleError::BackupIntegrityFailed { path, result }
                if path == backup_path && result == "unreadable"
        ));
    }

    #[test]
    fn persistence_gate_failed_migration_keeps_backup_and_can_retry_idempotently() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let legacy = Connection::open(&db_path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE legacy_probe (value TEXT NOT NULL);
                 INSERT INTO legacy_probe (value) VALUES ('preserve-me');
                 CREATE TABLE newspaper_editions (id TEXT PRIMARY KEY NOT NULL);",
            )
            .unwrap();
        drop(legacy);

        assert!(initialize_database(&db_path).is_err());
        let failed = Connection::open(&db_path).unwrap();
        assert_eq!(schema_version(&failed).unwrap(), 0);
        assert_eq!(
            failed
                .query_row("SELECT value FROM legacy_probe", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "preserve-me"
        );
        failed.execute("DROP TABLE newspaper_editions", []).unwrap();
        drop(failed);

        let backup_paths = fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|value| value == "bak"))
            .collect::<Vec<_>>();
        assert!(!backup_paths.is_empty());
        for backup_path in &backup_paths {
            verify_backup_file_integrity(backup_path).unwrap();
        }

        let (connection, _) = initialize_database(&db_path).unwrap();
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(
            connection
                .query_row("SELECT value FROM legacy_probe", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "preserve-me"
        );
    }

    #[test]
    fn persistence_gate_competing_initializer_returns_busy_without_migrating() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let lock_owner = Connection::open(&db_path).unwrap();
        lock_owner
            .execute_batch(
                "CREATE TABLE legacy_probe (value TEXT NOT NULL);
                 INSERT INTO legacy_probe (value) VALUES ('locked');
                 BEGIN IMMEDIATE;",
            )
            .unwrap();

        let error = initialize_database(&db_path).unwrap_err();

        assert!(matches!(
            error,
            DatabaseLifecycleError::Sqlite(rusqlite::Error::SqliteFailure(code, _))
                if matches!(
                    code.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
        ));
        lock_owner.execute_batch("ROLLBACK").unwrap();
        assert_eq!(schema_version(&lock_owner).unwrap(), 0);
        assert!(database_has_application_tables(&lock_owner).is_ok());
    }

    #[test]
    fn persistence_gate_initialization_emits_safe_structured_events() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let diagnostics = DatabaseDiagnostics::default();

        initialize_database_with_diagnostics(&db_path, &diagnostics).unwrap();

        let events = diagnostics.snapshot();
        assert!(events
            .iter()
            .any(|event| event.kind == DatabaseDiagnosticKind::Migration));
        assert!(events
            .iter()
            .any(|event| event.kind == DatabaseDiagnosticKind::Initialization));
        assert!(events
            .iter()
            .all(|event| event.outcome == DatabaseDiagnosticOutcome::Ok));
    }

    #[test]
    fn creates_required_cache_tables() {
        let connection = initialized_connection();

        let mut statement = connection
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();

        for table in [
            "artifacts",
            "course_cache",
            "job_events",
            "jobs",
            "settings",
        ] {
            assert!(
                names.iter().any(|name| name == table),
                "missing table {table}"
            );
        }
    }

    #[test]
    fn persistence_gate_replay_setting_preserves_change_time() {
        let connection = initialized_connection();
        let key = "library.home.sections";
        for now in [100, 101] {
            upsert_setting_json(&connection, key, r#"["newspapers"]"#, now).unwrap();
        }
        let stored = get_setting(&connection, key).unwrap().unwrap();
        assert_eq!(stored.updated_at, 100);
    }

    #[test]
    fn settings_round_trip_json_values_without_plaintext_secret_keys() {
        let connection = initialized_connection();

        upsert_setting_json(
            &connection,
            "download.preferences",
            r#"{"quality":"1080p","delayMs":500}"#,
            100,
        )
        .unwrap();
        upsert_setting_json(
            &connection,
            "download.preferences",
            r#"{"quality":"720p","delayMs":250}"#,
            200,
        )
        .unwrap();

        let setting = get_setting(&connection, "download.preferences")
            .unwrap()
            .unwrap();

        assert_eq!(setting.key, "download.preferences");
        assert_eq!(setting.value_json, r#"{"quality":"720p","delayMs":250}"#);
        assert_eq!(setting.updated_at, 200);
        assert!(matches!(
            upsert_setting_json(&connection, "linkedin.li_at", r#""secret""#, 300),
            Err(CacheError::SecretSettingKey(key)) if key == "linkedin.li_at"
        ));
        assert!(get_setting(&connection, "browser.cookie").is_err());
    }

    #[test]
    fn course_cache_upsert_round_trips_latest_payload() {
        let connection = initialized_connection();

        upsert_course_cache_entry(
            &connection,
            &CourseCacheEntry {
                course_slug: "sample-course".to_string(),
                source_url: "https://www.linkedin.com/learning/sample-course".to_string(),
                title: Some("Old title".to_string()),
                payload_json: r#"{"title":"Old title"}"#.to_string(),
                fetched_at: 100,
            },
        )
        .unwrap();
        upsert_course_cache_entry(
            &connection,
            &CourseCacheEntry {
                course_slug: "sample-course".to_string(),
                source_url: "https://www.linkedin.com/learning/sample-course".to_string(),
                title: Some("New title".to_string()),
                payload_json: r#"{"title":"New title"}"#.to_string(),
                fetched_at: 200,
            },
        )
        .unwrap();

        let cached = get_course_cache_entry(&connection, "sample-course")
            .unwrap()
            .unwrap();

        assert_eq!(cached.title.as_deref(), Some("New title"));
        assert_eq!(cached.payload_json, r#"{"title":"New title"}"#);
        assert_eq!(cached.fetched_at, 200);
    }

    #[test]
    fn jobs_can_be_inserted_listed_by_status_and_updated() {
        let connection = initialized_connection();
        let job = sample_job("job-1", "queued", 100);

        insert_job(&connection, &job).unwrap();

        assert_eq!(
            list_jobs_by_status(&connection, "queued").unwrap(),
            vec![job.clone()]
        );

        update_job_status(&connection, "job-1", "active", 200).unwrap();
        let updated = get_job(&connection, "job-1").unwrap().unwrap();

        assert_eq!(updated.status, "active");
        assert_eq!(updated.updated_at, 200);
        assert!(list_jobs_by_status(&connection, "queued")
            .unwrap()
            .is_empty());
        assert_eq!(
            list_jobs_by_status(&connection, "active").unwrap(),
            vec![updated]
        );
    }

    #[test]
    fn scheduled_jobs_are_not_ready_until_due_and_can_be_moved_to_now() {
        let connection = initialized_connection();
        let mut scheduled = sample_job("job-scheduled", "queued", 100);
        scheduled.scheduled_at = Some(500);
        insert_job(&connection, &scheduled).unwrap();

        assert!(list_ready_queued_jobs(&connection, 499).unwrap().is_empty());
        assert_eq!(
            list_ready_queued_jobs(&connection, 500).unwrap()[0].id,
            "job-scheduled"
        );

        clear_job_schedule(&connection, "job-scheduled", 300).unwrap();
        let moved = get_job(&connection, "job-scheduled").unwrap().unwrap();
        let events = list_job_events(&connection, "job-scheduled").unwrap();

        assert_eq!(moved.scheduled_at, None);
        assert_eq!(moved.status, "queued");
        assert_eq!(events.last().unwrap().event_type, "job.schedule.override");
        assert_eq!(
            list_ready_queued_jobs(&connection, 300).unwrap()[0].id,
            "job-scheduled"
        );
    }

    #[test]
    fn starting_a_due_scheduled_job_consumes_its_schedule_timestamp() {
        let connection = initialized_connection();
        let mut scheduled = sample_job("job-scheduled", "queued", 100);
        scheduled.scheduled_at = Some(200);
        insert_job(&connection, &scheduled).unwrap();

        transition_job_status(&connection, "job-scheduled", "active", 200, None).unwrap();
        let active = get_job(&connection, "job-scheduled").unwrap().unwrap();

        assert_eq!(active.status, "active");
        assert_eq!(active.scheduled_at, None);
    }

    #[test]
    fn recent_jobs_are_ordered_by_latest_update() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-old", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("job-new", "failed", 200)).unwrap();
        insert_job(&connection, &sample_job("job-middle", "completed", 150)).unwrap();

        let recent = list_recent_jobs(&connection, 2).unwrap();

        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, "job-new");
        assert_eq!(recent[1].id, "job-middle");
    }

    #[test]
    fn download_history_lists_completed_courses_with_cached_titles() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-queued", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("job-done", "completed", 200)).unwrap();
        upsert_course_cache_entry(
            &connection,
            &CourseCacheEntry {
                course_slug: "sample-course".to_string(),
                source_url: "https://www.linkedin.com/learning/sample-course".to_string(),
                title: Some("Sample Course".to_string()),
                payload_json: "{}".to_string(),
                fetched_at: 200,
            },
        )
        .unwrap();

        let history = list_download_history(&connection).unwrap();

        assert_eq!(history.len(), 1);
        assert_eq!(history[0].job_id, "job-done");
        assert_eq!(history[0].course_title, "Sample Course");
        assert_eq!(history[0].completed_at, 200);
    }

    #[test]
    fn retry_failed_job_returns_job_to_queue_and_preserves_artifacts_for_resume() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "failed", 100)).unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-1".to_string(),
                job_id: "job-1".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/welcome.mp4".to_string(),
                status: "failed".to_string(),
                size_bytes: None,
                created_at: 110,
                updated_at: 120,
            },
        )
        .unwrap();

        let retried = retry_failed_job(&connection, "job-1", 200).unwrap();

        assert_eq!(retried.status, "queued");
        assert_eq!(retried.updated_at, 200);
        let artifacts = list_artifacts_for_job(&connection, "job-1").unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].status, "failed");
        let events = list_job_events(&connection, "job-1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "job.retry");
    }

    #[test]
    fn clear_failed_jobs_removes_failed_and_cancelled_jobs_only() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("queued-job", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("failed-job", "failed", 100)).unwrap();
        insert_job(&connection, &sample_job("cancelled-job", "cancelled", 100)).unwrap();

        let removed = clear_failed_jobs(&connection).unwrap();

        assert_eq!(removed, 2);
        assert!(get_job(&connection, "failed-job").unwrap().is_none());
        assert!(get_job(&connection, "cancelled-job").unwrap().is_none());
        assert_eq!(
            get_job(&connection, "queued-job").unwrap().unwrap().status,
            "queued"
        );
    }

    #[test]
    fn remove_download_job_deletes_queued_job_events_and_artifacts() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("queued-job", "queued", 100)).unwrap();
        append_job_event(
            &connection,
            &NewJobEvent {
                job_id: "queued-job".to_string(),
                event_type: "job.queued".to_string(),
                message: "Queued.".to_string(),
                payload_json: None,
                created_at: 100,
            },
        )
        .unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-1".to_string(),
                job_id: "queued-job".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/welcome.mp4".to_string(),
                status: "pending".to_string(),
                size_bytes: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .unwrap();

        let removed = remove_download_job(&connection, "queued-job").unwrap();

        assert_eq!(removed.status, "queued");
        assert!(get_job(&connection, "queued-job").unwrap().is_none());
        assert!(list_job_events(&connection, "queued-job")
            .unwrap()
            .is_empty());
        assert!(list_artifacts_for_job(&connection, "queued-job")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn remove_download_job_blocks_active_and_completed_jobs() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("active-job", "active", 100)).unwrap();
        insert_job(&connection, &sample_job("completed-job", "completed", 100)).unwrap();

        let active_error = remove_download_job(&connection, "active-job").unwrap_err();
        let completed_error = remove_download_job(&connection, "completed-job").unwrap_err();

        assert!(matches!(
            active_error,
            CacheError::JobRemovalBlocked { status } if status == "active"
        ));
        assert!(matches!(
            completed_error,
            CacheError::JobRemovalBlocked { status } if status == "completed"
        ));
        assert!(get_job(&connection, "active-job").unwrap().is_some());
        assert!(get_job(&connection, "completed-job").unwrap().is_some());
    }

    #[test]
    fn remove_completed_download_job_only_removes_completed_jobs_and_cascades() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("active-job", "active", 100)).unwrap();
        insert_job(&connection, &sample_job("completed-job", "completed", 100)).unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-1".to_string(),
                job_id: "completed-job".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/welcome.mp4".to_string(),
                status: "completed".to_string(),
                size_bytes: Some(10),
                created_at: 100,
                updated_at: 100,
            },
        )
        .unwrap();

        let active_error = remove_completed_download_job(&connection, "active-job").unwrap_err();
        assert!(matches!(
            active_error,
            CacheError::JobRemovalBlocked { status } if status == "active"
        ));

        let removed = remove_completed_download_job(&connection, "completed-job").unwrap();
        assert_eq!(removed.status, "completed");
        assert!(get_job(&connection, "completed-job").unwrap().is_none());
        assert!(list_artifacts_for_job(&connection, "completed-job")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn job_lifecycle_allows_only_cancellation_safe_transitions() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("job-2", "queued", 100)).unwrap();

        let active = transition_job_status(
            &connection,
            "job-1",
            "active",
            110,
            Some("Started metadata fetch."),
        )
        .unwrap();

        assert_eq!(active.status, "active");
        assert_eq!(active.updated_at, 110);
        assert!(matches!(
            transition_job_status(&connection, "job-1", "queued", 120, None),
            Err(CacheError::InvalidJobTransition { from, to })
                if from == "active" && to == "queued"
        ));

        let cancelled = transition_job_status(
            &connection,
            "job-1",
            "cancelled",
            130,
            Some("Cancelled during video download."),
        )
        .unwrap();

        assert_eq!(cancelled.status, "cancelled");
        assert_eq!(
            get_job(&connection, "job-2").unwrap().unwrap().status,
            "queued"
        );
        assert!(matches!(
            transition_job_status(&connection, "job-1", "completed", 140, None),
            Err(CacheError::InvalidJobTransition { from, to })
                if from == "cancelled" && to == "completed"
        ));

        let events = list_job_events(&connection, "job-1").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, "job.active");
        assert_eq!(events[0].message, "Started metadata fetch.");
        assert_eq!(events[1].event_type, "job.cancelled");
        assert_eq!(events[1].message, "Cancelled during video download.");
    }

    #[test]
    fn paused_jobs_are_persistent_and_excluded_from_the_ready_queue() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("job-2", "queued", 100)).unwrap();

        let paused = set_download_job_paused(&connection, "job-1", true, 110).unwrap();
        assert!(paused.paused);
        assert_eq!(
            list_ready_queued_jobs(&connection, 110)
                .unwrap()
                .into_iter()
                .map(|job| job.id)
                .collect::<Vec<_>>(),
            vec!["job-2"]
        );

        let resumed = set_download_job_paused(&connection, "job-1", false, 120).unwrap();
        assert!(!resumed.paused);
        assert_eq!(list_ready_queued_jobs(&connection, 120).unwrap().len(), 2);
        let events = list_job_events(&connection, "job-1").unwrap();
        assert_eq!(events[0].event_type, "job.paused");
        assert_eq!(events[1].event_type, "job.resumed");
    }

    #[test]
    fn pause_all_changes_only_active_and_queued_jobs() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("active-job", "active", 100)).unwrap();
        insert_job(&connection, &sample_job("queued-job", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("completed-job", "completed", 100)).unwrap();

        assert_eq!(
            set_all_download_jobs_paused(&connection, true, 110).unwrap(),
            2
        );
        assert!(get_job(&connection, "active-job").unwrap().unwrap().paused);
        assert!(get_job(&connection, "queued-job").unwrap().unwrap().paused);
        assert!(
            !get_job(&connection, "completed-job")
                .unwrap()
                .unwrap()
                .paused
        );
    }

    #[test]
    fn job_lifecycle_rejects_missing_jobs() {
        let connection = initialized_connection();

        assert!(matches!(
            transition_job_status(&connection, "missing-job", "active", 100, None),
            Err(CacheError::JobNotFound(job_id)) if job_id == "missing-job"
        ));
    }

    fn insert_interrupted_job_fixture(connection: &Connection) {
        insert_job(connection, &sample_job("job", "active", 100)).unwrap();
        upsert_artifact(
            connection,
            &ArtifactRecord {
                id: "video".to_string(),
                job_id: "job".to_string(),
                artifact_type: "video".to_string(),
                path: "video.mp4".to_string(),
                status: "active".to_string(),
                size_bytes: None,
                created_at: 100,
                updated_at: 100,
            },
        )
        .unwrap();
    }

    #[test]
    fn persistence_gate_interruption_waits_for_a_concurrent_write() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (mut connection, _) = initialize_database(&db_path).unwrap();
        insert_interrupted_job_fixture(&connection);
        let writer = DatabaseWriter::start(db_path, DatabaseDiagnostics::default()).unwrap();
        let lock = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        std::thread::scope(|scope| {
            let (started, ready) = std::sync::mpsc::channel();
            let worker = scope.spawn(move || {
                started.send(()).unwrap();
                let result =
                    record_interrupted_job(&writer, "job".into(), 200, "interrupted".into());
                writer.shutdown().unwrap();
                result
            });
            ready.recv_timeout(Duration::from_secs(3)).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            lock.commit().unwrap();
            worker.join().unwrap().unwrap();
        });
        assert_eq!(
            get_job(&connection, "job").unwrap().unwrap().status,
            "failed"
        );
        let artifacts = list_artifacts_for_job(&connection, "job").unwrap();
        assert_eq!(artifacts[0].status, "failed");
    }

    #[test]
    fn interruption_rolls_back_job_and_event_if_artifact_update_fails() {
        let connection = initialized_connection();
        insert_interrupted_job_fixture(&connection);
        connection
            .execute_batch(
                "CREATE TEMP TRIGGER fail_artifact BEFORE UPDATE ON artifacts
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();

        assert!(fail_interrupted_job(&connection, "job", 200, "interrupted").is_err());
        assert_eq!(
            get_job(&connection, "job").unwrap().unwrap().status,
            "active"
        );
        assert!(list_job_events(&connection, "job").unwrap().is_empty());
    }

    #[test]
    fn restart_reconciliation_marks_active_jobs_failed_and_leaves_terminal_jobs_alone() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("queued-job", "queued", 100)).unwrap();
        insert_job(&connection, &sample_job("active-job", "active", 100)).unwrap();
        insert_job(&connection, &sample_job("done-job", "completed", 100)).unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-active".to_string(),
                job_id: "active-job".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/partial.mp4".to_string(),
                status: "active".to_string(),
                size_bytes: Some(512),
                created_at: 105,
                updated_at: 105,
            },
        )
        .unwrap();

        let reconciled = reconcile_active_jobs_after_restart(&connection, 200).unwrap();

        assert_eq!(reconciled, 1);
        let active_job = get_job(&connection, "active-job").unwrap().unwrap();
        let queued_job = get_job(&connection, "queued-job").unwrap().unwrap();
        let done_job = get_job(&connection, "done-job").unwrap().unwrap();
        let events = list_job_events(&connection, "active-job").unwrap();
        let artifacts = list_artifacts_for_job(&connection, "active-job").unwrap();

        assert_eq!(active_job.status, "failed");
        assert_eq!(active_job.updated_at, 200);
        assert_eq!(queued_job.status, "queued");
        assert_eq!(done_job.status, "completed");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "job.failed");
        assert!(events[0].message.contains("restarted"));
        assert_eq!(artifacts[0].status, "failed");
        assert_eq!(artifacts[0].size_bytes, Some(512));
        assert_eq!(artifacts[0].updated_at, 200);
        assert!(list_jobs_by_status(&connection, "active")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn restart_reconciliation_preserves_paused_active_job_for_safe_resume() {
        let connection = initialized_connection();
        let mut paused_job = sample_job("paused-job", "active", 100);
        paused_job.paused = true;
        insert_job(&connection, &paused_job).unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-active".to_string(),
                job_id: "paused-job".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/partial.mp4".to_string(),
                status: "active".to_string(),
                size_bytes: None,
                created_at: 105,
                updated_at: 105,
            },
        )
        .unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-complete".to_string(),
                job_id: "paused-job".to_string(),
                artifact_type: "subtitle".to_string(),
                path: "C:/downloads/sample/complete.srt".to_string(),
                status: "completed".to_string(),
                size_bytes: Some(32),
                created_at: 105,
                updated_at: 105,
            },
        )
        .unwrap();

        assert_eq!(
            reconcile_active_jobs_after_restart(&connection, 200).unwrap(),
            1
        );

        let recovered = get_job(&connection, "paused-job").unwrap().unwrap();
        let artifacts = list_artifacts_for_job(&connection, "paused-job").unwrap();
        let events = list_job_events(&connection, "paused-job").unwrap();
        assert_eq!(recovered.status, "queued");
        assert!(recovered.paused);
        assert_eq!(
            artifacts
                .iter()
                .find(|artifact| artifact.id == "artifact-active")
                .unwrap()
                .status,
            "pending"
        );
        assert_eq!(
            artifacts
                .iter()
                .find(|artifact| artifact.id == "artifact-complete")
                .unwrap()
                .status,
            "completed"
        );
        assert_eq!(events[0].event_type, "job.pause.recovered");
        assert!(list_ready_queued_jobs(&connection, 200).unwrap().is_empty());

        let resumed = set_download_job_paused(&connection, "paused-job", false, 210).unwrap();
        assert!(!resumed.paused);
        assert_eq!(
            list_ready_queued_jobs(&connection, 210).unwrap()[0].id,
            "paused-job"
        );
    }

    #[test]
    fn job_events_are_appended_and_deleted_with_job() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "active", 100)).unwrap();

        let first_id = append_job_event(
            &connection,
            &NewJobEvent {
                job_id: "job-1".to_string(),
                event_type: "metadata".to_string(),
                message: "Fetched course metadata".to_string(),
                payload_json: Some(r#"{"videos":1}"#.to_string()),
                created_at: 110,
            },
        )
        .unwrap();
        let second_id = append_job_event(
            &connection,
            &NewJobEvent {
                job_id: "job-1".to_string(),
                event_type: "download".to_string(),
                message: "Downloaded welcome video".to_string(),
                payload_json: None,
                created_at: 120,
            },
        )
        .unwrap();

        let events = list_job_events(&connection, "job-1").unwrap();

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].id, first_id);
        assert_eq!(events[0].payload_json.as_deref(), Some(r#"{"videos":1}"#));
        assert_eq!(events[1].id, second_id);
        assert_eq!(events[1].message, "Downloaded welcome video");

        connection
            .execute("DELETE FROM jobs WHERE id = ?1", params!["job-1"])
            .unwrap();
        assert!(list_job_events(&connection, "job-1").unwrap().is_empty());
    }

    #[test]
    fn artifacts_upsert_update_and_cascade_with_job() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "active", 100)).unwrap();

        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-1".to_string(),
                job_id: "job-1".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/welcome.mp4".to_string(),
                status: "pending".to_string(),
                size_bytes: None,
                created_at: 110,
                updated_at: 110,
            },
        )
        .unwrap();
        update_artifact_status(&connection, "artifact-1", "completed", Some(2048), 130).unwrap();
        upsert_artifact(
            &connection,
            &ArtifactRecord {
                id: "artifact-1".to_string(),
                job_id: "job-1".to_string(),
                artifact_type: "video".to_string(),
                path: "C:/downloads/sample/welcome.mp4".to_string(),
                status: "pending".to_string(),
                size_bytes: None,
                created_at: 110,
                updated_at: 140,
            },
        )
        .unwrap();

        let artifacts = list_artifacts_for_job(&connection, "job-1").unwrap();

        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].status, "completed");
        assert_eq!(artifacts[0].size_bytes, Some(2048));
        assert_eq!(artifacts[0].updated_at, 140);

        connection
            .execute("DELETE FROM jobs WHERE id = ?1", params!["job-1"])
            .unwrap();
        assert!(list_artifacts_for_job(&connection, "job-1")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn schema_does_not_create_plaintext_token_columns() {
        let forbidden = ["li_at", "token", "cookie"];
        let schema = SCHEMA.to_lowercase();

        for needle in forbidden {
            assert!(
                !schema.contains(needle),
                "schema must not contain plaintext secret column {needle}"
            );
        }
    }

    fn sample_job(id: &str, status: &str, timestamp: i64) -> JobRecord {
        JobRecord {
            id: id.to_string(),
            course_slug: "sample-course".to_string(),
            source_url: "https://www.linkedin.com/learning/sample-course".to_string(),
            status: status.to_string(),
            selected_quality: "1080p".to_string(),
            download_videos: true,
            download_exercises: true,
            download_subtitles: true,
            download_quizzes: true,
            quiz_hints_json: "[]".to_string(),
            output_dir: "C:/downloads".to_string(),
            paused: false,
            scheduled_at: None,
            created_at: timestamp,
            updated_at: timestamp,
        }
    }

    fn table_row_count(connection: &Connection, table: &str) -> i64 {
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn settings_row(connection: &Connection, key: &str) -> Option<String> {
        connection
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .unwrap()
    }

    #[test]
    fn clear_linkedin_provider_data_removes_only_linkedin_tables() {
        let connection = initialized_connection();
        insert_job(&connection, &sample_job("job-1", "active", 100)).unwrap();
        insert_job(&connection, &sample_job("job-2", "queued", 200)).unwrap();
        connection
            .execute(
                "INSERT INTO artifacts (id, job_id, artifact_type, path, status, size_bytes, created_at, updated_at)
                 VALUES ('artifact-1', 'job-1', 'video', 'C:/x.mp4', 'completed', 1, 1, 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO job_events (job_id, event_type, message, payload_json, created_at)
                 VALUES ('job-1', 'job.queued', 'queued', '{}', 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO course_cache (course_slug, source_url, title, payload_json, fetched_at)
                 VALUES ('sample', 'https://example.com', 'Sample', '{}', 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES ('download.folder', '\"C:/x\"', 1)",
                [],
            )
            .unwrap();
        // Sentinel row in a different provider's table to confirm the wipe is
        // strictly scoped to LinkedIn.
        connection
            .execute(
                "INSERT INTO coursera_jobs (id, class_name, status, options_json, output_dir, created_at, updated_at, counts_json)
                 VALUES ('keep-me', 'Keep', 'completed', '{}', 'C:/y', 1, 1, '{}')",
                [],
            )
            .unwrap();

        let counts = clear_linkedin_provider_data(&connection).unwrap();

        assert_eq!(counts.jobs, 2);
        assert_eq!(counts.artifacts, 1);
        assert_eq!(counts.job_events, 1);
        assert_eq!(counts.course_cache, 1);
        assert_eq!(table_row_count(&connection, "jobs"), 0);
        assert_eq!(table_row_count(&connection, "artifacts"), 0);
        assert_eq!(table_row_count(&connection, "job_events"), 0);
        assert_eq!(table_row_count(&connection, "course_cache"), 0);
        // Schema is preserved (table still exists) and cross-provider data
        // is untouched, including the shared `settings` row.
        assert_eq!(table_row_count(&connection, "coursera_jobs"), 1);
        assert_eq!(
            settings_row(&connection, "download.folder").as_deref(),
            Some("\"C:/x\"")
        );
    }

    #[test]
    fn clear_coursera_provider_data_removes_only_coursera_tables() {
        let connection = initialized_connection();
        connection
            .execute(
                "INSERT INTO coursera_jobs (id, class_name, status, options_json, output_dir, created_at, updated_at, counts_json)
                 VALUES ('c-1', 'Class', 'queued', '{}', 'C:/y', 1, 1, '{}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO coursera_job_events (job_id, event_type, payload_json, created_at)
                 VALUES ('c-1', 'job.queued', '{}', 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO coursera_settings (key, value_json) VALUES ('prefs', '{\"x\":1}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES ('download.folder', '\"C:/z\"', 1)",
                [],
            )
            .unwrap();
        insert_job(&connection, &sample_job("keep-me", "active", 1)).unwrap();

        let counts = clear_coursera_provider_data(&connection).unwrap();

        assert_eq!(counts.jobs, 1);
        assert_eq!(counts.events, 1);
        assert_eq!(counts.settings, 1);
        assert_eq!(table_row_count(&connection, "coursera_jobs"), 0);
        assert_eq!(table_row_count(&connection, "coursera_job_events"), 0);
        assert_eq!(table_row_count(&connection, "coursera_settings"), 0);
        // Shared settings + LinkedIn job are untouched.
        assert_eq!(
            settings_row(&connection, "download.folder").as_deref(),
            Some("\"C:/z\"")
        );
        assert_eq!(table_row_count(&connection, "jobs"), 1);
    }

    const CLIPPING_TEST_COLUMNS: &str = "(id, source_job_id, source_page_id,
        source_media_version_snapshot, source_kind_snapshot, source_mime_type_snapshot,
        source_checksum_snapshot, edition_code_snapshot, edition_name_snapshot,
        publication_date_snapshot, page_number_snapshot, source_pixel_width,
        source_pixel_height, crop_x, crop_y, crop_width, crop_height,
        asset_root_id, asset_relative_path, asset_mime_type, asset_pixel_width, asset_pixel_height,
        asset_byte_count, asset_checksum_sha256, asset_version, asset_state,
        asset_error_code, title, note_markdown, revision, created_at, updated_at)";

    type ClippingResetSnapshot = (String, Option<String>, Option<String>, String, i64);

    fn insert_representative_provider_rows(connection: &Connection) {
        connection
            .execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES ('app.pref', '{\"a\":1}', 10)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO course_cache (course_slug, source_url, title, payload_json, fetched_at)
                 VALUES ('slug', 'https://example.test', 'Course', '{}', 10)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO jobs (id, course_slug, source_url, status, selected_quality,
                    download_videos, download_exercises, download_subtitles, output_dir, created_at, updated_at)
                 VALUES ('li-job', 'slug', 'https://example.test', 'completed', '720', 1, 1, 1, 'C:\\Courses', 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO job_events (job_id, event_type, message, created_at)
                 VALUES ('li-job', 'started', 'go', 10)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO artifacts (id, job_id, artifact_type, path, status, created_at, updated_at)
                 VALUES ('li-art', 'li-job', 'video', 'C:\\Courses\\v.mp4', 'completed', 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO coursera_jobs (id, class_name, status, options_json, output_dir, created_at, updated_at)
                 VALUES ('co-job', 'Class', 'completed', '{}', 'C:\\Coursera', 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO coursera_job_events (job_id, event_type, payload_json, created_at)
                 VALUES ('co-job', 'started', '{}', 10)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO coursera_settings (key, value_json) VALUES ('co.pref', '{}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_batches (id, status, destination, delay_minutes,
                    optimize_images, optimization_profile, keep_original_jpg, created_at, updated_at)
                 VALUES ('np-batch', 'completed', 'C:\\Papers', 0, 1, 'webp_high', 1, 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_jobs (id, batch_id, edition_code, publication_date, status,
                    output_dir, page_count, completed_count, created_at, updated_at)
                 VALUES ('np-job', 'np-batch', 'NY', '2026-08-01', 'completed', 'C:\\Papers\\NY', 1, 1, 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_pages (id, job_id, page_number, source_url, original_path,
                    status, original_bytes, final_bytes, checksum, pixel_width, pixel_height,
                    media_version, created_at, updated_at)
                 VALUES ('np-page', 'np-job', 'A01', 'https://example.test/a01.jpg',
                    'C:\\Papers\\NY\\A01.jpg', 'completed', 100, 80, 'sum', 800, 1200, 2, 10, 11)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_reading_progress (job_id, last_page_id, last_page_index, furthest_page_index, updated_at)
                 VALUES ('np-job', 'np-page', 0, 3, 12)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO newspaper_settings (key, value_json, updated_at) VALUES ('np.pref', '{}', 10)",
                [],
            )
            .unwrap();
    }

    fn insert_test_clipping(
        connection: &Connection,
        id: &str,
        state: &str,
        error_code: Option<&str>,
    ) {
        connection
            .execute(
                &format!(
                    "INSERT INTO newspaper_clippings {CLIPPING_TEST_COLUMNS}
                     VALUES (?1, 'np-job', 'np-page', 2, 'optimized', 'image/webp', NULL,
                             'NY', 'New York', '2026-08-01', 'A01', 800, 1200,
                             10, 20, 300, 400, 'legacy-managed-v1', ?2, 'image/webp', 300, 400, 64,
                             '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
                             1, ?3, ?4, 'Title', 'note body', 1, 100, 100)"
                ),
                params![
                    id,
                    format!("assets/{id}/clipping-v1.webp"),
                    state,
                    error_code
                ],
            )
            .unwrap();
    }

    #[test]
    fn persistence_gate_fresh_database_installs_newspaper_clippings_schema() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 0);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        assert!(initialization.backup_path.is_none());
        let table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'newspaper_clippings')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(table_exists);
        let index_count: usize = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND name LIKE 'idx_newspaper_clippings_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index_count, 7);
        let fk_actions: Vec<(String, String)> = connection
            .prepare("PRAGMA foreign_key_list(newspaper_clippings)")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(2)?, row.get::<_, String>(6)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(fk_actions.len(), 3);
        assert!(fk_actions
            .iter()
            .any(|(table, action)| table == "newspaper_clipping_roots" && action == "RESTRICT"));
        assert_eq!(
            fk_actions
                .iter()
                .filter(|(_, action)| action == "SET NULL")
                .count(),
            2
        );
        let legacy_root: (String, String) = connection
            .query_row(
                "SELECT kind, locator FROM newspaper_clipping_roots WHERE id = 'legacy-managed-v1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            legacy_root,
            (
                "legacy_managed".to_owned(),
                "app-data:newspaper-clippings".to_owned()
            )
        );
        let backup_count = fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert_eq!(
            backup_count, 0,
            "fresh database must not create an empty migration backup"
        );
    }

    #[test]
    fn persistence_gate_v2_database_migrates_to_clippings_with_verified_backup() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        // Build a representative schema-version-2 installation: every current
        // table and provider row exists, but the clipping table does not.
        {
            let legacy = Connection::open(&db_path).unwrap();
            legacy.pragma_update(None, "foreign_keys", true).unwrap();
            initialize(&legacy).unwrap();
            insert_representative_provider_rows(&legacy);
            drop_clipping_search_derived_fixture(&legacy);
            legacy
                .execute_batch(
                    "DROP TABLE newspaper_clippings;
                 DROP TABLE newspaper_clipping_roots;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_updated;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_created;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_publication;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_title;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_source_page;
                 DROP INDEX IF EXISTS idx_newspaper_clippings_asset_state;
                 PRAGMA user_version = 2;",
                )
                .unwrap();
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 2);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        let backup_path = initialization
            .backup_path
            .expect("populated v2 database must receive a verified backup");
        assert!(backup_path.is_file());

        // Backup integrity and representative pre-migration content.
        let backup = Connection::open(&backup_path).unwrap();
        let integrity: String = backup
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        assert_eq!(schema_version(&backup).unwrap(), 2);
        let backup_jobs: usize = backup
            .query_row("SELECT COUNT(*) FROM newspaper_jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(backup_jobs, 1);
        let backup_clippings_table: bool = backup
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'newspaper_clippings')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            !backup_clippings_table,
            "the backup must capture the pre-migration v2 shape"
        );

        // Representative rows from every provider survive the migration.
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM settings", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM job_events", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM course_cache", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM coursera_jobs", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM coursera_job_events", [], |row| row
                    .get::<_, usize>(
                    0
                ))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM coursera_settings", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM newspaper_jobs", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM newspaper_pages", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT furthest_page_index FROM newspaper_reading_progress WHERE job_id = 'np-job'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            3
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM newspaper_settings", [], |row| row
                    .get::<_, usize>(
                    0
                ))
                .unwrap(),
            1
        );
        let clipping_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'newspaper_clippings')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(clipping_table_exists);
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        let foreign_key_check: usize = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
        drop(connection);

        // Re-running initialization on the migrated database is a no-op.
        let (reopened, rerun) = initialize_database(&db_path).unwrap();
        assert_eq!(rerun.from_version, CURRENT_SCHEMA_VERSION);
        assert!(rerun.backup_path.is_none());
        assert_eq!(schema_version(&reopened).unwrap(), CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn persistence_gate_v3_clippings_backfill_to_legacy_root_with_verified_backup() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            insert_test_clipping(
                &legacy,
                "11111111-1111-4111-8111-111111111111",
                "ready",
                None,
            );
            legacy.pragma_update(None, "foreign_keys", false).unwrap();
            drop_clipping_search_derived_fixture(&legacy);
            legacy
                .execute_batch(
                    "CREATE TABLE newspaper_clippings_v3_fixture AS
                         SELECT id, source_job_id, source_page_id,
                            source_media_version_snapshot, source_kind_snapshot,
                            source_mime_type_snapshot, source_checksum_snapshot,
                            edition_code_snapshot, edition_name_snapshot,
                            publication_date_snapshot, page_number_snapshot,
                            source_pixel_width, source_pixel_height, crop_x, crop_y,
                            crop_width, crop_height, asset_relative_path, asset_mime_type,
                            asset_pixel_width, asset_pixel_height, asset_byte_count,
                            asset_checksum_sha256, asset_version, asset_state,
                            asset_error_code, title, note_markdown, revision,
                            created_at, updated_at
                         FROM newspaper_clippings;
                     DROP TABLE newspaper_clippings;
                     ALTER TABLE newspaper_clippings_v3_fixture RENAME TO newspaper_clippings;
                     DROP TABLE newspaper_clipping_roots;
                     PRAGMA user_version = 3;",
                )
                .unwrap();
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();
        assert_eq!(initialization.from_version, 3);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        assert!(initialization.backup_path.unwrap().is_file());
        let migrated: (String, String, String) = connection
            .query_row(
                "SELECT asset_root_id, asset_relative_path, note_markdown
                 FROM newspaper_clippings WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(migrated.0, "legacy-managed-v1");
        assert_eq!(
            migrated.1,
            "assets/11111111-1111-4111-8111-111111111111/clipping-v1.webp"
        );
        assert_eq!(migrated.2, "note body");
        let foreign_key_check: usize = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
    }

    #[test]
    fn persistence_gate_v4_clippings_receive_verified_fts_migration_backup() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            insert_test_clipping(
                &legacy,
                "44444444-4444-4444-8444-444444444444",
                "ready",
                None,
            );
            drop_clipping_search_derived_fixture(&legacy);
            legacy.execute_batch("PRAGMA user_version = 4;").unwrap();
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();
        assert_eq!(initialization.from_version, 4);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        let backup_path = initialization
            .backup_path
            .expect("populated v4 database must receive a verified backup");
        let backup = Connection::open(backup_path).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 4);
        for table in [
            "newspaper_clippings_fts",
            "newspaper_clippings_normalized_fts",
            "newspaper_clipping_search_metadata",
        ] {
            let exists: bool = backup
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM sqlite_master
                        WHERE type = 'table' AND name = ?1
                    )",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!exists, "v4 backup unexpectedly contains {table}");
        }
        let backup_note: String = backup
            .query_row(
                "SELECT note_markdown FROM newspaper_clippings
                 WHERE id = '44444444-4444-4444-8444-444444444444'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(backup_note, "note body");

        let migrated_match_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_clippings_fts
                 WHERE newspaper_clippings_fts MATCH 'note'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(migrated_match_count, 1);
        let normalized_match_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_clippings_normalized_fts
                 WHERE newspaper_clippings_normalized_fts MATCH 'note'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(normalized_match_count, 1);
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        let foreign_key_check: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
    }

    #[test]
    fn persistence_gate_failed_v5_fts_install_keeps_v4_and_retries() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            insert_test_clipping(
                &legacy,
                "55555555-5555-4555-8555-555555555555",
                "ready",
                None,
            );
            drop_clipping_search_derived_fixture(&legacy);
            legacy
                .execute_batch(
                    "CREATE VIEW newspaper_clippings_fts AS
                         SELECT id AS unexpected FROM newspaper_clippings;
                     PRAGMA user_version = 4;",
                )
                .unwrap();
        }

        assert!(initialize_database(&db_path).is_err());
        let failed = Connection::open(&db_path).unwrap();
        assert_eq!(schema_version(&failed).unwrap(), 4);
        assert_eq!(
            failed
                .query_row("SELECT note_markdown FROM newspaper_clippings", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap(),
            "note body"
        );
        failed
            .execute("DROP VIEW newspaper_clippings_fts", [])
            .unwrap();
        drop(failed);

        let (repaired, initialization) = initialize_database(&db_path).unwrap();
        assert_eq!(initialization.from_version, 4);
        assert_eq!(schema_version(&repaired).unwrap(), CURRENT_SCHEMA_VERSION);
        assert_eq!(
            repaired
                .query_row(
                    "SELECT COUNT(*) FROM newspaper_clippings_fts
                     WHERE newspaper_clippings_fts MATCH 'note'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
        let backups = fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert!(
            backups >= 2,
            "failed and retried migrations retain verified backups"
        );
    }

    #[test]
    fn persistence_gate_clipping_source_deletion_sets_null_without_removing_rows() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        insert_representative_provider_rows(&connection);
        insert_test_clipping(
            &connection,
            "11111111-1111-4111-8111-111111111111",
            "ready",
            None,
        );

        // Page cascade (job deletion cascades into pages) and direct page
        // deletion both null the clipping source references.
        connection
            .execute("DELETE FROM newspaper_pages WHERE id = 'np-page'", [])
            .unwrap();
        let (page_ref, job_ref, note): (Option<String>, Option<String>, String) = connection
            .query_row(
                "SELECT source_page_id, source_job_id, note_markdown
                 FROM newspaper_clippings WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(page_ref.is_none());
        assert_eq!(job_ref.as_deref(), Some("np-job"));
        assert_eq!(note, "note body");

        connection
            .execute("DELETE FROM newspaper_jobs WHERE id = 'np-job'", [])
            .unwrap();
        let (page_ref, job_ref, revision): (Option<String>, Option<String>, i64) = connection
            .query_row(
                "SELECT source_page_id, source_job_id, revision
                 FROM newspaper_clippings WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(page_ref.is_none());
        assert!(job_ref.is_none());
        assert_eq!(revision, 1);
        let remaining: usize = connection
            .query_row("SELECT COUNT(*) FROM newspaper_clippings", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            remaining, 1,
            "source deletion must never delete the clipping row"
        );
        let foreign_key_check: usize = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
    }

    #[test]
    fn persistence_gate_reset_preserves_newspaper_clippings() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        insert_representative_provider_rows(&connection);
        insert_test_clipping(
            &connection,
            "22222222-2222-4222-8222-222222222222",
            "ready",
            None,
        );
        insert_test_clipping(
            &connection,
            "33333333-3333-4333-8333-333333333333",
            "missing",
            Some("ASSET_CREATION_INCOMPLETE"),
        );
        connection
            .execute(
                "INSERT INTO newspaper_clipping_roots
                    (id, kind, locator, locator_key, created_at, updated_at)
                 VALUES ('clipping-root-test-1', 'download_snapshot',
                    'C:/Papers/Newspaper snapshots',
                    'c:/papers/newspaper snapshots', 10, 10)",
                [],
            )
            .unwrap();
        // Record the exact pre-reset row content.
        let before: Vec<ClippingResetSnapshot> = connection
            .prepare(
                "SELECT id, source_job_id, source_page_id, note_markdown, revision
                 FROM newspaper_clippings ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(before.len(), 2);
        assert!(before
            .iter()
            .all(|(_, job, page, _, _)| job.is_some() && page.is_some()));

        let counts = clear_newspaper_provider_data(&connection).unwrap();

        assert_eq!(counts.clippings_preserved, 2);
        assert_eq!(counts.jobs, 1);
        assert_eq!(counts.pages, 1);
        let roots_after_reset: usize = connection
            .query_row("SELECT COUNT(*) FROM newspaper_clipping_roots", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(roots_after_reset, 2, "reset must preserve registered roots");
        let after: Vec<ClippingResetSnapshot> = connection
            .prepare(
                "SELECT id, source_job_id, source_page_id, note_markdown, revision
                 FROM newspaper_clippings ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(after.len(), 2);
        for (
            (id_before, _, _, note_before, revision_before),
            (id_after, job_after, page_after, note_after, revision_after),
        ) in before.iter().zip(after.iter())
        {
            assert_eq!(id_before, id_after);
            assert!(job_after.is_none(), "reset must null source_job_id");
            assert!(page_after.is_none(), "reset must null source_page_id");
            assert_eq!(note_before, note_after);
            assert_eq!(revision_before, revision_after);
        }
        // Missing-state rows keep their integrity code through the reset.
        let error_code: Option<String> = connection
            .query_row(
                "SELECT asset_error_code FROM newspaper_clippings
                 WHERE id = '33333333-3333-4333-8333-333333333333'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(error_code.as_deref(), Some("ASSET_CREATION_INCOMPLETE"));
        // Previously reset tables are cleared and the edition catalog survives.
        let remaining_jobs: usize = connection
            .query_row("SELECT COUNT(*) FROM newspaper_jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining_jobs, 0);
        let remaining_pages: usize = connection
            .query_row("SELECT COUNT(*) FROM newspaper_pages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining_pages, 0);
        let foreign_key_check: usize = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
    }

    // ---------------------------------------------------------------------
    // Schema-v8 query indexes and the bounded reads they serve.
    // ---------------------------------------------------------------------

    /// Mirrors the SQL text of `list_job_events`, `list_artifacts_for_job` and
    /// `list_jobs_by_status`. Query plans are decided from the schema, so these
    /// statements fail this gate on a database that never received the indexes.
    const JOB_EVENT_LOOKUP_SQL: &str =
        "SELECT id, job_id, event_type, message, payload_json, created_at
         FROM job_events WHERE job_id = ?1 ORDER BY id";
    const ARTIFACT_LOOKUP_SQL: &str =
        "SELECT id, job_id, artifact_type, path, status, size_bytes, created_at, updated_at
         FROM artifacts WHERE job_id = ?1 ORDER BY created_at, id";
    const JOB_STATUS_LOOKUP_SQL: &str =
        "SELECT id, course_slug, source_url, status, selected_quality, download_videos,
                download_exercises, download_subtitles, download_quizzes, quiz_hints_json,
                output_dir, paused, scheduled_at, created_at, updated_at
         FROM jobs WHERE status = ?1 ORDER BY created_at, id";
    const RECENT_EVENTS_SQL: &str =
        "SELECT id, job_id, event_type, message, payload_json, created_at
         FROM job_events ORDER BY created_at DESC, id DESC LIMIT ?1";

    const LINKEDIN_QUERY_INDEXES: [(&str, &str); 4] = [
        ("idx_jobs_status", "jobs"),
        ("idx_job_events_job", "job_events"),
        ("idx_artifacts_job", "artifacts"),
        ("idx_job_events_recent", "job_events"),
    ];

    fn query_plan_details(
        connection: &Connection,
        sql: &str,
        bound: &[&dyn rusqlite::ToSql],
    ) -> Vec<String> {
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let details = statement
            .query_map(rusqlite::params_from_iter(bound.iter()), |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        for detail in &details {
            println!("    {detail}");
        }
        details
    }

    fn index_owner(connection: &Connection, name: &str) -> String {
        connection
            .query_row(
                "SELECT COALESCE((SELECT tbl_name FROM sqlite_master
                                   WHERE type = 'index' AND name = ?1), '')",
                [name],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn assert_linkedin_query_indexes(connection: &Connection) {
        for (index, table) in LINKEDIN_QUERY_INDEXES {
            assert_eq!(
                index_owner(connection, index),
                table,
                "{index} must be installed on {table}"
            );
        }
    }

    fn insert_query_index_job(connection: &Connection, id: &str, status: &str, created_at: i64) {
        insert_job(
            connection,
            &JobRecord {
                id: id.to_string(),
                course_slug: format!("slug-{id}"),
                source_url: "https://example.test".to_string(),
                status: status.to_string(),
                selected_quality: "720".to_string(),
                download_videos: true,
                download_exercises: true,
                download_subtitles: true,
                download_quizzes: true,
                quiz_hints_json: "[]".to_string(),
                output_dir: "C:\\Courses".to_string(),
                paused: false,
                scheduled_at: None,
                created_at,
                updated_at: created_at,
            },
        )
        .unwrap();
    }

    fn insert_query_index_event(
        connection: &Connection,
        job_id: &str,
        message: &str,
        created_at: i64,
    ) -> i64 {
        append_job_event(
            connection,
            &NewJobEvent {
                job_id: job_id.to_string(),
                event_type: "job.progress".to_string(),
                message: message.to_string(),
                payload_json: None,
                created_at,
            },
        )
        .unwrap()
    }

    #[test]
    fn bootstrap_reads_search_linkedin_indexes_instead_of_scanning_tables() {
        let connection = initialized_connection();

        println!("EXPLAIN QUERY PLAN -- list_job_events");
        let events = query_plan_details(&connection, JOB_EVENT_LOOKUP_SQL, &[&"li-job"]);
        assert!(
            events
                .iter()
                .any(|detail| detail.contains("SEARCH job_events USING INDEX")),
            "job_events lookups must use an index, got {events:?}"
        );
        assert!(
            !events.iter().any(|detail| detail.trim() == "SCAN job_events"),
            "job_events must not be scanned row by row, got {events:?}"
        );

        println!("EXPLAIN QUERY PLAN -- list_artifacts_for_job");
        let artifacts = query_plan_details(&connection, ARTIFACT_LOOKUP_SQL, &[&"li-job"]);
        assert!(
            artifacts
                .iter()
                .any(|detail| detail.contains("SEARCH artifacts USING INDEX")),
            "artifacts lookups must use an index, got {artifacts:?}"
        );
        assert!(
            !artifacts
                .iter()
                .any(|detail| detail.trim() == "SCAN artifacts"),
            "artifacts must not be scanned row by row, got {artifacts:?}"
        );

        println!("EXPLAIN QUERY PLAN -- list_jobs_by_status");
        let jobs = query_plan_details(&connection, JOB_STATUS_LOOKUP_SQL, &[&"completed"]);
        assert!(
            jobs.iter()
                .any(|detail| detail.contains("SEARCH jobs USING INDEX")),
            "jobs lookups by status must use an index, got {jobs:?}"
        );
        assert!(
            !jobs.iter().any(|detail| detail.trim() == "SCAN jobs"),
            "jobs must not be scanned row by row, got {jobs:?}"
        );

        println!("EXPLAIN QUERY PLAN -- list_recent_job_events");
        let recent = query_plan_details(&connection, RECENT_EVENTS_SQL, &[&20i64]);
        assert!(
            !recent
                .iter()
                .any(|detail| detail.contains("USE TEMP B-TREE FOR ORDER BY")),
            "the bounded recent-events read must not sort the whole log, got {recent:?}"
        );
    }

    #[test]
    fn recent_job_events_return_the_newest_events_newest_first_across_jobs() {
        let connection = initialized_connection();
        assert!(
            list_recent_job_events(&connection, 20).unwrap().is_empty(),
            "an empty event log must produce no rows"
        );

        insert_query_index_job(&connection, "job-a", "completed", 10);
        insert_query_index_job(&connection, "job-b", "active", 20);
        let a_first = insert_query_index_event(&connection, "job-a", "a-old", 100);
        let b_newest = insert_query_index_event(&connection, "job-b", "b-newest", 300);
        let a_tie = insert_query_index_event(&connection, "job-a", "a-tie", 300);
        let b_mid = insert_query_index_event(&connection, "job-b", "b-mid", 200);
        assert!(
            a_tie > b_newest,
            "the tie-break relies on later rows receiving larger ids"
        );

        let events = list_recent_job_events(&connection, 20).unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| event.id)
                .collect::<Vec<_>>(),
            vec![a_tie, b_newest, b_mid, a_first],
            "newest created_at first, higher id first inside a created_at tie"
        );
        assert_eq!(
            events
                .iter()
                .map(|event| event.message.as_str())
                .collect::<Vec<_>>(),
            vec!["a-tie", "b-newest", "b-mid", "a-old"]
        );

        let limited = list_recent_job_events(&connection, 2).unwrap();
        assert_eq!(
            limited.iter().map(|event| event.id).collect::<Vec<_>>(),
            vec![a_tie, b_newest],
            "the limit must be applied by the query, not after it"
        );
        assert!(list_recent_job_events(&connection, 0).unwrap().is_empty());

        // The N+1 reads this replaces must agree with the bounded read.
        let mut merged: Vec<JobEventRecord> = list_job_events(&connection, "job-a")
            .unwrap()
            .into_iter()
            .chain(list_job_events(&connection, "job-b").unwrap())
            .collect();
        merged.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        merged.truncate(2);
        assert_eq!(
            merged
                .iter()
                .map(|event| event.id)
                .collect::<Vec<_>>(),
            limited.iter().map(|event| event.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn persistence_gate_fresh_database_installs_linkedin_query_indexes() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 0);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        assert!(initialization.backup_path.is_none());
        assert_eq!(schema_version(&connection).unwrap(), CURRENT_SCHEMA_VERSION);
        assert_linkedin_query_indexes(&connection);
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
    }

    #[test]
    fn persistence_gate_query_index_install_is_idempotent() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        let (connection, _) = initialize_database(&db_path).unwrap();
        insert_representative_provider_rows(&connection);
        initialize(&connection).unwrap();
        initialize(&connection).unwrap();
        assert_linkedin_query_indexes(&connection);
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
        drop(connection);

        let (reopened, rerun) = initialize_database(&db_path).unwrap();
        assert_eq!(rerun.from_version, CURRENT_SCHEMA_VERSION);
        assert!(rerun.backup_path.is_none());
        assert_linkedin_query_indexes(&reopened);
        let foreign_key_check: usize = reopened
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
        let preserved: i64 = reopened
            .query_row("SELECT COUNT(*) FROM job_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(preserved, 1);
    }

    #[test]
    fn persistence_gate_v7_database_receives_query_indexes_with_verified_backup() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        // A representative v7 installation: every current table with data, but
        // without the query indexes the v10 upgrade adds.
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            legacy
                .execute_batch(
                    "DROP INDEX idx_jobs_status;
                     DROP INDEX idx_job_events_job;
                     DROP INDEX idx_artifacts_job;
                     DROP INDEX idx_job_events_recent;
                     PRAGMA user_version = 7;",
                )
                .unwrap();
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 7);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        let backup_path = initialization
            .backup_path
            .expect("populated v7 database must receive a verified backup");
        assert!(backup_path.is_file());
        assert_eq!(
            backup_path.extension().and_then(|value| value.to_str()),
            Some("bak")
        );
        assert_eq!(
            schema_version(&connection).unwrap(),
            CURRENT_SCHEMA_VERSION,
            "the version bump is what carries the indexes to existing installs"
        );
        assert_linkedin_query_indexes(&connection);

        let backup = Connection::open(&backup_path).unwrap();
        let backup_integrity: String = backup
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        assert_eq!(backup_integrity, "ok");
        assert_eq!(schema_version(&backup).unwrap(), 7);
        for (index, _) in LINKEDIN_QUERY_INDEXES {
            assert_eq!(
                index_owner(&backup, index),
                "",
                "the pre-migration backup must not contain {index}"
            );
        }
        let backup_events: i64 = backup
            .query_row("SELECT COUNT(*) FROM job_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(backup_events, 1);

        for table in ["jobs", "job_events", "artifacts"] {
            let survived: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(survived, 1, "pre-existing {table} rows must survive");
        }
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
    }

    #[test]
    fn persistence_gate_v9_database_receives_query_indexes_with_verified_backup() {
        // Table names owned by the v0.2.27 migrations. `linkedin_path_library_v8`
        // creates the first five, `linkedin_course_placement_v9` the last. Their
        // real names are private to those modules, so they are restated here;
        // if the dispatch in `database_migrations::migrate` is ever reordered so
        // v9 runs before v8, v9's `ALTER TABLE linkedin_learning_paths` and its
        // `linkedin_path_membership` foreign key target no longer exist and
        // these tables go missing.
        const V0_2_27_TABLES: [&str; 6] = [
            "linkedin_learning_paths",
            "linkedin_path_membership",
            "linkedin_standalone_courses",
            "linkedin_video_files",
            "linkedin_video_progress",
            "linkedin_course_placement",
        ];

        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        // The real upgrade path for a v0.2.27 install: the v8 path library and
        // the v9 course placement tables are already present and the schema is
        // stamped 9, but the four query indexes are not installed yet.
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            legacy
                .execute_batch(
                    "DROP INDEX idx_jobs_status;
                     DROP INDEX idx_job_events_job;
                     DROP INDEX idx_artifacts_job;
                     DROP INDEX idx_job_events_recent;
                     PRAGMA user_version = 9;",
                )
                .unwrap();
            // The fixture has to be a genuine v9 database, otherwise the test
            // would pass without the migration running.
            assert_eq!(schema_version(&legacy).unwrap(), 9);
            for (index, _) in LINKEDIN_QUERY_INDEXES {
                assert_eq!(
                    index_owner(&legacy, index),
                    "",
                    "the v9 fixture must not already carry {index}"
                );
            }
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();

        assert_eq!(initialization.from_version, 9);
        assert_eq!(initialization.to_version, CURRENT_SCHEMA_VERSION);
        let backup_path = initialization
            .backup_path
            .expect("populated v9 database must receive a verified backup");
        assert!(backup_path.is_file());
        assert_eq!(
            backup_path.extension().and_then(|value| value.to_str()),
            Some("bak")
        );
        assert_eq!(
            schema_version(&connection).unwrap(),
            CURRENT_SCHEMA_VERSION,
            "the version bump is what carries the indexes to existing installs"
        );
        assert_linkedin_query_indexes(&connection);

        let backup = Connection::open(&backup_path).unwrap();
        let backup_integrity: String = backup
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        assert_eq!(backup_integrity, "ok");
        assert_eq!(schema_version(&backup).unwrap(), 9);
        assert_ne!(
            schema_version(&connection).unwrap(),
            schema_version(&backup).unwrap(),
            "the upgrade must actually write the new user_version, not just report it"
        );
        for (index, _) in LINKEDIN_QUERY_INDEXES {
            assert_eq!(
                index_owner(&backup, index),
                "",
                "the pre-migration backup must not contain {index}"
            );
        }
        let backup_events: i64 = backup
            .query_row("SELECT COUNT(*) FROM job_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(backup_events, 1);

        // v0.2.27's own migrations must come through this upgrade untouched.
        for table in V0_2_27_TABLES {
            let exists: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "{table} must survive the v9->current migration");
        }
        // `linkedin_course_placement_v9` also adds this column; table presence
        // alone would not catch a half-run v9.
        let layout_name_columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('linkedin_learning_paths')
                 WHERE name = 'layout_name'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            layout_name_columns, 1,
            "linkedin_course_placement_v9 owns linkedin_learning_paths.layout_name"
        );

        for table in ["jobs", "job_events", "artifacts"] {
            let survived: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(survived, 1, "pre-existing {table} rows must survive");
        }
        let quick_check: String = connection
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .unwrap();
        assert_eq!(quick_check, "ok");
        let foreign_key_check: usize = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_check, 0);
    }

    #[test]
    fn persistence_gate_legacy_artifacts_rebuild_keeps_the_artifact_index() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");

        // `initialize` rebuilds `artifacts` when the CHECK constraint predates
        // the `quiz` and `study_guide` types, and that rebuild drops the table
        // with its indexes. A v7 installation in exactly that state must still
        // come out of the v10 upgrade with the index attached.
        {
            let (legacy, _) = initialize_database(&db_path).unwrap();
            insert_representative_provider_rows(&legacy);
            legacy.pragma_update(None, "foreign_keys", false).unwrap();
            legacy
                .execute_batch(
                    "CREATE TABLE artifacts_legacy_fixture (
                         id TEXT PRIMARY KEY NOT NULL,
                         job_id TEXT NOT NULL,
                         artifact_type TEXT NOT NULL CHECK (artifact_type IN
                             ('video', 'subtitle', 'exercise_zip', 'exercise_file')),
                         path TEXT NOT NULL,
                         status TEXT NOT NULL CHECK (status IN
                             ('pending', 'active', 'completed', 'failed', 'cancelled', 'skipped')),
                         size_bytes INTEGER,
                         created_at INTEGER NOT NULL,
                         updated_at INTEGER NOT NULL
                     );
                     INSERT INTO artifacts_legacy_fixture SELECT * FROM artifacts;
                     DROP TABLE artifacts;
                     ALTER TABLE artifacts_legacy_fixture RENAME TO artifacts;
                     PRAGMA user_version = 7;",
                )
                .unwrap();
            assert_eq!(index_owner(&legacy, "idx_artifacts_job"), "");
        }

        let (connection, initialization) = initialize_database(&db_path).unwrap();
        assert_eq!(initialization.from_version, 7);
        assert!(initialization.backup_path.is_some());
        assert_eq!(index_owner(&connection, "idx_artifacts_job"), "artifacts");
        assert_linkedin_query_indexes(&connection);
        let rebuilt_types: String = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'artifacts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            rebuilt_types.contains("'quiz'") && rebuilt_types.contains("'study_guide'"),
            "the legacy artifacts table must still be rebuilt"
        );
        let preserved: i64 = connection
            .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(preserved, 1);
    }
}

