//! In-process YouTube discovery/run handles.
//!
//! Scan plans and live snapshots stay here. Durable run persistence belongs to
//! `WorkflowRuntime`; this type is not a scheduler.

use crate::app::managed_process::{
    CleanupRegistry, DiscoveryOperation, TransientCounts, TransientCurrentItem, TransientError,
    TransientItemOutcomeSnapshot, TransientItemPhase, TransientItemState, TransientProgress,
    TransientProgressUpdate, TransientRunControl, TransientRunSnapshot, TransientRunState,
    TransientRuntimeError, TransientWorkItem, EVENT_NAME,
};
use crate::providers::youtube::error::YouTubeError;
use crate::providers::youtube::executor::{YouTubeExecutor, YouTubeExecutorContext};
use crate::providers::youtube::models::{
    StartYouTubeDownloadRequest, StartYouTubeDownloadResponse, YouTubeStartReceipt,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use tauri::{AppHandle, Emitter};

pub type EventSink = Arc<dyn Fn(&TransientRunSnapshot) + Send + Sync + 'static>;

const MAX_SUBMISSION_LEDGER: usize = 1024;

#[derive(Clone, Debug)]
struct SubmissionLedgerEntry {
    fingerprint: String,
    receipt: YouTubeStartReceipt,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YoutubeDurableRequest {
    pub schema_version: u32,
    pub start: StartYouTubeDownloadRequest,
    pub work_items: Vec<TransientWorkItem>,
    pub context: YouTubeExecutorContext,
    pub plan_fingerprint: String,
    pub client_submission_id: String,
}

impl ActiveDownload {
    /// A control request is current when the client has seen every change
    /// since `control_revision` (only progress ticks may have followed).
    fn accepts_revision(&self, expected_revision: u64) -> bool {
        (self.control_revision..=self.snapshot.revision).contains(&expected_revision)
    }
}

struct DiscoverySlot {
    operation_id: String,
    cancel: Arc<AtomicBool>,
}

struct ActiveDownload {
    run_id: String,
    /// Revision of the last change that is not a byte/stage progress tick.
    /// Pause and resume accept any revision from here up to the current one,
    /// so the frequent progress events cannot make a click on the revision
    /// the UI last rendered fail as stale.
    control_revision: u64,
    control: Arc<TransientRunControl>,
    snapshot: TransientRunSnapshot,
}

pub struct YouTubeLiveHandle {
    used_operations: Mutex<HashSet<String>>,
    discovery: Mutex<Option<DiscoverySlot>>,
    discovery_idle: Condvar,
    active: Mutex<Option<ActiveDownload>>,
    most_recent: Mutex<Option<TransientRunSnapshot>>,
    sink: Mutex<Option<EventSink>>,
    shutting_down: AtomicBool,
    submissions: Mutex<HashMap<String, SubmissionLedgerEntry>>,
    // Only retained identity-held verifiers can delete a helper workspace.
    // Never rediscover a failed workspace by its name or sweep user staging here.
    cleanup: Arc<CleanupRegistry>,
    /// Runs once, just before the next `update_snapshot` takes the active
    /// lock, so a test can land a pause in what used to be the race window.
    #[cfg(test)]
    before_update: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Default for YouTubeLiveHandle {
    fn default() -> Self {
        Self {
            used_operations: Mutex::new(HashSet::new()),
            discovery: Mutex::new(None),
            discovery_idle: Condvar::new(),
            active: Mutex::new(None),
            most_recent: Mutex::new(None),
            sink: Mutex::new(None),
            shutting_down: AtomicBool::new(false),
            submissions: Mutex::new(HashMap::new()),
            cleanup: Arc::default(),
            #[cfg(test)]
            before_update: Mutex::new(None),
        }
    }
}

impl YouTubeLiveHandle {
    pub fn bind_app(&self, app: AppHandle) {
        let sink: EventSink = Arc::new(move |snapshot: &TransientRunSnapshot| {
            let _ = app.emit(EVENT_NAME, snapshot);
        });
        *self
            .sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    /// Run `hook` once, right before the next `update_snapshot` locks the run.
    #[cfg(test)]
    pub(crate) fn set_before_update(&self, hook: Box<dyn FnOnce() + Send>) {
        *self
            .before_update
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_test_sink(&self, sink: EventSink) {
        *self
            .sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    /// Process-lifetime submission ledger lookup (ADR / FR: capped, no eviction).
    pub fn lookup_submission(
        &self,
        client_submission_id: &str,
        fingerprint: &str,
    ) -> Result<Option<YouTubeStartReceipt>, TransientRuntimeError> {
        let submissions = self
            .submissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match submissions.get(client_submission_id) {
            None => Ok(None),
            Some(entry) if entry.fingerprint == fingerprint => Ok(Some(entry.receipt.clone())),
            Some(_) => Err(TransientRuntimeError::SubmissionConflict),
        }
    }

    pub fn ensure_submission_capacity(
        &self,
        client_submission_id: &str,
    ) -> Result<(), TransientRuntimeError> {
        let submissions = self
            .submissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if submissions.contains_key(client_submission_id) {
            return Ok(());
        }
        if submissions.len() >= MAX_SUBMISSION_LEDGER {
            return Err(TransientRuntimeError::SubmissionCapacity);
        }
        Ok(())
    }

    /// Called with the workflow drain lock and discovery slot held. Recheck
    /// after preparation: a prior lookup can predate an entire short run.
    pub(super) fn admit_start(
        &self,
        receipt: YouTubeStartReceipt,
        fingerprint: String,
        items: &[TransientWorkItem],
        submit: impl FnOnce() -> Result<(), YouTubeError>,
    ) -> Result<StartYouTubeDownloadResponse, YouTubeError> {
        let id = &receipt.client_submission_id;
        if let Some(receipt) = self.lookup_submission(id, &fingerprint)? {
            return Ok(StartYouTubeDownloadResponse {
                receipt,
                replayed: true,
            });
        }
        self.ensure_submission_capacity(id)?;
        let snapshot = initial_snapshot(
            receipt.run_id.clone(),
            id.clone(),
            receipt.plan_fingerprint.clone(),
            items,
        );
        self.attach_after_commit(snapshot, || {
            submit()?;
            // Only this path writes receipts. The drain lock excludes any
            // other writer until both the receipt and live run are visible.
            self.submissions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    id.clone(),
                    SubmissionLedgerEntry {
                        fingerprint,
                        receipt: receipt.clone(),
                    },
                );
            Ok(true)
        })?;
        Ok(StartYouTubeDownloadResponse {
            receipt,
            replayed: false,
        })
    }

    pub(super) fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        if let Some(slot) = self
            .discovery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            slot.cancel.store(true, Ordering::Release);
        }
        if let Some(run) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            run.control.request_shutdown();
        }
    }

    /// Called after the supervisor has joined its workers. A worker may
    /// register a failed workspace while its process is stopping.
    pub(crate) fn finish_shutdown(&self) {
        // Discovery runs on blocking command threads outside the supervisor.
        // Give a cancelled helper time to register recovery, without making
        // exit depend indefinitely on a scan or inspection.
        let discovery = self.discovery.lock().unwrap_or_else(|e| e.into_inner());
        let (slot, _) = self
            .discovery_idle
            .wait_timeout_while(discovery, std::time::Duration::from_secs(2), |slot| {
                slot.is_some()
            })
            .unwrap_or_else(|e| e.into_inner());
        let still_busy = slot.is_some();
        drop(slot);
        if !self.cleanup.retry() || still_busy {
            eprintln!("YouTube helper workspace cleanup could not be confirmed before exit");
        }
    }

    /// Takes the single discovery slot (scan, transcript inspection, or a
    /// download's source check).
    ///
    /// Discovery and a download are mutually exclusive: this refuses with
    /// `Busy` while another discovery or an active run exists.  Starting a
    /// download therefore takes this slot itself and keeps it until its run is
    /// attached, which refuses any discovery that begins afterwards, so no
    /// download starts while a discovery process runs and vice versa.  Callers
    /// treat busy as a request to retry. Start and Continue retain the
    /// guard until durable admission and publication are both complete.
    pub fn begin_discovery(
        &self,
        operation_id: String,
    ) -> Result<DiscoveryGuard<'_>, TransientRuntimeError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(TransientRuntimeError::ShuttingDown);
        }
        let mut used = self
            .used_operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !used.insert(operation_id.clone()) {
            return Err(TransientRuntimeError::OperationIdReused);
        }
        let mut discovery = self
            .discovery
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.shutting_down.load(Ordering::Acquire) {
            used.remove(&operation_id);
            return Err(TransientRuntimeError::ShuttingDown);
        }
        if discovery.is_some()
            || self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
        {
            used.remove(&operation_id);
            return Err(TransientRuntimeError::Busy);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *discovery = Some(DiscoverySlot {
            operation_id: operation_id.clone(),
            cancel: Arc::clone(&cancel),
        });
        drop(discovery);
        drop(used);
        // All discovery owners run on blocking workers. Retry a previous
        // failure once here rather than spinning or blocking the renderer.
        self.cleanup.retry();
        Ok(DiscoveryGuard {
            live: self,
            operation: DiscoveryOperation::with_cleanup(cancel, self.cleanup.clone()),
            operation_id,
        })
    }

    pub fn cancel_discovery(&self, operation_id: &str) -> Result<(), TransientRuntimeError> {
        let discovery = self
            .discovery
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(slot) = discovery.as_ref() else {
            return Err(TransientRuntimeError::DiscoveryNotFound);
        };
        if slot.operation_id != operation_id {
            return Err(TransientRuntimeError::DiscoveryNotFound);
        }
        slot.cancel.store(true, Ordering::Release);
        Ok(())
    }

    #[cfg(test)]
    pub fn attach_run(
        &self,
        run_id: String,
        client_submission_id: String,
        plan_fingerprint: String,
        work_items: &[TransientWorkItem],
    ) -> Result<Arc<TransientRunControl>, YouTubeError> {
        self.attach_run_at(run_id, client_submission_id, plan_fingerprint, work_items, 0)
    }

    #[cfg(test)]
    pub fn attach_run_at(
        &self,
        run_id: String,
        client_submission_id: String,
        plan_fingerprint: String,
        work_items: &[TransientWorkItem],
        base_revision: u64,
    ) -> Result<Arc<TransientRunControl>, YouTubeError> {
        let mut snapshot =
            initial_snapshot(run_id, client_submission_id, plan_fingerprint, work_items);
        snapshot.revision = snapshot.revision.max(base_revision.saturating_add(1));
        self.attach_after_commit(snapshot, || Ok(true))?
            .ok_or_else(|| TransientRuntimeError::SubmissionPending.into())
    }

    /// Fresh starts and Continue share the same publication boundary. No
    /// observer can see a run until the durable transition has succeeded.
    pub(super) fn attach_after_commit(
        &self,
        snapshot: TransientRunSnapshot,
        commit: impl FnOnce() -> Result<bool, YouTubeError>,
    ) -> Result<Option<Arc<TransientRunControl>>, YouTubeError> {
        // Serialize with shutdown and other admissions, but let UI status
        // requests read the previous state while the writer is busy.
        let _admission = self.discovery.lock().unwrap_or_else(|e| e.into_inner());
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(TransientRuntimeError::ShuttingDown.into());
        }
        if self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Err(TransientRuntimeError::RunAlreadyActive.into());
        }
        if !commit()? {
            return Ok(None);
        }
        let control = Arc::new(TransientRunControl::with_cleanup(self.cleanup.clone()));
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        *active = Some(ActiveDownload {
            run_id: snapshot.run_id.clone(),
            control_revision: snapshot.revision,
            control: Arc::clone(&control),
            snapshot,
        });
        if let Some(current) = active.as_ref() {
            self.emit(&current.snapshot);
        }
        Ok(Some(control))
    }

    #[cfg(test)]
    /// Simulate the end of a run without executing a helper.
    pub fn clear_run(&self, run_id: &str) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active
            .as_ref()
            .is_some_and(|current| current.run_id == run_id)
        {
            *active = None;
        }
    }

    pub fn has_active_run(&self, run_id: &str) -> bool {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active
            .as_ref()
            .is_some_and(|current| current.run_id == run_id)
    }

    pub fn snapshot(
        &self,
        run_id: Option<&str>,
    ) -> Result<Option<TransientRunSnapshot>, TransientRuntimeError> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = active.as_ref() {
            return match run_id {
                None => Ok(Some(current.snapshot.clone())),
                Some(wanted) if current.run_id == wanted => Ok(Some(current.snapshot.clone())),
                Some(_) => Err(TransientRuntimeError::RunNotFound),
            };
        }
        let recent = self
            .most_recent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match (run_id, recent.as_ref()) {
            (None, snapshot) => Ok(snapshot.cloned()),
            (Some(wanted), Some(snapshot)) if snapshot.run_id == wanted => {
                Ok(Some(snapshot.clone()))
            }
            (Some(_), Some(_)) => Err(TransientRuntimeError::RunNotFound),
            (Some(_), None) => Ok(None),
        }
    }

    pub fn pause(
        &self,
        run_id: &str,
        expected_revision: u64,
    ) -> Result<TransientRunSnapshot, TransientRuntimeError> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = active.as_mut().ok_or(TransientRuntimeError::RunNotFound)?;
        if current.run_id != run_id {
            return Err(TransientRuntimeError::RunNotFound);
        }
        if !current.accepts_revision(expected_revision) {
            return Err(TransientRuntimeError::StaleRevision);
        }
        if current.snapshot.state.is_terminal() {
            return Err(TransientRuntimeError::InvalidTransition);
        }
        current.control.request_pause();
        current.snapshot.state = TransientRunState::PauseRequested;
        current.snapshot.revision += 1;
        current.control_revision = current.snapshot.revision;
        let snapshot = current.snapshot.clone();
        self.emit(&snapshot);
        Ok(snapshot)
    }

    pub fn resume(
        &self,
        run_id: &str,
        expected_revision: u64,
    ) -> Result<TransientRunSnapshot, TransientRuntimeError> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = active.as_mut().ok_or(TransientRuntimeError::RunNotFound)?;
        if current.run_id != run_id {
            return Err(TransientRuntimeError::RunNotFound);
        }
        if !current.accepts_revision(expected_revision) {
            return Err(TransientRuntimeError::StaleRevision);
        }
        if current.snapshot.state.is_terminal() {
            return Err(TransientRuntimeError::InvalidTransition);
        }
        current.control.withdraw_pause();
        current.snapshot.state = TransientRunState::Running;
        current.snapshot.revision += 1;
        current.control_revision = current.snapshot.revision;
        let snapshot = current.snapshot.clone();
        self.emit(&snapshot);
        Ok(snapshot)
    }

    pub fn cancel(&self, run_id: &str) -> Result<TransientRunSnapshot, TransientRuntimeError> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = active.as_mut().ok_or(TransientRuntimeError::RunNotFound)?;
        if current.run_id != run_id {
            return Err(TransientRuntimeError::RunNotFound);
        }
        current.control.request_cancel();
        if !current.snapshot.state.is_terminal() {
            current.snapshot.state = TransientRunState::Cancelling;
            current.snapshot.revision += 1;
            current.control_revision = current.snapshot.revision;
        }
        let snapshot = current.snapshot.clone();
        self.emit(&snapshot);
        Ok(snapshot)
    }

    pub fn control_for(&self, run_id: &str) -> Option<Arc<TransientRunControl>> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        active
            .as_ref()
            .and_then(|current| (current.run_id == run_id).then(|| Arc::clone(&current.control)))
    }

    /// Apply a stage or byte-progress tick to the live snapshot and emit it.
    ///
    /// Unlike [`Self::publish_snapshot`] this mutates the live copy in place,
    /// so a concurrent pause/resume/cancel state is never overwritten by a
    /// stale copy held by the item loop, and it does not move
    /// `control_revision`.
    pub fn publish_item_progress(
        &self,
        run_id: &str,
        item: &TransientWorkItem,
        update: TransientProgressUpdate,
    ) {
        let snapshot = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(current) = active.as_mut() else {
                return;
            };
            if current.run_id != run_id || current.snapshot.state.is_terminal() {
                return;
            }
            apply_item_progress(
                &mut current.snapshot,
                item,
                update.phase,
                update.bytes_completed,
                update.bytes_total,
                update.fraction,
            );
            current.snapshot.clone()
        };
        self.emit(&snapshot);
    }

    /// Change the live snapshot in place under the active lock and emit it.
    ///
    /// Item outcomes, failures and the terminal transition go through here, so
    /// a pause, resume or cancel that lands meanwhile is part of the snapshot
    /// being changed and cannot be overwritten by a stale copy. Returns `None`
    /// without calling `apply` when `run_id` does not own the active slot.
    /// The revision is guaranteed to move forward; `control_revision` is left
    /// alone because an item change is not a control change. A terminal result
    /// releases the slot, exactly like [`Self::publish_snapshot`].
    pub fn update_snapshot(
        &self,
        run_id: &str,
        mut apply: impl FnMut(&mut TransientRunSnapshot),
    ) -> Option<TransientRunSnapshot> {
        #[cfg(test)]
        {
            let hook = self
                .before_update
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let (snapshot, control_to_retry) = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = active.as_mut()?;
            if current.run_id != run_id {
                return None;
            }
            let before = current.snapshot.revision;
            apply(&mut current.snapshot);
            if current.snapshot.revision <= before {
                current.snapshot.revision = before + 1;
            }
            let snapshot = current.snapshot.clone();
            let control = Arc::clone(&current.control);
            if snapshot.state.is_terminal() {
                *active = None;
                (snapshot, Some(control))
            } else {
                (snapshot, None)
            }
        };
        if let Some(control) = control_to_retry {
            control.retry_cleanup_verifiers();
        }
        *self
            .most_recent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(snapshot.clone());
        self.emit(&snapshot);
        Some(snapshot)
    }

    pub fn publish_snapshot(&self, snapshot: TransientRunSnapshot) {
        let terminal = snapshot.state.is_terminal();
        let control_to_retry = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let control = if terminal {
                active.as_ref().and_then(|current| {
                    (current.run_id == snapshot.run_id).then(|| Arc::clone(&current.control))
                })
            } else {
                None
            };
            // Only the run that owns the active slot may update or release it;
            // a stray terminal publish for another run must leave it alone.
            if let Some(current) = active.as_mut() {
                if current.run_id == snapshot.run_id {
                    current.control_revision = snapshot.revision;
                    current.snapshot = snapshot.clone();
                    if terminal {
                        *active = None;
                    }
                }
            }
            control
        };
        if let Some(control) = control_to_retry {
            control.retry_cleanup_verifiers();
        }
        *self
            .most_recent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(snapshot.clone());
        self.emit(&snapshot);
    }

    /// True while any run is attached or a discovery (scan, inspection or a
    /// start's source check) holds the slot.
    pub fn is_busy(&self) -> bool {
        // Match admission lock order: discovery before active.
        self.discovery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
            || self
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
    }

    /// Revision of the run's current live snapshot (0 when it has none).
    pub fn revision_of(&self, run_id: &str) -> u64 {
        self.snapshot(Some(run_id))
            .ok()
            .flatten()
            .map_or(0, |snapshot| snapshot.revision)
    }

    /// End the live view of a run whose attempt failed but which the user
    /// can continue. The snapshot becomes `Paused` with `error` (items that
    /// were running go back to pending, nothing is marked failed) and the
    /// active slot is released, so the next run or an explicit Continue can
    /// attach.
    ///
    /// A cancel that already reached the control wins: nothing is changed and
    /// [`SuspendOutcome::Cancelled`] tells the caller to finish as cancelled.
    /// The check and the change happen under the active lock that `cancel`
    /// also takes, so they cannot interleave.
    pub fn suspend_run(&self, run_id: &str, error: Option<TransientError>) -> SuspendOutcome {
        // Check, change, release the slot and publish all under the active
        // lock, which `cancel` also takes: a cancel is either seen here or
        // happens after the paused snapshot is out; it can never be
        // overwritten by a paused snapshot captured earlier.
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(current) = active.as_mut() else {
            return SuspendOutcome::NotOwner;
        };
        if current.run_id != run_id {
            return SuspendOutcome::NotOwner;
        }
        if current.control.is_cancelled() {
            return SuspendOutcome::Cancelled;
        }
        current.snapshot.revision += 1;
        current.snapshot.state = TransientRunState::Paused;
        current.snapshot.error = error;
        for entry in &mut current.snapshot.items {
            if entry.state == TransientItemState::Running {
                entry.state = TransientItemState::Pending;
                entry.phase = TransientItemPhase::Waiting;
            }
        }
        let snapshot = current.snapshot.clone();
        let control = Arc::clone(&current.control);
        *active = None;
        *self
            .most_recent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(snapshot.clone());
        self.emit(&snapshot);
        drop(active);
        control.retry_cleanup_verifiers();
        SuspendOutcome::Suspended(Box::new(snapshot))
    }

    fn clear_discovery(&self, operation_id: &str) {
        let mut discovery = self
            .discovery
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if discovery
            .as_ref()
            .is_some_and(|slot| slot.operation_id == operation_id)
        {
            *discovery = None;
            self.discovery_idle.notify_all();
        }
    }

    fn emit(&self, snapshot: &TransientRunSnapshot) {
        if let Some(sink) = self
            .sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            sink(snapshot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::managed_process::{
        TransientCleanupVerificationError, TransientCleanupVerifier, MAX_RETAINED_CLEANUP_VERIFIERS,
    };
    use crate::providers::youtube::models::YouTubeStartReceiptState;
    use std::sync::atomic::AtomicUsize;

    fn sample_receipt(submission_id: &str, run_id: &str) -> YouTubeStartReceipt {
        YouTubeStartReceipt {
            client_submission_id: submission_id.to_string(),
            run_id: run_id.to_string(),
            revision: 1,
            scan_plan_id: "plan-1".to_string(),
            plan_fingerprint: "plan-fp".to_string(),
            state: YouTubeStartReceiptState::Running,
        }
    }

    #[derive(Default)]
    struct RetryOnce(AtomicUsize);

    impl TransientCleanupVerifier for RetryOnce {
        fn verify_cleanup(&self) -> Result<(), TransientCleanupVerificationError> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(TransientCleanupVerificationError::Unproven)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn failed_cleanup_survives_the_discovery_guard() {
        let live = YouTubeLiveHandle::default();
        let guard = live.begin_discovery("discovery".into()).unwrap();
        let verifier = Arc::new(RetryOnce::default());
        let weak = Arc::downgrade(&verifier);
        guard.operation.register_cleanup_verifier(verifier).unwrap();
        drop(guard);
        assert!(weak.upgrade().is_some(), "lost cleanup owner");
        drop(live.begin_discovery("next".into()).unwrap());
        assert!(
            weak.upgrade().is_none(),
            "successful cleanup still retained"
        );
    }

    #[test]
    fn quit_collects_cleanup_registered_by_a_stopping_discovery() {
        use std::sync::mpsc;
        use std::time::Duration;

        let live = YouTubeLiveHandle::default();
        let guard = live.begin_discovery("stopping".into()).unwrap();
        let verifier = Arc::new(RetryOnce::default());
        live.shutdown();
        assert!(guard.operation.cancellation_requested());
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let handle = &live;
            scope.spawn(move || {
                handle.finish_shutdown();
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
            guard.operation.register_cleanup_verifier(verifier.clone()).unwrap();
            drop(guard);
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
        });
        assert_eq!(verifier.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failed_cleanup_survives_terminal_and_suspended_controls_until_quit() {
        for suspend in [false, true] {
            let live = YouTubeLiveHandle::default();
            let control = live
                .attach_run("run".into(), "sub".into(), "plan".into(), &[])
                .unwrap();
            let verifier = Arc::new(RetryOnce::default());
            control.register_cleanup_verifier(verifier.clone()).unwrap();
            if suspend {
                assert!(matches!(
                    live.suspend_run("run", None),
                    SuspendOutcome::Suspended(_)
                ));
            } else {
                live.update_snapshot("run", |snapshot| finish_snapshot(snapshot, false, None));
            }
            drop(control);
            assert_eq!(verifier.0.load(Ordering::SeqCst), 1);
            live.shutdown();
            live.finish_shutdown();
            assert_eq!(verifier.0.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn overflow_cannot_skip_the_retained_verifiers_or_claim_full_cleanup() {
        let control = TransientRunControl::default();
        let retained: Vec<_> = (0..MAX_RETAINED_CLEANUP_VERIFIERS)
            .map(|_| Arc::new(RetryOnce::default()))
            .collect();
        for verifier in &retained {
            control.register_cleanup_verifier(verifier.clone()).unwrap();
        }
        assert_eq!(
            control.register_cleanup_verifier(Arc::new(RetryOnce::default())),
            Err(TransientRuntimeError::Quarantined)
        );
        assert!(!control.retry_cleanup_verifiers());
        assert!(!control.retry_cleanup_verifiers());
        assert!(retained.iter().all(|v| v.0.load(Ordering::SeqCst) == 2));
    }

    #[test]
    fn submission_ledger_first_start_is_not_replayed_lookup() {
        let live = YouTubeLiveHandle::default();
        assert!(live
            .lookup_submission("sub-first", "fp-1")
            .unwrap()
            .is_none());
        live.admit_start(
            sample_receipt("sub-first", "run-1"),
            "fp-1".to_string(),
            &[],
            || Ok(()),
        )
        .unwrap();
        let replay = live.lookup_submission("sub-first", "fp-1").unwrap();
        assert_eq!(replay.unwrap().run_id, "run-1");
    }

    #[test]
    fn submission_ledger_identical_replay_returns_receipt() {
        let live = YouTubeLiveHandle::default();
        let receipt = sample_receipt("sub-replay", "run-2");
        live.admit_start(receipt.clone(), "fp-same".to_string(), &[], || Ok(()))
            .unwrap();
        let again = live
            .lookup_submission("sub-replay", "fp-same")
            .unwrap()
            .expect("replay receipt");
        assert_eq!(again, receipt);
    }

    #[test]
    fn submission_ledger_fingerprint_mismatch_is_conflict() {
        let live = YouTubeLiveHandle::default();
        live.admit_start(
            sample_receipt("sub-conflict", "run-3"),
            "fp-a".to_string(),
            &[],
            || Ok(()),
        )
        .unwrap();
        let error = live
            .lookup_submission("sub-conflict", "fp-b")
            .expect_err("mismatch must conflict");
        assert_eq!(error, TransientRuntimeError::SubmissionConflict);
    }

    #[test]
    fn submission_ledger_caps_at_1024_without_eviction() {
        let live = YouTubeLiveHandle::default();
        for index in 0..MAX_SUBMISSION_LEDGER {
            let id = format!("run-{index}");
            live.admit_start(
                sample_receipt(&format!("sub-{index}"), &id),
                format!("fp-{index}"),
                &[],
                || Ok(()),
            )
            .unwrap();
            live.clear_run(&id);
        }
        let error = live
            .ensure_submission_capacity("sub-overflow")
            .expect_err("capacity must exhaust");
        assert_eq!(error, TransientRuntimeError::SubmissionCapacity);
        let rejected = live.admit_start(
            sample_receipt("sub-overflow", "run"),
            "fp".into(),
            &[],
            || panic!("a full ledger must refuse before submit"),
        );
        assert_eq!(
            rejected.unwrap_err().code,
            "SUBMISSION_ID_CAPACITY_EXHAUSTED"
        );
        // No eviction: first entry still present.
        assert!(live.lookup_submission("sub-0", "fp-0").unwrap().is_some());
    }

    #[test]
    fn a_delayed_caller_rechecks_the_receipt_after_the_first_run_ends() {
        use crate::app::database::initialize_database;
        use crate::app::database_diagnostics::DatabaseDiagnostics;
        use crate::app::database_writer::DatabaseWriter;
        use crate::workflow::WorkflowRuntime;
        use tempfile::tempdir;

        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        drop(connection);
        let writer = DatabaseWriter::start(db_path, DatabaseDiagnostics::default()).unwrap();
        let runtime = WorkflowRuntime::new(writer);
        let live = YouTubeLiveHandle::default();
        let items = one_item();
        let submit = |id: &str, fp: &str| {
            runtime.with_drain_lock(|| {
                live.admit_start(sample_receipt("sub", id), fp.into(), &items, || {
                    assert!(!live.has_active_run(id), "visible before durable commit");
                    runtime
                        .submit_youtube_download(
                            id.into(),
                            "vid-1".into(),
                            "{}".into(),
                            ".".into(),
                            90,
                        )
                        .map_err(|error| YouTubeError::new("SUBMIT_FAILED", error.to_string()))?;
                    Ok(())
                })
            })
        };
        // Both callers miss the early lookup. Only the first gets to insert.
        assert!(live.lookup_submission("sub", "fp").unwrap().is_none());
        let first = submit("first", "fp").unwrap();
        assert!(!first.replayed);
        assert!(live.has_active_run("first"));
        let mut done = initial_snapshot("first".into(), "sub".into(), "plan-fp".into(), &items);
        finish_snapshot(&mut done, false, None);
        live.publish_snapshot(done);
        assert!(!live.has_active_run("first"));

        let replay = submit("second", "fp").unwrap();
        assert!(replay.replayed);
        assert_eq!(replay.receipt, first.receipt);
        assert_eq!(
            submit("third", "other").unwrap_err().code,
            "SUBMISSION_CONFLICT"
        );
        let runs = runtime.list_youtube_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, "first");
    }

    fn one_item() -> Vec<TransientWorkItem> {
        vec![TransientWorkItem {
            occurrence_id: "occ-1".to_string(),
            artifact_fingerprint: "af-1".to_string(),
            video_id: "vid-1".to_string(),
            ordinal: 1,
            title: "t".to_string(),
            source_url: "https://www.youtube.com/watch?v=vid-1".to_string(),
        }]
    }

    fn tick(live: &YouTubeLiveHandle, run_id: &str, item: &TransientWorkItem, fraction: f64) {
        live.publish_item_progress(
            run_id,
            item,
            TransientProgressUpdate {
                occurrence_id: item.occurrence_id.clone(),
                phase: TransientItemPhase::Media,
                bytes_completed: Some(1),
                bytes_total: None,
                fraction: Some(fraction),
            },
        );
    }

    fn live_with_run(run_id: &str) -> (YouTubeLiveHandle, TransientWorkItem) {
        let live = YouTubeLiveHandle::default();
        let items = one_item();
        live.attach_run(
            run_id.to_string(),
            "sub".to_string(),
            "fp".to_string(),
            &items,
        )
        .unwrap();
        (live, items[0].clone())
    }

    #[test]
    fn a_reattached_run_continues_from_the_durable_revision_base() {
        let (live, item) = live_with_run("run-continue");
        tick(&live, "run-continue", &item, 0.5);
        let before = live.revision_of("run-continue");
        assert!(matches!(
            live.suspend_run("run-continue", None),
            SuspendOutcome::Suspended(_)
        ));
        let paused_at = before + 1;

        // A different handle (or one that has forgotten everything) attaching
        // with the durable base still moves forward.
        let fresh = YouTubeLiveHandle::default();
        fresh
            .attach_run_at(
                "run-continue".to_string(),
                "sub".to_string(),
                "fp".to_string(),
                std::slice::from_ref(&item),
                paused_at,
            )
            .unwrap();

        assert!(
            fresh.revision_of("run-continue") > paused_at,
            "the UI discards events whose revision does not exceed the last one it saw"
        );
    }

    #[test]
    fn a_cancel_racing_the_paused_publish_cannot_be_overwritten_by_it() {
        let (live, _item) = live_with_run("run-race");
        let live = Arc::new(live);
        let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        let sink_live = Arc::clone(&live);
        live.set_test_sink(Arc::new(move |snapshot| {
            if snapshot.state != TransientRunState::Paused {
                return;
            }
            sink_events.lock().unwrap().push("paused-publish-start");
            let racer_live = Arc::clone(&sink_live);
            let racer_events = Arc::clone(&sink_events);
            std::thread::spawn(move || {
                // The user's Cancel arrives while the paused snapshot is
                // being published.
                std::thread::sleep(std::time::Duration::from_millis(30));
                let _ = racer_live.cancel("run-race");
                racer_events.lock().unwrap().push("cancel-returned");
            });
            std::thread::sleep(std::time::Duration::from_millis(250));
            sink_events.lock().unwrap().push("paused-publish-end");
        }));

        assert!(matches!(
            live.suspend_run("run-race", None),
            SuspendOutcome::Suspended(_)
        ));
        std::thread::sleep(std::time::Duration::from_millis(400));

        assert_eq!(
            events.lock().unwrap().clone(),
            vec!["paused-publish-start", "paused-publish-end", "cancel-returned"],
            "cancel must be ordered after the paused publish, not interleaved with it"
        );
    }

    #[test]
    fn suspending_a_cancelled_run_changes_nothing() {
        let (live, _item) = live_with_run("run-cancelled");
        live.cancel("run-cancelled").unwrap();
        assert!(matches!(
            live.suspend_run("run-cancelled", None),
            SuspendOutcome::Cancelled
        ));
        assert!(live.has_active_run("run-cancelled"));
    }

    #[test]
    fn pause_and_resume_accept_a_revision_the_ui_saw_before_progress_ticks() {
        let (live, item) = live_with_run("run-ticks");
        for step in 1..=5 {
            tick(&live, "run-ticks", &item, f64::from(step) / 10.0);
        }
        let current = live.snapshot(Some("run-ticks")).unwrap().unwrap().revision;
        assert_eq!(current, 6);

        // The UI last rendered revision 3; only progress ticks have followed.
        let paused = live.pause("run-ticks", 3).unwrap();
        assert_eq!(paused.state, TransientRunState::PauseRequested);
        assert_eq!(paused.revision, 7);

        // More ticks, then resume from the pause snapshot or from before the
        // ticks that followed it.
        tick(&live, "run-ticks", &item, 0.6);
        tick(&live, "run-ticks", &item, 0.7);
        let resumed = live.resume("run-ticks", 7).unwrap();
        assert_eq!(resumed.state, TransientRunState::Running);
        assert_eq!(resumed.revision, 10);
    }

    #[test]
    fn pause_still_rejects_a_revision_older_than_the_last_control_change() {
        let (live, item) = live_with_run("run-stale");
        live.pause("run-stale", 1).unwrap();
        tick(&live, "run-stale", &item, 0.1);

        // Revision 1 predates the pause, so a second client action on it is stale.
        assert_eq!(
            live.resume("run-stale", 1).unwrap_err(),
            TransientRuntimeError::StaleRevision
        );
        // A revision from the future is stale too.
        assert_eq!(
            live.resume("run-stale", 99).unwrap_err(),
            TransientRuntimeError::StaleRevision
        );
        live.resume("run-stale", 3).unwrap();
    }

    #[test]
    fn progress_ticks_keep_a_requested_pause_and_ignore_other_runs() {
        let (live, item) = live_with_run("run-keep");
        live.pause("run-keep", 1).unwrap();

        tick(&live, "run-keep", &item, 0.4);
        tick(&live, "other-run", &item, 0.9);

        let snapshot = live.snapshot(Some("run-keep")).unwrap().unwrap();
        assert_eq!(snapshot.state, TransientRunState::PauseRequested);
        assert_eq!(snapshot.revision, 3, "only the matching run advances");
        assert_eq!(snapshot.progress.fraction, Some(0.4));
        assert_eq!(snapshot.progress.bytes_completed, Some(1));
    }

    #[test]
    fn progress_ticks_after_the_run_ended_are_dropped() {
        let (live, item) = live_with_run("run-done");
        let mut snapshot = live.snapshot(Some("run-done")).unwrap().unwrap();
        finish_snapshot(&mut snapshot, false, None);
        live.publish_snapshot(snapshot);

        tick(&live, "run-done", &item, 0.5);

        let recent = live.snapshot(Some("run-done")).unwrap().unwrap();
        assert_eq!(recent.state, TransientRunState::Completed);
        assert_eq!(recent.revision, 2);
    }

    #[test]
    fn item_outcome_warning_carries_its_human_message_when_one_is_given() {
        use crate::app::managed_process::TransientExecutionOutcome;
        let items = one_item();
        let mut snapshot = initial_snapshot(
            "run-w".to_string(),
            "sub-w".to_string(),
            "fp".to_string(),
            &items,
        );
        let outcome = TransientExecutionOutcome::warning("TRANSCRIPT_INVALID", Vec::new())
            .with_warning_message("TRANSCRIPT_INVALID", "Video saved; the transcript is bad");

        apply_item_outcome(&mut snapshot, &items[0], &outcome);

        let warning = &snapshot.items[0].warnings[0];
        assert_eq!(warning.code, "TRANSCRIPT_INVALID");
        assert_eq!(warning.message, "Video saved; the transcript is bad");
        assert_eq!(snapshot.counts.completed_with_warnings, 1);
    }

    #[test]
    fn terminal_publish_for_another_run_does_not_release_the_active_run() {
        let live = YouTubeLiveHandle::default();
        let items = one_item();
        live.attach_run(
            "run-active".to_string(),
            "sub-a".to_string(),
            "fp".to_string(),
            &items,
        )
        .unwrap();
        let mut stray = initial_snapshot(
            "run-other".to_string(),
            "sub-o".to_string(),
            "fp".to_string(),
            &items,
        );
        finish_snapshot(&mut stray, false, None);

        live.publish_snapshot(stray);

        assert!(live.has_active_run("run-active"));
        assert!(live.control_for("run-active").is_some());
        assert_eq!(
            live.attach_run(
                "run-next".to_string(),
                "sub-n".to_string(),
                "fp".to_string(),
                &items
            )
            .unwrap_err()
            .code,
            "RUN_ALREADY_ACTIVE"
        );
    }

    #[test]
    fn terminal_publish_for_the_active_run_still_releases_it() {
        let live = YouTubeLiveHandle::default();
        let items = one_item();
        live.attach_run(
            "run-active".to_string(),
            "sub-a".to_string(),
            "fp".to_string(),
            &items,
        )
        .unwrap();
        let mut done = initial_snapshot(
            "run-active".to_string(),
            "sub-a".to_string(),
            "fp".to_string(),
            &items,
        );
        finish_snapshot(&mut done, false, None);

        live.publish_snapshot(done);

        assert!(!live.has_active_run("run-active"));
    }

    #[test]
    fn warning_outcome_counts_once_and_makes_the_run_completed_with_warnings() {
        use crate::app::managed_process::TransientExecutionOutcome;
        let items = one_item();
        let mut snapshot = initial_snapshot(
            "run-c".to_string(),
            "sub-c".to_string(),
            "fp".to_string(),
            &items,
        );
        let outcome =
            TransientExecutionOutcome::warning("TRANSCRIPT_MISSING", vec!["media".to_string()]);

        apply_item_outcome(&mut snapshot, &items[0], &outcome);
        apply_item_outcome(&mut snapshot, &items[0], &outcome);
        finish_snapshot(&mut snapshot, false, None);

        assert_eq!(snapshot.counts.completed_with_warnings, 1);
        assert_eq!(snapshot.counts.completed, 0);
        assert_eq!(snapshot.counts.skipped, 0);
        assert_eq!(snapshot.state, TransientRunState::CompletedWithWarnings);
    }

    #[test]
    fn item_outcome_warning_without_a_message_falls_back_to_its_code() {
        use crate::app::managed_process::TransientExecutionOutcome;
        let items = one_item();
        let mut snapshot = initial_snapshot(
            "run-w".to_string(),
            "sub-w".to_string(),
            "fp".to_string(),
            &items,
        );
        let outcome = TransientExecutionOutcome::warning("TRANSCRIPT_MISSING", Vec::new());

        apply_item_outcome(&mut snapshot, &items[0], &outcome);

        assert_eq!(snapshot.items[0].warnings[0].message, "TRANSCRIPT_MISSING");
    }

    #[test]
    fn submit_failure_clears_live_and_leaves_no_active_slot() {
        use crate::app::database::initialize_database;
        use crate::app::database_diagnostics::DatabaseDiagnostics;
        use crate::app::database_writer::DatabaseWriter;
        use crate::workflow::WorkflowRuntime;
        use tempfile::tempdir;

        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        drop(connection);
        let writer = DatabaseWriter::start(db_path, DatabaseDiagnostics::default()).unwrap();
        let runtime = WorkflowRuntime::new(writer);
        let live = YouTubeLiveHandle::default();
        let emitted = Arc::new(AtomicBool::new(false));
        let seen = emitted.clone();
        live.set_test_sink(Arc::new(move |_| seen.store(true, Ordering::Release)));
        let run_id = "yt-admit-dup".to_string();
        runtime
            .submit_youtube_download(
                run_id.clone(),
                "vid-1".to_string(),
                "{}".to_string(),
                ".".to_string(),
                91,
            )
            .unwrap();
        let items = vec![TransientWorkItem {
            occurrence_id: "occ-1".to_string(),
            artifact_fingerprint: "af-1".to_string(),
            video_id: "vid-1".to_string(),
            ordinal: 1,
            title: "t".to_string(),
            source_url: "https://www.youtube.com/watch?v=vid-1".to_string(),
        }];
        let result = runtime.with_drain_lock(|| {
            live.admit_start(
                sample_receipt("sub-dup", &run_id),
                "fp".into(),
                &items,
                || {
                    runtime
                        .submit_youtube_download(
                            run_id.clone(),
                            "vid-1".into(),
                            "{}".into(),
                            ".".into(),
                            92,
                        )
                        .map_err(|error| YouTubeError::new("SUBMIT_FAILED", error.to_string()))?;
                    Ok(())
                },
            )
        });
        assert_eq!(result.unwrap_err().code, "SUBMIT_FAILED");
        assert!(!live.has_active_run(&run_id));
        assert!(live.lookup_submission("sub-dup", "fp").unwrap().is_none());
        assert!(!emitted.load(Ordering::Acquire), "announced a rejected run");
    }
}

/// Result of [`YouTubeLiveHandle::suspend_run`].
#[derive(Debug)]
pub enum SuspendOutcome {
    Suspended(Box<TransientRunSnapshot>),
    /// The run was cancelled first; finish it as cancelled.
    Cancelled,
    /// The run does not own the active slot.
    NotOwner,
}

pub struct DiscoveryGuard<'a> {
    live: &'a YouTubeLiveHandle,
    pub operation: DiscoveryOperation,
    operation_id: String,
}

impl Drop for DiscoveryGuard<'_> {
    fn drop(&mut self) {
        self.operation.retry_cleanup_verifiers();
        self.live.clear_discovery(&self.operation_id);
    }
}

pub fn initial_snapshot(
    run_id: String,
    client_submission_id: String,
    plan_fingerprint: String,
    work_items: &[TransientWorkItem],
) -> TransientRunSnapshot {
    let items = work_items
        .iter()
        .map(|item| TransientItemOutcomeSnapshot {
            occurrence_id: item.occurrence_id.clone(),
            artifact_fingerprint: item.artifact_fingerprint.clone(),
            video_id: item.video_id.clone(),
            ordinal: item.ordinal,
            title: item.title.clone(),
            state: TransientItemState::Pending,
            phase: TransientItemPhase::Waiting,
            warnings: Vec::new(),
            error: None,
            published_artifact_kinds: Vec::new(),
        })
        .collect::<Vec<_>>();
    TransientRunSnapshot {
        schema_version: 1,
        run_id,
        revision: 1,
        state: TransientRunState::Running,
        item: work_items.first().map(|item| TransientCurrentItem {
            occurrence_id: item.occurrence_id.clone(),
            artifact_fingerprint: item.artifact_fingerprint.clone(),
            video_id: item.video_id.clone(),
            ordinal: item.ordinal,
            title: item.title.clone(),
            state: TransientItemState::Pending,
            phase: TransientItemPhase::Waiting,
        }),
        progress: TransientProgress::default(),
        counts: TransientCounts {
            completed: 0,
            completed_with_warnings: 0,
            selected: work_items.len() as u32,
            failed: 0,
            skipped: 0,
            cancelled: 0,
        },
        warnings: Vec::new(),
        error: None,
        client_submission_id,
        plan_fingerprint,
        items,
    }
}

pub fn apply_item_progress(
    snapshot: &mut TransientRunSnapshot,
    item: &TransientWorkItem,
    phase: TransientItemPhase,
    bytes_completed: Option<u64>,
    bytes_total: Option<u64>,
    fraction: Option<f64>,
) {
    snapshot.revision += 1;
    snapshot.item = Some(TransientCurrentItem {
        occurrence_id: item.occurrence_id.clone(),
        artifact_fingerprint: item.artifact_fingerprint.clone(),
        video_id: item.video_id.clone(),
        ordinal: item.ordinal,
        title: item.title.clone(),
        state: TransientItemState::Running,
        phase: phase.clone(),
    });
    snapshot.progress = TransientProgress {
        bytes_completed,
        bytes_total,
        fraction,
    };
    if let Some(entry) = snapshot
        .items
        .iter_mut()
        .find(|entry| entry.occurrence_id == item.occurrence_id)
    {
        entry.state = TransientItemState::Running;
        entry.phase = phase;
    }
}

pub fn apply_item_outcome(
    snapshot: &mut TransientRunSnapshot,
    item: &TransientWorkItem,
    outcome: &crate::app::managed_process::TransientExecutionOutcome,
) {
    snapshot.revision += 1;
    if let Some(entry) = snapshot
        .items
        .iter_mut()
        .find(|entry| entry.occurrence_id == item.occurrence_id)
    {
        entry.state = outcome.state.clone();
        entry.phase = outcome.phase.clone();
        entry.warnings = outcome
            .warnings
            .iter()
            .map(|code| crate::app::managed_process::TransientWarning {
                occurrence_id: Some(item.occurrence_id.clone()),
                code: code.clone(),
                message: outcome
                    .warning_messages
                    .iter()
                    .find(|(candidate, _)| candidate == code)
                    .map_or_else(|| code.clone(), |(_, message)| message.clone()),
            })
            .collect();
        entry.error = outcome.error.clone();
        entry.published_artifact_kinds = outcome.published_artifact_kinds.clone();
    }
    recount_items(snapshot);
    snapshot.item = Some(TransientCurrentItem {
        occurrence_id: item.occurrence_id.clone(),
        artifact_fingerprint: item.artifact_fingerprint.clone(),
        video_id: item.video_id.clone(),
        ordinal: item.ordinal,
        title: item.title.clone(),
        state: outcome.state.clone(),
        phase: outcome.phase.clone(),
    });
}

/// Mark `item` failed with `error` when the item executor returned `Err`.
///
/// Items that never started stay `Pending`; the run-level terminal state is set
/// separately by `finish_snapshot`.
pub fn apply_item_failure(
    snapshot: &mut TransientRunSnapshot,
    item: &TransientWorkItem,
    error: &TransientError,
) {
    snapshot.revision += 1;
    if let Some(entry) = snapshot
        .items
        .iter_mut()
        .find(|entry| entry.occurrence_id == item.occurrence_id)
    {
        entry.state = TransientItemState::Failed;
        entry.phase = TransientItemPhase::Failed;
        entry.error = Some(error.clone());
    }
    recount_items(snapshot);
    snapshot.item = Some(TransientCurrentItem {
        occurrence_id: item.occurrence_id.clone(),
        artifact_fingerprint: item.artifact_fingerprint.clone(),
        video_id: item.video_id.clone(),
        ordinal: item.ordinal,
        title: item.title.clone(),
        state: TransientItemState::Failed,
        phase: TransientItemPhase::Failed,
    });
}

fn recount_items(snapshot: &mut TransientRunSnapshot) {
    snapshot.counts.completed = snapshot
        .items
        .iter()
        .filter(|entry| entry.state == TransientItemState::Completed)
        .count() as u32;
    snapshot.counts.completed_with_warnings = snapshot
        .items
        .iter()
        .filter(|entry| entry.state == TransientItemState::CompletedWithWarnings)
        .count() as u32;
    snapshot.counts.failed = snapshot
        .items
        .iter()
        .filter(|entry| entry.state == TransientItemState::Failed)
        .count() as u32;
    snapshot.counts.skipped = snapshot
        .items
        .iter()
        .filter(|entry| {
            matches!(
                entry.state,
                TransientItemState::Skipped | TransientItemState::SkippedExisting
            )
        })
        .count() as u32;
    snapshot.counts.cancelled = snapshot
        .items
        .iter()
        .filter(|entry| entry.state == TransientItemState::Cancelled)
        .count() as u32;
}

pub fn finish_snapshot(
    snapshot: &mut TransientRunSnapshot,
    cancelled: bool,
    error: Option<TransientError>,
) {
    snapshot.revision += 1;
    snapshot.error = error.clone();
    snapshot.state = if cancelled {
        TransientRunState::Cancelled
    } else if error.is_some() {
        TransientRunState::Failed
    } else if snapshot.counts.completed_with_warnings > 0 || !snapshot.warnings.is_empty() {
        TransientRunState::CompletedWithWarnings
    } else {
        TransientRunState::Completed
    };
    if cancelled {
        for entry in &mut snapshot.items {
            if matches!(
                entry.state,
                TransientItemState::Pending | TransientItemState::Running
            ) {
                entry.state = TransientItemState::Cancelled;
                entry.phase = TransientItemPhase::Cancelled;
            }
        }
        snapshot.counts.cancelled = snapshot
            .items
            .iter()
            .filter(|entry| entry.state == TransientItemState::Cancelled)
            .count() as u32;
    }
}

pub fn executor_from_request(
    output_root: crate::app::safe_output_filesystem::ValidatedOutputRoot,
    request: &YoutubeDurableRequest,
) -> Result<Arc<YouTubeExecutor>, YouTubeError> {
    YouTubeExecutor::new_with_context(output_root, &request.start, request.context.clone())
}
