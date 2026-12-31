use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, Result};
use thiserror::Error;

use super::catalog;
use super::clipping_models::normalize_search_text;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS newspaper_editions (
    code TEXT NOT NULL,
    publication_date TEXT NOT NULL DEFAULT '',
    name_zh TEXT NOT NULL,
    name_en TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('daily', 'weekly', 'special')),
    schedule TEXT NOT NULL CHECK (schedule IN ('daily', 'weekly_sunday', 'ad_hoc')),
    source_url TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    discovered INTEGER NOT NULL DEFAULT 0,
    discovered_at INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (code, publication_date)
);

CREATE TABLE IF NOT EXISTS newspaper_batches (
    id TEXT PRIMARY KEY NOT NULL,
    schedule_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'scheduled', 'active', 'paused', 'completed', 'completed_with_warnings', 'failed', 'cancelled')),
    destination TEXT NOT NULL,
    scheduled_at INTEGER,
    delay_minutes INTEGER NOT NULL CHECK (delay_minutes BETWEEN 0 AND 1440),
    delay_seconds INTEGER NOT NULL DEFAULT 15 CHECK (delay_seconds BETWEEN 0 AND 3600),
    optimize_images INTEGER NOT NULL,
    optimization_profile TEXT NOT NULL CHECK (optimization_profile IN ('webp_high', 'webp_balanced')),
    optimization_quality INTEGER NOT NULL DEFAULT 86 CHECK (optimization_quality BETWEEN 25 AND 95),
    keep_original_jpg INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    completed_at INTEGER
);

CREATE TABLE IF NOT EXISTS newspaper_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    batch_id TEXT NOT NULL,
    edition_code TEXT NOT NULL,
    edition_publication_date TEXT NOT NULL DEFAULT '',
    publication_date TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'active', 'optimizing', 'completed', 'partial', 'unavailable', 'failed', 'cancelled')),
    output_dir TEXT NOT NULL,
    page_count INTEGER NOT NULL DEFAULT 0 CHECK (page_count >= 0),
    completed_count INTEGER NOT NULL DEFAULT 0 CHECK (completed_count >= 0),
    failed_count INTEGER NOT NULL DEFAULT 0 CHECK (failed_count >= 0),
    original_bytes INTEGER NOT NULL DEFAULT 0 CHECK (original_bytes >= 0),
    final_bytes INTEGER NOT NULL DEFAULT 0 CHECK (final_bytes >= 0),
    retry_at INTEGER,
    retry_count INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
    warning TEXT,
    queue_position INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    dismissed INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    completed_at INTEGER,
    FOREIGN KEY (batch_id) REFERENCES newspaper_batches(id) ON DELETE CASCADE,
    FOREIGN KEY (edition_code, edition_publication_date)
        REFERENCES newspaper_editions(code, publication_date),
    UNIQUE (edition_code, publication_date, output_dir)
);

CREATE TABLE IF NOT EXISTS newspaper_pages (
    id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL,
    page_number TEXT NOT NULL,
    section_name TEXT,
    source_url TEXT NOT NULL,
    original_path TEXT,
    optimized_path TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'downloading', 'downloaded', 'optimizing', 'completed', 'failed', 'cancelled')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    original_bytes INTEGER,
    final_bytes INTEGER,
    checksum TEXT,
    pixel_width INTEGER CHECK (pixel_width IS NULL OR pixel_width > 0),
    pixel_height INTEGER CHECK (pixel_height IS NULL OR pixel_height > 0),
    media_version INTEGER NOT NULL DEFAULT 1 CHECK (media_version > 0),
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE,
    UNIQUE (job_id, page_number)
);

CREATE TABLE IF NOT EXISTS newspaper_optimization_tasks (
    page_id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'succeeded', 'kept_original', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    lease_owner TEXT,
    lease_expires_at INTEGER,
    retry_at INTEGER,
    started_at INTEGER,
    completed_at INTEGER,
    source_path TEXT NOT NULL,
    source_size INTEGER,
    source_modified_at INTEGER,
    source_checksum TEXT,
    output_path TEXT,
    source_bytes INTEGER,
    output_bytes INTEGER,
    elapsed_ms INTEGER,
    last_error TEXT,
    error_kind TEXT,
    recovered INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (page_id) REFERENCES newspaper_pages(id) ON DELETE CASCADE,
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS newspaper_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id TEXT,
    job_id TEXT,
    event_type TEXT NOT NULL,
    message TEXT NOT NULL,
    payload_json TEXT,
    created_at INTEGER NOT NULL,
    FOREIGN KEY (batch_id) REFERENCES newspaper_batches(id) ON DELETE CASCADE,
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS newspaper_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS newspaper_schedules (
    id TEXT PRIMARY KEY NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    cron_time TEXT NOT NULL,
    destination TEXT NOT NULL,
    edition_codes_json TEXT NOT NULL,
    date_mode TEXT NOT NULL DEFAULT 'single' CHECK (date_mode IN ('single', 'last7_days')),
    delay_seconds INTEGER NOT NULL DEFAULT 15 CHECK (delay_seconds BETWEEN 0 AND 3600),
    optimize_images INTEGER NOT NULL,
    optimization_profile TEXT NOT NULL CHECK (optimization_profile IN ('webp_high', 'webp_balanced')),
    optimization_quality INTEGER NOT NULL DEFAULT 86 CHECK (optimization_quality BETWEEN 25 AND 95),
    keep_original_jpg INTEGER NOT NULL,
    last_run_date TEXT,
    last_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS newspaper_reading_progress (
    job_id TEXT PRIMARY KEY NOT NULL,
    last_page_id TEXT NOT NULL,
    last_page_index INTEGER NOT NULL DEFAULT 0 CHECK (last_page_index >= 0),
    furthest_page_index INTEGER NOT NULL DEFAULT 0 CHECK (furthest_page_index >= 0),
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE,
    FOREIGN KEY (last_page_id) REFERENCES newspaper_pages(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS newspaper_read_pages (
    job_id TEXT NOT NULL,
    page_id TEXT NOT NULL,
    page_index INTEGER NOT NULL CHECK (page_index >= 0),
    viewed_at INTEGER NOT NULL,
    PRIMARY KEY (job_id, page_id),
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE,
    FOREIGN KEY (page_id) REFERENCES newspaper_pages(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS newspaper_thumbnail_cache (
    job_id TEXT PRIMARY KEY NOT NULL,
    source_page_id TEXT NOT NULL,
    source_media_version INTEGER NOT NULL CHECK (source_media_version > 0),
    cache_schema_version INTEGER NOT NULL CHECK (cache_schema_version > 0),
    cache_path TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    pixel_width INTEGER NOT NULL CHECK (pixel_width > 0),
    pixel_height INTEGER NOT NULL CHECK (pixel_height > 0),
    byte_count INTEGER NOT NULL CHECK (byte_count > 0),
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (job_id) REFERENCES newspaper_jobs(id) ON DELETE CASCADE,
    FOREIGN KEY (source_page_id) REFERENCES newspaper_pages(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_newspaper_batches_status_due
    ON newspaper_batches(status, scheduled_at);
CREATE INDEX IF NOT EXISTS idx_newspaper_jobs_batch_status
    ON newspaper_jobs(batch_id, status);
CREATE INDEX IF NOT EXISTS idx_newspaper_jobs_library
    ON newspaper_jobs(publication_date DESC, status);
CREATE INDEX IF NOT EXISTS idx_newspaper_pages_job_status
    ON newspaper_pages(job_id, status);
CREATE INDEX IF NOT EXISTS idx_newspaper_optimization_tasks_queue
    ON newspaper_optimization_tasks(job_id, status, retry_at, lease_expires_at);
CREATE INDEX IF NOT EXISTS idx_newspaper_schedules_enabled_time
    ON newspaper_schedules(enabled, cron_time);
CREATE INDEX IF NOT EXISTS idx_newspaper_reading_progress_updated
    ON newspaper_reading_progress(updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_newspaper_thumbnail_source
    ON newspaper_thumbnail_cache(source_page_id);
"#;

/// Newspaper clipping aggregate schema (ADR-002, specification 02 §4).
/// Column names and constraints follow the approved specification; the table
/// is installed by the application database lifecycle whenever the global
/// schema version advances past version 2.
pub const LEGACY_CLIPPING_ROOT_ID: &str = "legacy-managed-v1";
pub const LEGACY_CLIPPING_ROOT_LOCATOR: &str = "app-data:newspaper-clippings";

const CLIPPING_ROOT_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS newspaper_clipping_roots (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL
        CHECK (kind IN ('legacy_managed', 'download_snapshot')),
    locator TEXT NOT NULL,
    locator_key TEXT NOT NULL COLLATE NOCASE UNIQUE,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
"#;

const CLIPPING_TABLE_SCHEMA: &str = r#"
CREATE TABLE newspaper_clippings (
    id TEXT PRIMARY KEY NOT NULL,

    source_job_id TEXT,
    source_page_id TEXT,
    source_media_version_snapshot INTEGER NOT NULL
        CHECK (source_media_version_snapshot > 0),
    source_kind_snapshot TEXT NOT NULL
        CHECK (source_kind_snapshot IN ('original', 'optimized')),
    source_mime_type_snapshot TEXT NOT NULL,
    source_checksum_snapshot TEXT,

    edition_code_snapshot TEXT NOT NULL,
    edition_name_snapshot TEXT NOT NULL,
    publication_date_snapshot TEXT NOT NULL,
    page_number_snapshot TEXT NOT NULL,

    source_pixel_width INTEGER NOT NULL
        CHECK (source_pixel_width > 0),
    source_pixel_height INTEGER NOT NULL
        CHECK (source_pixel_height > 0),
    crop_x INTEGER NOT NULL
        CHECK (crop_x >= 0),
    crop_y INTEGER NOT NULL
        CHECK (crop_y >= 0),
    crop_width INTEGER NOT NULL
        CHECK (crop_width > 0),
    crop_height INTEGER NOT NULL
        CHECK (crop_height > 0),

    asset_root_id TEXT NOT NULL,
    asset_relative_path TEXT NOT NULL,
    asset_mime_type TEXT NOT NULL
        CHECK (asset_mime_type = 'image/webp'),
    asset_pixel_width INTEGER NOT NULL
        CHECK (asset_pixel_width > 0),
    asset_pixel_height INTEGER NOT NULL
        CHECK (asset_pixel_height > 0),
    asset_byte_count INTEGER NOT NULL
        CHECK (asset_byte_count > 0),
    asset_checksum_sha256 TEXT NOT NULL,
    asset_version INTEGER NOT NULL DEFAULT 1
        CHECK (asset_version > 0),
    asset_state TEXT NOT NULL
        CHECK (asset_state IN ('creating', 'ready', 'missing', 'delete_pending')),
    asset_error_code TEXT,

    title TEXT NOT NULL,
    note_markdown TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 1
        CHECK (revision > 0),

    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,

    FOREIGN KEY (source_job_id)
        REFERENCES newspaper_jobs(id)
        ON DELETE SET NULL,
    FOREIGN KEY (source_page_id)
        REFERENCES newspaper_pages(id)
        ON DELETE SET NULL,
    FOREIGN KEY (asset_root_id)
        REFERENCES newspaper_clipping_roots(id)
        ON DELETE RESTRICT,

    CHECK (crop_x + crop_width <= source_pixel_width),
    CHECK (crop_y + crop_height <= source_pixel_height),
    CHECK (asset_pixel_width = crop_width),
    CHECK (asset_pixel_height = crop_height),
    CHECK (
        (asset_state = 'missing' AND asset_error_code IS NOT NULL)
        OR
        (asset_state != 'missing')
    )
);
"#;

// v15 adds optional assignments after any legacy clipping table rebuild.
// Existing clips have no assignments. Roll back with the pre-upgrade backup.
const CLIPPING_INDEX_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS newspaper_clipping_labels (
    clipping_id TEXT NOT NULL REFERENCES newspaper_clippings(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('tag', 'collection')),
    name TEXT NOT NULL COLLATE NOCASE CHECK(length(name) BETWEEN 1 AND 64),
    PRIMARY KEY (clipping_id, kind, name)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_clipping_labels_lookup ON newspaper_clipping_labels(kind, name);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_updated
    ON newspaper_clippings(updated_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_created
    ON newspaper_clippings(created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_publication
    ON newspaper_clippings(
        publication_date_snapshot DESC,
        edition_code_snapshot,
        page_number_snapshot,
        id
    );

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_title
    ON newspaper_clippings(title COLLATE NOCASE, id);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_source_page
    ON newspaper_clippings(source_page_id);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_asset_state
    ON newspaper_clippings(asset_state, updated_at);

CREATE INDEX IF NOT EXISTS idx_newspaper_clippings_asset_root
    ON newspaper_clippings(asset_root_id, asset_state, updated_at);
"#;

const CLIPPING_SEARCH_SCHEMA: &str = r#"
CREATE VIRTUAL TABLE newspaper_clippings_fts USING fts5(
    title,
    note_markdown,
    edition_name_snapshot,
    edition_code_snapshot,
    content='newspaper_clippings',
    content_rowid='rowid',
    tokenize='trigram'
);

CREATE TRIGGER newspaper_clippings_fts_ai
AFTER INSERT ON newspaper_clippings BEGIN
    INSERT INTO newspaper_clippings_fts(
        rowid, title, note_markdown, edition_name_snapshot, edition_code_snapshot
    ) VALUES (
        new.rowid, new.title, new.note_markdown,
        new.edition_name_snapshot, new.edition_code_snapshot
    );
END;

CREATE TRIGGER newspaper_clippings_fts_ad
AFTER DELETE ON newspaper_clippings BEGIN
    INSERT INTO newspaper_clippings_fts(
        newspaper_clippings_fts, rowid, title, note_markdown,
        edition_name_snapshot, edition_code_snapshot
    ) VALUES (
        'delete', old.rowid, old.title, old.note_markdown,
        old.edition_name_snapshot, old.edition_code_snapshot
    );
END;

CREATE TRIGGER newspaper_clippings_fts_au
AFTER UPDATE OF title, note_markdown, edition_name_snapshot, edition_code_snapshot
ON newspaper_clippings BEGIN
    INSERT INTO newspaper_clippings_fts(
        newspaper_clippings_fts, rowid, title, note_markdown,
        edition_name_snapshot, edition_code_snapshot
    ) VALUES (
        'delete', old.rowid, old.title, old.note_markdown,
        old.edition_name_snapshot, old.edition_code_snapshot
    );
    INSERT INTO newspaper_clippings_fts(
        rowid, title, note_markdown, edition_name_snapshot, edition_code_snapshot
    ) VALUES (
        new.rowid, new.title, new.note_markdown,
        new.edition_name_snapshot, new.edition_code_snapshot
    );
END;
"#;

const CLIPPING_NORMALIZED_SEARCH_SCHEMA: &str = r#"
CREATE TABLE newspaper_clipping_search_metadata (
    rowid INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    edition_name_snapshot TEXT NOT NULL,
    edition_code_snapshot TEXT NOT NULL
);

CREATE INDEX idx_newspaper_clipping_search_metadata_title
    ON newspaper_clipping_search_metadata(title, rowid);

CREATE VIRTUAL TABLE newspaper_clippings_normalized_fts USING fts5(
    title,
    note_markdown,
    edition_name_snapshot,
    edition_code_snapshot,
    content='',
    contentless_delete=1,
    tokenize='trigram'
);
"#;

const CLIPPING_SEARCH_TRIGGERS: [&str; 3] = [
    "newspaper_clippings_fts_ai",
    "newspaper_clippings_fts_ad",
    "newspaper_clippings_fts_au",
];

pub fn install_clipping_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(CLIPPING_ROOT_SCHEMA)?;
    connection.execute(
        "INSERT OR IGNORE INTO newspaper_clipping_roots
            (id, kind, locator, locator_key, created_at, updated_at)
         VALUES (?1, 'legacy_managed', ?2, ?2, 0, 0)",
        params![LEGACY_CLIPPING_ROOT_ID, LEGACY_CLIPPING_ROOT_LOCATOR],
    )?;

    let clipping_table_exists: bool = connection.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type = 'table' AND name = 'newspaper_clippings'
        )",
        [],
        |row| row.get(0),
    )?;
    if !clipping_table_exists {
        connection.execute_batch(CLIPPING_TABLE_SCHEMA)?;
    } else if !table_has_column(connection, "newspaper_clippings", "asset_root_id")? {
        migrate_clippings_to_root_registry(connection)?;
    }
    connection.execute_batch(CLIPPING_INDEX_SCHEMA)?;
    install_clipping_search_schema(connection)
}

fn verify_fts5_available(connection: &Connection) -> Result<()> {
    let enabled: bool = connection.query_row(
        "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
        [],
        |row| row.get(0),
    )?;
    if enabled {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}

fn clipping_search_table_exists(connection: &Connection, table: &str) -> Result<bool> {
    connection.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type = 'table' AND name = ?1
        )",
        params![table],
        |row| row.get(0),
    )
}

fn validate_clipping_search_schema(connection: &Connection) -> Result<()> {
    let table_sql: String = connection.query_row(
        "SELECT sql FROM sqlite_master
         WHERE type = 'table' AND name = 'newspaper_clippings_fts'",
        [],
        |row| row.get(0),
    )?;
    let normalized = table_sql.to_ascii_lowercase();
    if !normalized.contains("using fts5")
        || !normalized.contains("content='newspaper_clippings'")
        || !normalized.contains("tokenize='trigram'")
        || !normalized.contains("title")
        || !normalized.contains("note_markdown")
        || !normalized.contains("edition_name_snapshot")
        || !normalized.contains("edition_code_snapshot")
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let normalized_table_sql: String = connection.query_row(
        "SELECT sql FROM sqlite_master
         WHERE type = 'table' AND name = 'newspaper_clippings_normalized_fts'",
        [],
        |row| row.get(0),
    )?;
    let normalized_table_sql = normalized_table_sql.to_ascii_lowercase();
    if !normalized_table_sql.contains("using fts5")
        || !normalized_table_sql.contains("content=''")
        || !normalized_table_sql.contains("contentless_delete=1")
        || !normalized_table_sql.contains("tokenize='trigram'")
        || !normalized_table_sql.contains("title")
        || !normalized_table_sql.contains("note_markdown")
        || !normalized_table_sql.contains("edition_name_snapshot")
        || !normalized_table_sql.contains("edition_code_snapshot")
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let metadata_sql: String = connection.query_row(
        "SELECT sql FROM sqlite_master
         WHERE type = 'table' AND name = 'newspaper_clipping_search_metadata'",
        [],
        |row| row.get(0),
    )?;
    let metadata_sql = metadata_sql.to_ascii_lowercase();
    if !metadata_sql.contains("rowid integer primary key")
        || !metadata_sql.contains("title text not null")
        || !metadata_sql.contains("edition_name_snapshot text not null")
        || !metadata_sql.contains("edition_code_snapshot text not null")
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let metadata_index_exists: bool = connection.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_master
            WHERE type = 'index'
              AND name = 'idx_newspaper_clipping_search_metadata_title'
        )",
        [],
        |row| row.get(0),
    )?;
    if !metadata_index_exists {
        return Err(rusqlite::Error::InvalidQuery);
    }
    for trigger in CLIPPING_SEARCH_TRIGGERS {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = ?1
            )",
            params![trigger],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    verify_clipping_search_index(connection)
}

fn verify_clipping_search_index(connection: &Connection) -> Result<()> {
    let canonical_count: i64 =
        connection.query_row("SELECT COUNT(*) FROM newspaper_clippings", [], |row| {
            row.get(0)
        })?;
    let content_count: i64 =
        connection.query_row("SELECT COUNT(*) FROM newspaper_clippings_fts", [], |row| {
            row.get(0)
        })?;
    if canonical_count != content_count {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let normalized_count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM newspaper_clippings_normalized_fts",
        [],
        |row| row.get(0),
    )?;
    if canonical_count != normalized_count {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let metadata_count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM newspaper_clipping_search_metadata",
        [],
        |row| row.get(0),
    )?;
    if canonical_count != metadata_count {
        return Err(rusqlite::Error::InvalidQuery);
    }
    connection.execute(
        "INSERT INTO newspaper_clippings_fts(newspaper_clippings_fts, rank)
         VALUES('integrity-check', 1)",
        [],
    )?;
    connection.execute(
        "INSERT INTO newspaper_clippings_normalized_fts(
            newspaper_clippings_normalized_fts
         ) VALUES('integrity-check')",
        [],
    )?;
    Ok(())
}

fn create_and_rebuild_clipping_search_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(CLIPPING_SEARCH_SCHEMA)?;
    connection.execute_batch(CLIPPING_NORMALIZED_SEARCH_SCHEMA)?;
    connection.execute(
        "INSERT INTO newspaper_clippings_fts(newspaper_clippings_fts) VALUES('rebuild')",
        [],
    )?;
    rebuild_normalized_clipping_search_index(connection)?;
    validate_clipping_search_schema(connection)
}

fn rebuild_normalized_clipping_search_index(connection: &Connection) -> Result<()> {
    connection.execute("DELETE FROM newspaper_clippings_normalized_fts", [])?;
    connection.execute("DELETE FROM newspaper_clipping_search_metadata", [])?;
    let mut read = connection.prepare(
        "SELECT rowid, title, note_markdown, edition_name_snapshot, edition_code_snapshot
         FROM newspaper_clippings ORDER BY rowid",
    )?;
    let mut rows = read.query([])?;
    let mut insert = connection.prepare(
        "INSERT INTO newspaper_clippings_normalized_fts(
            rowid, title, note_markdown, edition_name_snapshot, edition_code_snapshot
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut insert_metadata = connection.prepare(
        "INSERT INTO newspaper_clipping_search_metadata(
            rowid, title, edition_name_snapshot, edition_code_snapshot
         ) VALUES (?1, ?2, ?3, ?4)",
    )?;
    while let Some(row) = rows.next()? {
        let rowid = row.get::<_, i64>(0)?;
        let title = normalize_search_text(&row.get::<_, String>(1)?);
        let note = normalize_search_text(&row.get::<_, String>(2)?);
        let edition_name = normalize_search_text(&row.get::<_, String>(3)?);
        let edition_code = normalize_search_text(&row.get::<_, String>(4)?);
        insert.execute(params![rowid, &title, &note, &edition_name, &edition_code])?;
        insert_metadata.execute(params![rowid, &title, &edition_name, &edition_code])?;
    }
    Ok(())
}

fn drop_clipping_search_schema(connection: &Connection) -> Result<()> {
    for trigger in CLIPPING_SEARCH_TRIGGERS {
        connection.execute(&format!("DROP TRIGGER IF EXISTS {trigger}"), [])?;
    }
    connection.execute("DROP TABLE IF EXISTS newspaper_clippings_fts", [])?;
    connection.execute(
        "DROP TABLE IF EXISTS newspaper_clippings_normalized_fts",
        [],
    )?;
    connection.execute(
        "DROP TABLE IF EXISTS newspaper_clipping_search_metadata",
        [],
    )?;
    Ok(())
}

fn install_clipping_search_schema(connection: &Connection) -> Result<()> {
    verify_fts5_available(connection)?;
    let complete = clipping_search_table_exists(connection, "newspaper_clippings_fts")?
        && clipping_search_table_exists(connection, "newspaper_clippings_normalized_fts")?
        && clipping_search_table_exists(connection, "newspaper_clipping_search_metadata")?;
    if complete && validate_clipping_search_schema(connection).is_ok() {
        return Ok(());
    }
    connection.execute_batch("SAVEPOINT newspaper_clippings_search_v5")?;
    let result = (|| {
        drop_clipping_search_schema(connection)?;
        create_and_rebuild_clipping_search_schema(connection)
    })();
    if result.is_ok() {
        connection.execute_batch("RELEASE newspaper_clippings_search_v5")?;
        return Ok(());
    }
    let _ = connection.execute_batch(
        "ROLLBACK TO newspaper_clippings_search_v5;
         RELEASE newspaper_clippings_search_v5;",
    );
    result
}

/// Rebuild only the derived clipping-search objects. Canonical clipping rows,
/// title/note bytes, revisions, and assets are never mutated by this repair.
pub fn repair_clipping_search_index(connection: &Connection) -> Result<()> {
    verify_fts5_available(connection)?;
    connection.execute_batch("SAVEPOINT newspaper_clippings_search_repair")?;
    let result = (|| {
        drop_clipping_search_schema(connection)?;
        create_and_rebuild_clipping_search_schema(connection)
    })();
    if result.is_ok() {
        connection.execute_batch("RELEASE newspaper_clippings_search_repair")?;
        return Ok(());
    }
    let _ = connection.execute_batch(
        "ROLLBACK TO newspaper_clippings_search_repair;
         RELEASE newspaper_clippings_search_repair;",
    );
    result
}

fn table_has_column(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(connection
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>>>()?
        .iter()
        .any(|name| name == column))
}

fn migrate_clippings_to_root_registry(connection: &Connection) -> Result<()> {
    let foreign_keys_enabled: bool =
        connection.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if foreign_keys_enabled {
        connection.pragma_update(None, "foreign_keys", false)?;
    }
    connection.pragma_update(None, "legacy_alter_table", true)?;

    let migration = (|| {
        connection.execute_batch(
            "BEGIN IMMEDIATE;
             ALTER TABLE newspaper_clippings RENAME TO newspaper_clippings_v3;",
        )?;
        connection.execute_batch(CLIPPING_TABLE_SCHEMA)?;
        connection.execute(
            "INSERT INTO newspaper_clippings (
                id, source_job_id, source_page_id, source_media_version_snapshot,
                source_kind_snapshot, source_mime_type_snapshot, source_checksum_snapshot,
                edition_code_snapshot, edition_name_snapshot, publication_date_snapshot,
                page_number_snapshot, source_pixel_width, source_pixel_height,
                crop_x, crop_y, crop_width, crop_height, asset_root_id,
                asset_relative_path, asset_mime_type, asset_pixel_width, asset_pixel_height,
                asset_byte_count, asset_checksum_sha256, asset_version, asset_state,
                asset_error_code, title, note_markdown, revision, created_at, updated_at
             )
             SELECT id, source_job_id, source_page_id, source_media_version_snapshot,
                source_kind_snapshot, source_mime_type_snapshot, source_checksum_snapshot,
                edition_code_snapshot, edition_name_snapshot, publication_date_snapshot,
                page_number_snapshot, source_pixel_width, source_pixel_height,
                crop_x, crop_y, crop_width, crop_height, ?1,
                asset_relative_path, asset_mime_type, asset_pixel_width, asset_pixel_height,
                asset_byte_count, asset_checksum_sha256, asset_version, asset_state,
                asset_error_code, title, note_markdown, revision, created_at, updated_at
             FROM newspaper_clippings_v3",
            params![LEGACY_CLIPPING_ROOT_ID],
        )?;
        connection.execute_batch(
            "DROP TABLE newspaper_clippings_v3;
             COMMIT;",
        )
    })();
    if migration.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
    }
    connection.pragma_update(None, "legacy_alter_table", false)?;
    if foreign_keys_enabled {
        connection.pragma_update(None, "foreign_keys", true)?;
    }
    migration
}

pub fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(SCHEMA)?;
    install_clipping_schema(connection)?;
    connection.execute(
        "INSERT OR IGNORE INTO newspaper_read_pages (job_id, page_id, page_index, viewed_at)
         SELECT p.job_id, p.last_page_id, p.last_page_index, p.updated_at
         FROM newspaper_reading_progress p
         JOIN newspaper_pages page ON page.id = p.last_page_id
         WHERE page.job_id = p.job_id AND page.status = 'completed'",
        [],
    )?;
    migrate_add_column(
        connection,
        "newspaper_batches",
        "schedule_id",
        "ALTER TABLE newspaper_batches ADD COLUMN schedule_id TEXT",
    )?;
    migrate_add_column(
        connection,
        "newspaper_batches",
        "delay_seconds",
        "ALTER TABLE newspaper_batches ADD COLUMN delay_seconds INTEGER NOT NULL DEFAULT 15 CHECK (delay_seconds BETWEEN 0 AND 3600)",
    )?;
    migrate_add_column(
        connection,
        "newspaper_schedules",
        "date_mode",
        "ALTER TABLE newspaper_schedules ADD COLUMN date_mode TEXT NOT NULL DEFAULT 'single' CHECK (date_mode IN ('single', 'last7_days'))",
    )?;
    migrate_optimization_quality(connection, "newspaper_batches")?;
    migrate_optimization_quality(connection, "newspaper_schedules")?;
    migrate_add_column(
        connection,
        "newspaper_jobs",
        "retry_at",
        "ALTER TABLE newspaper_jobs ADD COLUMN retry_at INTEGER",
    )?;
    migrate_add_column(
        connection,
        "newspaper_jobs",
        "retry_count",
        "ALTER TABLE newspaper_jobs ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0)",
    )?;
    migrate_add_column(
        connection,
        "newspaper_jobs",
        "queue_position",
        "ALTER TABLE newspaper_jobs ADD COLUMN queue_position INTEGER NOT NULL DEFAULT 0",
    )?;
    migrate_add_column(
        connection,
        "newspaper_jobs",
        "paused",
        "ALTER TABLE newspaper_jobs ADD COLUMN paused INTEGER NOT NULL DEFAULT 0",
    )?;
    migrate_add_column(
        connection,
        "newspaper_jobs",
        "dismissed",
        "ALTER TABLE newspaper_jobs ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0",
    )?;
    migrate_add_column(
        connection,
        "newspaper_pages",
        "pixel_width",
        "ALTER TABLE newspaper_pages ADD COLUMN pixel_width INTEGER CHECK (pixel_width IS NULL OR pixel_width > 0)",
    )?;
    migrate_add_column(
        connection,
        "newspaper_pages",
        "pixel_height",
        "ALTER TABLE newspaper_pages ADD COLUMN pixel_height INTEGER CHECK (pixel_height IS NULL OR pixel_height > 0)",
    )?;
    migrate_add_column(
        connection,
        "newspaper_pages",
        "media_version",
        "ALTER TABLE newspaper_pages ADD COLUMN media_version INTEGER NOT NULL DEFAULT 1 CHECK (media_version > 0)",
    )?;
    migrate_add_column(
        connection,
        "newspaper_optimization_tasks",
        "recovered",
        "ALTER TABLE newspaper_optimization_tasks ADD COLUMN recovered INTEGER NOT NULL DEFAULT 0",
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_newspaper_batches_schedule
         ON newspaper_batches(schedule_id)",
        [],
    )?;
    connection.execute(
        "UPDATE newspaper_jobs
         SET queue_position = created_at
         WHERE queue_position = 0",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_newspaper_jobs_retry_due
         ON newspaper_jobs(status, retry_at)",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS idx_newspaper_jobs_queue
         ON newspaper_jobs(dismissed, paused, status, queue_position)",
        [],
    )?;
    seed_built_in_catalog(connection, 0)?;
    super::optimization_tasks::ensure_all(connection, 0)?;
    Ok(())
}

fn migrate_add_column(
    connection: &Connection,
    table: &str,
    column: &str,
    statement: &str,
) -> Result<()> {
    let exists = table_has_column(connection, table, column)?;
    if !exists {
        connection.execute(statement, [])?;
    }
    Ok(())
}

fn migrate_optimization_quality(connection: &Connection, table: &str) -> Result<()> {
    let exists = connection
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "optimization_quality");
    if !exists {
        let statement = match table {
            "newspaper_batches" | "newspaper_schedules" => format!(
                "ALTER TABLE {table} ADD COLUMN optimization_quality INTEGER NOT NULL DEFAULT 86 CHECK (optimization_quality BETWEEN 25 AND 95)"
            ),
            _ => return Ok(()),
        };
        connection.execute(&statement, [])?;
        connection.execute(
            &format!(
                "UPDATE {table} SET optimization_quality = CASE optimization_profile WHEN 'webp_high' THEN 92 ELSE 86 END"
            ),
            [],
        )?;
        return Ok(());
    }

    let schema: String = connection.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get(0),
    )?;
    if !schema.contains("optimization_quality BETWEEN 55 AND 95") {
        return Ok(());
    }
    rebuild_optimization_quality_constraint(connection, table)
}

fn rebuild_optimization_quality_constraint(connection: &Connection, table: &str) -> Result<()> {
    let foreign_keys_enabled: bool =
        connection.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if foreign_keys_enabled {
        connection.pragma_update(None, "foreign_keys", false)?;
    }
    connection.pragma_update(None, "legacy_alter_table", true)?;

    let migration = match table {
        "newspaper_batches" => connection.execute_batch(
            r#"
            BEGIN IMMEDIATE;
            ALTER TABLE newspaper_batches RENAME TO newspaper_batches_quality_legacy;
            CREATE TABLE newspaper_batches (
                id TEXT PRIMARY KEY NOT NULL,
                schedule_id TEXT,
                status TEXT NOT NULL CHECK (status IN ('queued', 'scheduled', 'active', 'paused', 'completed', 'completed_with_warnings', 'failed', 'cancelled')),
                destination TEXT NOT NULL,
                scheduled_at INTEGER,
                delay_minutes INTEGER NOT NULL CHECK (delay_minutes BETWEEN 0 AND 1440),
                delay_seconds INTEGER NOT NULL DEFAULT 15 CHECK (delay_seconds BETWEEN 0 AND 3600),
                optimize_images INTEGER NOT NULL,
                optimization_profile TEXT NOT NULL CHECK (optimization_profile IN ('webp_high', 'webp_balanced')),
                optimization_quality INTEGER NOT NULL DEFAULT 86 CHECK (optimization_quality BETWEEN 25 AND 95),
                keep_original_jpg INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                completed_at INTEGER
            );
            INSERT INTO newspaper_batches
                (id, schedule_id, status, destination, scheduled_at, delay_minutes, delay_seconds,
                 optimize_images, optimization_profile, optimization_quality,
                 keep_original_jpg, created_at, updated_at, completed_at)
            SELECT id, schedule_id, status, destination, scheduled_at, delay_minutes, delay_seconds,
                   optimize_images, optimization_profile, optimization_quality,
                   keep_original_jpg, created_at, updated_at, completed_at
            FROM newspaper_batches_quality_legacy;
            DROP TABLE newspaper_batches_quality_legacy;
            CREATE INDEX IF NOT EXISTS idx_newspaper_batches_status_due
                ON newspaper_batches(status, scheduled_at);
            CREATE INDEX IF NOT EXISTS idx_newspaper_batches_schedule
                ON newspaper_batches(schedule_id);
            COMMIT;
            "#,
        ),
        "newspaper_schedules" => connection.execute_batch(
            r#"
            BEGIN IMMEDIATE;
            ALTER TABLE newspaper_schedules RENAME TO newspaper_schedules_quality_legacy;
            CREATE TABLE newspaper_schedules (
                id TEXT PRIMARY KEY NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                cron_time TEXT NOT NULL,
                destination TEXT NOT NULL,
                edition_codes_json TEXT NOT NULL,
                date_mode TEXT NOT NULL DEFAULT 'single' CHECK (date_mode IN ('single', 'last7_days')),
                delay_seconds INTEGER NOT NULL DEFAULT 15 CHECK (delay_seconds BETWEEN 0 AND 3600),
                optimize_images INTEGER NOT NULL,
                optimization_profile TEXT NOT NULL CHECK (optimization_profile IN ('webp_high', 'webp_balanced')),
                optimization_quality INTEGER NOT NULL DEFAULT 86 CHECK (optimization_quality BETWEEN 25 AND 95),
                keep_original_jpg INTEGER NOT NULL,
                last_run_date TEXT,
                last_error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO newspaper_schedules
                (id, enabled, cron_time, destination, edition_codes_json, date_mode, delay_seconds,
                 optimize_images, optimization_profile, optimization_quality,
                 keep_original_jpg, last_run_date, last_error, created_at, updated_at)
            SELECT id, enabled, cron_time, destination, edition_codes_json, date_mode, delay_seconds,
                   optimize_images, optimization_profile, optimization_quality,
                   keep_original_jpg, last_run_date, last_error, created_at, updated_at
            FROM newspaper_schedules_quality_legacy;
            DROP TABLE newspaper_schedules_quality_legacy;
            CREATE INDEX IF NOT EXISTS idx_newspaper_schedules_enabled_time
                ON newspaper_schedules(enabled, cron_time);
            COMMIT;
            "#,
        ),
        _ => Ok(()),
    };
    if migration.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
    }
    connection.pragma_update(None, "legacy_alter_table", false)?;
    if foreign_keys_enabled {
        connection.pragma_update(None, "foreign_keys", true)?;
    }
    migration
}

/// Self-heal the built-in newspaper catalog.
///
/// Counts rows whose `publication_date` is empty (the built-in editions
/// always have an empty `publication_date`; discovered specials always
/// have a non-empty one) and re-seeds when zero are present.
///
/// This is the recovery path for users who already wiped their catalog
/// via the v0.2.7 Reset World Journal database action. The bug was fixed
/// in v0.2.8 (the reset no longer deletes from `newspaper_editions`),
/// but existing v0.2.7 installations still need their catalog restored
/// the next time the app starts. Running this on every startup is
/// cheap (one `SELECT COUNT(*)` and a no-op when the catalog is present)
/// and safe (the seed uses `ON CONFLICT DO UPDATE` and only conflicts on
/// the built-in `(code, '')` rows, never on discovered specials).
pub fn ensure_catalog_populated(connection: &Connection, updated_at: i64) -> Result<bool> {
    let built_in_count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM newspaper_editions WHERE publication_date = ''",
        [],
        |row| row.get(0),
    )?;
    if built_in_count > 0 {
        return Ok(false);
    }
    seed_built_in_catalog(connection, updated_at)?;
    Ok(true)
}

pub fn seed_built_in_catalog(connection: &Connection, updated_at: i64) -> Result<()> {
    for edition in catalog::built_in_catalog() {
        connection.execute(
            r#"
            INSERT INTO newspaper_editions (
                code, publication_date, name_zh, name_en, kind, schedule,
                source_url, active, discovered, updated_at
            )
            VALUES (?1, '', ?2, ?3, ?4, ?5, ?6, 1, 0, ?7)
            ON CONFLICT(code, publication_date) DO UPDATE SET
                name_zh = excluded.name_zh,
                name_en = excluded.name_en,
                kind = excluded.kind,
                schedule = excluded.schedule,
                source_url = excluded.source_url,
                active = 1,
                updated_at = excluded.updated_at
            "#,
            params![
                edition.code,
                edition.name_zh,
                edition.name_en,
                edition.kind.as_str(),
                edition.schedule.as_str(),
                edition.source_url,
                updated_at,
            ],
        )?;
    }
    Ok(())
}

pub fn reconcile_after_restart(
    connection: &Connection,
    updated_at: i64,
) -> std::result::Result<usize, FinalizeError> {
    connection.execute(
        "UPDATE newspaper_jobs
         SET status = 'cancelled', updated_at = ?1
         WHERE dismissed = 1 AND status IN ('queued', 'active', 'optimizing')",
        params![updated_at],
    )?;
    connection.execute(
        "UPDATE newspaper_pages
         SET status = 'cancelled', updated_at = ?1
         WHERE status IN ('pending', 'downloading', 'optimizing')
           AND job_id IN (SELECT id FROM newspaper_jobs WHERE dismissed = 1)",
        params![updated_at],
    )?;
    let jobs = connection.execute(
        "UPDATE newspaper_jobs
         SET status = 'queued', updated_at = ?1
         WHERE dismissed = 0 AND status IN ('active', 'optimizing')",
        params![updated_at],
    )?;
    connection.execute(
        "UPDATE newspaper_pages
         SET status = 'pending', updated_at = ?1
         WHERE status IN ('downloading', 'optimizing')
           AND job_id IN (SELECT id FROM newspaper_jobs WHERE dismissed = 0)",
        params![updated_at],
    )?;
    connection.execute(
        "UPDATE newspaper_batches SET status = 'queued', updated_at = ?1 WHERE status = 'active'",
        params![updated_at],
    )?;
    super::optimization_tasks::reconcile(connection, updated_at)?;
    let candidates = connection
        .prepare(
            "SELECT id FROM newspaper_jobs
             WHERE dismissed = 0
               AND page_count > 0
               AND status IN ('queued', 'completed', 'partial')",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    let mut recovered = 0;
    for job_id in candidates {
        let completion = finalize_job(connection, &job_id, updated_at)?;
        if completion.status == "queued" {
            recovered += 1;
        }
    }
    Ok(jobs + recovered)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobCompletion {
    pub status: String,
    pub page_count: i64,
    pub completed_count: i64,
    pub failed_count: i64,
}

#[derive(Debug, Error)]
pub enum FinalizeError {
    #[error("newspaper job not found: {0}")]
    JobNotFound(String),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub fn finalize_job(
    connection: &Connection,
    job_id: &str,
    updated_at: i64,
) -> std::result::Result<JobCompletion, FinalizeError> {
    let job = connection
        .query_row(
            "SELECT j.output_dir, j.page_count, j.batch_id, b.optimize_images
             FROM newspaper_jobs j
             JOIN newspaper_batches b ON b.id = j.batch_id
             WHERE j.id = ?1",
            params![job_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| FinalizeError::JobNotFound(job_id.to_string()))?;
    let page_records = connection
        .prepare(
            "SELECT id, status, original_path, optimized_path, original_bytes, final_bytes
             FROM newspaper_pages WHERE job_id = ?1",
        )?
        .query_map(params![job_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;

    let mut missing_files = 0_i64;
    for (page_id, status, original_path, optimized_path, original_bytes, final_bytes) in
        page_records
    {
        if status != "completed"
            || recorded_page_is_valid(
                original_path.as_deref(),
                optimized_path.as_deref(),
                original_bytes,
                final_bytes,
            )
        {
            continue;
        }
        connection.execute(
            "UPDATE newspaper_pages
             SET status = 'pending', optimized_path = NULL,
                 error = 'Downloaded file is missing or incomplete; queued for recovery.',
                 updated_at = ?2
             WHERE id = ?1",
            params![page_id, updated_at],
        )?;
        missing_files += 1;
    }

    let (completed_count, failed_count, pending_count, optimization_pending): (i64, i64, i64, i64) =
        connection.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN status IN ('failed', 'cancelled') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN status IN ('pending', 'downloading', 'downloaded', 'optimizing') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN status = 'completed' AND optimized_path IS NULL THEN 1 ELSE 0 END), 0)
             FROM newspaper_pages WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    let page_count = job.1;
    let status = if missing_files > 0 || pending_count > 0 {
        "queued"
    } else if page_count > 0 && completed_count == page_count && failed_count == 0 {
        if job.3 && optimization_pending > 0 {
            "optimizing"
        } else {
            "completed"
        }
    } else if completed_count > 0 {
        "partial"
    } else {
        "failed"
    };
    let marker = Path::new(&job.0).join(".complete");
    let marker_part = Path::new(&job.0).join(".complete.part");

    if status == "completed" {
        let expected = format!("validated-pages={page_count}");
        let current = marker
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
            && std::fs::read(&marker).is_ok_and(|bytes| bytes == expected.as_bytes());
        if !current {
            std::fs::create_dir_all(&job.0)?;
            std::fs::write(&marker_part, expected)?;
            std::fs::rename(&marker_part, &marker)?;
        }
    } else if marker.exists() {
        std::fs::remove_file(&marker)?;
    }
    if marker_part.exists() {
        std::fs::remove_file(&marker_part)?;
    }

    // Startup validates every edition. Only a transition into a finished
    // state is a new completion; correcting counts is just an update.
    connection.execute(
        "UPDATE newspaper_jobs
         SET status = ?2, completed_count = ?3, failed_count = ?4,
             updated_at = ?5,
             completed_at = CASE WHEN ?2 NOT IN ('completed', 'partial') THEN NULL
                                 WHEN status = ?2 THEN completed_at ELSE ?5 END
         WHERE id = ?1 AND (status <> ?2 OR completed_count <> ?3 OR failed_count <> ?4
             OR (completed_at IS NOT NULL AND ?2 NOT IN ('completed', 'partial')))",
        params![job_id, status, completed_count, failed_count, updated_at],
    )?;

    if status == "queued" {
        connection.execute(
            "UPDATE newspaper_batches
             SET status = 'queued', completed_at = NULL, updated_at = ?2
             WHERE id = ?1 AND status NOT IN ('paused', 'cancelled')",
            params![job.2, updated_at],
        )?;
    } else if status == "optimizing" {
        connection.execute(
            "UPDATE newspaper_batches
             SET status = 'active', completed_at = NULL, updated_at = ?2
             WHERE id = ?1 AND status NOT IN ('paused', 'cancelled')",
            params![job.2, updated_at],
        )?;
    }

    Ok(JobCompletion {
        status: status.to_string(),
        page_count,
        completed_count,
        failed_count,
    })
}

fn recorded_page_is_valid(
    original_path: Option<&str>,
    optimized_path: Option<&str>,
    original_bytes: Option<i64>,
    final_bytes: Option<i64>,
) -> bool {
    let (path, expected_bytes) = match optimized_path.filter(|value| !value.is_empty()) {
        Some(path) => (Some(path), final_bytes.or(original_bytes)),
        None => (
            original_path.filter(|value| !value.is_empty()),
            original_bytes.or(final_bytes),
        ),
    };
    let Some(path) = path else {
        return false;
    };
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() == 0 {
        return false;
    }
    expected_bytes
        .filter(|value| *value > 0)
        .map(|value| metadata.len() == value as u64)
        .unwrap_or(true)
}

pub fn retry_missing_pages(
    connection: &Connection,
    job_id: &str,
    updated_at: i64,
) -> Result<usize> {
    // Retry the edition even when fetching its manifest failed before any pages existed.
    let queued = connection.execute(
        "UPDATE newspaper_jobs
         SET status = 'queued', failed_count = 0, retry_at = NULL, warning = NULL,
             completed_at = NULL, updated_at = ?2
         WHERE id = ?1 AND paused = 0 AND dismissed = 0
           AND EXISTS (SELECT 1 FROM newspaper_batches b WHERE b.id = newspaper_jobs.batch_id
               AND b.status NOT IN ('paused', 'cancelled')
               AND (newspaper_jobs.status IN ('partial', 'failed', 'unavailable', 'cancelled')
                    OR (newspaper_jobs.status = 'queued'
                        AND b.status IN ('completed', 'completed_with_warnings', 'failed'))))",
        params![job_id, updated_at],
    )?;
    if queued == 0 {
        return Ok(0);
    }
    connection.execute(
        "UPDATE newspaper_batches
         SET status = 'queued', scheduled_at = NULL, completed_at = NULL, updated_at = ?2
         WHERE id = (SELECT batch_id FROM newspaper_jobs WHERE id = ?1)
           AND status IN ('completed', 'completed_with_warnings', 'failed')",
        params![job_id, updated_at],
    )?;
    connection.execute(
        "UPDATE newspaper_pages
         SET status = 'pending', error = NULL, updated_at = ?2
         WHERE job_id = ?1 AND status IN ('failed', 'cancelled')",
        params![job_id, updated_at],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn initialized() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        initialize(&connection).unwrap();
        connection
    }

    fn insert_search_fixture(
        connection: &Connection,
        id: &str,
        title: &str,
        note: &str,
        edition_name: &str,
        edition_code: &str,
    ) {
        connection
            .execute(
                "INSERT INTO newspaper_clippings (
                    id, source_job_id, source_page_id, source_media_version_snapshot,
                    source_kind_snapshot, source_mime_type_snapshot, source_checksum_snapshot,
                    edition_code_snapshot, edition_name_snapshot, publication_date_snapshot,
                    page_number_snapshot, source_pixel_width, source_pixel_height,
                    crop_x, crop_y, crop_width, crop_height, asset_root_id,
                    asset_relative_path, asset_mime_type, asset_pixel_width, asset_pixel_height,
                    asset_byte_count, asset_checksum_sha256, asset_version, asset_state,
                    asset_error_code, title, note_markdown, revision, created_at, updated_at
                 ) VALUES (
                    ?1, NULL, NULL, 1, 'optimized', 'image/webp', NULL,
                    ?5, ?4, '2026-08-09', 'A01', 100, 100,
                    0, 0, 10, 10, ?6, ?7, 'image/webp', 10, 10,
                    1, ?8, 1, 'ready', NULL, ?2, ?3, 1, 10, 10
                 )",
                params![
                    id,
                    title,
                    note,
                    edition_name,
                    edition_code,
                    LEGACY_CLIPPING_ROOT_ID,
                    format!("assets/{id}/clipping-v1.webp"),
                    "a".repeat(64),
                ],
            )
            .unwrap();
    }

    #[test]
    fn schema_keeps_newspaper_tables_provider_prefixed() {
        let connection = initialized();
        let names = connection
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'newspaper_%' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();

        assert_eq!(
            names,
            vec![
                "newspaper_batches",
                "newspaper_clipping_labels",
                "newspaper_clipping_roots",
                "newspaper_clipping_search_metadata",
                "newspaper_clippings",
                "newspaper_clippings_fts",
                "newspaper_clippings_fts_config",
                "newspaper_clippings_fts_data",
                "newspaper_clippings_fts_docsize",
                "newspaper_clippings_fts_idx",
                "newspaper_clippings_normalized_fts",
                "newspaper_clippings_normalized_fts_config",
                "newspaper_clippings_normalized_fts_data",
                "newspaper_clippings_normalized_fts_docsize",
                "newspaper_clippings_normalized_fts_idx",
                "newspaper_editions",
                "newspaper_events",
                "newspaper_jobs",
                "newspaper_optimization_tasks",
                "newspaper_pages",
                "newspaper_read_pages",
                "newspaper_reading_progress",
                "newspaper_schedules",
                "newspaper_settings",
                "newspaper_thumbnail_cache",
            ]
        );
    }

    #[test]
    fn clipping_search_schema_has_fts5_trigram_and_synchronized_triggers() {
        let connection = initialized();
        assert!(connection
            .query_row(
                "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .unwrap());
        insert_search_fixture(
            &connection,
            "11111111-1111-4111-8111-111111111111",
            "Alpha newspaper story",
            "yellow 中文筆記",
            "New York",
            "NY",
        );
        let matches = |term: &str| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM newspaper_clippings_fts
                     WHERE newspaper_clippings_fts MATCH ?1",
                    params![term],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(matches("Alpha"), 1);
        assert_eq!(matches("中文筆"), 1);

        connection
            .execute(
                "UPDATE newspaper_clippings
                 SET title = 'Beta newspaper story', note_markdown = 'purple search note'
                 WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
            )
            .unwrap();
        assert_eq!(matches("Alpha"), 0);
        assert_eq!(matches("Beta"), 1);
        assert_eq!(matches("purple"), 1);

        connection
            .execute(
                "DELETE FROM newspaper_clippings
                 WHERE id = '11111111-1111-4111-8111-111111111111'",
                [],
            )
            .unwrap();
        assert_eq!(matches("Beta"), 0);
        verify_clipping_search_index(&connection).unwrap();
    }

    #[test]
    fn clipping_search_repair_rebuilds_only_derived_objects() {
        let connection = initialized();
        let id = "22222222-2222-4222-8222-222222222222";
        insert_search_fixture(
            &connection,
            id,
            "Repairable title",
            "canonical note bytes",
            "San Francisco",
            "SF",
        );
        let before: (String, String, i64) = connection
            .query_row(
                "SELECT title, note_markdown, revision FROM newspaper_clippings WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        connection
            .execute_batch(
                "DROP TRIGGER newspaper_clippings_fts_ai;
                 DROP TRIGGER newspaper_clippings_fts_ad;
                 DROP TRIGGER newspaper_clippings_fts_au;
                 DROP TABLE newspaper_clippings_fts;",
            )
            .unwrap();

        repair_clipping_search_index(&connection).unwrap();
        validate_clipping_search_schema(&connection).unwrap();
        let after: (String, String, i64) = connection
            .query_row(
                "SELECT title, note_markdown, revision FROM newspaper_clippings WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(after, before);
        let matches: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_clippings_fts
                 WHERE newspaper_clippings_fts MATCH 'Repairable'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
        let normalized_matches: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_clippings_normalized_fts
                 WHERE newspaper_clippings_normalized_fts MATCH 'repairable'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(normalized_matches, 1);
    }

    #[test]
    fn clipping_search_install_self_heals_a_complete_but_invalid_derived_set() {
        let connection = initialized();
        let id = "33333333-3333-4333-8333-333333333333";
        insert_search_fixture(
            &connection,
            id,
            "Canonical self heal title",
            "canonical self heal note",
            "New York",
            "NY",
        );
        let before: (String, String, i64) = connection
            .query_row(
                "SELECT title, note_markdown, revision FROM newspaper_clippings WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        connection
            .execute_batch(
                "DROP TRIGGER newspaper_clippings_fts_ai;
                 DROP TRIGGER newspaper_clippings_fts_ad;
                 DROP TRIGGER newspaper_clippings_fts_au;
                 DROP TABLE newspaper_clippings_fts;
                 CREATE TABLE newspaper_clippings_fts(unexpected TEXT);",
            )
            .unwrap();

        install_clipping_schema(&connection).unwrap();
        validate_clipping_search_schema(&connection).unwrap();
        let after: (String, String, i64) = connection
            .query_row(
                "SELECT title, note_markdown, revision FROM newspaper_clippings WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(after, before);
        let matches: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_clippings_normalized_fts
                 WHERE newspaper_clippings_normalized_fts MATCH 'self heal'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
    }

    #[test]
    fn initialization_adds_recovery_marker_to_phase_one_task_ledgers() {
        let connection = initialized();
        connection
            .execute("DROP TABLE newspaper_optimization_tasks", [])
            .unwrap();
        connection
            .execute_batch(
                "CREATE TABLE newspaper_optimization_tasks (
                    page_id TEXT PRIMARY KEY NOT NULL,
                    job_id TEXT NOT NULL,
                    status TEXT NOT NULL,
                    attempts INTEGER NOT NULL DEFAULT 0,
                    lease_owner TEXT,
                    lease_expires_at INTEGER,
                    retry_at INTEGER,
                    started_at INTEGER,
                    completed_at INTEGER,
                    source_path TEXT NOT NULL,
                    source_size INTEGER,
                    source_modified_at INTEGER,
                    source_checksum TEXT,
                    output_path TEXT,
                    source_bytes INTEGER,
                    output_bytes INTEGER,
                    elapsed_ms INTEGER,
                    last_error TEXT,
                    error_kind TEXT,
                    updated_at INTEGER NOT NULL
                );",
            )
            .unwrap();

        initialize(&connection).unwrap();

        let columns = connection
            .prepare("PRAGMA table_info(newspaper_optimization_tasks)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert!(columns.contains(&"recovered".to_string()));
    }

    #[test]
    fn initialization_seeds_the_verified_regular_catalog() {
        let connection = initialized();
        let counts: (i64, i64) = connection
            .query_row(
                "SELECT
                    SUM(CASE WHEN kind = 'daily' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN kind = 'weekly' THEN 1 ELSE 0 END)
                 FROM newspaper_editions",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (10, 3));
    }

    #[test]
    fn initialization_migrates_v020_newspaper_columns_in_place() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE newspaper_editions (
                    code TEXT NOT NULL, publication_date TEXT NOT NULL DEFAULT '',
                    name_zh TEXT NOT NULL, name_en TEXT NOT NULL, kind TEXT NOT NULL,
                    schedule TEXT NOT NULL, source_url TEXT NOT NULL,
                    active INTEGER NOT NULL DEFAULT 1, discovered INTEGER NOT NULL DEFAULT 0,
                    discovered_at INTEGER, updated_at INTEGER NOT NULL,
                    PRIMARY KEY (code, publication_date)
                );
                CREATE TABLE newspaper_batches (
                    id TEXT PRIMARY KEY NOT NULL, status TEXT NOT NULL, destination TEXT NOT NULL,
                    scheduled_at INTEGER, delay_minutes INTEGER NOT NULL,
                    optimize_images INTEGER NOT NULL, optimization_profile TEXT NOT NULL,
                    keep_original_jpg INTEGER NOT NULL, created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL, completed_at INTEGER
                );
                CREATE TABLE newspaper_jobs (
                    id TEXT PRIMARY KEY NOT NULL, batch_id TEXT NOT NULL,
                    edition_code TEXT NOT NULL, edition_publication_date TEXT NOT NULL DEFAULT '',
                    publication_date TEXT NOT NULL, status TEXT NOT NULL, output_dir TEXT NOT NULL,
                    page_count INTEGER NOT NULL DEFAULT 0,
                    completed_count INTEGER NOT NULL DEFAULT 0,
                    failed_count INTEGER NOT NULL DEFAULT 0,
                    original_bytes INTEGER NOT NULL DEFAULT 0,
                    final_bytes INTEGER NOT NULL DEFAULT 0, warning TEXT,
                    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, completed_at INTEGER,
                    UNIQUE (edition_code, publication_date, output_dir)
                );
                "#,
            )
            .unwrap();

        initialize(&connection).unwrap();

        let batch_columns = connection
            .prepare("PRAGMA table_info(newspaper_batches)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        let job_columns = connection
            .prepare("PRAGMA table_info(newspaper_jobs)")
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
        assert!(batch_columns.contains(&"delay_seconds".to_string()));
        assert!(batch_columns.contains(&"optimization_quality".to_string()));
        assert!(batch_columns.contains(&"schedule_id".to_string()));
        assert!(schedule_columns.contains(&"date_mode".to_string()));
        assert!(job_columns.contains(&"retry_at".to_string()));
        assert!(job_columns.contains(&"retry_count".to_string()));
        assert!(job_columns.contains(&"queue_position".to_string()));
        assert!(job_columns.contains(&"paused".to_string()));
        assert!(job_columns.contains(&"dismissed".to_string()));

        let queue_index: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_newspaper_jobs_queue'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(queue_index, 1);
    }

    #[test]
    fn initialization_expands_existing_quality_constraints_without_losing_data() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .unwrap();
        connection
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
                        CHECK (optimization_quality BETWEEN 55 AND 95),
                    keep_original_jpg INTEGER NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    completed_at INTEGER
                );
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
                        CHECK (optimization_quality BETWEEN 55 AND 95),
                    keep_original_jpg INTEGER NOT NULL,
                    last_run_date TEXT,
                    last_error TEXT,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                INSERT INTO newspaper_batches
                    (id, status, destination, delay_minutes, optimize_images,
                     optimization_profile, optimization_quality, keep_original_jpg,
                     created_at, updated_at)
                VALUES ('legacy-batch', 'completed', 'C:/papers', 0, 1,
                        'webp_balanced', 74, 0, 1, 1);
                INSERT INTO newspaper_schedules
                    (id, cron_time, destination, edition_codes_json, optimize_images,
                     optimization_profile, optimization_quality, keep_original_jpg,
                     created_at, updated_at)
                VALUES ('legacy-schedule', '07:00', 'C:/papers', '["NY"]', 1,
                        'webp_balanced', 74, 0, 1, 1);
                "#,
            )
            .unwrap();

        initialize(&connection).unwrap();

        connection
            .execute(
                "UPDATE newspaper_batches SET optimization_quality = 25
                 WHERE id = 'legacy-batch'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE newspaper_schedules SET optimization_quality = 25
                 WHERE id = 'legacy-schedule'",
                [],
            )
            .unwrap();
        let values: (i64, i64) = connection
            .query_row(
                "SELECT
                    (SELECT optimization_quality FROM newspaper_batches
                     WHERE id = 'legacy-batch'),
                    (SELECT optimization_quality FROM newspaper_schedules
                     WHERE id = 'legacy-schedule')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(values, (25, 25));
        let foreign_key_violations: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(foreign_key_violations, 0);
        let batch_parent: String = connection
            .query_row(
                "SELECT \"table\" FROM pragma_foreign_key_list('newspaper_jobs')
                 WHERE \"from\" = 'batch_id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(batch_parent, "newspaper_batches");
    }

    #[test]
    fn special_editions_can_share_a_code_when_dates_differ() {
        let connection = initialized();
        for (date, title) in [
            ("2026-02-17", "馬年春節專刊"),
            ("2026-03-01", "2026報稅新攻略"),
        ] {
            connection
                .execute(
                    "INSERT INTO newspaper_editions
                    (code, publication_date, name_zh, name_en, kind, schedule, source_url, updated_at)
                    VALUES ('EA', ?1, ?2, 'Special publication', 'special', 'ad_hoc', ?3, 1)",
                    params![date, title, format!("https://ep.worldjournal.com/EA/{date}")],
                )
                .unwrap();
        }
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM newspaper_editions WHERE code = 'EA'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn restart_requeues_active_work_but_preserves_completed_pages() {
        let connection = initialized();
        connection.execute(
            "INSERT INTO newspaper_batches
            (id, status, destination, delay_minutes, optimize_images, optimization_profile, keep_original_jpg, created_at, updated_at)
            VALUES ('batch-1', 'active', 'C:/papers', 5, 1, 'webp_high', 0, 1, 1)",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO newspaper_jobs
            (id, batch_id, edition_code, publication_date, status, output_dir, created_at, updated_at)
            VALUES ('job-1', 'batch-1', 'NY', '2026-07-24', 'active', 'C:/papers/NY/2026-07-24', 1, 1)",
            [],
        ).unwrap();
        for (id, page, status) in [
            ("page-1", "A01", "completed"),
            ("page-2", "A02", "downloading"),
        ] {
            connection
                .execute(
                    "INSERT INTO newspaper_pages
                (id, job_id, page_number, source_url, status, created_at, updated_at)
                VALUES (?1, 'job-1', ?2, ?3, ?4, 1, 1)",
                    params![
                        id,
                        page,
                        format!("https://ep.worldjournal.com/{page}.jpg"),
                        status
                    ],
                )
                .unwrap();
        }

        assert_eq!(reconcile_after_restart(&connection, 10).unwrap(), 1);
        let job_status: String = connection
            .query_row(
                "SELECT status FROM newspaper_jobs WHERE id = 'job-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let page_statuses = connection
            .prepare("SELECT status FROM newspaper_pages ORDER BY page_number")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(job_status, "queued");
        assert_eq!(page_statuses, vec!["completed", "pending"]);
    }

    #[test]
    fn restart_preserves_pauses_and_keeps_dismissed_work_cancelled() {
        let connection = initialized();
        connection
            .execute(
                "INSERT INTO newspaper_batches
                 (id, status, destination, delay_minutes, optimize_images,
                  optimization_profile, keep_original_jpg, created_at, updated_at)
                 VALUES ('control-batch', 'active', 'C:/papers', 0, 0,
                         'webp_high', 1, 1, 1)",
                [],
            )
            .unwrap();
        for (job_id, paused, dismissed) in
            [("paused-job", true, false), ("dismissed-job", false, true)]
        {
            connection
                .execute(
                    "INSERT INTO newspaper_jobs
                     (id, batch_id, edition_code, publication_date, status, output_dir,
                      paused, dismissed, created_at, updated_at)
                     VALUES (?1, 'control-batch', 'NY', '2026-07-24', 'active', ?2,
                             ?3, ?4, 1, 1)",
                    params![job_id, format!("C:/papers/{job_id}"), paused, dismissed],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO newspaper_pages
                     (id, job_id, page_number, source_url, status, created_at, updated_at)
                     VALUES (?1, ?2, 'A01', 'https://ep.worldjournal.com/A01.jpg',
                             'downloading', 1, 1)",
                    params![format!("{job_id}-page"), job_id],
                )
                .unwrap();
        }

        reconcile_after_restart(&connection, 10).unwrap();

        let paused_state: (String, bool) = connection
            .query_row(
                "SELECT status, paused FROM newspaper_jobs WHERE id = 'paused-job'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let dismissed_state: (String, bool) = connection
            .query_row(
                "SELECT status, dismissed FROM newspaper_jobs WHERE id = 'dismissed-job'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let page_states = connection
            .prepare("SELECT job_id, status FROM newspaper_pages ORDER BY job_id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();

        assert_eq!(paused_state, ("queued".to_string(), true));
        assert_eq!(dismissed_state, ("cancelled".to_string(), true));
        assert_eq!(
            page_states,
            vec![
                ("dismissed-job".to_string(), "cancelled".to_string()),
                ("paused-job".to_string(), "pending".to_string())
            ]
        );
    }

    fn insert_job_with_pages(connection: &Connection, output_dir: &Path, statuses: &[&str]) {
        connection.execute(
            "INSERT INTO newspaper_batches
            (id, status, destination, delay_minutes, optimize_images, optimization_profile, keep_original_jpg, created_at, updated_at)
            VALUES ('finalize-batch', 'active', ?1, 0, 0, 'webp_high', 1, 1, 1)",
            params![output_dir.to_string_lossy()],
        ).unwrap();
        connection.execute(
            "INSERT INTO newspaper_jobs
            (id, batch_id, edition_code, publication_date, status, output_dir, page_count, created_at, updated_at)
            VALUES ('finalize-job', 'finalize-batch', 'NY', '2026-07-24', 'active', ?1, ?2, 1, 1)",
            params![output_dir.to_string_lossy(), statuses.len() as i64],
        ).unwrap();
        for (index, status) in statuses.iter().enumerate() {
            let page_number = format!("A{:02}", index + 1);
            let original_path = output_dir.join(format!("{page_number}.jpg"));
            let payload = format!("validated-page-{index}").into_bytes();
            if *status == "completed" {
                std::fs::write(&original_path, &payload).unwrap();
            }
            connection
                .execute(
                    "INSERT INTO newspaper_pages
                (id, job_id, page_number, source_url, original_path, status,
                 original_bytes, final_bytes, created_at, updated_at)
                VALUES (?1, 'finalize-job', ?2, ?3, ?4, ?5, ?6, ?6, 1, 1)",
                    params![
                        format!("finalize-page-{index}"),
                        page_number,
                        format!("https://ep.worldjournal.com/{index}.jpg"),
                        original_path.to_string_lossy(),
                        status,
                        payload.len() as i64,
                    ],
                )
                .unwrap();
        }
    }

    #[test]
    fn partial_job_never_receives_a_complete_marker() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed", "failed"]);

        let result = finalize_job(&connection, "finalize-job", 10).unwrap();

        assert_eq!(result.status, "partial");
        assert_eq!(result.completed_count, 1);
        assert_eq!(result.failed_count, 1);
        assert!(!directory.path().join(".complete").exists());
    }

    #[test]
    fn complete_marker_is_written_only_when_every_required_page_completed() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed", "completed"]);

        let result = finalize_job(&connection, "finalize-job", 10).unwrap();

        assert_eq!(result.status, "completed");
        assert!(directory.path().join(".complete").exists());
        assert!(!directory.path().join(".complete.part").exists());

        let marker = directory.path().join(".complete");
        let original = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&marker)
            .unwrap()
            .set_modified(original)
            .unwrap();
        reconcile_after_restart(&connection, 20).unwrap();
        assert_eq!(marker.metadata().unwrap().modified().unwrap(), original);
    }

    #[test]
    fn completed_database_rows_without_files_are_requeued_and_never_marked_complete() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed"]);
        std::fs::remove_file(directory.path().join("A01.jpg")).unwrap();
        std::fs::write(directory.path().join(".complete"), b"stale").unwrap();

        let result = finalize_job(&connection, "finalize-job", 10).unwrap();

        assert_eq!(result.status, "queued");
        assert_eq!(result.completed_count, 0);
        assert!(!directory.path().join(".complete").exists());
        let page_status: String = connection
            .query_row(
                "SELECT status FROM newspaper_pages WHERE job_id = 'finalize-job'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(page_status, "pending");
    }

    #[test]
    fn optimization_must_finish_before_complete_marker_is_written() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed"]);
        connection
            .execute(
                "UPDATE newspaper_batches SET optimize_images = 1 WHERE id = 'finalize-batch'",
                [],
            )
            .unwrap();

        let downloaded = finalize_job(&connection, "finalize-job", 10).unwrap();
        assert_eq!(downloaded.status, "optimizing");
        assert!(!directory.path().join(".complete").exists());

        connection
            .execute(
                "UPDATE newspaper_pages SET optimized_path = original_path
                 WHERE job_id = 'finalize-job'",
                [],
            )
            .unwrap();
        let optimized = finalize_job(&connection, "finalize-job", 11).unwrap();
        assert_eq!(optimized.status, "completed");
        assert!(directory.path().join(".complete").exists());
    }

    #[test]
    fn restart_preserves_completed_and_partial_dates_without_rewriting_jobs() {
        for last_page in ["completed", "failed"] {
            let connection = initialized();
            let directory = tempdir().unwrap();
            insert_job_with_pages(&connection, directory.path(), &["completed", last_page]);
            finalize_job(&connection, "finalize-job", 10).unwrap();
            connection
                .execute_batch(
                    "UPDATE newspaper_batches SET status = 'completed';
                     UPDATE newspaper_jobs SET updated_at = 12;",
                )
                .unwrap();
            let before = connection.total_changes();
            for now in [20, 30] {
                reconcile_after_restart(&connection, now).unwrap();
                assert_eq!(job_dates(&connection), (1, 12, Some(10)));
                assert_eq!(connection.total_changes(), before);
            }
        }
    }

    fn job_dates(connection: &Connection) -> (i64, i64, Option<i64>) {
        connection
            .query_row(
                "SELECT created_at, updated_at, completed_at FROM newspaper_jobs WHERE id = 'finalize-job'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    #[test]
    fn restart_repairs_counts_and_marker_without_changing_completion_time() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed"]);
        finalize_job(&connection, "finalize-job", 10).unwrap();
        let marker = directory.path().join(".complete");
        std::fs::remove_file(&marker).unwrap();
        connection
            .execute("UPDATE newspaper_jobs SET completed_count = 0", [])
            .unwrap();

        reconcile_after_restart(&connection, 20).unwrap();
        assert_eq!(job_dates(&connection), (1, 20, Some(10)));
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "validated-pages=1");
        assert_eq!(
            connection
                .query_row("SELECT completed_count FROM newspaper_jobs", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap(),
            1
        );
    }

    #[test]
    fn restart_reconciliation_removes_stale_marker_and_recovers_missing_files() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed"]);
        finalize_job(&connection, "finalize-job", 10).unwrap();
        std::fs::remove_file(directory.path().join("A01.jpg")).unwrap();

        assert_eq!(reconcile_after_restart(&connection, 20).unwrap(), 1);
        assert_eq!(job_dates(&connection), (1, 20, None));
        assert!(!directory.path().join(".complete").exists());
        let status: String = connection
            .query_row(
                "SELECT status FROM newspaper_jobs WHERE id = 'finalize-job'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "queued");

        std::fs::write(directory.path().join("A01.jpg"), b"validated-page-0").unwrap();
        connection
            .execute("UPDATE newspaper_pages SET status = 'completed'", [])
            .unwrap();
        finalize_job(&connection, "finalize-job", 30).unwrap();
        assert_eq!(job_dates(&connection), (1, 30, Some(30)));
        reconcile_after_restart(&connection, 40).unwrap();
        assert_eq!(job_dates(&connection), (1, 30, Some(30)));
    }

    #[test]
    fn retry_missing_pages_preserves_completed_pages() {
        let connection = initialized();
        let directory = tempdir().unwrap();
        insert_job_with_pages(&connection, directory.path(), &["completed", "failed"]);
        connection
            .execute(
                "UPDATE newspaper_jobs SET status = 'partial' WHERE id = 'finalize-job'",
                [],
            )
            .unwrap();

        assert_eq!(
            retry_missing_pages(&connection, "finalize-job", 20).unwrap(),
            1
        );
        let statuses = connection
            .prepare("SELECT status FROM newspaper_pages ORDER BY page_number")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(statuses, vec!["completed", "pending"]);
    }

    #[test]
    fn initialization_adds_reader_geometry_and_thumbnail_cache_contract() {
        let connection = initialized();
        let page_columns = connection
            .prepare("PRAGMA table_info(newspaper_pages)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();

        assert!(page_columns.contains(&"pixel_width".to_string()));
        assert!(page_columns.contains(&"pixel_height".to_string()));
        assert!(page_columns.contains(&"media_version".to_string()));

        let thumbnail_columns = connection
            .prepare("PRAGMA table_info(newspaper_thumbnail_cache)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            thumbnail_columns,
            vec![
                "job_id",
                "source_page_id",
                "source_media_version",
                "cache_schema_version",
                "cache_path",
                "mime_type",
                "pixel_width",
                "pixel_height",
                "byte_count",
                "updated_at",
            ]
        );
    }
}
