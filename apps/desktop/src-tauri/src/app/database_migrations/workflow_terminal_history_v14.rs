//! Additive schema v14. Startup takes a verified backup before this pass.
//! A single CREATE is atomic. On retry after interruption (including before
//! user_version advances), accept only our exact definition. Restore the
//! pre-migration backup offline to reopen with the previous application.

use rusqlite::{Connection, OptionalExtension, Result};

// SQLite stores CREATE INDEX without a trailing semicolon. Verify the partial
// predicate as well as the columns: a same-name index can silently defeat seeks.
const INSTALL: &str = "CREATE INDEX idx_workflow_runs_terminal_history
    ON workflow_runs(workflow_type, created_at DESC, id DESC)
    WHERE state IN ('succeeded','succeeded_with_warnings','failed','cancelled')";

pub fn install_and_verify(connection: &Connection) -> Result<()> {
    let definition = || {
        connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type = 'index'
                 AND name = 'idx_workflow_runs_terminal_history'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
    };
    if definition()?.is_none() {
        connection.execute(INSTALL, [])?;
    }
    if definition()?.as_deref() != Some(INSTALL) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::database::{initialize_database, schema_version, CURRENT_SCHEMA_VERSION};

    #[test]
    fn persistence_gate_v13_history_upgrade_backup_and_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        db.execute_batch(
            "DROP INDEX idx_workflow_runs_terminal_history;
             INSERT INTO workflow_runs
               (id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
               VALUES ('kept','youtube_download','youtube','failed','{}','out',10,10);
             PRAGMA user_version = 13;",
        ).unwrap();
        drop(db);

        let (db, upgrade) = initialize_database(&path).unwrap();
        assert_eq!(upgrade.from_version, 13);
        assert_eq!(schema_version(&db).unwrap(), CURRENT_SCHEMA_VERSION);
        let backup = Connection::open_with_flags(
            upgrade.backup_path.unwrap(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            backup
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        assert_eq!(schema_version(&backup).unwrap(), 13);
        for (conn, indexed) in [(&backup, false), (&db, true)] {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'idx_workflow_runs_terminal_history')",
                [], |r| r.get(0),
            ).unwrap();
            assert_eq!(exists, indexed);
            assert_eq!(
                conn.query_row("SELECT id FROM workflow_runs", [], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                "kept"
            );
        }
        install_and_verify(&db).unwrap();
        drop(db);
        let (db, reopen) = initialize_database(&path).unwrap();
        assert!(reopen.backup_path.is_none());

        db.execute_batch(
            "DROP INDEX idx_workflow_runs_terminal_history;
             CREATE INDEX idx_workflow_runs_terminal_history ON workflow_runs(id);
             PRAGMA user_version = 13;",
        )
        .unwrap();
        drop(db);
        assert!(initialize_database(&path).is_err());
        let db = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&db).unwrap(), 13);
        db.execute("DROP INDEX idx_workflow_runs_terminal_history", [])
            .unwrap();
        drop(db);
        let (db, _) = initialize_database(&path).unwrap();
        assert_eq!(schema_version(&db).unwrap(), CURRENT_SCHEMA_VERSION);
    }
}
