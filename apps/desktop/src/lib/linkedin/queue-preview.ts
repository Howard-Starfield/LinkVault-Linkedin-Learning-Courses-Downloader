import { classifyLinkedInLearningUrlsForPreview } from "./expansion";
import {
  type ArtifactProgressCounts,
  type QueuedDownloadJob,
  type VideoDownloadArtifact,
  type PersistedJobEvent,
  type StartDownloadResponse,
  type SkippedDownloadCourse,
  type StartDownloadRequest,
  type DownloadScheduleRequest,
  type ProcessQueuedDownloadResponse,
  type SavedDownloadPreferences,
  type BootstrapState,
  courseDisplayNameFromSlug,
  emptyArtifactCounts
} from "./queue-model";

export function previewBootstrapState(jobs: QueuedDownloadJob[], events: PersistedJobEvent[]): BootstrapState {
  return {
    default_resolution: "P720",
    browser_sources: ["Chrome", "Edge", "Firefox"],
    stores_plaintext_tokens_in_sqlite: false,
    has_saved_token: hasPreviewSavedToken(),
    saved_download_preferences: readPreviewPreferences(),
    persisted_jobs: jobs,
    recent_events: events,
    download_history_file_path: previewDownloadHistoryFilePath()
  };
}

function courseInitials(title: string) {
  const parts = title.split(/\s+/).filter(Boolean);
  const initials = parts.slice(0, 3).map((part) => part.charAt(0).toUpperCase()).join("");
  return initials || "LL";
}

const previewJobsStorageKey = "linkvault.preview.jobs";
const previewEventsStorageKey = "linkvault.preview.events";
const previewSavedTokenStorageKey = "linkvault.preview.saved-token";
const previewPreferencesStorageKey = "linkvault.preview.preferences";

function getPreviewScenario() {
  if (typeof window === "undefined") return "";
  return new URLSearchParams(window.location.search).get("preview") ?? "";
}

export function startDownloadJobsForPreview(request: StartDownloadRequest): StartDownloadResponse {
  const classified = classifyLinkedInLearningUrlsForPreview(request.courseUrls);
  if (classified.schedule_policy === "discovering") {
    throw new Error("a LinkedIn Learning session is required to expand paths or topics");
  }
  const parsed = classified.refs.filter((learningRef) => learningRef.kind === "course");
  const timestamp = Math.floor(Date.now() / 1000);
  const requestId = Date.now();
  const scheduledTimes = previewScheduledTimes(request.schedule, parsed.length, timestamp);
  const existing = readPreviewJobs();
  const outputDir = request.outputDir;
  const forceRedownload = Boolean(request.forceRedownload);
  const jobs: QueuedDownloadJob[] = [];
  const skipped: SkippedDownloadCourse[] = [];

  for (const [index, course] of parsed.entries()) {
    const conflict = existing.find(
      (job) =>
        job.course_slug === course.slug &&
        job.output_dir === outputDir &&
        (job.status === "active" ||
          job.status === "queued" ||
          (job.status === "completed" && !forceRedownload))
    );
    if (conflict) {
      skipped.push({
        course_slug: course.slug,
        reason:
          conflict.status === "active"
            ? "already_active"
            : conflict.status === "queued"
              ? "already_queued"
              : "already_completed"
      });
      continue;
    }

    jobs.push({
      id: `preview-job-${requestId}-${index + 1}-${course.slug}`,
      course_slug: course.slug,
      source_url: course.normalized_url,
      status: "queued",
      thumbnail_url: previewThumbnailForSlug(course.slug),
      selected_quality: request.selectedQuality,
      output_dir: request.outputDir,
      paused: false,
      scheduled_at: scheduledTimes[index],
      updated_at: timestamp,
      artifact_counts: emptyArtifactCounts()
    });
  }

  writePreviewState([...jobs, ...existing], readPreviewEvents());
  return { jobs, skipped };
}

function previewScheduledTimes(schedule: DownloadScheduleRequest | undefined, courseCount: number, timestamp: number) {
  if (!schedule) return Array.from({ length: courseCount }, () => null as number | null);
  const windowMinutes = schedule.windowMinutes;
  let elapsedMinutes = 0;
  return Array.from({ length: courseCount }, (_, index) => {
    const remainingCourses = courseCount - index - 1;
    const available = Math.max(schedule.minWaitMinutes, windowMinutes - elapsedMinutes - remainingCourses * schedule.minWaitMinutes);
    const maxWait = Math.min(schedule.maxWaitMinutes, available);
    const range = Math.max(1, maxWait - schedule.minWaitMinutes + 1);
    const wait = schedule.minWaitMinutes + ((timestamp + index * 17) % range);
    elapsedMinutes += wait;
    return timestamp + elapsedMinutes * 60;
  });
}

export function retryFailedDownloadJobForPreview(jobId: string): BootstrapState {
  const timestamp = Math.floor(Date.now() / 1000);
  const jobs = readPreviewJobs();
  const job = jobs.find((candidate) => candidate.id === jobId);
  if (!job) {
    throw new Error("Retry job was not found.");
  }
  if (job.status !== "failed" && job.status !== "cancelled") {
    throw new Error("Only failed or cancelled jobs can be retried.");
  }

  const retriedJobs = jobs.map((candidate) =>
    candidate.id === jobId
      ? {
          ...candidate,
          status: "queued",
          paused: false,
          updated_at: timestamp,
          artifact_counts: emptyArtifactCounts()
        }
      : candidate
  );
  const retryEvent: PersistedJobEvent = {
    id: timestamp,
    job_id: jobId,
    event_type: "job.retry",
    message: "Retry requested; job returned to the queue.",
    created_at: timestamp
  };
  const events = [retryEvent, ...readPreviewEvents()];
  writePreviewState(retriedJobs, events);

  return { ...previewBootstrapState(retriedJobs, events), default_resolution: "P1080" };
}

export async function processNextQueuedDownloadForPreview(): Promise<ProcessQueuedDownloadResponse> {
  const jobs = readPreviewJobs();
  const scenario = getPreviewScenario();
  const readyAt = Math.floor(Date.now() / 1000);
  const queuedIndex = jobs.findIndex((job) => job.status === "queued" && !job.paused && (!job.scheduled_at || job.scheduled_at <= readyAt));
  if (queuedIndex < 0) {
    return {
      processed: false,
      completed_artifacts: 0,
      failed_artifacts: 0,
      cancelled_artifacts: 0
    };
  }

  if (scenario === "live-polling-progress") {
    return processLivePollingProgressForPreview(jobs, queuedIndex);
  }

  if (scenario === "metadata-shape-drift") {
    const timestamp = Math.floor(Date.now() / 1000);
    const unsafeRawMetadataBody = "{\"unexpected\":\"unsafe raw body\",\"secret\":\"do-not-render\"}";
    void unsafeRawMetadataBody;

    if (jobs[0]) {
      const failedJob = {
        ...jobs[0],
        status: "failed",
        updated_at: timestamp,
        artifact_counts: emptyArtifactCounts()
      };
      writePreviewState([failedJob, ...jobs.slice(1)], [
        {
          id: 1,
          job_id: failedJob.id,
          event_type: "job.failed",
          message: "Course metadata fetch or artifact planning failed.",
          created_at: timestamp
        }
      ]);
    }

    throw new Error("LinkedIn course metadata shape changed");
  }

  if (scenario === "exercise-404") {
    const timestamp = Math.floor(Date.now() / 1000);
    const unsafeSignedExerciseUrl = "https://cdn.linkedin.example/exercise.zip?signature=do-not-render-signed-url";
    void unsafeSignedExerciseUrl;

    if (jobs[0]) {
      const completedJob = {
        ...jobs[0],
        status: "completed",
        updated_at: timestamp,
        artifact_counts: {
          total: 3,
          completed: 2,
          failed: 1,
          cancelled: 0,
          active: 0,
          pending: 0,
          skipped: 0,
          video_total: 1,
          video_completed: 1,
          subtitle_total: 1,
          subtitle_completed: 1,
          exercise_total: 1,
          exercise_completed: 0
        }
      };
      writePreviewState([completedJob, ...jobs.slice(1)], [
        {
          id: 1,
          job_id: completedJob.id,
          event_type: "artifact.failed",
          message: "Exercise artifact returned 404 and was skipped.",
          created_at: timestamp
        },
        {
          id: 2,
          job_id: completedJob.id,
          event_type: "artifact.completed",
          message: "Video artifact completed after optional exercise failure.",
          created_at: timestamp - 1
        },
        {
          id: 3,
          job_id: completedJob.id,
          event_type: "artifact.completed",
          message: "Subtitle artifact completed after optional exercise failure.",
          created_at: timestamp - 2
        }
      ]);
    }

    return {
      processed: jobs.length > 0,
      completed_artifacts: jobs.length > 0 ? 2 : 0,
      failed_artifacts: jobs.length > 0 ? 1 : 0,
      cancelled_artifacts: 0
    };
  }

  if (scenario === "multi-course-progress") {
    const timestamp = Math.floor(Date.now() / 1000);
    const unsafeQueueSecret = "do-not-render-queue-secret";
    void unsafeQueueSecret;

    const completedJob = {
      ...jobs[queuedIndex],
      status: "completed",
      updated_at: timestamp,
      artifact_counts: {
        total: 6,
        completed: 6,
        failed: 0,
        cancelled: 0,
        active: 0,
        pending: 0,
        skipped: 0,
        video_total: 3,
        video_completed: 3,
        subtitle_total: 2,
        subtitle_completed: 2,
        exercise_total: 1,
        exercise_completed: 1
      }
    };
    const nextJobs = jobs.map((job, index) => (index === queuedIndex ? completedJob : job));
    writePreviewState(nextJobs, [
        {
          id: 1,
          job_id: completedJob.id,
          event_type: "job.completed",
          message: "Completed one queued course before continuing to the next course.",
          created_at: timestamp
        },
        {
          id: 2,
          job_id: completedJob.id,
          event_type: "artifact.completed",
          message: "Course video, subtitle, and exercise artifacts completed.",
          created_at: timestamp - 1
        }
    ]);

    return {
      processed: true,
      completed_artifacts: 6,
      failed_artifacts: 0,
      cancelled_artifacts: 0
    };
  }

  if (scenario === "failed-course-lifecycle") {
    const timestamp = Math.floor(Date.now() / 1000);
    const unsafeFailureBody = "{\"error\":\"do-not-render-failed-course-body\",\"li_at\":\"do-not-render-failed-course-token\"}";
    void unsafeFailureBody;

    const failedJob = jobs[0]
      ? {
          ...jobs[0],
          status: "failed",
          updated_at: timestamp,
          artifact_counts: emptyArtifactCounts()
        }
      : null;
    const queuedJob = jobs[1]
      ? {
          ...jobs[1],
          status: "queued",
          updated_at: timestamp - 1,
          artifact_counts: {
            total: 4,
            completed: 0,
            failed: 0,
            cancelled: 0,
            active: 0,
            pending: 4,
            skipped: 0,
            video_total: 2,
            video_completed: 0,
            subtitle_total: 1,
            subtitle_completed: 0,
            exercise_total: 1,
            exercise_completed: 0
          }
        }
      : null;

    const nextJobs = [failedJob, queuedJob, ...jobs.slice(2)].filter((job): job is QueuedDownloadJob => job !== null);
    if (nextJobs.length > 0) {
      writePreviewState(nextJobs, [
        {
          id: 1,
          job_id: nextJobs[0].id,
          event_type: "job.failed",
          message: "First queued course failed before artifact planning; remaining courses stay queued.",
          created_at: timestamp
        }
      ]);
    }

    throw new Error("Course metadata fetch or artifact planning failed.");
  }

  if (scenario === "repetitive-artifact-failures") {
    const timestamp = Math.floor(Date.now() / 1000);
    const unsafeFailureUrl = "https://cdn.linkedin.example/exercises.zip?signature=do-not-render-repeated-failure-url";
    void unsafeFailureUrl;

    if (jobs[0]) {
      const completedWithIssuesJob = {
        ...jobs[0],
        status: "completed",
        updated_at: timestamp,
        artifact_counts: {
          total: 8,
          completed: 2,
          failed: 6,
          cancelled: 0,
          active: 0,
          pending: 0,
          skipped: 0,
          video_total: 1,
          video_completed: 1,
          subtitle_total: 1,
          subtitle_completed: 1,
          exercise_total: 6,
          exercise_completed: 0
        }
      };
      writePreviewState([completedWithIssuesJob, ...jobs.slice(1)], [
        {
          id: 1,
          job_id: completedWithIssuesJob.id,
          event_type: "artifact.failed",
          message: "6 exercise artifacts failed; details are coalesced in activity.",
          created_at: timestamp
        },
        {
          id: 2,
          job_id: completedWithIssuesJob.id,
          event_type: "artifact.completed",
          message: "Video and subtitle artifacts completed despite repeated exercise failures.",
          created_at: timestamp - 1
        }
      ]);
    }

    return {
      processed: jobs.length > 0,
      completed_artifacts: jobs.length > 0 ? 2 : 0,
      failed_artifacts: jobs.length > 0 ? 6 : 0,
      cancelled_artifacts: 0
    };
  }

  const timestamp = Math.floor(Date.now() / 1000);
  const completedJob = {
    ...jobs[queuedIndex],
    status: "completed",
    updated_at: timestamp,
    artifact_counts: {
      total: 1,
      completed: 1,
      failed: 0,
      cancelled: 0,
      active: 0,
      pending: 0,
      skipped: 0,
      video_total: 1,
      video_completed: 1,
      subtitle_total: 0,
      subtitle_completed: 0,
      exercise_total: 0,
      exercise_completed: 0
    }
  };
  writePreviewState(jobs.map((job, index) => (index === queuedIndex ? completedJob : job)), [
    {
      id: timestamp,
      job_id: completedJob.id,
      event_type: "job.completed",
      message: "Preview queued course completed.",
      created_at: timestamp
    }
  ]);

  return {
    processed: true,
    completed_artifacts: 1,
    failed_artifacts: 0,
    cancelled_artifacts: 0
  };
}

async function processLivePollingProgressForPreview(jobs: QueuedDownloadJob[], queuedIndex: number): Promise<ProcessQueuedDownloadResponse> {
  const timestamp = Math.floor(Date.now() / 1000);
  const unsafeStreamingToken = "do-not-render-live-polling-token";
  void unsafeStreamingToken;

  const activeJob = {
    ...jobs[queuedIndex],
    status: "active",
    updated_at: timestamp,
    video_artifacts: [
      previewVideoArtifact("preview-video-1", "01-course-introduction.mp4", "completed", timestamp - 2, 18_400_000),
      previewVideoArtifact("preview-video-2", "02-building-the-first-workflow.mp4", "pending", timestamp),
      previewVideoArtifact("preview-video-3", "03-review-and-next-steps.mp4", "pending", timestamp)
    ],
    artifact_counts: {
      total: 6,
      completed: 1,
      failed: 0,
      cancelled: 0,
      active: 0,
      pending: 5,
      skipped: 0,
      video_total: 3,
      video_completed: 1,
      subtitle_total: 2,
      subtitle_completed: 0,
      exercise_total: 1,
      exercise_completed: 0
    }
  };
  writePreviewState(jobs.map((job, index) => (index === queuedIndex ? activeJob : job)), [
    {
      id: 1,
      job_id: activeJob.id,
      event_type: "job.active",
      message: "Live polling course started.",
      created_at: timestamp
    },
    {
      id: 2,
      job_id: activeJob.id,
      event_type: "video.pacing.wait",
      message: "Waiting 20 seconds before the next video request.",
      payload_json: JSON.stringify({
        artifactId: "preview-video-2",
        waitSeconds: 20,
        waitStartedAt: timestamp,
        waitUntil: timestamp + 20
      }),
      created_at: timestamp
    }
  ]);

  await new Promise(resolve => window.setTimeout(resolve, 5_000));

  const updatedActiveJob = {
    ...activeJob,
    updated_at: timestamp + 1,
    video_artifacts: activeJob.video_artifacts.map((artifact) =>
      artifact.id === "preview-video-2" ? { ...artifact, status: "active", updated_at: timestamp + 5 } : artifact
    ),
    artifact_counts: {
      ...activeJob.artifact_counts,
      completed: 2,
      active: 1,
      pending: 3,
      video_completed: 1,
      subtitle_completed: 1
    }
  };
  writePreviewState(jobs.map((job, index) => (index === queuedIndex ? updatedActiveJob : job)), [
    {
      id: 3,
      job_id: activeJob.id,
      event_type: "artifact.active",
      message: "Live polling course video started.",
      created_at: timestamp + 5
    },
    {
      id: 2,
      job_id: activeJob.id,
      event_type: "artifact.active",
      message: "Live polling course subtitles started.",
      created_at: timestamp
    }
  ]);

  await new Promise(resolve => window.setTimeout(resolve, 1_500));

  const completedJob = {
    ...updatedActiveJob,
    status: "completed",
    updated_at: timestamp + 2,
    video_artifacts: updatedActiveJob.video_artifacts.map((artifact, index) => ({
      ...artifact,
      status: "completed",
      size_bytes: artifact.size_bytes ?? 22_000_000 + index * 4_000_000,
      updated_at: timestamp + 7 + index
    })),
    artifact_counts: {
      ...updatedActiveJob.artifact_counts,
      completed: 6,
      active: 0,
      pending: 0,
      video_completed: 3,
      subtitle_completed: 2,
      exercise_completed: 1
    }
  };
  writePreviewState(jobs.map((job, index) => (index === queuedIndex ? completedJob : job)), [
    {
      id: 4,
      job_id: activeJob.id,
      event_type: "artifact.extracted",
      message: "Live polling exercise archive extracted.",
      created_at: timestamp + 2
    },
    {
      id: 3,
      job_id: activeJob.id,
      event_type: "artifact.completed",
      message: "Live polling course finished.",
      created_at: timestamp + 1
    }
  ]);

  return {
    processed: true,
    completed_artifacts: 6,
    failed_artifacts: 0,
    cancelled_artifacts: 0
  };
}

export function previewVideoArtifact(
  id: string,
  displayName: string,
  status: string,
  timestamp: number,
  sizeBytes?: number
): VideoDownloadArtifact {
  return {
    id,
    display_name: displayName,
    status,
    size_bytes: sizeBytes ?? null,
    created_at: timestamp,
    updated_at: timestamp
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isVideo(value: unknown): value is VideoDownloadArtifact {
  return isRecord(value) && typeof value.id === "string" && typeof value.display_name === "string"
    && typeof value.status === "string" && typeof value.created_at === "number"
    && typeof value.updated_at === "number" && (value.size_bytes == null || typeof value.size_bytes === "number");
}

const requiredCountKeys = Object.keys(emptyArtifactCounts()).filter(key => !key.startsWith("quiz_"));

function isCounts(value: unknown): value is ArtifactProgressCounts {
  return isRecord(value) && requiredCountKeys.every(key => typeof value[key] === "number")
    && Object.values(value).every(Number.isFinite);
}

function isJob(value: unknown): value is QueuedDownloadJob {
  return isRecord(value) && ["id", "course_slug", "source_url", "status"].every(k => typeof value[k] === "string")
    && ["title", "thumbnail_url"].every(k => value[k] == null || typeof value[k] === "string")
    && ["selected_quality", "output_dir"].every(k => value[k] === undefined || typeof value[k] === "string")
    && ["created_at", "updated_at"].every(k => value[k] === undefined || typeof value[k] === "number")
    && ["paused", "is_test_emulator"].every(k => value[k] === undefined || typeof value[k] === "boolean")
    && (value.scheduled_at == null || typeof value.scheduled_at === "number")
    && (value.artifact_counts === undefined || isCounts(value.artifact_counts))
    && (value.video_artifacts === undefined || (Array.isArray(value.video_artifacts) && value.video_artifacts.every(isVideo)));
}

function isEvent(value: unknown): value is PersistedJobEvent {
  return isRecord(value) && typeof value.id === "number" && typeof value.created_at === "number"
    && ["job_id", "event_type", "message"].every(k => typeof value[k] === "string")
    && (value.payload_json == null || typeof value.payload_json === "string");
}

export function readPreviewJobs(): QueuedDownloadJob[] {
  const jobs = readStoredPreviewValue(previewJobsStorageKey);
  return Array.isArray(jobs) ? jobs.filter(isJob) : [];
}

export function readPreviewEvents(): PersistedJobEvent[] {
  const events = readStoredPreviewValue(previewEventsStorageKey);
  return Array.isArray(events) ? events.filter(isEvent) : [];
}

export function writePreviewState(jobs: QueuedDownloadJob[], events: PersistedJobEvent[]) {
  if (typeof window === "undefined") return;
  window.sessionStorage.setItem(previewJobsStorageKey, JSON.stringify(jobs));
  window.sessionStorage.setItem(previewEventsStorageKey, JSON.stringify(events));
}

function previewDownloadHistoryFilePath() {
  return "Preview/LinkVaultData/download-history.md";
}

function isPreferences(value: unknown): value is SavedDownloadPreferences {
  return isRecord(value) && ["outputDir", "selectedQuality", "browserSource"].every(key => typeof value[key] === "string")
    && typeof value.delaySeconds === "number"
    && ["videoWaitMinSeconds", "videoWaitMaxSeconds"].every(key => value[key] === undefined || typeof value[key] === "number")
    && ["downloadVideos", "downloadExercises", "downloadSubtitles"].every(key => typeof value[key] === "boolean")
    && (value.downloadQuizzes === undefined || typeof value.downloadQuizzes === "boolean");
}

export function readPreviewPreferences(): SavedDownloadPreferences | null {
  const preferences = readStoredPreviewValue(previewPreferencesStorageKey);
  return isPreferences(preferences) ? preferences : null;
}

export function writePreviewPreferences(preferences: SavedDownloadPreferences) {
  if (typeof window === "undefined") return;
  window.sessionStorage.setItem(previewPreferencesStorageKey, JSON.stringify(preferences));
}

export function hasPreviewSavedToken() {
  if (typeof window === "undefined") return false;
  return window.sessionStorage.getItem(previewSavedTokenStorageKey) === "true";
}

export function setPreviewSavedToken(saved: boolean) {
  if (typeof window === "undefined") return;
  if (saved) {
    window.sessionStorage.setItem(previewSavedTokenStorageKey, "true");
  } else {
    window.sessionStorage.removeItem(previewSavedTokenStorageKey);
  }
}

function readStoredPreviewValue(key: string): unknown {
  if (typeof window === "undefined") return null;
  try {
    const stored = window.sessionStorage.getItem(key);
    return stored ? JSON.parse(stored) : null;
  } catch {
    return null;
  }
}

export function getBrowserPreviewState(): BootstrapState | null {
  if (typeof window === "undefined") return null;
  const params = new URLSearchParams(window.location.search);
  const preview = params.get("preview");
  if (!preview) return null;
  return previewBootstrapState(readPreviewJobs(), readPreviewEvents());
}

function previewThumbnailForSlug(slug: string) {
  const title = courseDisplayNameFromSlug(slug);
  const initials = courseInitials(title);
  const color = hashColorForSlug(slug);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180"><rect width="320" height="180" fill="${color.background}"/><rect x="16" y="16" width="288" height="148" rx="14" fill="${color.panel}" opacity=".9"/><text x="160" y="104" fill="#ebe7de" font-family="Inter,Arial,sans-serif" font-size="48" font-weight="700" text-anchor="middle">${initials}</text></svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

function hashColorForSlug(slug: string) {
  const palettes = [
    { background: "#223843", panel: "#1a4f63" },
    { background: "#2c3224", panel: "#44613d" },
    { background: "#332b3c", panel: "#5c426d" },
    { background: "#3a3026", panel: "#6a523c" }
  ];
  const index = [...slug].reduce((sum, char) => sum + char.charCodeAt(0), 0) % palettes.length;
  return palettes[index];
}
