use crate::app::database::open_runtime;
use crate::app::database_diagnostics::{
    DatabaseDiagnosticInput, DatabaseDiagnosticKind, DatabaseDiagnosticOutcome,
    DatabaseDiagnostics, DatabaseErrorClass, DatabaseProvider,
};
use rusqlite::Connection;
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU8, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use thiserror::Error;

const WRITER_RUNNING: u8 = 0;
const WRITER_CLOSING: u8 = 1;
const WRITER_CLOSED: u8 = 2;

type ErasedWriteResult = Result<Box<dyn Any + Send>, DatabaseWriteError>;
type WriteTask = Box<dyn FnOnce(&mut Connection) -> ErasedWriteResult + Send>;

type SqlTask = Box<dyn FnOnce(&Connection) -> ErasedWriteResult + Send>;
type Reply = (DatabaseWriteContext, mpsc::SyncSender<ErasedWriteResult>);

enum WriterMessage {
    Execute(WriteTask, Reply),
    Grouped(SqlTask, Reply),
    Shutdown,
}

// Bound both the number of requests sharing a commit and the time an idle
// producer can spend collecting neighbours. Never wait with a transaction open.
const MAX_GROUP: usize = 8;
const GROUP_WINDOW: Duration = Duration::from_millis(1);

#[derive(Clone, Debug)]
pub struct DatabaseWriteContext {
    pub operation: &'static str,
    pub provider: DatabaseProvider,
    pub workflow_id: Option<String>,
}

#[derive(Debug, Error)]
pub enum DatabaseWriteError {
    #[error("{0}")]
    Rejected(String),
    #[error("WRITER_CLOSED")]
    Closed,
    #[error("WRITER_TASK_PANICKED")]
    TaskPanicked,
    #[error("WRITER_UNAVAILABLE")]
    WriterUnavailable,
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("Database transaction failed: {0}")]
    Transaction(Arc<rusqlite::Error>),
}

impl DatabaseWriteError {
    fn diagnostic_class(&self) -> DatabaseErrorClass {
        match self {
            Self::Rejected(_) => DatabaseErrorClass::Rejected,
            Self::Closed => DatabaseErrorClass::Closed,
            Self::TaskPanicked => DatabaseErrorClass::TaskPanicked,
            Self::WriterUnavailable => DatabaseErrorClass::WriterUnavailable,
            Self::Sqlite(error) if is_busy_error(error) => DatabaseErrorClass::Busy,
            Self::Transaction(error) if is_busy_error(error) => DatabaseErrorClass::Busy,
            Self::Sqlite(_) | Self::Transaction(_) => DatabaseErrorClass::Sqlite,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)] // Captured by the Phase 1 baseline harness before UI exposure.
pub struct DatabaseWriterStats {
    pub accepted: usize,
    pub completed: usize,
    pub failed: usize,
    pub max_queue_depth: usize,
    pub group_commits: usize,
}

#[derive(Default)]
struct WriterCounters {
    accepted: AtomicUsize,
    completed: AtomicUsize,
    failed: AtomicUsize,
    queued: AtomicUsize,
    max_queue_depth: AtomicUsize,
    group_commits: AtomicUsize,
}

struct DatabaseWriterInner {
    state: AtomicU8,
    sender: Mutex<Option<mpsc::Sender<WriterMessage>>>,
    join: Mutex<Option<JoinHandle<()>>>,
    counters: WriterCounters,
}

#[derive(Clone)]
pub struct DatabaseWriter {
    inner: Arc<DatabaseWriterInner>,
}

impl DatabaseWriter {
    pub fn start(
        path: PathBuf,
        diagnostics: DatabaseDiagnostics,
    ) -> Result<Self, DatabaseWriteError> {
        let connection = open_runtime(&path)?;
        let (sender, receiver) = mpsc::channel();
        let inner = Arc::new(DatabaseWriterInner {
            state: AtomicU8::new(WRITER_RUNNING),
            sender: Mutex::new(Some(sender)),
            join: Mutex::new(None),
            counters: WriterCounters::default(),
        });
        let worker_inner = Arc::clone(&inner);
        let join = thread::Builder::new()
            .name("linkvault-database-writer".to_string())
            .spawn(move || run_writer(connection, receiver, diagnostics, &worker_inner))
            .map_err(|_| DatabaseWriteError::WriterUnavailable)?;
        *inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(join);
        Ok(Self { inner })
    }

    pub fn execute<T, F>(
        &self,
        context: DatabaseWriteContext,
        task: F,
    ) -> Result<T, DatabaseWriteError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, DatabaseWriteError> + Send + 'static,
    {
        let task: WriteTask = Box::new(move |db| task(db).map(erase));
        self.submit(context, |reply| WriterMessage::Execute(task, reply))
    }

    /// Apply a fixed set of SQL maintenance statements in a single writer
    /// savepoint. Scripts must not contain transaction control or external input.
    pub(crate) fn apply_maintenance(
        &self,
        context: DatabaseWriteContext,
        scripts: &'static [&'static str],
    ) -> Result<bool, DatabaseWriteError> {
        self.execute_grouped(context, move |db| {
            let before = db.total_changes();
            for sql in scripts {
                db.execute_batch(sql)?;
            }
            Ok(db.total_changes() != before)
        })
    }

    /// Short SQL-only operations may share a durable commit. Each runs once,
    /// in FIFO order, inside its own savepoint. Use execute for operations
    /// that control their own transactions or perform external side effects.
    pub fn execute_grouped<T, F>(
        &self,
        context: DatabaseWriteContext,
        task: F,
    ) -> Result<T, DatabaseWriteError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, DatabaseWriteError> + Send + 'static,
    {
        let task: SqlTask = Box::new(move |db| task(db).map(erase));
        self.submit(context, |reply| WriterMessage::Grouped(task, reply))
    }

    fn submit<T: Send + 'static>(
        &self,
        context: DatabaseWriteContext,
        message: impl FnOnce(Reply) -> WriterMessage,
    ) -> Result<T, DatabaseWriteError> {
        if self.inner.state.load(Ordering::SeqCst) != WRITER_RUNNING {
            return Err(DatabaseWriteError::Closed);
        }
        let (response, result) = mpsc::sync_channel(1);

        {
            let sender = self
                .inner
                .sender
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.inner.state.load(Ordering::SeqCst) != WRITER_RUNNING {
                return Err(DatabaseWriteError::Closed);
            }
            let queued = self.inner.counters.queued.fetch_add(1, Ordering::SeqCst) + 1;
            update_max(&self.inner.counters.max_queue_depth, queued);
            self.inner.counters.accepted.fetch_add(1, Ordering::SeqCst);
            if sender
                .as_ref()
                .ok_or(DatabaseWriteError::Closed)?
                .send(message((context, response)))
                .is_err()
            {
                self.inner.counters.queued.fetch_sub(1, Ordering::SeqCst);
                self.inner.counters.failed.fetch_add(1, Ordering::SeqCst);
                return Err(DatabaseWriteError::WriterUnavailable);
            }
        }

        let erased = result
            .recv()
            .map_err(|_| DatabaseWriteError::WriterUnavailable)??;
        erased
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| DatabaseWriteError::WriterUnavailable)
    }

    #[allow(dead_code)] // Captured by the Phase 1 baseline harness before UI exposure.
    pub fn stats(&self) -> DatabaseWriterStats {
        DatabaseWriterStats {
            accepted: self.inner.counters.accepted.load(Ordering::SeqCst),
            completed: self.inner.counters.completed.load(Ordering::SeqCst),
            failed: self.inner.counters.failed.load(Ordering::SeqCst),
            max_queue_depth: self.inner.counters.max_queue_depth.load(Ordering::SeqCst),
            group_commits: self.inner.counters.group_commits.load(Ordering::SeqCst),
        }
    }

    pub fn shutdown(&self) -> Result<(), DatabaseWriteError> {
        let previous = self.inner.state.compare_exchange(
            WRITER_RUNNING,
            WRITER_CLOSING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        if previous.is_ok() {
            let sender = self
                .inner
                .sender
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(sender) = sender {
                sender
                    .send(WriterMessage::Shutdown)
                    .map_err(|_| DatabaseWriteError::WriterUnavailable)?;
            }
        }

        if let Some(join) = self
            .inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            join.join()
                .map_err(|_| DatabaseWriteError::WriterUnavailable)?;
        }
        self.inner.state.store(WRITER_CLOSED, Ordering::SeqCst);
        Ok(())
    }
}

fn erase<T: Send + 'static>(value: T) -> Box<dyn Any + Send> {
    Box::new(value)
}

fn run_task(task: impl FnOnce() -> ErasedWriteResult) -> ErasedWriteResult {
    catch_unwind(AssertUnwindSafe(task)).unwrap_or(Err(DatabaseWriteError::TaskPanicked))
}

fn commit_group(
    db: &mut Connection,
    tasks: Vec<SqlTask>,
) -> rusqlite::Result<Vec<ErasedWriteResult>> {
    let mut tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut results = Vec::with_capacity(tasks.len());
    for task in tasks {
        let point = tx.savepoint()?;
        let result = run_task(|| task(&point));
        if result.is_ok() {
            point.commit()?;
        } else {
            // Explicitly check rollback and release. A broken savepoint
            // invalidates the whole transaction, including prior successes.
            point.finish()?;
        }
        results.push(result);
    }
    tx.commit()?;
    Ok(results)
}

fn run_writer(
    mut connection: Connection,
    receiver: mpsc::Receiver<WriterMessage>,
    diagnostics: DatabaseDiagnostics,
    inner: &DatabaseWriterInner,
) {
    let mut pending = None;
    while let Some(message) = pending.take().or_else(|| receiver.recv().ok()) {
        let started = Instant::now();
        let complete = |(context, response): Reply, outcome: ErasedWriteResult, queue_depth| {
            let (diagnostic_outcome, error_class) = match &outcome {
                Ok(_) => {
                    inner.counters.completed.fetch_add(1, Ordering::SeqCst);
                    (DatabaseDiagnosticOutcome::Ok, None)
                }
                Err(error) => {
                    inner.counters.failed.fetch_add(1, Ordering::SeqCst);
                    (
                        DatabaseDiagnosticOutcome::Error,
                        Some(error.diagnostic_class()),
                    )
                }
            };
            diagnostics.record(DatabaseDiagnosticInput {
                kind: if error_class == Some(DatabaseErrorClass::Busy) {
                    DatabaseDiagnosticKind::Contention
                } else {
                    DatabaseDiagnosticKind::WriterRequest
                },
                operation: context.operation,
                provider: context.provider,
                workflow_id: context.workflow_id,
                elapsed: started.elapsed(),
                queue_depth,
                outcome: diagnostic_outcome,
                error_class,
            });
            let _ = response.send(outcome);
        };
        let dequeue = |count| {
            inner
                .counters
                .queued
                .fetch_sub(count, Ordering::SeqCst)
                .saturating_sub(count)
        };
        match message {
            WriterMessage::Execute(task, reply) => {
                let depth = dequeue(1);
                complete(reply, run_task(|| task(&mut connection)), depth);
            }
            WriterMessage::Grouped(task, reply) => {
                let mut tasks = vec![task];
                let mut replies = vec![reply];
                while tasks.len() < MAX_GROUP {
                    let wait = GROUP_WINDOW.saturating_sub(started.elapsed());
                    match receiver.recv_timeout(wait) {
                        Ok(WriterMessage::Grouped(task, reply)) => {
                            tasks.push(task);
                            replies.push(reply);
                        }
                        Ok(barrier) => {
                            pending = Some(barrier);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                let depth = dequeue(tasks.len());
                match commit_group(&mut connection, tasks) {
                    Ok(results) => {
                        inner.counters.group_commits.fetch_add(1, Ordering::SeqCst);
                        for (reply, result) in replies.into_iter().zip(results) {
                            complete(reply, result, depth);
                        }
                    }
                    Err(error) => {
                        let error = Arc::new(error);
                        for reply in replies {
                            complete(
                                reply,
                                Err(DatabaseWriteError::Transaction(Arc::clone(&error))),
                                depth,
                            );
                        }
                    }
                }
            }
            WriterMessage::Shutdown => {
                diagnostics.record(DatabaseDiagnosticInput {
                    kind: DatabaseDiagnosticKind::Shutdown,
                    operation: "database_writer_shutdown",
                    provider: DatabaseProvider::App,
                    workflow_id: None,
                    elapsed: std::time::Duration::ZERO,
                    queue_depth: inner.counters.queued.load(Ordering::SeqCst),
                    outcome: DatabaseDiagnosticOutcome::Ok,
                    error_class: None,
                });
                break;
            }
        }
    }
    inner.state.store(WRITER_CLOSED, Ordering::SeqCst);
}

fn update_max(maximum: &AtomicUsize, candidate: usize) {
    let mut observed = maximum.load(Ordering::Relaxed);
    while candidate > observed {
        match maximum.compare_exchange_weak(
            observed,
            candidate,
            Ordering::SeqCst,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(actual) => observed = actual,
        }
    }
}

fn is_busy_error(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::database::{initialize_database, open_runtime};
    use crate::app::database_diagnostics::{DatabaseDiagnostics, DatabaseProvider};
    use rusqlite::params;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};
    use tempfile::tempdir;

    fn writer_context(operation: &'static str) -> DatabaseWriteContext {
        DatabaseWriteContext {
            operation,
            provider: DatabaseProvider::Workflow,
            workflow_id: None,
        }
    }

    fn initialized_writer() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        DatabaseDiagnostics,
        DatabaseWriter,
    ) {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE writer_probe (
                    producer INTEGER NOT NULL,
                    sequence INTEGER NOT NULL,
                    PRIMARY KEY (producer, sequence)
                );",
            )
            .unwrap();
        drop(connection);
        let diagnostics = DatabaseDiagnostics::default();
        let writer = DatabaseWriter::start(db_path.clone(), diagnostics.clone()).unwrap();
        (directory, db_path, diagnostics, writer)
    }

    #[test]
    fn persistence_gate_grouped_sql_isolates_errors_and_panics_in_order() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE marks(n INTEGER PRIMARY KEY)")
            .unwrap();
        let results = commit_group(
            &mut db,
            vec![
                Box::new(|db| {
                    db.execute("INSERT INTO marks VALUES(1)", [])?;
                    Ok(erase(()))
                }),
                Box::new(|db| {
                    db.execute("INSERT INTO marks VALUES(2)", [])?;
                    db.execute("INSERT INTO marks VALUES(1)", [])?;
                    Ok(erase(()))
                }),
                Box::new(|db| {
                    db.execute("INSERT INTO marks VALUES(3)", [])?;
                    panic!("synthetic grouped panic")
                }),
                Box::new(|db| {
                    // A later request sees only the successful earlier change.
                    let sum: i64 = db.query_row("SELECT sum(n) FROM marks", [], |r| r.get(0))?;
                    db.execute("INSERT INTO marks VALUES(4)", [])?;
                    Ok(erase(sum))
                }),
            ],
        )
        .unwrap();
        assert!(results[0].is_ok());
        assert!(matches!(results[1], Err(DatabaseWriteError::Sqlite(_))));
        assert!(matches!(results[2], Err(DatabaseWriteError::TaskPanicked)));
        assert_eq!(results[3].as_ref().unwrap().downcast_ref::<i64>(), Some(&1));
        let sum: i64 = db
            .query_row("SELECT sum(n) FROM marks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sum, 5);
    }

    #[test]
    fn persistence_gate_failed_group_commit_rejects_every_ack_and_drains_on_shutdown() {
        let (_dir, path, _, writer) = initialized_writer();
        // Queue both submissions before releasing the writer. No dependency
        // on thread scheduling within the short collection window.
        let (ready, wait) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let setup = writer.clone();
        let barrier = thread::spawn(move || {
            setup.execute(writer_context("prepare_deferred_constraint"), move |db| {
                db.execute_batch("CREATE TABLE parent(id INTEGER PRIMARY KEY);
                  CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
                  INSERT INTO parent VALUES(1);")?;
                ready.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            })
        });
        wait.recv().unwrap();
        let requests = [1, 2].map(|id| {
            let producer = writer.clone();
            thread::spawn(move || {
                producer.execute_grouped(writer_context("deferred_insert"), move |db| {
                    db.execute("INSERT INTO child VALUES(?1)", [id])?;
                    Ok(id)
                })
            })
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while writer.stats().accepted < 3 && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(writer.stats().accepted, 3);
        release.send(()).unwrap();
        writer.shutdown().unwrap();
        barrier.join().unwrap().unwrap();
        for request in requests {
            assert!(matches!(
                request.join().unwrap(),
                Err(DatabaseWriteError::Transaction(_))
            ));
        }
        assert_eq!(writer.stats().failed, 2);
        assert_eq!(writer.stats().completed, 1);
        assert_eq!(writer.stats().group_commits, 0);
        let rows: i64 = open_runtime(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM child", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn persistence_gate_writer_serializes_eight_hundred_concurrent_writes() {
        let (_directory, db_path, diagnostics, writer) = initialized_writer();
        let mut producers = Vec::new();

        for producer in 0..8 {
            let producer_writer = writer.clone();
            producers.push(thread::spawn(move || {
                for sequence in 0..100 {
                    producer_writer
                        .execute(writer_context("contention_probe"), move |connection| {
                            connection.execute(
                                "INSERT INTO writer_probe (producer, sequence) VALUES (?1, ?2)",
                                params![producer, sequence],
                            )?;
                            Ok(())
                        })
                        .unwrap();
                }
            }));
        }

        for producer in producers {
            producer.join().unwrap();
        }
        let stats = writer.stats();
        writer.shutdown().unwrap();

        let connection = open_runtime(&db_path).unwrap();
        let (rows, distinct_rows): (i64, i64) = connection
            .query_row(
                "SELECT COUNT(*), COUNT(DISTINCT producer || ':' || sequence)
                 FROM writer_probe",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(rows, 800);
        assert_eq!(distinct_rows, 800);
        assert_eq!(stats.completed, 800);
        assert_eq!(stats.failed, 0);
        assert!(diagnostics
            .snapshot()
            .iter()
            .all(|event| event.error_class.is_none()));
    }

    #[test]
    fn persistence_gate_reader_keeps_previous_snapshot_during_uncommitted_write() {
        let (_directory, db_path, _diagnostics, writer) = initialized_writer();
        let (entered_tx, entered_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::sync_channel(0);
        let request_writer = writer.clone();
        let request = thread::spawn(move || {
            request_writer.execute(writer_context("snapshot_probe"), move |connection| {
                let transaction = connection.transaction()?;
                transaction.execute(
                    "INSERT INTO writer_probe (producer, sequence) VALUES (99, 1)",
                    [],
                )?;
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                transaction.commit()?;
                Ok(())
            })
        });
        entered_rx.recv().unwrap();

        let started = Instant::now();
        let reader = open_runtime(&db_path).unwrap();
        let count: i64 = reader
            .query_row("SELECT COUNT(*) FROM writer_probe", [], |row| row.get(0))
            .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(count, 0);
        assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");

        release_tx.send(()).unwrap();
        request.join().unwrap().unwrap();
        writer.shutdown().unwrap();
    }

    #[test]
    fn persistence_gate_shutdown_drains_accepted_work_and_rejects_late_work() {
        let (_directory, db_path, _diagnostics, writer) = initialized_writer();
        let accepted_writer = writer.clone();
        let accepted = thread::spawn(move || {
            accepted_writer.execute(writer_context("accepted_before_shutdown"), |connection| {
                thread::sleep(Duration::from_millis(25));
                connection.execute(
                    "INSERT INTO writer_probe (producer, sequence) VALUES (1, 1)",
                    [],
                )?;
                Ok(())
            })
        });
        let acceptance_deadline = Instant::now() + Duration::from_secs(1);
        while writer.stats().accepted == 0 && Instant::now() < acceptance_deadline {
            thread::yield_now();
        }
        assert_eq!(writer.stats().accepted, 1);

        writer.shutdown().unwrap();
        accepted.join().unwrap().unwrap();
        let late = writer.execute(writer_context("late_after_shutdown"), |_connection| Ok(()));
        assert!(matches!(late, Err(DatabaseWriteError::Closed)));

        let connection = open_runtime(&db_path).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM writer_probe", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn persistence_gate_panicked_request_does_not_kill_writer() {
        let (_directory, db_path, _diagnostics, writer) = initialized_writer();
        let panicked = writer.execute::<(), _>(writer_context("panic_probe"), |_connection| {
            panic!("synthetic writer panic")
        });
        assert!(matches!(panicked, Err(DatabaseWriteError::TaskPanicked)));

        writer
            .execute(writer_context("after_panic"), |connection| {
                connection.execute(
                    "INSERT INTO writer_probe (producer, sequence) VALUES (2, 1)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        writer.shutdown().unwrap();

        let connection = open_runtime(&db_path).unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM writer_probe", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    #[ignore = "run through npm.cmd run verify:persistence-baseline"]
    fn persistence_release_baseline() {
        let (_directory, db_path, diagnostics, writer) = initialized_writer();
        let started = Instant::now();
        let mut producers = Vec::new();
        for producer in 0..8 {
            let producer_writer = writer.clone();
            producers.push(thread::spawn(move || {
                for sequence in 0..100 {
                    producer_writer
                        .execute_grouped(
                            writer_context("release_contention_probe"),
                            move |connection| {
                                connection.execute(
                                    "INSERT INTO writer_probe (producer, sequence) VALUES (?1, ?2)",
                                    params![producer, sequence],
                                )?;
                                Ok(())
                            },
                        )
                        .unwrap();
                }
            }));
        }
        for producer in producers {
            producer.join().unwrap();
        }
        let contention_elapsed = started.elapsed();
        let contention_stats = writer.stats();

        let (entered_tx, entered_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::sync_channel(0);
        let request_writer = writer.clone();
        let request = thread::spawn(move || {
            request_writer.execute(
                writer_context("release_snapshot_probe"),
                move |connection| {
                    let transaction = connection.transaction()?;
                    transaction.execute(
                        "INSERT INTO writer_probe (producer, sequence) VALUES (99, 1)",
                        [],
                    )?;
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    transaction.commit()?;
                    Ok(())
                },
            )
        });
        entered_rx.recv().unwrap();
        let snapshot_started = Instant::now();
        let reader = open_runtime(&db_path).unwrap();
        let snapshot_rows: i64 = reader
            .query_row("SELECT COUNT(*) FROM writer_probe", [], |row| row.get(0))
            .unwrap();
        let snapshot_elapsed = snapshot_started.elapsed();
        drop(reader);
        release_tx.send(()).unwrap();
        request.join().unwrap().unwrap();
        writer.shutdown().unwrap();

        assert_eq!(snapshot_rows, 800);
        assert_eq!(contention_stats.accepted, 800);
        assert_eq!(contention_stats.completed, 800);
        assert!((100..800).contains(&contention_stats.group_commits));
        assert_eq!(contention_stats.failed, 0);
        let report = serde_json::json!({
            "schemaVersion": 1,
            "profile": "release",
            "producerCount": 8,
            "writesPerProducer": 100,
            "acceptedWrites": contention_stats.accepted,
            "completedWrites": contention_stats.completed,
            "failedWrites": contention_stats.failed,
            "contentionElapsedMs": contention_elapsed.as_millis(),
            "writesPerSecond": 800_000_u128 / contention_elapsed.as_millis().max(1),
            "maxQueueDepth": contention_stats.max_queue_depth,
            "groupCommits": contention_stats.group_commits,
            "snapshotRows": snapshot_rows,
            "snapshotReadElapsedMs": snapshot_elapsed.as_millis(),
            "retainedDiagnosticEvents": diagnostics.snapshot().len(),
        });
        println!("LINKVAULT_PERSISTENCE_BASELINE={report}");
        assert!(contention_elapsed < Duration::from_secs(10));
        assert!(snapshot_elapsed < Duration::from_secs(10));
    }

    #[test]
    #[ignore = "run through npm.cmd run verify:persistence-baseline"]
    fn persistence_release_diagnostic_sample() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let diagnostics = DatabaseDiagnostics::default();
        let (connection, _) =
            crate::app::database::initialize_database_with_diagnostics(&db_path, &diagnostics)
                .unwrap();
        connection
            .execute_batch(
                "CREATE TABLE writer_probe (
                    producer INTEGER NOT NULL,
                    sequence INTEGER NOT NULL,
                    PRIMARY KEY (producer, sequence)
                );",
            )
            .unwrap();
        drop(connection);
        let writer = DatabaseWriter::start(db_path, diagnostics.clone()).unwrap();
        writer
            .execute(writer_context("diagnostic_success_probe"), |connection| {
                connection.execute(
                    "INSERT INTO writer_probe (producer, sequence) VALUES (1, 1)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(writer
            .execute(writer_context("diagnostic_error_probe"), |connection| {
                connection.execute(
                    "INSERT INTO writer_probe (producer, sequence) VALUES (1, 1)",
                    [],
                )?;
                Ok(())
            })
            .is_err());
        writer.shutdown().unwrap();

        let sample = serde_json::to_string(&diagnostics.snapshot()).unwrap();
        for forbidden in [
            "message",
            "payload",
            "cookie",
            "authorization",
            "token",
            "synthetic-secret",
        ] {
            assert!(!sample.to_ascii_lowercase().contains(forbidden));
        }
        println!("LINKVAULT_PERSISTENCE_DIAGNOSTICS={sample}");
    }
}
