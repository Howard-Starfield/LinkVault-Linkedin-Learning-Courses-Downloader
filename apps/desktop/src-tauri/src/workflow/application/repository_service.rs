//! DatabaseWriter-backed workflow repository.

use crate::app::database_diagnostics::DatabaseProvider;
use crate::app::database_writer::{DatabaseWriteContext, DatabaseWriteError, DatabaseWriter};
use crate::workflow::domain::errors::WorkflowError;
use crate::workflow::domain::resume::{ReconcileSummary, ResumeTrigger, RunResumeRecord};
use crate::workflow::domain::state::{RunState, StepState};
use crate::workflow::domain::types::{
    NewWorkflowRun, NewWorkflowStep, RunRecord, StepRecord, WorkflowEventRecord,
};
use crate::workflow::infrastructure::resume_repository::PauseNote;
use crate::workflow::infrastructure::sqlite_repository::SqliteWorkflowRepository;
use crate::workflow::ports::repository::{TransitionEvent, WorkflowRepository};

#[derive(Clone)]
pub struct WorkflowRepositoryService {
    writer: DatabaseWriter,
    repository: SqliteWorkflowRepository,
}

impl WorkflowRepositoryService {
    pub fn release_unstarted_claim(
        &self,
        run_id: String,
        step_id: String,
        claimed_attempt: i64,
        now: i64,
    ) -> Result<(), WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_release_unstarted_claim",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(run_id.clone()),
                },
                move |connection| {
                    repository
                        .release_unstarted_claim(
                            connection,
                            &run_id,
                            &step_id,
                            claimed_attempt,
                            now,
                        )
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }
    pub fn set_run_paused(&self, id: String, paused: bool, now: i64) -> Result<(), WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_set_run_paused",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(id.clone()),
                },
                move |connection| {
                    repository
                        .set_run_paused(connection, &id, paused, now)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }
    pub fn new(writer: DatabaseWriter) -> Self {
        Self {
            writer,
            repository: SqliteWorkflowRepository,
        }
    }

    pub fn insert_run_with_steps_and_event(
        &self,
        run: NewWorkflowRun,
        steps: Vec<NewWorkflowStep>,
        event_type: &'static str,
        payload_json: String,
    ) -> Result<(), WorkflowError> {
        let workflow_id = Some(run.id.clone());
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_insert_run",
                    provider: DatabaseProvider::Workflow,
                    workflow_id,
                },
                move |connection| {
                    repository
                        .insert_run_with_steps_and_event(
                            connection,
                            &run,
                            &steps,
                            event_type,
                            &payload_json,
                        )
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn get_run(&self, id: String) -> Result<Option<RunRecord>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_get_run",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(id.clone()),
                },
                move |connection| repository.get_run(connection, &id).map_err(map_domain),
            )
            .map_err(map_writer)
    }

    pub fn list_events(&self, run_id: String) -> Result<Vec<WorkflowEventRecord>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_list_events",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(run_id.clone()),
                },
                move |connection| {
                    repository
                        .list_events(connection, &run_id)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn list_steps_for_run(&self, run_id: String) -> Result<Vec<StepRecord>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_list_steps",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(run_id.clone()),
                },
                move |connection| {
                    repository
                        .list_steps_for_run(connection, &run_id)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn transition_run(
        &self,
        run_id: String,
        to: RunState,
        error_message: Option<String>,
        event_type: &'static str,
        payload_json: String,
        updated_at: i64,
    ) -> Result<RunRecord, WorkflowError> {
        let repository = self.repository;
        let workflow_id = Some(run_id.clone());
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_transition_run",
                    provider: DatabaseProvider::Workflow,
                    workflow_id,
                },
                move |connection| {
                    repository
                        .transition_run(
                            connection,
                            &run_id,
                            to,
                            error_message.as_deref(),
                            TransitionEvent {
                                event_type,
                                payload_json: &payload_json,
                                updated_at,
                            },
                        )
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn transition_step(
        &self,
        step_id: String,
        to: StepState,
        error_message: Option<String>,
        event_type: &'static str,
        payload_json: String,
        updated_at: i64,
    ) -> Result<StepRecord, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_transition_step",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(step_id.clone()),
                },
                move |connection| {
                    repository
                        .transition_step(
                            connection,
                            &step_id,
                            to,
                            error_message.as_deref(),
                            TransitionEvent {
                                event_type,
                                payload_json: &payload_json,
                                updated_at,
                            },
                        )
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn list_runs_by_workflow_type(
        &self,
        workflow_type: String,
        limit: i64,
    ) -> Result<Vec<RunRecord>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_list_runs_by_type",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .list_runs_by_workflow_type(connection, &workflow_type, limit)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn claim_next_ready_step(
        &self,
        workflow_type: String,
        updated_at: i64,
    ) -> Result<Option<StepRecord>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_claim_ready_step",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .claim_next_ready_step(connection, &workflow_type, updated_at)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn fail_running_runs(
        &self,
        workflow_type: String,
        warning: String,
        updated_at: i64,
    ) -> Result<usize, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_fail_running_runs",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .fail_running_runs(connection, &workflow_type, &warning, updated_at)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn fail_nonterminal_runs(
        &self,
        workflow_type: String,
        warning: String,
        updated_at: i64,
    ) -> Result<usize, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_fail_nonterminal_runs",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .fail_nonterminal_runs(connection, &workflow_type, &warning, updated_at)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn fail_expired_running_runs(
        &self,
        warning: String,
        updated_at: i64,
        lease_expires_before: i64,
    ) -> Result<usize, WorkflowError> {
        self.fail_expired_running_runs_excluding(
            warning,
            updated_at,
            lease_expires_before,
            Vec::new(),
        )
    }

    pub fn fail_expired_running_runs_excluding(
        &self,
        warning: String,
        updated_at: i64,
        lease_expires_before: i64,
        active_run_ids: Vec<String>,
    ) -> Result<usize, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_fail_expired_leases",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .fail_expired_running_runs_excluding(
                            connection,
                            &warning,
                            updated_at,
                            lease_expires_before,
                            &active_run_ids,
                        )
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn next_ready_deadline(
        &self,
        admitted_types: Vec<String>,
        now: i64,
    ) -> Result<Option<i64>, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_next_ready_deadline",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .next_ready_deadline(connection, &admitted_types, now)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn delete_runs_by_workflow_type(
        &self,
        workflow_type: String,
    ) -> Result<usize, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_delete_runs_by_type",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .delete_runs_by_workflow_type(connection, &workflow_type)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn delete_terminal_runs(&self, workflow_type: String) -> Result<usize, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_delete_terminal_runs",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: None,
                },
                move |connection| {
                    repository
                        .delete_terminal_runs(connection, &workflow_type)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }

    pub fn delete_run_if_terminal(&self, id: String) -> Result<bool, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation: "workflow_delete_terminal_run",
                    provider: DatabaseProvider::Workflow,
                    workflow_id: Some(id.clone()),
                },
                move |connection| {
                    repository
                        .delete_run_if_terminal(connection, &id)
                        .map_err(map_domain)
                },
            )
            .map_err(map_writer)
    }
}

impl WorkflowRepositoryService {
    fn with_connection<T: Send + 'static>(
        &self,
        operation: &'static str,
        workflow_id: Option<String>,
        task: impl FnOnce(&SqliteWorkflowRepository, &rusqlite::Connection) -> Result<T, WorkflowError>
            + Send
            + 'static,
    ) -> Result<T, WorkflowError> {
        let repository = self.repository;
        self.writer
            .execute(
                DatabaseWriteContext {
                    operation,
                    provider: DatabaseProvider::Workflow,
                    workflow_id,
                },
                move |connection| task(&repository, connection).map_err(map_domain),
            )
            .map_err(map_writer)
    }

    pub fn reconcile_for_resume(
        &self,
        workflow_type: String,
        reason: String,
        now: i64,
    ) -> Result<ReconcileSummary, WorkflowError> {
        self.with_connection("workflow_reconcile_for_resume", None, move |repo, conn| {
            repo.reconcile_for_resume(conn, &workflow_type, &reason, now)
        })
    }

    pub fn begin_resume(
        &self,
        run_id: String,
        trigger: ResumeTrigger,
        now: i64,
    ) -> Result<bool, WorkflowError> {
        let id = run_id.clone();
        self.with_connection("workflow_begin_resume", Some(id), move |repo, conn| {
            repo.begin_resume(conn, &run_id, trigger, now)
        })
    }

    pub fn pause_after_failed_attempt(
        &self,
        run_id: String,
        step_id: String,
        reason: String,
        reason_code: Option<String>,
        last_revision: u64,
        now: i64,
    ) -> Result<bool, WorkflowError> {
        let id = run_id.clone();
        self.with_connection("workflow_pause_after_failed_attempt", Some(id), move |repo, conn| {
            repo.pause_after_failed_attempt(
                conn,
                &run_id,
                &step_id,
                PauseNote {
                    reason: &reason,
                    reason_code: reason_code.as_deref(),
                    last_revision,
                },
                now,
            )
        })
    }

    pub fn park_for_user(
        &self,
        run_id: String,
        reason: String,
        reason_code: Option<String>,
        now: i64,
        expected_generation: Option<i64>,
    ) -> Result<bool, WorkflowError> {
        let id = run_id.clone();
        self.with_connection("workflow_park_for_user", Some(id), move |repo, conn| {
            repo.park_for_user(
                conn,
                &run_id,
                &reason,
                reason_code.as_deref(),
                now,
                expected_generation,
            )
        })
    }

    pub fn set_expected_bytes(
        &self,
        run_id: String,
        item_key: String,
        bytes: u64,
        now: i64,
    ) -> Result<(), WorkflowError> {
        let id = run_id.clone();
        self.with_connection("workflow_set_expected_bytes", Some(id), move |repo, conn| {
            repo.set_expected_bytes(conn, &run_id, &item_key, bytes, now)
        })
    }

    pub fn get_resume(&self, run_id: String) -> Result<Option<RunResumeRecord>, WorkflowError> {
        let id = run_id.clone();
        self.with_connection("workflow_get_resume", Some(id), move |repo, conn| {
            repo.get_resume(conn, &run_id)
        })
    }

    pub fn list_nonterminal_runs(
        &self,
        workflow_type: String,
    ) -> Result<Vec<RunRecord>, WorkflowError> {
        self.with_connection("workflow_list_nonterminal", None, move |repo, conn| {
            repo.list_nonterminal_runs(conn, &workflow_type)
        })
    }

    pub fn list_resumable(
        &self,
        workflow_type: String,
    ) -> Result<Vec<(RunRecord, RunResumeRecord)>, WorkflowError> {
        self.with_connection("workflow_list_resumable", None, move |repo, conn| {
            repo.list_resumable(conn, &workflow_type)
        })
    }
}

fn map_writer(error: DatabaseWriteError) -> WorkflowError {
    WorkflowError::Writer(error.to_string())
}

fn map_domain(error: WorkflowError) -> DatabaseWriteError {
    DatabaseWriteError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(
        std::io::Error::other(error.to_string()),
    )))
}
