import { invoke } from "@tauri-apps/api/core";
import {
  type StartDownloadResponse,
  type StartDownloadRequest,
  type ProcessQueuedDownloadResponse,
  type CancelDownloadResponse,
  type SavedDownloadPreferences,
  type BootstrapState,
  hasReadyQueuedJobs
} from "./queue-model";
import {
  previewBootstrapState,
  startDownloadJobsForPreview,
  retryFailedDownloadJobForPreview,
  processNextQueuedDownloadForPreview,
  readPreviewJobs,
  readPreviewEvents,
  writePreviewState,
  writePreviewPreferences,
  hasPreviewSavedToken,
  setPreviewSavedToken
} from "./queue-preview";

export function isTauriRuntime() {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function saveLinkedInToken(token: string) {
  if (isTauriRuntime()) {
    return invoke<{ has_saved_token: boolean }>("save_li_at_token", { token });
  }

  setPreviewSavedToken(token.trim().length > 0);
  return { has_saved_token: token.trim().length > 0 };
}

export async function clearSavedLinkedInToken() {
  if (isTauriRuntime()) {
    return invoke<{ has_saved_token: boolean }>("clear_saved_li_at_token");
  }

  setPreviewSavedToken(false);
  return { has_saved_token: false };
}

export async function saveDownloadPreferences(preferences: SavedDownloadPreferences) {
  if (isTauriRuntime()) {
    return invoke<SavedDownloadPreferences>("save_download_preferences", { preferences });
  }

  writePreviewPreferences(preferences);
  return preferences;
}

export async function startDownloadJobs(request: StartDownloadRequest) {
  if (isTauriRuntime()) {
    return invoke<StartDownloadResponse>("start_download_jobs", { request });
  }

  return startDownloadJobsForPreview(request);
}

export async function probeLinkedInQueueBusy(): Promise<boolean> {
  if (isTauriRuntime()) {
    return invoke<boolean>("linkedin_queue_busy");
  }

  const jobs = readPreviewJobs();
  return hasReadyQueuedJobs(jobs) || jobs.some((job) => job.status.toLowerCase() === "active");
}

export async function requestActiveDownloadCancellation(jobId?: string) {
  if (isTauriRuntime()) {
    return invoke<CancelDownloadResponse>("cancel_active_download");
  }

  const timestamp = Math.floor(Date.now() / 1000);
  const currentJobs = readPreviewJobs();
  const activeJob = currentJobs.find((job) =>
    job.status === "active" && (!jobId || job.id === jobId)
  );
  if (!activeJob) {
    throw new Error("Active download was not found.");
  }
  const jobs = currentJobs.map((job) =>
    job.id === activeJob.id
      ? { ...job, status: "cancelled", paused: false, updated_at: timestamp }
      : job
  );
  const events = [{
    id: Date.now(),
    job_id: activeJob.id,
    event_type: "job.cancelled",
    message: "Download cancelled by user.",
    created_at: timestamp
  }, ...readPreviewEvents()];
  writePreviewState(jobs, events);
  return { cancellation_requested: true } satisfies CancelDownloadResponse;
}

export async function setDownloadJobPause(jobId: string, paused: boolean) {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("set_download_job_pause", { jobId, paused });
  }

  const timestamp = Math.floor(Date.now() / 1000);
  const currentJobs = readPreviewJobs();
  const target = currentJobs.find((job) => job.id === jobId);
  if (!target || (target.status !== "active" && target.status !== "queued")) {
    throw new Error("Pausable download was not found.");
  }
  const jobs = currentJobs.map((job) =>
    job.id === jobId ? { ...job, paused, updated_at: timestamp } : job
  );
  const events = [{
    id: Date.now(),
    job_id: jobId,
    event_type: paused ? "job.paused" : "job.resumed",
    message: paused ? "Download paused by user." : "Download resumed by user.",
    created_at: timestamp
  }, ...readPreviewEvents()];
  writePreviewState(jobs, events);
  return previewBootstrapState(jobs, events);
}

export async function setAllDownloadsPaused(paused: boolean) {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("set_all_downloads_paused", { paused });
  }

  const timestamp = Math.floor(Date.now() / 1000);
  const currentJobs = readPreviewJobs();
  const changedJobs = currentJobs.filter((job) =>
    (job.status === "active" || job.status === "queued") && Boolean(job.paused) !== paused
  );
  const jobs = currentJobs.map((job) =>
    job.status === "active" || job.status === "queued"
      ? { ...job, paused, updated_at: timestamp }
      : job
  );
  const events = [
    ...changedJobs.map((job, index) => ({
      id: Date.now() * 1000 + index,
      job_id: job.id,
      event_type: paused ? "job.paused" : "job.resumed",
      message: paused ? "Download paused by user." : "Download resumed by user.",
      created_at: timestamp
    })),
    ...readPreviewEvents()
  ];
  writePreviewState(jobs, events);
  return previewBootstrapState(jobs, events);
}

export async function retryFailedDownloadJob(jobId: string) {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("retry_failed_download_job", { jobId });
  }

  return retryFailedDownloadJobForPreview(jobId);
}

export async function clearFailedDownloadJobs() {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("clear_failed_download_jobs");
  }

  const jobs = readPreviewJobs().filter((job) => job.status !== "failed" && job.status !== "cancelled");
  const events = readPreviewEvents();
  writePreviewState(jobs, events);
  return previewBootstrapState(jobs, events);
}

export async function downloadScheduledJobNow(jobId: string) {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("download_scheduled_job_now", { jobId });
  }

  const timestamp = Math.floor(Date.now() / 1000);
  const jobs = readPreviewJobs().map((job) => job.id === jobId ? { ...job, scheduled_at: null, updated_at: timestamp } : job);
  const events = [{
    id: timestamp,
    job_id: jobId,
    event_type: "job.schedule.override",
    message: "Scheduled course was moved to the immediate download queue.",
    created_at: timestamp
  }, ...readPreviewEvents()];
  writePreviewState(jobs, events);
  return previewBootstrapState(jobs, events);
}

export async function removeDownloadQueueItem(jobId: string) {
  if (isTauriRuntime()) {
    return invoke<BootstrapState>("remove_download_queue_item", { jobId });
  }

  const jobs = readPreviewJobs().filter((job) => job.id !== jobId || job.status === "active");
  const events = readPreviewEvents().filter((event) => event.job_id !== jobId);
  writePreviewState(jobs, events);
  return previewBootstrapState(jobs, events);
}

export async function processNextQueuedDownloadWithSavedToken() {
  if (isTauriRuntime()) {
    return invoke<ProcessQueuedDownloadResponse>("process_next_queued_download_with_saved_token");
  }

  if (!hasPreviewSavedToken()) {
    throw new Error("Saved LinkedIn token is unavailable");
  }
  return processNextQueuedDownloadForPreview();
}

export function loadDownloadQueue() {
  return invoke<BootstrapState>("bootstrap_state");
}
