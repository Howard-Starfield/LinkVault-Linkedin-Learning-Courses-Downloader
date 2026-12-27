use crate::app::managed_process::{
    helper_identity, DiscoveryOperation, HelperIdentity, ManagedProcessError,
    TransientRunSnapshot, TransientWorkItem, MAX_SELECTED_ITEMS,
};
use crate::app::safe_output_filesystem::validate_output_root;
use crate::cache::{get_setting, open_runtime, upsert_setting_json};
use crate::providers::youtube::error::{YouTubeError, YouTubeInternalError};
use crate::providers::youtube::executor::{YouTubeExecutorContext, YouTubeExecutorItemContext};
use crate::providers::youtube::helper::helper_kind;
use crate::providers::youtube::resume;
use crate::providers::youtube::live::{DiscoveryGuard, YouTubeLiveHandle, YoutubeDurableRequest};
use crate::providers::youtube::manifest_contract::{
    artifact_fingerprint, select_transcript, validate_helper_lock_digest, ArtifactFingerprintInput,
    ManifestContractError, SelectedTranscript, FORMAT_POLICY_VERSION,
};
use crate::providers::youtube::models::{
    CancelYouTubeRunRequest, GetYouTubeDownloadStateRequest, GetYouTubeDownloadStateResponse,
    GetYouTubeHelperStatusResponse, InspectYouTubeTranscriptsRequest,
    InspectYouTubeTranscriptsResponse, ListYouTubeHistoryRequest, MutateYouTubeRunRequest,
    OpenYouTubeDownloadFolderRequest, OpenYouTubeDownloadFolderResponse, SavedYouTubePreferences,
    ScanYouTubeSourceRequest, ScanYouTubeSourceResponse, StartYouTubeDownloadRequest,
    StartYouTubeDownloadResponse, YouTubeAvailability, YouTubeHelperBackendStatus,
    YouTubeHistoryEntry, YouTubeStartReceipt, YouTubeStartReceiptState, YouTubeTranscriptOccurrence,
};
use crate::shell::open_folder_in_explorer;
use crate::providers::youtube::scan::{
    revalidate_selected_source, scan_source, selected_items_from_plan, PlannedYouTubeItem,
    YouTubeScanPlan,
};
use crate::providers::youtube::transcript_inspection::{
    inspect_transcripts, into_plan_inspection, stored_inspection, TranscriptInspectionResult,
};
use crate::workflow::WorkflowRuntime;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{Manager, State};

const YOUTUBE_PREFERENCES_KEY: &str = "youtube.preferences";

/// Owns the shared SQLite path for YouTube preferences (settings key).
pub struct YouTubeState {
    db_path: PathBuf,
}

impl YouTubeState {
    pub fn new(db_path: PathBuf) -> Self {
        Self { db_path }
    }

    pub(super) fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn connection(&self) -> Result<Connection, YouTubeError> {
        open_runtime(&self.db_path)
            .map_err(|error| YouTubeError::new("PREFERENCES_UNAVAILABLE", error.to_string()))
    }
}

#[derive(Default)]
pub struct YouTubePlanStore {
    plans: Mutex<PlanCache>,
}

const MAX_SCAN_PLANS: usize = 8;

/// Answers whether a run is still active; the plan cache does not own run state.
type RunActive<'a> = &'a dyn Fn(&str) -> bool;

#[derive(Default)]
struct PlanCache {
    plans: HashMap<String, YouTubeScanPlan>,
    order: VecDeque<String>,
    /// Plans in use by a run (plan id -> run id).  A pinned plan neither expires
    /// nor is evicted while its run is active, because a large selection runs
    /// as several batches that start long after the 30-minute scan TTL.
    pins: HashMap<String, String>,
}

impl PlanCache {
    /// Marks `scan_plan_id` as in use by `run_id` until that run ends.
    fn pin(&mut self, scan_plan_id: &str, run_id: &str) {
        if self.plans.contains_key(scan_plan_id) {
            self.pins
                .insert(scan_plan_id.to_string(), run_id.to_string());
        }
    }

    /// Keeps the plans of active runs alive and releases those of runs that
    /// ended.  Both get a fresh expiry from `now`: an active run's plan must
    /// not lapse mid-run, and a finished run's plan starts a new TTL so the
    /// next batch can use it.  (Run end is observed lazily, at the next access.)
    fn settle_pins(&mut self, now: Instant, run_active: RunActive<'_>) {
        let mut released = Vec::new();
        for (plan_id, run_id) in &self.pins {
            if let Some(plan) = self.plans.get_mut(plan_id) {
                plan.extend_expiry(now);
            }
            if !run_active(run_id) {
                released.push(plan_id.clone());
            }
        }
        for plan_id in released {
            self.pins.remove(&plan_id);
        }
    }

    fn insert(&mut self, plan: YouTubeScanPlan, now: Instant, run_active: RunActive<'_>) {
        self.settle_pins(now, run_active);
        let key = plan.response.scan_plan_id.clone();
        if self.plans.contains_key(&key) {
            self.order.retain(|entry| entry != &key);
        }
        while self.plans.len() >= MAX_SCAN_PLANS {
            // Evict the oldest plan that no active run is using.
            let Some(position) = self
                .order
                .iter()
                .position(|candidate| !self.pins.contains_key(candidate))
            else {
                break;
            };
            if let Some(evicted) = self.order.remove(position) {
                self.plans.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.plans.insert(key, plan);
    }

    fn get(
        &mut self,
        scan_plan_id: &str,
        now: Instant,
        run_active: RunActive<'_>,
    ) -> Option<YouTubeScanPlan> {
        self.settle_pins(now, run_active);
        self.plans.retain(|_, plan| plan.expires_at > now);
        self.order.retain(|key| self.plans.contains_key(key));
        self.pins.retain(|plan_id, _| self.plans.contains_key(plan_id));
        self.plans.get(scan_plan_id).cloned()
    }

    fn apply_transcript_inspection(
        &mut self,
        scan_plan_id: &str,
        index: usize,
        inspection: crate::providers::youtube::models::PlannedYouTubeTranscriptInspection,
    ) -> Result<(), YouTubeInternalError> {
        let plan = self
            .plans
            .get_mut(scan_plan_id)
            .ok_or(YouTubeInternalError::PlanNotFound)?;
        if plan.expires_at <= Instant::now() {
            return Err(YouTubeInternalError::PlanExpired);
        }
        let item = plan
            .items
            .get_mut(index)
            .filter(|item| item.public.occurrence_id == inspection.context.occurrence_id)
            .ok_or(YouTubeInternalError::UnknownOccurrence)?;
        if inspection.context.source_snapshot_digest != plan.source_snapshot_digest
            || inspection.context.video_id != item.public.video_id
            || inspection.context.metadata_digest != item.public.metadata_digest
        {
            return Err(YouTubeInternalError::InvalidRequest(
                "transcript inspection no longer matches the immutable scan plan".to_string(),
            ));
        }
        item.transcript_inspection = Some(inspection);
        Ok(())
    }
}

const HELPER_MISSING_MESSAGE: &str =
    "YouTube needs a one-time signed helper pack (~220 MB). It installs inside LinkVaultData and is not bundled in the app installer.";
const HELPER_INTEGRITY_MESSAGE: &str =
    "Installed YouTube helpers failed verification. Download YouTube helpers again to repair them.";

/// Maps the start-path helper identity to UI status. `install_present` is only
/// consulted on failure, to tell "never installed" from "installed but broken".
/// Internal embedded-lock builds with a corrupted sidecar report HELPER_MISSING
/// (no managed install); Download YouTube helpers still repairs it because a
/// managed install is resolved first.
pub(super) fn helper_status_response(
    identity: Result<HelperIdentity, ManagedProcessError>,
    install_present: impl FnOnce() -> bool,
) -> GetYouTubeHelperStatusResponse {
    let blocked = |code: &str, message: &str| GetYouTubeHelperStatusResponse {
        status: YouTubeHelperBackendStatus::Blocked,
        code: Some(code.to_string()),
        message: message.to_string(),
    };
    match identity {
        Ok(identity) => match validate_helper_lock_digest(&identity.digest) {
            Ok(()) => GetYouTubeHelperStatusResponse {
                status: YouTubeHelperBackendStatus::Ready,
                code: None,
                message: "YouTube helper integrity validation passed.".to_string(),
            },
            Err(_) => blocked("HELPER_INTEGRITY_FAILED", HELPER_INTEGRITY_MESSAGE),
        },
        Err(_) if install_present() => blocked("HELPER_INTEGRITY_FAILED", HELPER_INTEGRITY_MESSAGE),
        Err(_) => blocked("HELPER_MISSING", HELPER_MISSING_MESSAGE),
    }
}

/// Start-path counterpart of `helper_status_response`: the same missing-vs-broken
/// split, so Start does not tell a never-installed user their helpers "failed
/// integrity validation". Integrity failures carry the bare reason, exactly as
/// scan, inspection and download report them via `from_helper_run`.
/// Only `Integrity` errors get the missing-vs-broken split. Anything else (for
/// example `UnsupportedPlatform`) stays `HELPER_FAILED` so the UI does not offer a
/// helper reinstall that cannot help.
fn helper_start_error(
    error: ManagedProcessError,
    install_present: impl FnOnce() -> bool,
) -> YouTubeError {
    if matches!(error, ManagedProcessError::Integrity(_)) && !install_present() {
        return YouTubeError::new("HELPER_MISSING", HELPER_MISSING_MESSAGE);
    }
    YouTubeError::from(YouTubeInternalError::from_helper_run(error))
}

#[tauri::command]
pub async fn get_youtube_helper_status() -> Result<GetYouTubeHelperStatusResponse, String> {
    // Hashes ~230 MB of helpers; never run on the Tauri main thread.
    tauri::async_runtime::spawn_blocking(|| {
        helper_status_response(
            helper_identity(helper_kind()),
            crate::app::media_toolchain::managed_install_present,
        )
    })
    .await
    .map_err(|error| format!("YouTube helper status task failed: {error}"))
}

#[tauri::command]
pub async fn get_media_toolchain_status(
) -> Result<crate::app::media_toolchain::MediaToolchainStatus, String> {
    tauri::async_runtime::spawn_blocking(crate::app::media_toolchain::status)
        .await
        .map_err(|error| format!("Media toolchain status task failed: {error}"))?
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn install_media_toolchain(
) -> Result<crate::app::media_toolchain::MediaToolchainStatus, String> {
    tauri::async_runtime::spawn_blocking(crate::app::media_toolchain::install_latest)
        .await
        .map_err(|error| format!("Media toolchain install task failed: {error}"))?
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn get_youtube_preferences(
    state: State<'_, YouTubeState>,
) -> Result<SavedYouTubePreferences, YouTubeError> {
    let connection = state.connection()?;
    load_youtube_preferences(&connection)
}

#[tauri::command]
pub fn save_youtube_preferences(
    state: State<'_, YouTubeState>,
    preferences: SavedYouTubePreferences,
) -> Result<SavedYouTubePreferences, YouTubeError> {
    let connection = state.connection()?;
    persist_youtube_preferences(&connection, preferences, now_unix_timestamp())
}

/// Runs blocking YouTube command work (yt-dlp, helper hashing, SQLite) off the
/// Tauri main thread. A panicked or cancelled task surfaces as a public error.
async fn run_youtube_blocking<T, F>(task: F) -> Result<T, YouTubeError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, YouTubeError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| {
            YouTubeError::new(
                "TASK_FAILED",
                format!("YouTube background task failed: {error}"),
            )
        })?
}

fn runtime_state_unavailable() -> YouTubeError {
    YouTubeError::new("TASK_FAILED", "YouTube runtime state is not available")
}

#[tauri::command]
pub async fn scan_youtube_source(
    app: tauri::AppHandle,
    request: ScanYouTubeSourceRequest,
) -> Result<ScanYouTubeSourceResponse, YouTubeError> {
    run_youtube_blocking(move || {
        let (Some(live), Some(state)) = (
            app.try_state::<Arc<YouTubeLiveHandle>>(),
            app.try_state::<YouTubePlanStore>(),
        ) else {
            return Err(runtime_state_unavailable());
        };
        scan_youtube_source_blocking(&live, &state, request)
    })
    .await
}

fn scan_youtube_source_blocking(
    live: &YouTubeLiveHandle,
    state: &YouTubePlanStore,
    request: ScanYouTubeSourceRequest,
) -> Result<ScanYouTubeSourceResponse, YouTubeError> {
    validate_operation_id(&request.client_operation_id)?;
    let guard = live
        .begin_discovery(request.client_operation_id.clone())
        .map_err(YouTubeError::from)?;
    let plan = scan_source(&request, &guard.operation).map_err(YouTubeError::from)?;
    let response = plan.response.clone();
    state
        .plans
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(plan, Instant::now(), &|run_id| live.has_active_run(run_id));
    Ok(response)
}

#[tauri::command]
pub async fn inspect_youtube_transcripts(
    app: tauri::AppHandle,
    request: InspectYouTubeTranscriptsRequest,
) -> Result<InspectYouTubeTranscriptsResponse, YouTubeError> {
    run_youtube_blocking(move || {
        let (Some(live), Some(state)) = (
            app.try_state::<Arc<YouTubeLiveHandle>>(),
            app.try_state::<YouTubePlanStore>(),
        ) else {
            return Err(runtime_state_unavailable());
        };
        inspect_youtube_transcripts_blocking(&live, &state, request)
    })
    .await
}

fn inspect_youtube_transcripts_blocking(
    live: &YouTubeLiveHandle,
    state: &YouTubePlanStore,
    request: InspectYouTubeTranscriptsRequest,
) -> Result<InspectYouTubeTranscriptsResponse, YouTubeError> {
    inspect_youtube_transcripts_with(live, state, request, &inspect_transcripts)
}

/// Launches the helper for one occurrence that has no stored inspection.
type InspectionLauncher<'a> = &'a (dyn Fn(
    &PlannedYouTubeItem,
    &DiscoveryOperation,
) -> Result<TranscriptInspectionResult, YouTubeInternalError>
         + Sync);

/// Answers from the plan's stored inspection data (filled at scan time for a
/// video, or by an earlier inspection) and launches the helper only for
/// occurrences without it, e.g. flat playlist entries.  The discovery slot is
/// taken only when a launch is actually needed, so a fully stored answer is
/// instant and cannot collide with other discovery work or a running download.
fn inspect_youtube_transcripts_with(
    live: &YouTubeLiveHandle,
    state: &YouTubePlanStore,
    request: InspectYouTubeTranscriptsRequest,
    launch: InspectionLauncher<'_>,
) -> Result<InspectYouTubeTranscriptsResponse, YouTubeError> {
    validate_operation_id(&request.client_operation_id)?;
    let plan = get_plan(state, live, &request.scan_plan_id)?;
    let mut seen = std::collections::HashSet::new();
    let indices: HashMap<_, _> = plan
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| (&item.public.occurrence_id, index))
        .collect();
    let mut targets = Vec::with_capacity(request.occurrence_ids.len());
    for occurrence_id in &request.occurrence_ids {
        if !seen.insert(occurrence_id) {
            return Err(YouTubeError::from(
                YouTubeInternalError::DuplicateOccurrence,
            ));
        }
        let &index = indices
            .get(occurrence_id)
            .ok_or_else(|| YouTubeError::from(YouTubeInternalError::UnknownOccurrence))?;
        let item = &plan.items[index];
        if item.public.availability != YouTubeAvailability::Available {
            return Err(YouTubeError::from(YouTubeInternalError::ScanPlanStale));
        }
        targets.push((index, stored_inspection(item, &plan.source_snapshot_digest)));
    }
    let misses = targets
        .iter()
        .filter(|(_, stored)| stored.is_none())
        .count();
    if misses > 0 {
        let guard = live
            .begin_discovery(request.client_operation_id)
            .map_err(YouTubeError::from)?;
        let operation = &guard.operation;
        let inspect = |index: usize| {
            let item = &plan.items[index];
            let inspected = launch(item, operation).map_err(YouTubeError::from)?;
            // Each completed lookup survives a later failure. Keep the lock
            // out of helper execution, parsing and track copying.
            let inspection = into_plan_inspection(
                inspected.clone(),
                &plan.source_snapshot_digest,
                &item.public.metadata_digest,
            );
            state
                .plans
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .apply_transcript_inspection(&request.scan_plan_id, index, inspection)
                .map_err(YouTubeError::from)?;
            Ok(inspected)
        };
        // Reserve capacity through the scoped joins. No permit waiters are
        // created for the remaining targets, even on large playlists.
        let _primary = live.try_caption_permit()?;
        let second = if misses > 1 {
            live.try_caption_permit().ok()
        } else {
            None
        };
        fill_inspections(&mut targets, operation, inspect, second.is_some())?;
    }

    let occurrences = targets
        .into_iter()
        .map(|(_, result)| {
            let inspected = result.ok_or_else(runtime_state_unavailable)?;
            Ok(YouTubeTranscriptOccurrence {
                occurrence_id: inspected.occurrence_id,
                video_id: inspected.video_id,
                tracks: inspected.tracks,
            })
        })
        .collect::<Result<_, YouTubeError>>()?;
    Ok(InspectYouTubeTranscriptsResponse { occurrences })
}

/// One blocking caller plus at most one scoped worker, sharing a single
/// discovery slot and cancellation flag. Each helper can capture 64 MiB.
/// The mutex hands out disjoint response slots in request order. A failure
/// stops admission while the other in-flight lookup finishes and caches.
fn fill_inspections(
    targets: &mut [(usize, Option<TranscriptInspectionResult>)],
    operation: &DiscoveryOperation,
    inspect: impl Fn(usize) -> Result<TranscriptInspectionResult, YouTubeError> + Sync,
    parallel: bool,
) -> Result<(), YouTubeError> {
    let missing = targets
        .iter_mut()
        .enumerate()
        .filter(|(_, (_, slot))| slot.is_none());
    struct Batch<I> {
        missing: I,
        failure: Option<(usize, YouTubeError)>,
    }
    let pending = Mutex::new(Batch {
        missing,
        failure: None,
    });
    let worker = || loop {
        let (position, (index, slot)) = {
            let mut batch = pending.lock().unwrap_or_else(|p| p.into_inner());
            if batch.failure.is_some() || operation.cancellation_requested() {
                return;
            }
            let Some(next) = batch.missing.next() else {
                return;
            };
            next
        };
        match inspect(*index) {
            Ok(result) => *slot = Some(result),
            Err(error) => {
                let mut batch = pending.lock().unwrap_or_else(|p| p.into_inner());
                if batch
                    .failure
                    .as_ref()
                    .is_none_or(|(earlier, _)| position < *earlier)
                {
                    batch.failure = Some((position, error));
                }
                return;
            }
        }
    };
    if parallel {
        std::thread::scope(|scope| {
            // If thread creation fails the caller can drain the batch alone.
            let _worker = std::thread::Builder::new().spawn_scoped(scope, worker);
            worker();
        });
    } else {
        worker();
    }
    if operation.cancellation_requested() {
        return Err(YouTubeError::new(
            "DISCOVERY_CANCELLED",
            "transcript inspection was cancelled",
        ));
    }
    match pending
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .failure
    {
        Some((_, error)) => Err(error),
        None => Ok(()),
    }
}

#[tauri::command]
pub fn cancel_youtube_discovery(
    live: State<'_, Arc<YouTubeLiveHandle>>,
    _state: State<'_, YouTubePlanStore>,
    request: CancelYouTubeDiscoveryRequest,
) -> Result<(), YouTubeError> {
    validate_operation_id(&request.client_operation_id)?;
    live.cancel_discovery(&request.client_operation_id)
        .map_err(YouTubeError::from)
}

#[tauri::command]
pub async fn start_youtube_download(
    app: tauri::AppHandle,
    request: StartYouTubeDownloadRequest,
) -> Result<StartYouTubeDownloadResponse, YouTubeError> {
    // Source revalidation (yt-dlp) and the ~230 MB helper identity hash must not
    // run on the Tauri main thread. Only this preparation moves; the run is still
    // admitted and drained exactly as before.
    run_youtube_blocking(move || {
        let (Some(live), Some(state), Some(runtime)) = (
            app.try_state::<Arc<YouTubeLiveHandle>>(),
            app.try_state::<YouTubePlanStore>(),
            app.try_state::<WorkflowRuntime>(),
        ) else {
            return Err(runtime_state_unavailable());
        };
        start_youtube_download_blocking(&live, &state, &runtime, request)
    })
    .await
}

/// Re-runs discovery for the selected source on a launch.
type SourceRevalidator<'a> = &'a dyn Fn(
    &YouTubeScanPlan,
    &[String],
    &DiscoveryOperation,
) -> Result<Vec<PlannedYouTubeItem>, YouTubeInternalError>;

/// Resolves the items a download starts from, holding the discovery slot.
///
/// Every start takes the slot (RUNTIME_BUSY if a scan, inspection or another
/// start owns it) and the caller keeps the returned guard until the run is
/// attached, so a download can never begin while a discovery process is
/// running and no discovery can begin between this check and the attach.  A
/// plan scanned within `START_REVALIDATION_FRESH_FOR` is then trusted: its own
/// items are used and no discovery process is launched.  An older plan is
/// re-scanned first, so a video that changed or disappeared still fails the
/// start with a visible error.
fn selected_items_for_start<'a>(
    live: &'a YouTubeLiveHandle,
    plan: &YouTubeScanPlan,
    selected_occurrence_ids: &[String],
    now: Instant,
    revalidate: SourceRevalidator<'_>,
) -> Result<(Vec<PlannedYouTubeItem>, DiscoveryGuard<'a>), YouTubeError> {
    let guard = live
        .begin_discovery(opaque_id("revalidation"))
        .map_err(YouTubeError::from)?;
    let items = if plan.is_fresh_for_start(now) {
        selected_items_from_plan(plan, selected_occurrence_ids)
    } else {
        revalidate(plan, selected_occurrence_ids, &guard.operation)
    }
    .map_err(YouTubeError::from)?;
    Ok((items, guard))
}

fn start_youtube_download_blocking(
    live: &YouTubeLiveHandle,
    state: &YouTubePlanStore,
    runtime: &WorkflowRuntime,
    request: StartYouTubeDownloadRequest,
) -> Result<StartYouTubeDownloadResponse, YouTubeError> {
    validate_submission_id(&request.client_submission_id)?;
    let submission_fp = submission_fingerprint(&request)?;
    if let Some(receipt) = live
        .lookup_submission(&request.client_submission_id, &submission_fp)
        .map_err(YouTubeError::from)?
    {
        return Ok(StartYouTubeDownloadResponse {
            receipt,
            replayed: true,
        });
    }
    live.ensure_submission_capacity(&request.client_submission_id)
        .map_err(YouTubeError::from)?;
    let plan = get_plan(state, live, &request.scan_plan_id)?;
    if plan.expires_at <= Instant::now() {
        return Err(YouTubeError::from(YouTubeInternalError::PlanExpired));
    }
    if request.selected_occurrence_ids.is_empty() {
        return Err(YouTubeError::from(YouTubeInternalError::EmptySelection));
    }
    if request.selected_occurrence_ids.len() > MAX_SELECTED_ITEMS {
        return Err(YouTubeError::from(YouTubeInternalError::TooManySelected));
    }
    let mut selected = std::collections::HashSet::new();
    for occurrence_id in &request.selected_occurrence_ids {
        if !selected.insert(occurrence_id) {
            return Err(YouTubeError::from(
                YouTubeInternalError::DuplicateOccurrence,
            ));
        }
    }
    let planned_selected_items = plan
        .items
        .iter()
        .filter(|item| selected.contains(&item.public.occurrence_id))
        .collect::<Vec<_>>();
    if planned_selected_items.len() != selected.len() {
        return Err(YouTubeError::from(YouTubeInternalError::UnknownOccurrence));
    }
    if planned_selected_items
        .iter()
        .any(|item| item.public.availability != YouTubeAvailability::Available)
    {
        return Err(YouTubeError::from(YouTubeInternalError::ScanPlanStale));
    }
    let (current_selected_items, revalidation) = selected_items_for_start(
        live,
        &plan,
        &request.selected_occurrence_ids,
        Instant::now(),
        &revalidate_selected_source,
    )?;
    let _output_root = validate_output_root(PathBuf::from(&request.output_dir).as_path())?;
    let helper = helper_identity(helper_kind()).map_err(|error| {
        helper_start_error(error, crate::app::media_toolchain::managed_install_present)
    })?;
    let plan_fingerprint = fingerprint(&request, &plan, &helper.digest)?;
    let run_id = opaque_id("run");
    let selected_items = current_selected_items
        .into_iter()
        .map(|current_item| {
            let planned_item = planned_selected_items
                .iter()
                .find(|item| item.public.occurrence_id == current_item.public.occurrence_id)
                .ok_or(YouTubeInternalError::ScanPlanStale)?;
            let selected_transcript = selected_transcript(planned_item, &request)
                .map_err(YouTubeInternalError::Public)?;
            Ok((current_item, selected_transcript))
        })
        .collect::<Result<Vec<_>, YouTubeInternalError>>()
        .map_err(YouTubeError::from)?;
    let work_items = selected_items
        .iter()
        .map(|(item, selected_transcript)| {
            Ok(TransientWorkItem {
                occurrence_id: item.public.occurrence_id.clone(),
                artifact_fingerprint: fingerprint_item(
                    item,
                    &request,
                    selected_transcript.clone(),
                    &helper.digest,
                )?,
                video_id: item.public.video_id.clone(),
                ordinal: item.public.ordinal,
                title: item.public.title.clone(),
                source_url: item.source_url.clone(),
            })
        })
        .collect::<Result<Vec<_>, YouTubeError>>()?;
    let context = YouTubeExecutorContext {
        source_snapshot_digest: plan.source_snapshot_digest.clone(),
        playlist_id: plan.response.playlist_id.clone(),
        helper_lock_digest: helper.digest.clone(),
        items: selected_items
            .iter()
            .map(|(item, selected_transcript)| YouTubeExecutorItemContext {
                occurrence_id: item.public.occurrence_id.clone(),
                playlist_index: plan
                    .response
                    .playlist_id
                    .as_ref()
                    .map(|_| item.public.ordinal),
                source_duration_seconds: item.public.duration_seconds,
                selected_transcript: selected_transcript.clone(),
            })
            .collect(),
    };
    let durable = YoutubeDurableRequest {
        schema_version: 1,
        start: request.clone(),
        work_items: work_items.clone(),
        context,
        plan_fingerprint: plan_fingerprint.clone(),
        client_submission_id: request.client_submission_id.clone(),
    };
    let request_json = serde_json::to_string(&durable)
        .map_err(|error| YouTubeError::new("MANIFEST_CONTRACT_INVALID", error.to_string()))?;
    let now = chrono::Utc::now().timestamp();
    let video_id = work_items
        .first()
        .map(|item| item.video_id.clone())
        .unwrap_or_else(|| run_id.clone());
    let output_dir = request.output_dir.clone();
    runtime.with_drain_lock(|| {
        live.attach_run(
            run_id.clone(),
            request.client_submission_id.clone(),
            plan_fingerprint.clone(),
            &work_items,
        )
        .map_err(YouTubeError::from)?;
        match runtime.submit_youtube_download(
            run_id.clone(),
            video_id.clone(),
            request_json.clone(),
            output_dir.clone(),
            now,
        ) {
            Ok(_) => Ok(()),
            Err(error) => {
                live.clear_run(&run_id);
                Err(YouTubeError::new("SUBMIT_FAILED", error.to_string()))
            }
        }
    })?;
    // The run is attached: the live handle now refuses new discovery on its own.
    drop(revalidation);
    // Keep the plan alive for the run's whole life so later batches can still use it.
    state
        .plans
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pin(&request.scan_plan_id, &run_id);
    let receipt = YouTubeStartReceipt {
        client_submission_id: request.client_submission_id.clone(),
        run_id: run_id.clone(),
        revision: 1,
        scan_plan_id: request.scan_plan_id.clone(),
        plan_fingerprint: plan_fingerprint.clone(),
        state: YouTubeStartReceiptState::Running,
    };
    if let Err(error) = live.record_submission(
        request.client_submission_id.clone(),
        submission_fp,
        receipt.clone(),
    ) {
        // Durable admit already succeeded under drain_lock; do not clear the live
        // slot (that would recreate the orphan-control race). Capacity is checked
        // before admit; surface residual ledger errors to the client.
        return Err(YouTubeError::from(error));
    }
    let runtime = runtime.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = runtime.drain_type("youtube_download");
    });
    Ok(StartYouTubeDownloadResponse {
        receipt,
        replayed: false,
    })
}

#[tauri::command]
pub fn get_youtube_download_state(
    live: State<'_, Arc<YouTubeLiveHandle>>,
    state: State<'_, YouTubePlanStore>,
    request: GetYouTubeDownloadStateRequest,
) -> Result<GetYouTubeDownloadStateResponse, YouTubeError> {
    let _ = state;
    live.snapshot(request.run_id.as_deref())
        .map_err(YouTubeError::from)
}

/// A live snapshot may have been displaced by an automatic resume. Only
/// advance a waiting queue after an exact, durable terminal result.
#[tauri::command]
pub async fn get_youtube_run_outcome(
    runtime: State<'_, WorkflowRuntime>,
    run_id: String,
) -> Result<Option<&'static str>, YouTubeError> {
    let runtime = runtime.inner().clone();
    run_youtube_blocking(move || durable_run_outcome(&runtime, run_id)).await
}

pub(super) fn durable_run_outcome(
    runtime: &WorkflowRuntime,
    run_id: String,
) -> Result<Option<&'static str>, YouTubeError> {
    let run = runtime
        .get_run(run_id)
        .map_err(|error| YouTubeError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
    Ok(run
        .filter(|run| run.workflow_type == crate::workflow::domain::types::WorkflowType::youtube_download())
        .filter(|run| run.state.is_terminal())
        .map(|run| run.state.as_str()))
}

#[tauri::command]
pub fn pause_youtube_download(
    live: State<'_, Arc<YouTubeLiveHandle>>,
    state: State<'_, YouTubePlanStore>,
    request: MutateYouTubeRunRequest,
) -> Result<TransientRunSnapshot, YouTubeError> {
    let _ = state;
    live.pause(&request.run_id, request.expected_revision)
        .map_err(YouTubeError::from)
}

#[tauri::command]
pub fn resume_youtube_download(
    live: State<'_, Arc<YouTubeLiveHandle>>,
    state: State<'_, YouTubePlanStore>,
    request: MutateYouTubeRunRequest,
) -> Result<TransientRunSnapshot, YouTubeError> {
    let _ = state;
    live.resume(&request.run_id, request.expected_revision)
        .map_err(YouTubeError::from)
}

#[tauri::command]
pub async fn cancel_youtube_download(
    app: tauri::AppHandle,
    request: CancelYouTubeRunRequest,
) -> Result<TransientRunSnapshot, YouTubeError> {
    // Cancelling a paused run deletes its partial files, which must not run
    // on the Tauri main thread.
    run_youtube_blocking(move || {
        let (Some(live), Some(runtime)) = (
            app.try_state::<Arc<YouTubeLiveHandle>>(),
            app.try_state::<WorkflowRuntime>(),
        ) else {
            return Err(runtime_state_unavailable());
        };
        let outcome = cancel_youtube_download_blocking(&live, &runtime, &request.run_id);
        let _ = tauri::Emitter::emit(&app, resume::RESUME_EVENT_NAME, ());
        outcome
    })
    .await
}

pub(super) fn cancel_youtube_download_blocking(
    live: &YouTubeLiveHandle,
    runtime: &WorkflowRuntime,
    run_id: &str,
) -> Result<TransientRunSnapshot, YouTubeError> {
    // Cancel, attach and begin_resume all run under the drain lock. A cancel
    // therefore either lands on a live control that is attached (and signals
    // it), or makes the durable run non-paused first so a later admission
    // refuses it; the executor can never start behind a cancel.
    let (snapshot, cleanup) = runtime.with_drain_lock(|| {
        let durable = runtime
            .get_run(run_id.to_string())
            .map_err(|error| YouTubeError::new("CANCEL_FAILED", error.to_string()))?;
        let paused = durable
            .as_ref()
            .filter(|run| run.state == crate::workflow::domain::state::RunState::Paused)
            .cloned();
        let snapshot = match live.cancel(run_id) {
            Ok(snapshot) => snapshot,
            // A paused run waiting to be resumed has no live control. Its
            // snapshot continues the revisions the UI has already seen.
            Err(crate::app::managed_process::TransientRuntimeError::RunNotFound)
                if paused.is_some() =>
            {
                let mut snapshot = cancelled_snapshot_for(paused.as_ref());
                let stored = runtime
                    .get_resume(run_id.to_string())
                    .ok()
                    .flatten()
                    .map_or(0, |record| record.last_revision);
                snapshot.revision = live.revision_of(run_id).max(stored) + 1;
                snapshot
            }
            Err(error) => return Err(YouTubeError::from(error)),
        };
        runtime
            .cancel_run(run_id.to_string(), chrono::Utc::now().timestamp())
            .map_err(|error| YouTubeError::new("CANCEL_FAILED", error.to_string()))?;
        // Only a run with no attached control has no executor to clean up.
        let cleanup = paused.filter(|_| !live.has_active_run(run_id));
        if cleanup.is_some() {
            live.publish_snapshot(snapshot.clone());
        }
        Ok::<_, YouTubeError>((snapshot, cleanup))
    })?;
    if let Some(run) = cleanup {
        use crate::providers::youtube::kernel::ResumeLedger;
        runtime.with_shared_staging(run_id, &run.output_root, &mut |shared| {
            resume::discard_paused_run_staging(&run, shared);
        });
    }
    Ok(snapshot)
}

/// Terminal snapshot for a cancelled run that was never attached this session.
fn cancelled_snapshot_for(run: Option<&crate::workflow::domain::types::RunRecord>) -> TransientRunSnapshot {
    let request = run.and_then(|run| serde_json::from_str::<YoutubeDurableRequest>(&run.request_json).ok());
    let mut snapshot = crate::providers::youtube::live::initial_snapshot(
        run.map(|run| run.id.clone()).unwrap_or_default(),
        request.as_ref().map(|r| r.client_submission_id.clone()).unwrap_or_default(),
        request.as_ref().map(|r| r.plan_fingerprint.clone()).unwrap_or_default(),
        request.as_ref().map(|r| r.work_items.as_slice()).unwrap_or(&[]),
    );
    crate::providers::youtube::live::finish_snapshot(&mut snapshot, true, None);
    snapshot
}

/// Runs paused for a resume decision, or in a resumed attempt.
#[tauri::command]
pub async fn list_youtube_resumable_runs(
    app: tauri::AppHandle,
) -> Result<Vec<resume::YouTubeResumableRun>, YouTubeError> {
    run_youtube_blocking(move || {
        let Some(runtime) = app.try_state::<WorkflowRuntime>() else {
            return Err(runtime_state_unavailable());
        };
        let runs = runtime
            .list_youtube_resumable()
            .map_err(|error| YouTubeError::new("RESUME_LIST_FAILED", error.to_string()))?;
        Ok(runs
            .iter()
            .map(|(run, state)| resume::project_resumable(run, state))
            .collect())
    })
    .await
}

/// The Continue button: starts exactly one resumed attempt.
#[tauri::command]
pub async fn continue_youtube_run(
    app: tauri::AppHandle,
    request: resume::ContinueYouTubeRunRequest,
) -> Result<resume::ContinueYouTubeRunResponse, YouTubeError> {
    run_youtube_blocking(move || {
        let (Some(live), Some(runtime)) = (
            app.try_state::<Arc<YouTubeLiveHandle>>(),
            app.try_state::<WorkflowRuntime>(),
        ) else {
            return Err(runtime_state_unavailable());
        };
        let outcome =
            resume::continue_run(&runtime, &live, &request.run_id, request.generation);
        let _ = tauri::Emitter::emit(&app, resume::RESUME_EVENT_NAME, ());
        outcome
    })
    .await
}

#[tauri::command]
pub fn open_youtube_download_folder(
    runtime: State<'_, WorkflowRuntime>,
    request: OpenYouTubeDownloadFolderRequest,
) -> Result<OpenYouTubeDownloadFolderResponse, YouTubeError> {
    // Item outcomes do not yet publish absolute/relative media paths for reveal.
    // Prefer the durable run output_root; otherwise open the client fallback
    // outputDir (usually the Start request / preference folder).
    let _ = request.occurrence_id;
    let mut candidate = request.output_dir.trim().to_string();
    if let Some(run_id) = request
        .run_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if let Some(run) = runtime
            .get_run(run_id.to_string())
            .map_err(|error| YouTubeError::new("RUN_LOOKUP_FAILED", error.to_string()))?
        {
            let root = run.output_root.trim();
            if !root.is_empty() {
                candidate = root.to_string();
            }
        }
    }
    if candidate.is_empty() {
        return Err(YouTubeError::new(
            "OUTPUT_DIR_REQUIRED",
            "Choose a download folder before opening files.",
        ));
    }
    let validated = validate_output_root(Path::new(&candidate))?;
    open_folder_in_explorer(validated.path()).map_err(|error| {
        YouTubeError::new("OPEN_FOLDER_FAILED", error)
    })?;
    Ok(OpenYouTubeDownloadFolderResponse {
        path: validated.path().to_string_lossy().into_owned(),
    })
}

const YOUTUBE_HISTORY_DEFAULT_LIMIT: u32 = 100;
const YOUTUBE_HISTORY_MAX_LIMIT: u32 = 500;
const YOUTUBE_HISTORY_ERROR_MAX_CHARS: usize = 500;

fn youtube_history_limit(request: &ListYouTubeHistoryRequest) -> i64 {
    let limit = request
        .limit
        .unwrap_or(YOUTUBE_HISTORY_DEFAULT_LIMIT)
        .clamp(1, YOUTUBE_HISTORY_MAX_LIMIT);
    i64::from(limit)
}

fn bound_youtube_history_error(message: Option<&str>) -> Option<String> {
    let trimmed = message?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(YOUTUBE_HISTORY_ERROR_MAX_CHARS).collect();
    Some(truncated)
}

fn project_youtube_history_entry(
    run: &crate::workflow::domain::types::RunRecord,
) -> YouTubeHistoryEntry {
    // Ignore the executor context, preferences and artifact metadata.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Summary {
        work_items: Vec<Clip>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Clip {
        title: String,
        source_url: String,
    }
    let (title, source_url, video_count) = match serde_json::from_str::<Summary>(&run.request_json)
    {
        Ok(request) => {
            let first = request.work_items.first();
            let title = first
                .map(|item| item.title.trim())
                .filter(|title| !title.is_empty())
                .unwrap_or("YouTube download")
                .to_string();
            let source_url = first
                .map(|item| item.source_url.clone())
                .unwrap_or_default();
            let video_count = request.work_items.len() as u32;
            (title, source_url, video_count)
        }
        Err(_) => ("YouTube download".to_string(), String::new(), 0),
    };
    YouTubeHistoryEntry {
        run_id: run.id.clone(),
        state: run.state.as_str().to_string(),
        title,
        source_url,
        video_count,
        output_dir: run.output_root.clone(),
        created_at: run.created_at,
        completed_at: run.completed_at,
        error_message: bound_youtube_history_error(run.error_message.as_deref()),
    }
}

#[tauri::command]
pub async fn list_youtube_history(
    state: State<'_, YouTubeState>,
    request: ListYouTubeHistoryRequest,
) -> Result<Vec<YouTubeHistoryEntry>, YouTubeError> {
    let path = state.db_path().to_owned();
    run_youtube_blocking(move || history_page(&path, &request)).await
}

fn history_page(
    path: &Path,
    request: &ListYouTubeHistoryRequest,
) -> Result<Vec<YouTubeHistoryEntry>, YouTubeError> {
    use crate::workflow::domain::types::WorkflowType;
    use crate::workflow::infrastructure::sqlite_repository::SqliteWorkflowRepository;

    let reader = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| YouTubeError::new("HISTORY_UNAVAILABLE", error.to_string()))?;
    SqliteWorkflowRepository::terminal_page(
        &reader,
        &WorkflowType::youtube_download(),
        request
            .before
            .as_ref()
            .map(|c| (c.created_at, c.run_id.as_str())),
        youtube_history_limit(request),
        project_youtube_history_entry,
    )
    .map_err(|error| YouTubeError::new("HISTORY_UNAVAILABLE", error.to_string()))
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelYouTubeDiscoveryRequest {
    pub client_operation_id: String,
}

fn get_plan(
    state: &YouTubePlanStore,
    live: &YouTubeLiveHandle,
    scan_plan_id: &str,
) -> Result<YouTubeScanPlan, YouTubeError> {
    get_plan_at(state, live, scan_plan_id, Instant::now())
}

fn get_plan_at(
    state: &YouTubePlanStore,
    live: &YouTubeLiveHandle,
    scan_plan_id: &str,
    now: Instant,
) -> Result<YouTubeScanPlan, YouTubeError> {
    let plan = state
        .plans
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(scan_plan_id, now, &|run_id| live.has_active_run(run_id))
        .ok_or_else(|| YouTubeError::from(YouTubeInternalError::PlanNotFound))?;
    if plan.expires_at <= now {
        return Err(YouTubeError::from(YouTubeInternalError::PlanExpired));
    }
    Ok(plan)
}

fn validate_operation_id(id: &str) -> Result<(), YouTubeError> {
    if id.len() < 8
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(YouTubeError::new(
            "INVALID_OPERATION_ID",
            "operation id is malformed",
        ));
    }
    Ok(())
}

fn validate_submission_id(id: &str) -> Result<(), YouTubeError> {
    validate_operation_id(id)
        .map_err(|_| YouTubeError::new("INVALID_SUBMISSION_ID", "submission id is malformed"))
}

fn submission_fingerprint(request: &StartYouTubeDownloadRequest) -> Result<String, YouTubeError> {
    let encoded = serde_json::to_vec(&(
        &request.scan_plan_id,
        &request.selected_occurrence_ids,
        &request.output_dir,
        &request.mode,
        request.max_height,
        &request.preferred_language,
        &request.fallback_languages,
        request.allow_automatic_captions,
        request.continue_without_transcript,
    ))
    .map_err(|error| YouTubeError::new("MANIFEST_CONTRACT_INVALID", error.to_string()))?;
    Ok(digest_bytes(&encoded))
}

fn fingerprint(
    request: &StartYouTubeDownloadRequest,
    plan: &YouTubeScanPlan,
    helper_digest: &str,
) -> Result<String, YouTubeError> {
    let encoded = serde_json::to_vec(&(
        &plan.source_snapshot_digest,
        &request.selected_occurrence_ids,
        &request.mode,
        FORMAT_POLICY_VERSION,
        effective_max_height(request),
        &request.preferred_language,
        &request.fallback_languages,
        request.allow_automatic_captions,
        request.continue_without_transcript,
        helper_digest,
    ))
    .map_err(|error| YouTubeError::new("MANIFEST_CONTRACT_INVALID", error.to_string()))?;
    Ok(digest_bytes(&encoded))
}

fn fingerprint_item(
    item: &crate::providers::youtube::scan::PlannedYouTubeItem,
    request: &StartYouTubeDownloadRequest,
    selected_transcript: Option<SelectedTranscript>,
    helper_digest: &str,
) -> Result<String, YouTubeError> {
    artifact_fingerprint(&ArtifactFingerprintInput {
        occurrence_id: item.public.occurrence_id.clone(),
        video_id: item.public.video_id.clone(),
        mode: request.mode.clone(),
        format_policy_version: FORMAT_POLICY_VERSION,
        max_height: effective_max_height(request),
        selected_transcript,
        helper_lock_digest: helper_digest.to_string(),
    })
    .map_err(manifest_contract_error)
}

fn selected_transcript(
    item: &crate::providers::youtube::scan::PlannedYouTubeItem,
    request: &StartYouTubeDownloadRequest,
) -> Result<Option<SelectedTranscript>, YouTubeError> {
    if matches!(
        request.mode,
        crate::providers::youtube::models::YouTubeDownloadMode::VideoOnly
    ) {
        return Ok(None);
    }
    let inspection = item.transcript_inspection.as_ref().ok_or_else(|| {
        YouTubeError::new(
            "TRANSCRIPT_INSPECTION_REQUIRED",
            "inspect transcripts for every selected item before starting the download",
        )
    })?;
    if inspection.context.occurrence_id != item.public.occurrence_id
        || inspection.context.video_id != item.public.video_id
        || inspection.context.metadata_digest != item.public.metadata_digest
    {
        return Err(YouTubeError::new(
            "TRANSCRIPT_INSPECTION_STALE",
            "transcript inspection no longer matches the selected item",
        ));
    }
    let excluded = ["live_chat".to_string()];
    let selected = select_transcript(
        &inspection.tracks,
        request.preferred_language.as_deref(),
        &request.fallback_languages,
        request.allow_automatic_captions,
        &excluded,
    );
    if selected.is_none()
        && (!request.continue_without_transcript
            || matches!(
                request.mode,
                crate::providers::youtube::models::YouTubeDownloadMode::TranscriptOnly
            ))
    {
        return Err(YouTubeError::new(
            "TRANSCRIPT_NOT_AVAILABLE",
            "no inspected transcript matches the requested language policy",
        ));
    }
    Ok(selected)
}

fn effective_max_height(request: &StartYouTubeDownloadRequest) -> Option<u16> {
    match &request.mode {
        crate::providers::youtube::models::YouTubeDownloadMode::TranscriptOnly => None,
        _ => request.max_height,
    }
}

fn manifest_contract_error(error: ManifestContractError) -> YouTubeError {
    YouTubeError::new("MANIFEST_CONTRACT_INVALID", error.to_string())
}

fn digest(input: &str) -> String {
    digest_bytes(input.as_bytes())
}

fn digest_bytes(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    format!("{:x}", hasher.finalize())
}

pub(super) fn opaque_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    digest(&format!("{prefix}|{}|{now}|{sequence}", std::process::id()))
}

fn now_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

fn load_youtube_preferences(
    connection: &Connection,
) -> Result<SavedYouTubePreferences, YouTubeError> {
    match get_setting(connection, YOUTUBE_PREFERENCES_KEY)
        .map_err(|error| YouTubeError::new("PREFERENCES_UNAVAILABLE", error.to_string()))?
    {
        Some(record) => serde_json::from_str(&record.value_json).map_err(|error| {
            YouTubeError::new(
                "PREFERENCES_CORRUPT",
                format!("youtube.preferences could not be parsed: {error}"),
            )
        }),
        None => Ok(SavedYouTubePreferences::default()),
    }
}

fn persist_youtube_preferences(
    connection: &Connection,
    preferences: SavedYouTubePreferences,
    updated_at: i64,
) -> Result<SavedYouTubePreferences, YouTubeError> {
    let trimmed = preferences.output_dir.trim();
    if trimmed.is_empty() {
        return Err(YouTubeError::new(
            "OUTPUT_DIR_REQUIRED",
            "Choose a download folder before saving YouTube preferences.",
        ));
    }
    let validated = validate_output_root(Path::new(trimmed))?;
    let saved = SavedYouTubePreferences {
        output_dir: validated.path().to_string_lossy().into_owned(),
    };
    let settings_json = serde_json::to_string(&saved)
        .map_err(|error| YouTubeError::new("PREFERENCES_UNAVAILABLE", error.to_string()))?;
    upsert_setting_json(
        connection,
        YOUTUBE_PREFERENCES_KEY,
        &settings_json,
        updated_at,
    )
    .map_err(|error| YouTubeError::new("PREFERENCES_UNAVAILABLE", error.to_string()))?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::initialize_database;
    use tempfile::tempdir;

    fn preferences_harness() -> (tempfile::TempDir, Connection) {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("linkvault.sqlite3");
        let (connection, _) = initialize_database(&db_path).unwrap();
        (directory, connection)
    }

    #[test]
    fn youtube_preferences_round_trip_through_settings_key() {
        let (directory, connection) = preferences_harness();
        let output = directory.path().join("youtube-out");
        std::fs::create_dir_all(&output).unwrap();

        let saved = persist_youtube_preferences(
            &connection,
            SavedYouTubePreferences {
                output_dir: output.to_string_lossy().into_owned(),
            },
            1_700_000_000,
        )
        .unwrap();

        let loaded = load_youtube_preferences(&connection).unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(loaded.output_dir, output.to_string_lossy());

        let record = get_setting(&connection, YOUTUBE_PREFERENCES_KEY)
            .unwrap()
            .unwrap();
        assert_eq!(record.key, YOUTUBE_PREFERENCES_KEY);
        assert!(record.value_json.contains("\"output_dir\""));
        assert!(!record.value_json.contains("\"outputDir\""));
        assert!(!record.value_json.contains("mode"));
        assert!(!record.value_json.contains("max_height"));
    }

    #[test]
    fn youtube_preferences_reject_empty_and_invalid_output_roots() {
        let (_directory, connection) = preferences_harness();

        let empty = persist_youtube_preferences(
            &connection,
            SavedYouTubePreferences {
                output_dir: "   ".to_string(),
            },
            1,
        );
        assert!(empty.is_err());
        assert_eq!(empty.unwrap_err().code, "OUTPUT_DIR_REQUIRED");

        let missing = persist_youtube_preferences(
            &connection,
            SavedYouTubePreferences {
                output_dir: "C:\\Users\\Public\\DefinitelyMissingYouTubeRoot-xyz".to_string(),
            },
            2,
        );
        assert!(missing.is_err());
        assert_eq!(missing.unwrap_err().code, "OUTPUT_ROOT_INVALID");

        assert!(load_youtube_preferences(&connection)
            .unwrap()
            .output_dir
            .is_empty());
    }

    #[test]
    fn youtube_preferences_default_when_settings_key_missing() {
        let (_directory, connection) = preferences_harness();
        let loaded = load_youtube_preferences(&connection).unwrap();
        assert_eq!(loaded, SavedYouTubePreferences::default());
    }

    fn history_fixture() -> YoutubeDurableRequest {
        YoutubeDurableRequest {
            schema_version: 1,
            start: StartYouTubeDownloadRequest {
                client_submission_id: "sub-1".to_string(),
                scan_plan_id: "plan-1".to_string(),
                selected_occurrence_ids: vec!["occ-1".to_string()],
                output_dir: "C:\\Videos".to_string(),
                mode: crate::providers::youtube::models::YouTubeDownloadMode::VideoOnly,
                max_height: Some(1080),
                preferred_language: None,
                fallback_languages: vec![],
                allow_automatic_captions: true,
                continue_without_transcript: true,
            },
            work_items: vec![TransientWorkItem {
                occurrence_id: "occ-1".to_string(),
                artifact_fingerprint: "fp".to_string(),
                video_id: "vid-1".to_string(),
                ordinal: 1,
                title: "Sample clip".to_string(),
                source_url: "https://www.youtube.com/watch?v=vid-1".to_string(),
            }],
            context: YouTubeExecutorContext {
                source_snapshot_digest: "a".repeat(64),
                playlist_id: None,
                helper_lock_digest: "b".repeat(64),
                items: vec![],
            },
            plan_fingerprint: "plan-fp".to_string(),
            client_submission_id: "sub-1".to_string(),
        }
    }

    fn history_fixture_db(count: usize, items: usize) -> (tempfile::TempDir, PathBuf) {
        use crate::app::database::initialize_database;
        use crate::workflow::domain::types::WorkflowType;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let (mut db, _) = initialize_database(&path).unwrap();
        let mut fixture = history_fixture();
        fixture.work_items = vec![fixture.work_items[0].clone(); items];
        let json = serde_json::to_string(&fixture).unwrap();
        let tx = db.transaction().unwrap();
        for i in 0..count {
            tx.execute(
                "INSERT INTO workflow_runs
                  (id, workflow_type, provider, state, request_json, output_root, created_at, updated_at)
                  VALUES (?1, ?2, 'youtube', 'succeeded', ?3, 'out', ?4, ?4)",
                rusqlite::params![format!("run-{i:04}"), WorkflowType::youtube_download().as_str(), json, i / 2],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        drop(db);
        (dir, path)
    }

    #[test]
    #[ignore = "local history timing fixture"]
    fn youtube_perf_history() {
        let (_dir, path) = history_fixture_db(1000, 50);
        let request = ListYouTubeHistoryRequest {
            limit: Some(100),
            before: None,
        };
        let mut samples = Vec::new();
        for _ in 0..12 {
            let start = Instant::now();
            let page = history_page(&path, &request).unwrap();
            samples.push(start.elapsed().as_micros());
            assert_eq!(page.len(), 100);
            assert!(page.iter().all(|row| row.video_count == 50));
        }
        samples.remove(0);
        samples.sort_unstable();
        println!(
            "history 100 of 1000 x 50 items median {} us, samples {samples:?}",
            samples[5]
        );
    }

    #[test]
    fn history_filters_before_limiting_and_seeks_across_timestamp_ties() {
        use crate::providers::youtube::models::YouTubeHistoryCursor;

        let (_dir, path) = history_fixture_db(8, 2);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "UPDATE workflow_runs SET state = 'running' WHERE id = 'run-0007';
             UPDATE workflow_runs SET workflow_type = 'other' WHERE id = 'run-0006';
             UPDATE workflow_runs SET state = 'failed', request_json = '{' WHERE id = 'run-0004';
             UPDATE workflow_runs SET state = 'cancelled' WHERE id = 'run-0003';
             UPDATE workflow_runs SET state = 'succeeded_with_warnings' WHERE id = 'run-0002';",
        )
        .unwrap();
        let mut request = ListYouTubeHistoryRequest {
            limit: Some(3),
            before: None,
        };
        let first = history_page(&path, &request).unwrap();
        assert_eq!(first.len(), 3);
        assert_eq!(first[0].run_id, "run-0005");
        assert_eq!(first[1].title, "YouTube download");
        assert_eq!(first[2].run_id, "run-0003");
        // Newly finished work above the cursor must not repeat any rows.
        db.execute(
            "UPDATE workflow_runs SET state = 'succeeded' WHERE id = 'run-0007'",
            [],
        )
        .unwrap();
        request.before = Some(YouTubeHistoryCursor {
            created_at: first[2].created_at,
            run_id: first[2].run_id.clone(),
        });
        let next = history_page(&path, &request).unwrap();
        assert_eq!(
            next.iter()
                .map(|entry| entry.run_id.as_str())
                .collect::<Vec<_>>(),
            ["run-0002", "run-0001", "run-0000"]
        );
        assert!(next.iter().all(|entry| entry.video_count == 2));
    }

    #[test]
    fn youtube_history_projects_terminal_runs_and_falls_back_on_bad_json() {
        use crate::workflow::domain::state::RunState;
        use crate::workflow::domain::types::{RunRecord, WorkflowType};

        let durable = history_fixture();
        let request_json = serde_json::to_string(&durable).unwrap();

        let succeeded = RunRecord {
            id: "run-ok".to_string(),
            workflow_type: WorkflowType::youtube_download(),
            provider: "youtube".to_string(),
            state: RunState::Succeeded,
            legacy_origin: None,
            legacy_id: None,
            request_json: request_json.clone(),
            output_root: "C:\\Videos\\out".to_string(),
            error_message: None,
            created_at: 100,
            updated_at: 200,
            completed_at: Some(200),
        };
        let running = RunRecord {
            id: "run-live".to_string(),
            workflow_type: WorkflowType::youtube_download(),
            provider: "youtube".to_string(),
            state: RunState::Running,
            legacy_origin: None,
            legacy_id: None,
            request_json: request_json.clone(),
            output_root: "C:\\Videos\\out".to_string(),
            error_message: None,
            created_at: 100,
            updated_at: 150,
            completed_at: None,
        };
        let failed_corrupt = RunRecord {
            id: "run-bad".to_string(),
            workflow_type: WorkflowType::youtube_download(),
            provider: "youtube".to_string(),
            state: RunState::Failed,
            legacy_origin: None,
            legacy_id: None,
            request_json: "{not-json".to_string(),
            output_root: "C:\\Videos\\broken".to_string(),
            error_message: Some("x".repeat(600)),
            created_at: 50,
            updated_at: 60,
            completed_at: Some(60),
        };

        let projected: Vec<_> = [succeeded, running, failed_corrupt]
            .into_iter()
            .filter(|run| run.state.is_terminal())
            .map(|run| project_youtube_history_entry(&run))
            .collect();

        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].run_id, "run-ok");
        assert_eq!(projected[0].state, "succeeded");
        assert_eq!(projected[0].title, "Sample clip");
        assert_eq!(
            projected[0].source_url,
            "https://www.youtube.com/watch?v=vid-1"
        );
        assert_eq!(projected[0].video_count, 1);
        assert_eq!(projected[0].output_dir, "C:\\Videos\\out");

        assert_eq!(projected[1].run_id, "run-bad");
        assert_eq!(projected[1].title, "YouTube download");
        assert_eq!(projected[1].source_url, "");
        assert_eq!(projected[1].video_count, 0);
        let error = projected[1].error_message.as_deref().unwrap();
        assert_eq!(error.chars().count(), YOUTUBE_HISTORY_ERROR_MAX_CHARS);

        assert_eq!(
            youtube_history_limit(&ListYouTubeHistoryRequest { limit: None, before: None }),
            i64::from(YOUTUBE_HISTORY_DEFAULT_LIMIT)
        );
        assert_eq!(
            youtube_history_limit(&ListYouTubeHistoryRequest {
                limit: Some(9_999),
                before: None,
            }),
            i64::from(YOUTUBE_HISTORY_MAX_LIMIT)
        );
    }

    #[test]
    fn helper_status_is_ready_only_when_the_start_path_digest_contract_passes() {
        let ready = helper_status_response(
            Ok(HelperIdentity {
                digest: "a".repeat(64),
            }),
            || unreachable!("install probe must not run when identity resolved"),
        );
        assert_eq!(ready.status, YouTubeHelperBackendStatus::Ready);
        assert_eq!(ready.code, None);
    }

    #[test]
    fn helper_status_blocks_a_digest_the_start_path_would_reject() {
        // Regression: v0.2.28 reported ready for `media-toolchain:<version>`.
        let blocked = helper_status_response(
            Ok(HelperIdentity {
                digest: "media-toolchain:2026.10.1".to_string(),
            }),
            || unreachable!("install probe must not run when identity resolved"),
        );
        assert_eq!(blocked.status, YouTubeHelperBackendStatus::Blocked);
        assert_eq!(blocked.code.as_deref(), Some("HELPER_INTEGRITY_FAILED"));
    }

    #[test]
    fn helper_status_reports_missing_when_no_managed_install_exists() {
        let missing =
            helper_status_response(Err(ManagedProcessError::Integrity("absent".into())), || {
                false
            });
        assert_eq!(missing.code.as_deref(), Some("HELPER_MISSING"));
        assert!(missing.message.contains("one-time"));
    }

    #[test]
    fn helper_status_reports_integrity_failure_when_an_install_exists() {
        let failed =
            helper_status_response(Err(ManagedProcessError::Integrity("bad".into())), || true);
        assert_eq!(failed.code.as_deref(), Some("HELPER_INTEGRITY_FAILED"));
    }

    #[test]
    fn blocking_command_work_runs_off_the_calling_thread() {
        let caller = std::thread::current().id();
        let worker = tauri::async_runtime::block_on(run_youtube_blocking(move || {
            Ok(std::thread::current().id())
        }))
        .unwrap();
        assert_ne!(caller, worker);
    }

    #[test]
    fn blocking_command_task_failure_maps_to_a_public_error() {
        let error = tauri::async_runtime::block_on(run_youtube_blocking::<(), _>(|| {
            panic!("simulated worker panic")
        }))
        .unwrap_err();
        assert_eq!(error.code, "TASK_FAILED");
        assert!(error.message.contains("YouTube background task failed"));
    }

    #[test]
    fn blocking_command_bodies_keep_their_error_shapes() {
        let live = YouTubeLiveHandle::default();
        let store = YouTubePlanStore::default();
        let scan = scan_youtube_source_blocking(
            &live,
            &store,
            ScanYouTubeSourceRequest {
                client_operation_id: "bad".to_string(),
                url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".to_string(),
                playlist_mode: None,
            },
        )
        .unwrap_err();
        assert_eq!(scan.code, "INVALID_OPERATION_ID");
    }

    #[test]
    fn helper_start_error_reports_missing_when_no_managed_install_exists() {
        let error = helper_start_error(ManagedProcessError::Integrity("absent".into()), || false);
        assert_eq!(error.code, "HELPER_MISSING");
        assert_eq!(error.message, HELPER_MISSING_MESSAGE);
    }

    #[test]
    fn helper_start_error_reports_the_bare_integrity_reason_when_an_install_exists() {
        let error = helper_start_error(ManagedProcessError::Integrity("bad hash".into()), || true);
        assert_eq!(error.code, "HELPER_INTEGRITY_FAILED");
        assert_eq!(error.message, "bad hash");
        assert!(!error.message.contains("helper integrity validation failed"));
    }

    #[test]
    fn helper_start_error_does_not_blame_the_install_for_non_integrity_failures() {
        let error = helper_start_error(ManagedProcessError::UnsupportedPlatform, || {
            unreachable!("install probe is only for integrity failures")
        });
        assert_eq!(error.code, "HELPER_FAILED");
    }

    mod stored_inspection {
        use super::*;
        use crate::providers::youtube::models::{YouTubeTranscriptSource, YouTubeTranscriptTrack};
        use crate::providers::youtube::scan::{parse_scan_plan, validate_url};
        use crate::providers::youtube::transcript_inspection::parse_transcript_tracks;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const VIDEO: &str = r#"{"id":"abc123_XY","title":"Video","availability":"public","subtitles":{"en":[{"ext":"vtt","name":"English"}]},"automatic_captions":{"de":[{"ext":"vtt"}]}}"#;
        const FLAT_PLAYLIST: &str = r#"{"id":"PL_12345","title":"List","entries":[{"id":"abc123_XY","title":"A","availability":"public"},{"id":"def456_ZZ","title":"B","availability":"public"}]}"#;

        fn store_with(url: &str, payload: &str) -> (YouTubePlanStore, YouTubeScanPlan) {
            let plan = parse_scan_plan(validate_url(url, None).unwrap(), payload).unwrap();
            let store = YouTubePlanStore::default();
            store
                .plans
                .lock()
                .unwrap()
                .insert(plan.clone(), Instant::now(), &|_| false);
            (store, plan)
        }

        fn request(plan: &YouTubeScanPlan, operation: &str) -> InspectYouTubeTranscriptsRequest {
            InspectYouTubeTranscriptsRequest {
                client_operation_id: operation.to_string(),
                scan_plan_id: plan.response.scan_plan_id.clone(),
                occurrence_ids: plan
                    .items
                    .iter()
                    .map(|item| item.public.occurrence_id.clone())
                    .collect(),
            }
        }

        fn fake_tracks(occurrence_id: &str) -> Vec<YouTubeTranscriptTrack> {
            parse_transcript_tracks(
                occurrence_id,
                r#"{"subtitles":{"it":[{"ext":"vtt","name":"Italian"}]}}"#,
            )
            .unwrap()
        }

        #[test]
        fn stored_scan_data_answers_without_launching_a_helper_or_taking_the_slot() {
            let (store, plan) = store_with("https://www.youtube.com/watch?v=abc123_XY", VIDEO);
            let live = YouTubeLiveHandle::default();
            // Another discovery already owns the single slot: a launch would be
            // refused with RUNTIME_BUSY, a stored answer must not care.
            let _busy = live
                .begin_discovery("busy-operation-01".to_string())
                .unwrap();
            let launches = AtomicUsize::new(0);
            let response = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-01"),
                &|_, _| {
                    launches.fetch_add(1, Ordering::SeqCst);
                    Err(YouTubeInternalError::Helper("must not launch".to_string()))
                },
            )
            .unwrap();
            assert_eq!(launches.load(Ordering::SeqCst), 0);
            assert_eq!(response.occurrences.len(), 1);
            // Identical to what a dedicated inspection computes from the same JSON.
            let occurrence_id = &plan.items[0].public.occurrence_id;
            assert_eq!(
                response.occurrences[0].tracks,
                parse_transcript_tracks(occurrence_id, VIDEO).unwrap()
            );
            assert_eq!(response.occurrences[0].tracks.len(), 2);
            assert!(response.occurrences[0]
                .tracks
                .iter()
                .any(|track| track.source == YouTubeTranscriptSource::Automatic));
        }

        #[test]
        fn stored_scan_data_leaves_the_slot_free_for_the_next_discovery() {
            let (store, plan) = store_with("https://www.youtube.com/watch?v=abc123_XY", VIDEO);
            let live = YouTubeLiveHandle::default();
            inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-02"),
                &|_, _| Err(YouTubeInternalError::Helper("must not launch".to_string())),
            )
            .unwrap();
            assert!(live
                .begin_discovery("next-operation-02".to_string())
                .is_ok());
        }

        fn flat_playlist(count: usize) -> (YouTubePlanStore, YouTubeScanPlan) {
            let entries: Vec<_> = (0..count)
                .map(|i| serde_json::json!({"id": format!("vid{i:08}"), "title": "Clip", "availability": "public"}))
                .collect();
            let payload =
                serde_json::json!({"id": "PL_12345", "title": "List", "entries": entries});
            store_with(
                "https://www.youtube.com/playlist?list=PL_12345",
                &payload.to_string(),
            )
        }

        fn fake_result(item: &PlannedYouTubeItem) -> TranscriptInspectionResult {
            TranscriptInspectionResult {
                occurrence_id: item.public.occurrence_id.clone(),
                video_id: item.public.video_id.clone(),
                tracks: fake_tracks(&item.public.occurrence_id),
            }
        }

        #[test]
        fn concurrent_misses_keep_request_order_and_share_the_discovery_slot() {
            let (store, plan) = flat_playlist(8);
            let live = YouTubeLiveHandle::default();
            let mut req = request(&plan, "inspect-overlap");
            req.occurrence_ids.reverse();
            let expected = req.occurrence_ids.clone();
            let active = AtomicUsize::new(0);
            let peak = AtomicUsize::new(0);
            let (send, receive) = std::sync::mpsc::channel();
            let receive = Mutex::new(receive);
            let response = inspect_youtube_transcripts_with(&live, &store, req, &|item, _| {
                peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                // Hold the first lookup until the second has returned and
                // another slot has been claimed. A sequential loop times out.
                if item.public.occurrence_id == expected[0] {
                    receive
                        .lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    assert!(live.begin_discovery("busy-overlap".into()).is_err());
                    assert!(live.try_caption_permit().is_err());
                } else if item.public.occurrence_id == expected[2] {
                    send.send(()).unwrap();
                }
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(fake_result(item))
            })
            .unwrap();
            assert_eq!(peak.load(Ordering::SeqCst), 2);
            assert_eq!(active.load(Ordering::SeqCst), 0);
            assert_eq!(
                response
                    .occurrences
                    .iter()
                    .map(|r| &r.occurrence_id)
                    .collect::<Vec<_>>(),
                expected.iter().collect::<Vec<_>>()
            );
            assert!(live.begin_discovery("after-overlap".into()).is_ok());
        }

        #[test]
        fn concurrent_failures_stop_new_lookups_and_report_the_first_requested_error() {
            let (store, plan) = flat_playlist(8);
            let live = YouTubeLiveHandle::default();
            let calls = AtomicUsize::new(0);
            let mut req = request(&plan, "inspect-two-errors");
            req.occurrence_ids.reverse();
            let first = req.occurrence_ids[0].clone();
            let (send, receive) = std::sync::mpsc::channel();
            let receive = Mutex::new(receive);
            let error = inspect_youtube_transcripts_with(&live, &store, req, &|item, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                if item.public.occurrence_id == first {
                    receive
                        .lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    Err(YouTubeInternalError::HelperTemp("first".into()))
                } else {
                    send.send(()).unwrap();
                    Err(YouTubeInternalError::Helper("second".into()))
                }
            })
            .unwrap_err();
            assert_eq!(error.code, "HELPER_TEMP_ROOT_INVALID");
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }

        #[test]
        fn cancel_stops_pending_lookups_and_drains_both_workers() {
            let (store, plan) = flat_playlist(8);
            let live = YouTubeLiveHandle::default();
            let calls = AtomicUsize::new(0);
            let (send, receive) = std::sync::mpsc::channel();
            let receive = Mutex::new(receive);
            let err = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "cancel-in-flight"),
                &|item, operation| {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        receive
                            .lock()
                            .unwrap()
                            .recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                        assert!(operation.cancellation_requested());
                        Err(YouTubeInternalError::InvalidRequest("cancelled".into()))
                    } else {
                        live.cancel_discovery("cancel-in-flight").unwrap();
                        send.send(()).unwrap();
                        Ok(fake_result(item))
                    }
                },
            )
            .unwrap_err();
            assert_eq!(err.code, "DISCOVERY_CANCELLED");
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            {
                let _first = live.try_caption_permit().unwrap();
                let _second = live.try_caption_permit().unwrap();
                assert!(live.try_caption_permit().is_err());
            }
            let retry = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "retry-after-cancel"),
                &|item, _| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(fake_result(item))
                },
            )
            .unwrap();
            assert_eq!(retry.occurrences.len(), 8);
            assert_eq!(calls.load(Ordering::SeqCst), 9);
        }

        #[test]
        #[ignore = "paired synthetic helper latency benchmark"]
        fn youtube_paired_transcript_misses() {
            let mut samples = [Vec::new(), Vec::new()];
            for round in 0..8 {
                for parallel in [round % 2 == 0, round % 2 != 0] {
                    let (store, plan) = flat_playlist(20);
                    let live = YouTubeLiveHandle::default();
                    let calls = AtomicUsize::new(0);
                    // Reserve one of the two runtime permits to reproduce
                    // sequential lookup through the same command path.
                    let _reserved = (!parallel).then(|| live.try_caption_permit().unwrap());
                    let req = request(&plan, "bench-cold");
                    let start = Instant::now();
                    let cold = inspect_youtube_transcripts_with(&live, &store, req, &|item, _| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        Ok(fake_result(item))
                    })
                    .unwrap();
                    let elapsed = start.elapsed().as_micros();
                    if round != 0 {
                        samples[usize::from(parallel)].push(elapsed);
                    }
                    assert_eq!(calls.load(Ordering::SeqCst), 20);
                    let warm = inspect_youtube_transcripts_with(
                        &live,
                        &store,
                        request(&plan, "bench-replay"),
                        &|_, _| panic!("cache miss on replay"),
                    )
                    .unwrap();
                    assert_eq!(cold.occurrences, warm.occurrences);
                }
            }
            for (parallel, mut times) in samples.into_iter().enumerate() {
                times.sort_unstable();
                println!(
                    "parallel={parallel} median_us={} samples={times:?}",
                    times[3]
                );
            }
        }

        #[test]
        fn youtube_perf_caption_retry() {
            let (store, plan) = flat_playlist(100);
            let live = YouTubeLiveHandle::default();
            let launches = AtomicUsize::new(0);
            let launcher = |item: &PlannedYouTubeItem, _: &DiscoveryOperation| {
                if launches.fetch_add(1, Ordering::SeqCst) == 89 {
                    return Err(YouTubeInternalError::Helper("transient failure".into()));
                }
                Ok(fake_result(item))
            };
            let inspect = |operation| {
                inspect_youtube_transcripts_with(
                    &live,
                    &store,
                    request(&plan, operation),
                    &launcher,
                )
            };
            assert_eq!(
                inspect("retry-attempt-01").unwrap_err().code,
                "HELPER_FAILED"
            );
            let retry = inspect("retry-attempt-02").unwrap();
            assert_eq!(retry.occurrences.len(), 100);
            assert_eq!(
                inspect("retry-attempt-03").unwrap().occurrences,
                retry.occurrences
            );
            assert_eq!(launches.load(Ordering::SeqCst), 101);
            println!(
                "caption launches with failure at 90 of 100, retry, replay = {}",
                launches.load(Ordering::SeqCst)
            );
        }

        #[test]
        fn cancellation_keeps_only_completed_lookups_in_request_order() {
            let (store, plan) = store_with(
                "https://www.youtube.com/playlist?list=PL_12345",
                FLAT_PLAYLIST,
            );
            let live = YouTubeLiveHandle::default();
            let launches = AtomicUsize::new(0);
            let launcher = |item: &PlannedYouTubeItem, operation: &DiscoveryOperation| {
                if launches.fetch_add(1, Ordering::SeqCst) == 0 {
                    operation.request_cancel();
                }
                Ok(fake_result(item))
            };
            // With one permit the first completion must prevent the next launch.
            let _reserved = live.try_caption_permit().unwrap();
            let mut req = request(&plan, "inspect-cancel");
            req.occurrence_ids.reverse();
            let err = inspect_youtube_transcripts_with(&live, &store, req, &launcher).unwrap_err();
            assert_eq!(err.code, "DISCOVERY_CANCELLED");
            assert_eq!(launches.load(Ordering::SeqCst), 1);
            let result = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-retry"),
                &launcher,
            )
            .unwrap();
            assert_eq!(launches.load(Ordering::SeqCst), 2);
            assert_eq!(result.occurrences.len(), 2);
            for (answer, item) in result.occurrences.iter().zip(&plan.items) {
                assert_eq!(answer.occurrence_id, item.public.occurrence_id);
                assert_eq!(answer.tracks, fake_tracks(&answer.occurrence_id));
            }
        }

        #[test]
        fn occurrences_without_stored_data_fall_back_to_a_launch_once() {
            let (store, plan) = store_with(
                "https://www.youtube.com/playlist?list=PL_12345",
                FLAT_PLAYLIST,
            );
            let live = YouTubeLiveHandle::default();
            let launches = AtomicUsize::new(0);
            let launcher = |item: &PlannedYouTubeItem, _: &DiscoveryOperation| {
                launches.fetch_add(1, Ordering::SeqCst);
                Ok(fake_result(item))
            };
            let first = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-03"),
                &launcher,
            )
            .unwrap();
            assert_eq!(launches.load(Ordering::SeqCst), 2);
            assert_eq!(first.occurrences.len(), 2);
            assert_eq!(first.occurrences[0].tracks[0].language_tag, "it");

            // The launched answers are stored on the plan, so a repeat is instant.
            let second = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-04"),
                &launcher,
            )
            .unwrap();
            assert_eq!(launches.load(Ordering::SeqCst), 2);
            assert_eq!(second.occurrences, first.occurrences);
        }

        #[test]
        fn a_launch_is_still_refused_while_another_discovery_holds_the_slot() {
            let (store, plan) = store_with(
                "https://www.youtube.com/playlist?list=PL_12345",
                FLAT_PLAYLIST,
            );
            let live = YouTubeLiveHandle::default();
            let _busy = live
                .begin_discovery("busy-operation-05".to_string())
                .unwrap();
            let launches = AtomicUsize::new(0);
            let error = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-05"),
                &|_, _| {
                    launches.fetch_add(1, Ordering::SeqCst);
                    Err(YouTubeInternalError::Helper("must not launch".to_string()))
                },
            )
            .unwrap_err();
            assert_eq!(error.code, "RUNTIME_BUSY");
            assert_eq!(launches.load(Ordering::SeqCst), 0);
        }

        #[test]
        fn a_mixed_request_launches_only_for_the_occurrences_without_stored_data() {
            let (store, plan) = store_with(
                "https://www.youtube.com/playlist?list=PL_12345",
                FLAT_PLAYLIST,
            );
            let live = YouTubeLiveHandle::default();
            // Store the first occurrence as an earlier inspection would have.
            let first = &plan.items[0];
            store
                .plans
                .lock()
                .unwrap()
                .apply_transcript_inspection(
                    &plan.response.scan_plan_id,
                    0,
                    into_plan_inspection(
                        TranscriptInspectionResult {
                            occurrence_id: first.public.occurrence_id.clone(),
                            video_id: first.public.video_id.clone(),
                            tracks: fake_tracks(&first.public.occurrence_id),
                        },
                        &plan.source_snapshot_digest,
                        &first.public.metadata_digest,
                    ),
                )
                .unwrap();
            let launched = Mutex::new(Vec::new());
            let response = inspect_youtube_transcripts_with(
                &live,
                &store,
                request(&plan, "inspect-operation-06"),
                &|item, _| {
                    launched.lock().unwrap().push(item.public.video_id.clone());
                    Ok(TranscriptInspectionResult {
                        occurrence_id: item.public.occurrence_id.clone(),
                        video_id: item.public.video_id.clone(),
                        tracks: Vec::new(),
                    })
                },
            )
            .unwrap();
            assert_eq!(*launched.lock().unwrap(), vec!["def456_ZZ".to_string()]);
            assert_eq!(response.occurrences.len(), 2);
            assert_eq!(response.occurrences[0].tracks.len(), 1);
            assert!(response.occurrences[1].tracks.is_empty());
        }
    }

    mod start_revalidation {
        use super::*;
        use crate::providers::youtube::scan::{
            parse_scan_plan, validate_url, START_REVALIDATION_FRESH_FOR,
        };
        use std::cell::Cell;
        use std::time::Duration;

        const PLAYLIST: &str = r#"{"id":"PL_12345","title":"List","entries":[{"id":"abc123_XY","title":"A","availability":"public"},{"id":"def456_ZZ","title":"B","availability":"public"}]}"#;

        fn plan() -> YouTubeScanPlan {
            parse_scan_plan(
                validate_url("https://www.youtube.com/playlist?list=PL_12345", None).unwrap(),
                PLAYLIST,
            )
            .unwrap()
        }

        fn selection(plan: &YouTubeScanPlan) -> Vec<String> {
            // Reverse order: the start keeps the request's order.
            plan.items
                .iter()
                .rev()
                .map(|item| item.public.occurrence_id.clone())
                .collect()
        }

        #[test]
        fn a_plan_scanned_just_under_ten_minutes_ago_starts_without_launching_discovery() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let launches = Cell::new(0);
            let now = plan.scanned_at + START_REVALIDATION_FRESH_FOR - Duration::from_secs(1);
            let (items, guard) = selected_items_for_start(
                &live,
                &plan,
                &selection(&plan),
                now,
                &|_, _, _| {
                    launches.set(launches.get() + 1);
                    Err(YouTubeInternalError::Helper("must not launch".to_string()))
                },
            )
            .unwrap();
            assert_eq!(launches.get(), 0);
            assert_eq!(
                items
                    .iter()
                    .map(|item| item.public.video_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["def456_ZZ", "abc123_XY"]
            );
            // The slot stays held until the run is attached, so no discovery
            // can begin in between.
            assert_eq!(
                live.begin_discovery("other-operation-11".to_string())
                    .map(|_| ())
                    .unwrap_err()
                    .to_string(),
                crate::app::managed_process::TransientRuntimeError::Busy.to_string()
            );
            drop(guard);
        }

        #[test]
        fn a_fresh_start_while_a_discovery_is_running_is_busy_then_succeeds_once_it_ends() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let now = plan.scanned_at;
            let launcher = |_: &YouTubeScanPlan, _: &[String], _: &DiscoveryOperation| {
                Err(YouTubeInternalError::Helper("must not launch".to_string()))
            };
            let busy = live
                .begin_discovery("busy-operation-11".to_string())
                .unwrap();
            let error = selected_items_for_start(&live, &plan, &selection(&plan), now, &launcher)
                .map(|_| ())
                .unwrap_err();
            assert_eq!(error.code, "RUNTIME_BUSY");
            drop(busy);
            let (items, _guard) =
                selected_items_for_start(&live, &plan, &selection(&plan), now, &launcher).unwrap();
            assert_eq!(items.len(), 2);
        }

        #[test]
        fn a_fresh_start_is_refused_while_a_download_is_active() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            live.attach_run(
                "run-active-01".to_string(),
                "submission-active-01".to_string(),
                "fingerprint".to_string(),
                &[],
            )
            .unwrap();
            let error = selected_items_for_start(
                &live,
                &plan,
                &selection(&plan),
                plan.scanned_at,
                &|_, _, _| Ok(Vec::new()),
            )
            .map(|_| ())
            .unwrap_err();
            assert_eq!(error.code, "RUNTIME_BUSY");
        }

        #[test]
        fn a_plan_scanned_ten_minutes_ago_or_more_still_revalidates() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let launches = Cell::new(0);
            let now = plan.scanned_at + START_REVALIDATION_FRESH_FOR;
            let (items, guard) = selected_items_for_start(
                &live,
                &plan,
                &selection(&plan),
                now,
                &|plan, selected, _| {
                    launches.set(launches.get() + 1);
                    Ok(selected
                        .iter()
                        .filter_map(|id| {
                            plan.items
                                .iter()
                                .find(|item| &item.public.occurrence_id == id)
                                .cloned()
                        })
                        .collect())
                },
            )
            .unwrap();
            assert_eq!(launches.get(), 1);
            assert_eq!(items.len(), 2);
            // The revalidation holds the discovery slot until the guard drops.
            assert_eq!(
                live.begin_discovery("other-operation-12".to_string())
                    .map(|_| ())
                    .unwrap_err()
                    .to_string(),
                crate::app::managed_process::TransientRuntimeError::Busy.to_string()
            );
            drop(guard);
            assert!(live
                .begin_discovery("other-operation-13".to_string())
                .is_ok());
        }

        #[test]
        fn a_stale_plan_whose_video_changed_fails_the_start_visibly() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let now = plan.scanned_at + START_REVALIDATION_FRESH_FOR + Duration::from_secs(1);
            let error = selected_items_for_start(
                &live,
                &plan,
                &selection(&plan),
                now,
                &|_, _, _| Err(YouTubeInternalError::ScanPlanStale),
            )
            .map(|_| ())
            .unwrap_err();
            assert_eq!(error.code, "SCAN_PLAN_STALE");
            // The failed start releases the slot.
            assert!(live
                .begin_discovery("other-operation-14".to_string())
                .is_ok());
        }

        #[test]
        fn a_stale_plan_still_needs_the_discovery_slot() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let _busy = live
                .begin_discovery("busy-operation-15".to_string())
                .unwrap();
            let now = plan.scanned_at + START_REVALIDATION_FRESH_FOR;
            let error = selected_items_for_start(
                &live,
                &plan,
                &selection(&plan),
                now,
                &|_, _, _| Ok(Vec::new()),
            )
            .map(|_| ())
            .unwrap_err();
            assert_eq!(error.code, "RUNTIME_BUSY");
        }

        #[test]
        fn the_fresh_path_keeps_the_selection_rules() {
            let plan = plan();
            let live = YouTubeLiveHandle::default();
            let now = plan.scanned_at;
            let launcher = |_: &YouTubeScanPlan, _: &[String], _: &DiscoveryOperation| {
                Err(YouTubeInternalError::Helper("must not launch".to_string()))
            };
            let first = plan.items[0].public.occurrence_id.clone();
            let code = |ids: Vec<String>| {
                selected_items_for_start(&live, &plan, &ids, now, &launcher)
                    .map(|_| ())
                    .unwrap_err()
                    .code
            };
            assert_eq!(code(Vec::new()), "EMPTY_SELECTION");
            assert_eq!(code(vec![first.clone(), first]), "DUPLICATE_OCCURRENCE");
            assert_eq!(code(vec!["nope".to_string()]), "UNKNOWN_OCCURRENCE");

            // A scanned-unavailable occurrence cannot be started from the plan either.
            let private = parse_scan_plan(
                validate_url("https://www.youtube.com/playlist?list=PL_12345", None).unwrap(),
                r#"{"id":"PL_12345","entries":[{"id":"abc123_XY","title":"A","availability":"private"}]}"#,
            )
            .unwrap();
            let unavailable = selected_items_for_start(
                &live,
                &private,
                &[private.items[0].public.occurrence_id.clone()],
                private.scanned_at,
                &launcher,
            )
            .map(|_| ())
            .unwrap_err();
            assert_eq!(unavailable.code, "SCAN_PLAN_STALE");
        }
    }

    mod plan_pinning {
        use super::*;
        use crate::providers::youtube::scan::{parse_scan_plan, validate_url, PLAN_TTL};
        use std::time::Duration;

        const PLAYLIST: &str = r#"{"id":"PL_12345","title":"List","entries":[{"id":"abc123_XY","title":"A","availability":"public"}]}"#;
        const MIN: Duration = Duration::from_secs(60);

        fn plan() -> YouTubeScanPlan {
            parse_scan_plan(
                validate_url("https://www.youtube.com/playlist?list=PL_12345", None).unwrap(),
                PLAYLIST,
            )
            .unwrap()
        }

        fn insert(store: &YouTubePlanStore, live: &YouTubeLiveHandle, plan: &YouTubeScanPlan, now: Instant) {
            store
                .plans
                .lock()
                .unwrap()
                .insert(plan.clone(), now, &|run| live.has_active_run(run));
        }

        fn start_run(live: &YouTubeLiveHandle, store: &YouTubePlanStore, plan: &YouTubeScanPlan, run: &str) {
            live.attach_run(run.to_string(), format!("submission-{run}"), "fingerprint".to_string(), &[])
                .unwrap();
            store.plans.lock().unwrap().pin(&plan.response.scan_plan_id, run);
        }

        fn code(result: Result<YouTubeScanPlan, YouTubeError>) -> String {
            result.map(|_| "ok".to_string()).unwrap_or_else(|error| error.code)
        }

        #[test]
        fn an_unpinned_plan_expires_after_the_ttl_and_is_evicted_under_pressure() {
            let store = YouTubePlanStore::default();
            let live = YouTubeLiveHandle::default();
            let first = plan();
            let id = first.response.scan_plan_id.clone();
            insert(&store, &live, &first, first.scanned_at);
            assert_eq!(code(get_plan_at(&store, &live, &id, first.scanned_at + PLAN_TTL - MIN)), "ok");
            assert_eq!(
                code(get_plan_at(&store, &live, &id, first.scanned_at + PLAN_TTL + MIN)),
                "SCAN_PLAN_NOT_FOUND"
            );

            let victim = plan();
            let victim_id = victim.response.scan_plan_id.clone();
            insert(&store, &live, &victim, victim.scanned_at);
            for _ in 0..MAX_SCAN_PLANS {
                let other = plan();
                insert(&store, &live, &other, other.scanned_at);
            }
            assert_eq!(code(get_plan_at(&store, &live, &victim_id, victim.scanned_at)), "SCAN_PLAN_NOT_FOUND");
        }

        #[test]
        fn a_plan_used_by_an_active_run_outlives_the_ttl_and_lru_pressure() {
            let store = YouTubePlanStore::default();
            let live = YouTubeLiveHandle::default();
            let scanned = plan();
            let id = scanned.response.scan_plan_id.clone();
            insert(&store, &live, &scanned, scanned.scanned_at);
            start_run(&live, &store, &scanned, "run-batch-1");

            // Batch 1 runs for 45 minutes, longer than the 30-minute TTL.
            let during = scanned.scanned_at + 45 * MIN;
            assert_eq!(code(get_plan_at(&store, &live, &id, during)), "ok");

            // Newer scans fill the cache well past its capacity; the pinned plan stays.
            for _ in 0..(MAX_SCAN_PLANS * 2) {
                let other = plan();
                insert(&store, &live, &other, during);
            }
            assert_eq!(code(get_plan_at(&store, &live, &id, during + 10 * MIN)), "ok");
            let held = store.plans.lock().unwrap().plans.len();
            assert!(held <= MAX_SCAN_PLANS + 1, "cache grew to {held}");
        }

        #[test]
        fn a_finished_runs_plan_gets_a_fresh_ttl_and_then_ages_out_normally() {
            let store = YouTubePlanStore::default();
            let live = YouTubeLiveHandle::default();
            let scanned = plan();
            let id = scanned.response.scan_plan_id.clone();
            insert(&store, &live, &scanned, scanned.scanned_at);
            start_run(&live, &store, &scanned, "run-batch-1");

            // The run ends 45 minutes in; the plan had already outlived its original expiry.
            live.clear_run("run-batch-1");
            let ended = scanned.scanned_at + 45 * MIN;
            assert_eq!(code(get_plan_at(&store, &live, &id, ended)), "ok");
            assert!(store.plans.lock().unwrap().pins.is_empty(), "released once the run ended");
            // The refreshed TTL counts from when the end was observed.
            assert_eq!(code(get_plan_at(&store, &live, &id, ended + 29 * MIN)), "ok");
            assert_eq!(
                code(get_plan_at(&store, &live, &id, ended + 29 * MIN + PLAN_TTL + MIN)),
                "SCAN_PLAN_NOT_FOUND"
            );
        }

        #[test]
        fn a_later_batch_can_start_more_than_thirty_minutes_after_the_scan() {
            let store = YouTubePlanStore::default();
            let live = YouTubeLiveHandle::default();
            let scanned = plan();
            let id = scanned.response.scan_plan_id.clone();
            insert(&store, &live, &scanned, scanned.scanned_at);
            start_run(&live, &store, &scanned, "run-batch-1");
            live.clear_run("run-batch-1");

            // Batch 2: inspected and started 50 minutes after the scan.
            let now = scanned.scanned_at + 50 * MIN;
            let plan = get_plan_at(&store, &live, &id, now).expect("the plan survived the first batch");
            let revalidations = std::cell::Cell::new(0);
            let (items, _guard) = selected_items_for_start(
                &live,
                &plan,
                &[plan.items[0].public.occurrence_id.clone()],
                now,
                &|plan, selected, _| {
                    revalidations.set(revalidations.get() + 1);
                    selected_items_from_plan(plan, selected)
                },
            )
            .unwrap();
            // The old scan is re-validated through yt-dlp rather than trusted.
            assert_eq!(revalidations.get(), 1);
            assert_eq!(items.len(), 1);
        }
    }
}
