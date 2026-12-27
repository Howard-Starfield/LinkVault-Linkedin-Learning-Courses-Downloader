//! Provider-agnostic helper control types.
//!
//! These types used to live beside the YouTube V1 in-memory scheduler. The
//! durable workflow kernel now owns run persistence; this module only carries
//! cancellation, pause, discovery, and cleanup-verification handles used by
//! the managed-process supervisor.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use thiserror::Error;

pub const EVENT_NAME: &str = "linkvault://youtube-run-changed";
pub const MAX_SELECTED_ITEMS: usize = 100;
pub(crate) const MAX_RETAINED_CLEANUP_VERIFIERS: usize = 16;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransientRunState {
    Running,
    PauseRequested,
    Paused,
    Cancelling,
    Completed,
    CompletedWithWarnings,
    Failed,
    Cancelled,
}

impl TransientRunState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::CompletedWithWarnings | Self::Failed | Self::Cancelled
        )
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::PauseRequested => "pause_requested",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::CompletedWithWarnings => "completed_with_warnings",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransientItemState {
    Pending,
    Running,
    Completed,
    CompletedWithWarnings,
    Failed,
    Cancelled,
    Skipped,
    SkippedExisting,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransientItemPhase {
    Waiting,
    Transcript,
    Media,
    Merging,
    NormalizingTranscript,
    Verifying,
    /// Writing the manifest and publishing the verified attempt.
    Finalizing,
    Completed,
    Warning,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransientWarning {
    pub occurrence_id: Option<String>,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TransientError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransientCurrentItem {
    pub occurrence_id: String,
    pub artifact_fingerprint: String,
    pub video_id: String,
    pub ordinal: u32,
    pub title: String,
    pub state: TransientItemState,
    pub phase: TransientItemPhase,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TransientProgress {
    pub bytes_completed: Option<u64>,
    pub bytes_total: Option<u64>,
    pub fraction: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransientCounts {
    pub completed: u32,
    pub completed_with_warnings: u32,
    pub selected: u32,
    pub failed: u32,
    pub skipped: u32,
    pub cancelled: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransientItemOutcomeSnapshot {
    pub occurrence_id: String,
    pub artifact_fingerprint: String,
    pub video_id: String,
    pub ordinal: u32,
    pub title: String,
    pub state: TransientItemState,
    pub phase: TransientItemPhase,
    pub warnings: Vec<TransientWarning>,
    pub error: Option<TransientError>,
    pub published_artifact_kinds: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TransientRunSnapshot {
    pub schema_version: u32,
    pub run_id: String,
    pub revision: u64,
    pub state: TransientRunState,
    pub item: Option<TransientCurrentItem>,
    pub progress: TransientProgress,
    pub counts: TransientCounts,
    pub warnings: Vec<TransientWarning>,
    pub error: Option<TransientError>,
    pub client_submission_id: String,
    pub plan_fingerprint: String,
    pub items: Vec<TransientItemOutcomeSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransientWorkItem {
    pub occurrence_id: String,
    pub artifact_fingerprint: String,
    pub video_id: String,
    pub ordinal: u32,
    pub title: String,
    pub source_url: String,
}

#[derive(Clone, Debug)]
pub struct TransientProgressUpdate {
    pub occurrence_id: String,
    pub phase: TransientItemPhase,
    pub bytes_completed: Option<u64>,
    pub bytes_total: Option<u64>,
    pub fraction: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct TransientExecutionOutcome {
    pub state: TransientItemState,
    pub phase: TransientItemPhase,
    pub warnings: Vec<String>,
    /// Human-readable text for warning codes, as `(code, message)` pairs. A
    /// warning without an entry here is shown with its code as the message.
    pub warning_messages: Vec<(String, String)>,
    pub error: Option<TransientError>,
    pub published_artifact_kinds: Vec<String>,
}

impl TransientExecutionOutcome {
    pub fn completed(artifacts: Vec<String>) -> Self {
        Self {
            state: TransientItemState::Completed,
            phase: TransientItemPhase::Completed,
            warnings: Vec::new(),
            warning_messages: Vec::new(),
            error: None,
            published_artifact_kinds: artifacts,
        }
    }

    pub fn skipped_existing(artifacts: Vec<String>) -> Self {
        Self {
            state: TransientItemState::SkippedExisting,
            phase: TransientItemPhase::Completed,
            warnings: Vec::new(),
            warning_messages: Vec::new(),
            error: None,
            published_artifact_kinds: artifacts,
        }
    }

    pub fn warning(code: impl Into<String>, artifacts: Vec<String>) -> Self {
        Self {
            state: TransientItemState::CompletedWithWarnings,
            phase: TransientItemPhase::Warning,
            warnings: vec![code.into()],
            warning_messages: Vec::new(),
            error: None,
            published_artifact_kinds: artifacts,
        }
    }

    /// Attach human-readable text to a warning code on this outcome.
    pub fn with_warning_message(
        mut self,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        self.warning_messages.push((code.into(), message.into()));
        self
    }
}

pub trait TransientExecutor: Send + Sync {
    fn execute(
        &self,
        item: &TransientWorkItem,
        control: &TransientRunControl,
        progress: &mut dyn FnMut(TransientProgressUpdate),
    ) -> Result<TransientExecutionOutcome, TransientError>;
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum TransientCleanupVerificationError {
    #[error("cleanup remains unproven")]
    Unproven,
    #[error("cleanup cannot be retried without an identity handle")]
    NoRecovery,
}

pub trait TransientCleanupVerifier: Send + Sync {
    fn verify_cleanup(&self) -> Result<(), TransientCleanupVerificationError>;
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TransientRuntimeError {
    #[error("transient workflow is busy")]
    Busy,
    #[error("transient workflow is shutting down")]
    ShuttingDown,
    #[error("transient workflow is quarantined")]
    Quarantined,
    #[error("run was not found")]
    RunNotFound,
    #[error("run revision is stale")]
    StaleRevision,
    #[error("invalid run state transition")]
    InvalidTransition,
    #[error("discovery operation was not found")]
    DiscoveryNotFound,
    #[error("discovery operation id was already used")]
    OperationIdReused,
    #[error("client submission id was already used for different input")]
    SubmissionConflict,
    #[error("client submission id is retired")]
    SubmissionRetired,
    #[error("submission capacity is exhausted")]
    SubmissionCapacity,
    #[error("a download run is already active")]
    RunAlreadyActive,
    #[error("submission admission is still in progress")]
    SubmissionPending,
    #[error("worker creation failed after Start admission")]
    WorkerSpawnFailed,
    #[error("transient discovery capacity is exhausted")]
    DiscoveryCapacity,
}

pub struct TransientRunControl {
    cancelled: AtomicBool,
    shutting_down: AtomicBool,
    pause_requested: AtomicBool,
    paused: Mutex<bool>,
    wake: Condvar,
    pub(crate) cleanup: Arc<CleanupRegistry>,
}

impl std::fmt::Debug for TransientRunControl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TransientRunControl")
            .field("cancelled", &self.is_cancelled())
            .field("pause_requested", &self.pause_requested())
            .finish_non_exhaustive()
    }
}

impl Default for TransientRunControl {
    fn default() -> Self {
        Self::with_cleanup(Arc::default())
    }
}

impl TransientRunControl {
    pub(crate) fn with_cleanup(cleanup: Arc<CleanupRegistry>) -> Self {
        Self {
            cleanup,
            cancelled: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            pause_requested: AtomicBool::new(false),
            paused: Mutex::new(false),
            wake: Condvar::new(),
        }
    }
}

impl TransientRunControl {
    pub fn request_cancel(&self) {
        self.signal_stop(&self.cancelled);
    }

    /// Quit interrupts the helper and pause wait, but must not delete resumable
    /// files or turn an interrupted run into a user cancellation.
    pub fn request_shutdown(&self) {
        self.signal_stop(&self.shutting_down);
    }

    fn signal_stop(&self, flag: &AtomicBool) {
        // Synchronize with wait_for_resume so notification cannot be lost
        // between testing the predicate and entering the condition wait.
        let _paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        flag.store(true, Ordering::Release);
        self.wake.notify_all();
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub(crate) fn should_stop(&self) -> bool {
        self.is_cancelled() || self.is_shutting_down()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn request_pause(&self) {
        self.pause_requested.store(true, Ordering::Release);
    }

    pub fn withdraw_pause(&self) {
        self.pause_requested.store(false, Ordering::Release);
        self.resume();
    }

    pub fn pause_requested(&self) -> bool {
        self.pause_requested.load(Ordering::Acquire)
    }

    pub fn register_cleanup_verifier(
        &self,
        verifier: Arc<dyn TransientCleanupVerifier>,
    ) -> Result<(), TransientRuntimeError> {
        self.cleanup.register(verifier)
    }

    pub fn retry_cleanup_verifiers(&self) -> bool {
        self.cleanup.retry()
    }

    #[cfg(all(test, windows))]
    pub(crate) fn take_cleanup_verifier(&self) -> Option<Arc<dyn TransientCleanupVerifier>> {
        self.cleanup.state.lock().unwrap().pending.pop()
    }

    pub fn mark_paused_if_requested(&self) -> bool {
        let mut paused = self
            .paused
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !self.pause_requested.load(Ordering::Acquire) {
            return false;
        }
        *paused = true;
        true
    }

    fn resume(&self) {
        self.pause_requested.store(false, Ordering::Release);
        let mut paused = self
            .paused
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *paused = false;
        self.wake.notify_all();
    }

    pub fn wait_for_resume(&self) {
        let mut paused = self
            .paused
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *paused && !self.should_stop() {
            paused = self
                .wake
                .wait(paused)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

pub struct DiscoveryOperation {
    cancel: Arc<AtomicBool>,
    pub(crate) cleanup: Arc<CleanupRegistry>,
}

impl DiscoveryOperation {
    pub fn new() -> Self {
        Self::with_cancel(Arc::default())
    }

    pub fn with_cancel(cancel: Arc<AtomicBool>) -> Self {
        Self::with_cleanup(cancel, Arc::default())
    }

    pub(crate) fn with_cleanup(cancel: Arc<AtomicBool>, cleanup: Arc<CleanupRegistry>) -> Self {
        Self { cancel, cleanup }
    }

    pub fn cancellation_requested(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn cancellation_flag(&self) -> Option<Arc<AtomicBool>> {
        Some(Arc::clone(&self.cancel))
    }

    pub fn register_cleanup_verifier(
        &self,
        verifier: Arc<dyn TransientCleanupVerifier>,
    ) -> Result<(), TransientRuntimeError> {
        self.cleanup.register(verifier)
    }

    pub fn retry_cleanup_verifiers(&self) -> bool {
        self.cleanup.retry()
    }
}

impl Default for DiscoveryOperation {
    fn default() -> Self {
        Self::new()
    }
}

/// The live YouTube session owns this registry across discovery and run
/// boundaries. Only the original identity-held recovery can remove a root.
#[derive(Default)]
pub(crate) struct CleanupRegistry {
    state: Mutex<CleanupState>,
}

#[derive(Default)]
struct CleanupState {
    pending: Vec<Arc<dyn TransientCleanupVerifier>>,
    // Count both helpers that might leave a root and retries outside the lock.
    reserved: usize,
    unproven: bool,
}

#[cfg(windows)]
pub(super) struct CleanupSlot<'a>(&'a CleanupRegistry);

#[cfg(windows)]
impl Drop for CleanupSlot<'_> {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reserved -= 1;
    }
}

impl CleanupRegistry {
    /// Reserve before creating a workspace. Even concurrent inspections can
    /// never start more helpers than we can retain cleanup identities for.
    #[cfg(windows)]
    pub(super) fn reserve(&self) -> Option<CleanupSlot<'_>> {
        let try_reserve = || {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.pending.len() + state.reserved >= MAX_RETAINED_CLEANUP_VERIFIERS {
                return None;
            }
            state.reserved += 1;
            Some(CleanupSlot(self))
        };
        try_reserve().or_else(|| {
            self.retry();
            try_reserve()
        })
    }

    fn register(
        &self,
        verifier: Arc<dyn TransientCleanupVerifier>,
    ) -> Result<(), TransientRuntimeError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.pending.len() >= MAX_RETAINED_CLEANUP_VERIFIERS {
            state.unproven = true;
            return Err(TransientRuntimeError::Quarantined);
        }
        state.pending.push(verifier);
        Ok(())
    }

    pub(crate) fn retry(&self) -> bool {
        let mut pending = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pending = std::mem::take(&mut state.pending);
            state.reserved += pending.len();
            pending
        };
        let count = pending.len();
        // Never hold a state lock during filesystem operations. Bound the
        // number of slow roots per pass and give untried roots priority next.
        let start = std::time::Instant::now();
        let mut failed = Vec::new();
        let mut permanent = false;
        while start.elapsed() < std::time::Duration::from_secs(1) {
            let Some(verifier) = pending.pop() else { break };
            match verifier.verify_cleanup() {
                Ok(()) => {}
                Err(TransientCleanupVerificationError::Unproven) => failed.push(verifier),
                Err(TransientCleanupVerificationError::NoRecovery) => permanent = true,
            }
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved -= count;
        state.unproven |= permanent;
        state.pending.extend(failed);
        state.pending.extend(pending);
        !state.unproven && state.pending.is_empty() && state.reserved == 0
    }
}
