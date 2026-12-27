//! v14 adds a partial index over terminal workflow keys, never the request JSON.
//! Safe to repeat after interruption. The existing migration lifecycle backs
//! up older databases before advancing user_version. For rollback, restore
//! that backup with the old app closed. Older binaries reject v14 databases.

use rusqlite::{Connection, Result};

const INSTALL: &str = "CREATE INDEX IF NOT EXISTS idx_workflow_terminal_history
    ON workflow_runs(workflow_type, created_at DESC, id DESC)
    WHERE state IN ('succeeded','succeeded_with_warnings','failed','cancelled')";

pub(super) fn install_and_verify(connection: &Connection) -> Result<()> {
    connection.execute_batch(INSTALL)?;
    // IF NOT EXISTS alone would silently accept a different same-name index.
    let sql: String = connection.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'index'
         AND name = 'idx_workflow_terminal_history' AND tbl_name = 'workflow_runs'",
        [],
        |row| row.get(0),
    )?;
    if sql != INSTALL.replace("IF NOT EXISTS ", "") {
        // Only repair our derived index on the verified owner. A conflicting
        // name belonging to another table is never dropped.
        let transaction = connection.unchecked_transaction()?;
        transaction.execute_batch("DROP INDEX idx_workflow_terminal_history")?;
        transaction.execute_batch(INSTALL)?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::database::{initialize_database, schema_version, CURRENT_SCHEMA_VERSION};

    #[test]
    fn persistence_gate_v13_history_upgrade_preserves_rows_and_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let (db, _) = initialize_database(&path).unwrap();
        db.execute_batch(
            "DROP INDEX idx_workflow_terminal_history;
             INSERT INTO workflow_runs
                 (id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
             VALUES ('old', 'youtube_download', 'youtube', 'failed', '{}', 'out', 7, 7);
             PRAGMA user_version = 13;",
        ).unwrap();
        drop(db);

        let (db, result) = initialize_database(&path).unwrap();
        assert_eq!(result.from_version, 13);
        assert_eq!(schema_version(&db).unwrap(), CURRENT_SCHEMA_VERSION);
        let backup = Connection::open(result.backup_path.unwrap()).unwrap();
        assert_eq!(schema_version(&backup).unwrap(), 13);
        for reader in [&db, &backup] {
            let id: String = reader
                .query_row("SELECT id FROM workflow_runs", [], |row| row.get(0))
                .unwrap();
            assert_eq!(id, "old");
        }
        let count = |connection: &Connection| {
            connection.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name = 'idx_workflow_terminal_history'",
                [], |row| row.get::<_, i64>(0),
            ).unwrap()
        };
        assert_eq!(count(&db), 1);
        assert_eq!(count(&backup), 0);
        install_and_verify(&db).unwrap();
        db.execute_batch(
            "DROP INDEX idx_workflow_terminal_history;
            CREATE INDEX idx_workflow_terminal_history ON workflow_runs(state)",
        )
        .unwrap();
        install_and_verify(&db).unwrap();
        let sql: String = db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = 'idx_workflow_terminal_history'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(sql, INSTALL.replace("IF NOT EXISTS ", ""));
    }
}
