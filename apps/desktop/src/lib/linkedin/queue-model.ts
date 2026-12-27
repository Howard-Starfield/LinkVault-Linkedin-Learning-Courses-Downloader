import type { ExpansionSummary } from "./expansion";

export type QueuedDownloadJob = {
  id: string;
  course_slug: string;
  source_url: string;
  status: string;
  title?: string | null;
  thumbnail_url?: string | null;
  selected_quality?: string;
  output_dir?: string;
  paused?: boolean;
  scheduled_at?: number | null;
  created_at?: number;
  updated_at?: number;
  artifact_counts?: ArtifactProgressCounts;
  video_artifacts?: VideoDownloadArtifact[];
  is_test_emulator?: boolean;
};

export type VideoDownloadArtifact = {
  id: string;
  display_name: string;
  status: string;
  size_bytes?: number | null;
  created_at: number;
  updated_at: number;
};

export type ArtifactProgressCounts = {
  total: number;
  completed: number;
  failed: number;
  cancelled: number;
  active: number;
  pending: number;
  skipped: number;
  video_total: number;
  video_completed: number;
  subtitle_total: number;
  subtitle_completed: number;
  quiz_total?: number;
  quiz_completed?: number;
  study_guide_total?: number;
  study_guide_completed?: number;
  exercise_total: number;
  exercise_completed: number;
};

export type PersistedJobEvent = {
  id: number;
  job_id: string;
  event_type: string;
  message: string;
  payload_json?: string | null;
  created_at: number;
};

export type StartDownloadResponse = {
  jobs: QueuedDownloadJob[];
  skipped: SkippedDownloadCourse[];
  expansion?: ExpansionSummary | null;
};

export type SkippedDownloadCourse = {
  course_slug: string;
  reason: string;
};

export type StartDownloadRequest = {
  courseUrls: string;
  outputDir: string;
  selectedQuality: string;
  delaySeconds: number;
  videoWaitMinSeconds: number;
  videoWaitMaxSeconds: number;
  browserSource: string;
  downloadVideos: boolean;
  downloadExercises: boolean;
  downloadSubtitles: boolean;
  downloadQuizzes: boolean;
  schedule?: DownloadScheduleRequest;
  forceRedownload?: boolean;
};

export type DownloadScheduleRequest = {
  windowMinutes: number;
  minWaitMinutes: number;
  maxWaitMinutes: number;
};

export type ProcessQueuedDownloadResponse = {
  processed: boolean;
  completed_artifacts: number;
  failed_artifacts: number;
  cancelled_artifacts: number;
};

export type CancelDownloadResponse = {
  cancellation_requested: boolean;
};

export type SavedDownloadPreferences = {
  outputDir: string;
  selectedQuality: string;
  delaySeconds: number;
  videoWaitMinSeconds?: number;
  videoWaitMaxSeconds?: number;
  browserSource: string;
  downloadVideos: boolean;
  downloadExercises: boolean;
  downloadSubtitles: boolean;
  downloadQuizzes?: boolean;
};

export type BootstrapState = {
  default_resolution: string;
  browser_sources: string[];
  stores_plaintext_tokens_in_sqlite: boolean;
  has_saved_token: boolean;
  saved_download_preferences: SavedDownloadPreferences | null;
  persisted_jobs: QueuedDownloadJob[];
  recent_events: PersistedJobEvent[];
  download_history_file_path: string;
};

export function hasReadyQueuedJobs(jobs: QueuedDownloadJob[]) {
  const now = Math.floor(Date.now() / 1000);
  return jobs.some((job) => job.status === "queued" && !job.paused && (!job.scheduled_at || job.scheduled_at <= now));
}

export function courseDisplayNameFromSlug(slug: string) {
  return slug
    .split("-")
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(" ") || "LinkedIn Learning Course";
}

export function emptyArtifactCounts(): ArtifactProgressCounts {
  return {
    total: 0,
    completed: 0,
    failed: 0,
    cancelled: 0,
    active: 0,
    pending: 0,
    skipped: 0,
    video_total: 0,
    video_completed: 0,
    subtitle_total: 0,
    subtitle_completed: 0,
    quiz_total: 0,
    quiz_completed: 0,
    exercise_total: 0,
    exercise_completed: 0
  };
}

export function linkedinLearningSourceUrl(job: Pick<QueuedDownloadJob, "source_url" | "course_slug">): string {
  const trimmed = job.source_url.trim();
  if (trimmed) return trimmed;
  if (job.course_slug.startsWith("local:")) return "";
  return `https://www.linkedin.com/learning/${job.course_slug}`;
}
