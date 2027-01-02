import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ClipboardEvent, type FocusEvent, type KeyboardEvent, type PointerEvent } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import type { Item as LibraryItem } from "../library/home-api";
import { playableVideos } from "../../lib/youtube/playback";
import {
  Folder,
  FolderOpen,
  LoaderCircle,
  Pause,
  Play,
  Square
} from "lucide-react";
import {
  Button,
  Dialog,
  Progress,
  Select,
  Textarea
} from "../primitives";
import {
  cancelYouTubeDownload,
  getYouTubeDownloadState,
  getYouTubeRunOutcome,
  getYouTubeHelperStatus,
  installMediaToolchain,
  inspectYouTubeTranscripts,
  isTauriRuntime,
  listYouTubeHistory,
  listYouTubeRunVideos,
  openYouTubeDownloadFolder,
  pauseYouTubeDownload,
  readActiveYouTubePreviewScan,
  resumeYouTubeDownload,
  formatYouTubeInvokeError,
  scanYouTubeSource,
  startYouTubeDownload,
  subscribeYouTubeRunChanged,
  youtubeErrorFromUnknown,
  isYouTubeRunSnapshot,
  YOUTUBE_UI_MOCK_RUN_PREFIX,
  isYouTubeSimulatedRun
} from "../../lib/youtube/ipc";
import {
  detectYouTubeLinks,
  detectedKindLabel,
  firstCompleteYouTubeLink,
  isAmbiguousWatchPlaylist,
  type DetectedYouTubeLink
} from "../../lib/youtube/detect";
import {
  isYouTubeRunSuspended,
  isYouTubeRunTerminal,
  type InspectYouTubeTranscriptsResponse,
  type ScanYouTubeSourceResponse,
  type StartYouTubeDownloadRequest,
  type YouTubeDownloadMode,
  type YouTubeError,
  type YouTubeHistoryCursor,
  type YouTubeHistoryEntry,
  type YouTubeItemState,
  type YouTubePlayerSession,
  type YouTubePlaylistMode,
  type YouTubeRunSnapshot,
  type YouTubeScanItem,
  type YouTubeTranscriptTrack
} from "../../lib/youtube/types";
import { useQueueWindow } from "./useQueueWindow";
import { YouTubeHistoryRow } from "./YouTubeHistoryRow";
import { YouTubeResumePanel } from "./YouTubeResumePanel";
import { YouTubePlayerPane } from "./YouTubePlayerPane";
import { helperRecoveryKind, YOUTUBE_HELPER_STATUS_EVENT } from "../../lib/youtube/helperRecovery";
import { youtubeItemStatusText, youtubeProgressDetail, type YouTubeRowRunContext } from "../../lib/youtube/itemStatus";
import { loadYouTubeOutputDir, persistYouTubeOutputDir, readPreviewYouTubeOutputDir } from "../../lib/youtube/preferences";
import {
  BusyRetryCancelled,
  WAITING_FOR_LOOKUP_MESSAGE,
  batchingNotice,
  createBatchSequencer,
  describeBusyFailure,
  isRowDownloadDisabled,
  playlistTruncationNote,
  retryWhileBusy,
  splitIntoRuns,
  supersededClickMessage,
  type BatchContext,
  type BatchSequencer,
  type BatchStartResult,
  type InspectionOutcome
} from "../../lib/youtube/startFlow";

type HelperStatus = "pending" | "ready" | "failed";
type HelperRefreshResult = "ready" | "blocked" | "superseded";
type YouTubeQueueSection = "queue" | "active" | "completed" | "failed";

function queueSectionForItemState(state: YouTubeItemState): YouTubeQueueSection {
  switch (state) {
    case "running":
      return "active";
    case "completed":
    case "completed_with_warnings":
    case "skipped_existing":
      return "completed";
    case "failed":
    case "cancelled":
      return "failed";
    case "pending":
    case "skipped":
    default:
      return "queue";
  }
}

function YouTubeQueueSectionTab({
  section,
  label,
  value,
  tone,
  selected,
  onClick
}: {
  section: YouTubeQueueSection;
  label: string;
  value: number;
  tone: "queue" | "primary" | "success" | "danger";
  selected: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className={`queue-section-tab${selected ? " is-selected" : ""}`}
      data-section={section}
      data-tone={tone}
      aria-pressed={selected}
      onClick={onClick}
    >
      <span className="queue-section-tab-label">
        <span className="queue-section-tab-dot" aria-hidden="true" />
        {label}
      </span>
      <strong>{value}</strong>
    </button>
  );
}

interface ResultVideo {
  scanPlanId: string;
  item: YouTubeScanItem;
}

interface DownloadGroup {
  submission?: StartYouTubeDownloadRequest;
  scanPlanId: string;
  occurrenceIds: string[];
}

interface TranscriptLanguageOption {
  tag: string;
  label: string;
}

const NO_CAPTION_OPTION: TranscriptLanguageOption = { tag: "", label: "No caption" };
const NO_OCCURRENCES: ReadonlySet<string> = new Set();
/** Matches `.youtube-search-input` min/max-height; keep in sync with CSS. */
const YOUTUBE_SEARCH_MIN_HEIGHT_PX = 40;
const YOUTUBE_SEARCH_MAX_HEIGHT_PX = 132;
/** Cap post-scan caption probes so large playlists stay usable (spec NFR-6). */
const YOUTUBE_LANGUAGE_PROBE_LIMIT = 3;
/** Debounce typed URL changes; paste still scans immediately. */
const YOUTUBE_AUTO_SCAN_DEBOUNCE_MS = 400;
/** Empty-scan skeleton count; keep layout stable before the first result arrives. */
const YOUTUBE_SCAN_SKELETON_COUNT = 3;

function YouTubeScanSkeletonRows({ count }: { count: number }) {
  return (
    <>
      {Array.from({ length: count }, (_, index) => (
        <li
          key={`youtube-scan-skeleton-${index}`}
          className="youtube-result-row youtube-result-row-skeleton"
          aria-hidden="true"
        >
          <div className="youtube-result-copy">
            <span className="youtube-skeleton-line youtube-skeleton-title" />
            <span className="youtube-skeleton-line youtube-skeleton-meta" />
          </div>
          <div className="youtube-result-overlay">
            <span className="youtube-skeleton-line youtube-skeleton-action" />
          </div>
        </li>
      ))}
    </>
  );
}

function groupsForVideos(targets: ResultVideo[]): DownloadGroup[] {
  const groups: DownloadGroup[] = [];
  for (const target of targets) {
    if (target.item.availability !== "available") continue;
    const existing = groups.find((group) => group.scanPlanId === target.scanPlanId);
    if (existing) existing.occurrenceIds.push(target.item.occurrenceId);
    else groups.push({ scanPlanId: target.scanPlanId, occurrenceIds: [target.item.occurrenceId] });
  }
  return groups;
}

function collectLanguageOptions(tracks: YouTubeTranscriptTrack[]): TranscriptLanguageOption[] {
  const options: TranscriptLanguageOption[] = [];
  for (const track of tracks) {
    const tag = track.languageTag.trim();
    if (!tag) continue;
    const existing = options.find((option) => option.tag.toLowerCase() === tag.toLowerCase());
    if (existing) {
      if (track.source === "uploader" && !existing.label.toLowerCase().includes("automatic")) {
        existing.label = track.displayLanguage || existing.label;
      }
      continue;
    }
    options.push({
      tag,
      label: track.source === "automatic" && !track.displayLanguage.toLowerCase().includes("automatic")
        ? `${track.displayLanguage} (automatic)`
        : track.displayLanguage || tag
    });
  }
  if (options.length === 0) return [NO_CAPTION_OPTION];
  options.sort((left, right) => left.label.localeCompare(right.label));
  const englishIndex = options.findIndex((option) => {
    const tag = option.tag.toLowerCase();
    return tag === "en" || tag.startsWith("en-") || tag.startsWith("en_");
  });
  if (englishIndex > 0) {
    const [english] = options.splice(englishIndex, 1);
    if (english) options.unshift(english);
  }
  return options;
}

function pickPreferredLanguage(
  options: TranscriptLanguageOption[],
  current: string | null
): string | null {
  if (options.length === 0 || (options.length === 1 && options[0]?.tag === "")) return null;
  if (current && options.some((option) => option.tag === current)) return current;
  const english = options.filter((option) => {
    const tag = option.tag.toLowerCase();
    return tag === "en" || tag.startsWith("en-") || tag.startsWith("en_");
  });
  // Prefer uploader English, then YouTube's untranslated "-orig" track:
  // automatic "en" on an English video is a machine translation that YouTube
  // rate-limits (HTTP 429) far more often than the original track.
  const preferred = english.find((option) => !option.label.toLowerCase().includes("automatic") && !option.tag.toLowerCase().endsWith("-orig"))
    ?? english.find((option) => option.tag.toLowerCase().endsWith("-orig"))
    ?? english[0];
  return preferred?.tag ?? options[0]?.tag ?? null;
}

function helperStatusFailure(error: unknown): YouTubeError {
  return youtubeErrorFromUnknown(error);
}

function createClientId(prefix: string): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const bytes = new Uint8Array(16);
    crypto.getRandomValues(bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0"));
    return `${hex.slice(0, 4).join("")}-${hex.slice(4, 6).join("")}-${hex.slice(6, 8).join("")}-${hex.slice(8, 10).join("")}-${hex.slice(10, 16).join("")}`;
  }
  return `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
}

function formatDuration(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds)) return "";
  const total = Math.max(0, Math.round(seconds));
  const minutes = Math.floor(total / 60);
  const remainder = total % 60;
  return `${minutes}:${String(remainder).padStart(2, "0")}`;
}

function needsPlanRefresh(error: unknown): boolean {
  const { code } = youtubeErrorFromUnknown(error);
  return code === "SCAN_PLAN_NOT_FOUND" || code === "SCAN_PLAN_EXPIRED";
}

function completeLinkFingerprint(links: DetectedYouTubeLink[]): string {
  return links
    .filter((link) => link.complete)
    .map((link) => link.canonicalUrl)
    .sort()
    .join("\n");
}

function itemProgressPercent(
  occurrenceId: string,
  state: YouTubeItemState,
  runSnapshot: YouTubeRunSnapshot | null,
  runPercent: number
): number | null {
  if (state === "completed" || state === "skipped_existing") return 100;
  if (state === "running" && runSnapshot?.item?.occurrenceId === occurrenceId) return runPercent;
  return null;
}

/** Error text for a failed item or run, with the next step the user can take. */
function formatYouTubeFailure(error: YouTubeError): string {
  const nextStep = helperRecoveryKind(error) === "reinstall"
    ? "Download YouTube helpers to repair."
    : "Retry the download, or check the link.";
  const message = error.message.trim();
  return `${message}${/[.!?]$/.test(message) ? "" : "."} ${nextStep}`;
}

function readTrimmedString(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/** Accepts string codes or Rust `{ code, message }` warning objects from IPC. */
function formatYouTubeWarning(value: unknown): string {
  let code: string | null = null;
  let message: string | null = null;
  if (typeof value === "string") {
    code = readTrimmedString(value);
  } else if (typeof value === "object" && value !== null) {
    const record = value as { code?: unknown; message?: unknown };
    code = readTrimmedString(record.code);
    message = readTrimmedString(record.message);
  }

  switch (code) {
    case "TRANSCRIPT_MISSING":
      if (message && message !== code) return message;
      return "No captions were available on YouTube for this video, so only the media file was saved.";
    default:
      if (message && message !== code) return message;
      return code ?? "Completed with warnings.";
  }
}

export function YouTubeView({
  libraryTarget,
  mode = "downloads",
  onRetainQueue,
  onPlayerOpenChange,
  onShowDownloads
}: {
  libraryTarget?: LibraryItem;
  mode?: "downloads" | "history" | "background";
  onRetainQueue: (retain: boolean) => void;
  /** Reports whether the in-app player is open so the shell can enter cinema mode. */
  onShowDownloads?: () => void;
  onPlayerOpenChange?: (open: boolean) => void;
}) {
  const nativeRuntime = isTauriRuntime();
  const [helperStatus, setHelperStatus] = useState<HelperStatus>(nativeRuntime ? "pending" : "ready");
  const [helperError, setHelperError] = useState<YouTubeError | null>(null);
  const [isInstallingHelpers, setIsInstallingHelpers] = useState(false);
  const helperReady = !nativeRuntime || helperStatus === "ready";

  const helperStatusGenerationRef = useRef(0);
  const helperViewMountedRef = useRef(true);
  const helperRecoveryRunRef = useRef<string | null>(null);
  const helperRefreshInFlightRef = useRef(0);

  const refreshHelperStatus = useCallback(async (): Promise<HelperRefreshResult> => {
    if (!nativeRuntime) {
      setHelperStatus("ready");
      setHelperError(null);
      return "ready";
    }
    // An install that finishes after unmount must not start a refresh that broadcasts.
    if (!helperViewMountedRef.current) return "superseded";
    const generation = helperStatusGenerationRef.current + 1;
    helperStatusGenerationRef.current = generation;
    let ready = false;
    let failure: YouTubeError | null = null;
    helperRefreshInFlightRef.current += 1;
    try {
      const response = await getYouTubeHelperStatus();
      ready = response.status === "ready";
      failure = ready
        ? null
        : {
            code: response.code ?? "HELPER_INTEGRITY_FAILED",
            message: response.message || "YouTube helper integrity validation failed."
          };
    } catch (error: unknown) {
      failure = helperStatusFailure(error);
    } finally {
      helperRefreshInFlightRef.current -= 1;
    }
    // A newer refresh (or unmount) owns the UI; an older response must not
    // set state, broadcast, or report a result a caller could act on.
    if (generation !== helperStatusGenerationRef.current || !helperViewMountedRef.current) return "superseded";
    setHelperStatus(ready ? "ready" : "failed");
    setHelperError(failure);
    window.dispatchEvent(new CustomEvent<boolean>(YOUTUBE_HELPER_STATUS_EVENT, { detail: ready }));
    return ready ? "ready" : "blocked";
  }, [nativeRuntime]);

  // Must stay declared before the first-load refresh effect (StrictMode runs mount effects in order).
  useEffect(() => {
    helperViewMountedRef.current = true;
    return () => {
      // Invalidate in-flight and future refreshes so an unmounted view never broadcasts.
      helperViewMountedRef.current = false;
      helperStatusGenerationRef.current += 1;
    };
  }, []);

  const recoverFromHelperFailure = useCallback((error: unknown) => {
    // Skip while a check is already running: a concurrent check reads the same helper files, so it
    // will observe the same state. The install path calls refreshHelperStatus directly.
    if (helperRecoveryKind(error) === "reinstall" && helperRefreshInFlightRef.current === 0) {
      void refreshHelperStatus();
    }
  }, [refreshHelperStatus]);

  async function installYouTubeHelpers() {
    if (!nativeRuntime || isInstallingHelpers) return;
    setIsInstallingHelpers(true);
    try {
      const status = await installMediaToolchain();
      if (!status.ready) {
        throw new Error(status.error ?? "Media toolchain install did not become ready.");
      }
      const result = await refreshHelperStatus();
      if (result === "blocked") {
        throw new Error("Helpers installed but did not pass the final YouTube check. Try Download YouTube helpers again.");
      }
      // "superseded": a newer refresh owns the banner, so show no success claim from a stale check.
      if (result === "ready") {
        toast.success("YouTube helpers ready", {
          description: status.active_version
            ? `Media toolchain ${status.active_version} is installed.`
            : "Signed helpers are ready for downloads."
        });
      }
    } catch (error: unknown) {
      toast.error("Could not install YouTube helpers", {
        description: formatYouTubeInvokeError(error)
      });
      await refreshHelperStatus();
    } finally {
      setIsInstallingHelpers(false);
    }
  }
  const [sourceUrl, setSourceUrl] = useState("");
  const [detectedLinks, setDetectedLinks] = useState<DetectedYouTubeLink[]>([]);
  const [scanPlans, setScanPlans] = useState<ScanYouTubeSourceResponse[]>([]);
  const [videos, setVideos] = useState<ResultVideo[]>([]);
  const [selectedOccurrenceIds, setSelectedOccurrenceIds] = useState<Set<string>>(() => new Set());
  const [outputDir, setOutputDir] = useState(() => (nativeRuntime ? "" : readPreviewYouTubeOutputDir()));
  const [retrySource, setRetrySource] = useState<string | null>(null);
  const [folderGateOpen, setFolderGateOpen] = useState(false);
  const [playlistMode, setPlaylistMode] = useState<YouTubePlaylistMode>("video");
  const [downloadMode, setDownloadMode] = useState<YouTubeDownloadMode>("video_and_transcript");
  const [maxHeight, setMaxHeight] = useState<StartYouTubeDownloadRequest["maxHeight"]>(1080);
  const [preferredLanguage, setPreferredLanguage] = useState<StartYouTubeDownloadRequest["preferredLanguage"]>(null);
  const [languageOptions, setLanguageOptions] = useState<TranscriptLanguageOption[]>([NO_CAPTION_OPTION]);
  const [isScanning, setIsScanning] = useState(false);
  const [isDetectingLanguages, setIsDetectingLanguages] = useState(false);
  const [isStarting, setIsStarting] = useState(false);
  /** Occurrences of the group whose start is in flight; their rows show the loading state. */
  const [startingOccurrenceIds, setStartingOccurrenceIds] = useState<ReadonlySet<string>>(NO_OCCURRENCES);
  /** True while a Download click waits for another lookup to release the single discovery slot. */
  const [waitingForLookup, setWaitingForLookup] = useState(false);
  const [isPausing, setIsPausing] = useState(false);
  const [isResuming, setIsResuming] = useState(false);
  const [isCancelling, setIsCancelling] = useState(false);
  const [runSnapshot, setRunSnapshot] = useState<YouTubeRunSnapshot | null>(null);
  const [queueSection, setQueueSection] = useState<YouTubeQueueSection>("queue");
  const [player, setPlayer] = useState<YouTubePlayerSession | null>(null);
  const [playerClosedCount, setPlayerClosedCount] = useState(0);
  useEffect(() => {
    if (mode !== "history" || !libraryTarget) return;
    let current = true;
    const runId = libraryTarget.id;
    void listYouTubeRunVideos({ runId }).then(videos => {
      if (!current) return;
      const playable = playableVideos(videos);
      const first = libraryTarget.target ? playable.find(v => v.occurrenceId === libraryTarget.target) : playable[0];
      if (!first) { toast.error("Video unavailable. Check the files in download history."); return; }
      setPlayer({ runId, videos, title: libraryTarget.title, startOccurrenceId: first.occurrenceId, at: libraryTarget.at });
    }).catch((error: unknown) => { if (current) toast.error(formatYouTubeInvokeError(error)); });
    return () => { current = false; };
  }, [libraryTarget, mode]);
  const sourceInputRef = useRef<HTMLTextAreaElement | null>(null);
  const transcriptInspectionGenerationRef = useRef(0);
  const latestRunIdRef = useRef<string | null>(null);
  const latestRevisionRef = useRef(0);
  const scanGenerationRef = useRef(0);
  const languageProbeTokenRef = useRef(0);
  const playlistModeRef = useRef(playlistMode);
  playlistModeRef.current = playlistMode;
  const lastFingerprintRef = useRef("");
  /** Set once the "no captions" notice was shown for the current Download all. */
  const captionsNoticeShownRef = useRef(false);
  const startGroupRef = useRef(startGroup);
  startGroupRef.current = startGroup;
  // Runs a large selection as batches, one after another; see lib/youtube/startFlow.ts.
  const cancelledHere = useRef<string | null>(null);
  const [pendingBatchVideos, setPendingBatchVideos] = useState(0);
  const [queueFailure, setQueueFailure] = useState<{
    stage: "scan" | "start";
    message: string;
    changeFolder?: boolean;
  } | null>(null);
  const batchesRef = useRef<BatchSequencer<DownloadGroup> | null>(null);
  if (batchesRef.current === null) {
    batchesRef.current = createBatchSequencer<DownloadGroup>({
      start: (group, context) => startGroupRef.current(group, context),
      onPendingChange: setPendingBatchVideos,
      notify: (notice) => {
        setQueueFailure({ stage: "start", message: notice.description, changeFolder: notice.changeFolder });
        toast.warning(notice.title, { description: notice.description });
      }
    });
  }
  const batches = batchesRef.current;
  const warnedRunIdRef = useRef<string | null>(null);
  const autoScanTimerRef = useRef<number | null>(null);
  /** The backend runs one download at a time and refuses discovery meanwhile, so links pasted
   *  during a download wait here and are scanned once it finishes. */
  const downloadBusyRef = useRef(false);
  const deferredLinksRef = useRef(new Map<string, DetectedYouTubeLink>());
  const [pendingInput, setPendingInput] = useState(false);
  const [acceptedRun, setAcceptedRun] = useState<string | null>(null);
  const previousSources = useRef(new Set<string>());
  const submittedVideos = useRef(new Set<string>());
  const [drainingLink, setDrainingLink] = useState(false);
  const [deferredLinkCount, setDeferredLinkCount] = useState(0);
  /** Set once a scan of deferred links finishes; the effect below then starts the download. */
  const [autoStartPending, setAutoStartPending] = useState(false);
  const lastHeightSyncKeyRef = useRef<string | null>(null);
  /** Output dir used for the accepted run; File action falls back to this when paths are absent. */
  const runOutputDirRef = useRef("");
  const hasDestinationFolder = outputDir.trim().length > 0;
  const ambiguousPlaylistSource = detectedLinks.some((link) => link.kind === "ambiguous")
    || scanPlans.some((plan) => isAmbiguousWatchPlaylist(plan.canonicalUrl));
  const sourceNewlineCount = useMemo(
    () => (sourceUrl.match(/\n/g) ?? []).length,
    [sourceUrl]
  );
  const sourceIsEmpty = sourceUrl.trim().length === 0;

  const syncSearchInputHeight = useCallback((force = false) => {
    const el = sourceInputRef.current;
    if (!el) {
      lastHeightSyncKeyRef.current = null;
      return;
    }
    const syncKey = `${sourceNewlineCount}:${sourceIsEmpty ? "empty" : "filled"}`;
    if (!force && lastHeightSyncKeyRef.current === syncKey) return;
    lastHeightSyncKeyRef.current = syncKey;
    el.style.height = "0px";
    const next = Math.min(
      Math.max(el.scrollHeight, YOUTUBE_SEARCH_MIN_HEIGHT_PX),
      YOUTUBE_SEARCH_MAX_HEIGHT_PX
    );
    el.style.height = `${next}px`;
  }, [sourceNewlineCount, sourceIsEmpty]);

  useLayoutEffect(() => {
    syncSearchInputHeight();
  }, [syncSearchInputHeight, mode]);

  useEffect(() => {
    return () => {
      if (autoScanTimerRef.current !== null) {
        window.clearTimeout(autoScanTimerRef.current);
        autoScanTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!nativeRuntime) return;
    void refreshHelperStatus();
  }, [nativeRuntime, refreshHelperStatus]);

  useEffect(() => {
    if (!nativeRuntime) return;
    let disposed = false;
    void loadYouTubeOutputDir()
      .then((dir) => {
        if (disposed || !dir) return;
        setOutputDir(dir);
      })
      .catch((error: unknown) => {
        if (disposed) return;
        toast.error("Could not load YouTube folder preference", {
          description: formatYouTubeInvokeError(error)
        });
      });
    return () => {
      disposed = true;
    };
  }, [nativeRuntime]);

  useEffect(() => {
    if (mode !== "history") {
      setPlayer(null);
      return;
    }
    onPlayerOpenChange?.(player !== null);
    return () => onPlayerOpenChange?.(false);
  }, [mode, onPlayerOpenChange, player]);

  const applyRunSnapshot = useCallback((snapshot: YouTubeRunSnapshot | null, allowRunSwitch = false) => {
    if (!snapshot) return;
    const currentRunId = latestRunIdRef.current;
    const sameRun = currentRunId === snapshot.runId;
    if (currentRunId !== null && !sameRun && !allowRunSwitch) return;
    if (sameRun && snapshot.revision <= latestRevisionRef.current) return;
    latestRunIdRef.current = snapshot.runId;
    latestRevisionRef.current = snapshot.revision;
    setRunSnapshot(snapshot);
    setAcceptedRun(null);
  }, []);

  const clearWaiting = useCallback(() => {
    batches.clear();
    deferredLinksRef.current.clear();
    if (autoScanTimerRef.current !== null) {
      window.clearTimeout(autoScanTimerRef.current);
      autoScanTimerRef.current = null;
    }
    setPendingInput(false);
    setDeferredLinkCount(0);
    setAutoStartPending(false);
    setQueueFailure(null);
  }, [batches]);

  // Local Cancel already dropped everything queued at click time. Keep
  // links appended while the native process was shutting down.
  const settleCancellation = useCallback((id: string) => {
    if (cancelledHere.current !== id && batches.acceptsCancellation(id)) clearWaiting();
    cancelledHere.current = null;
  }, [batches, clearWaiting]);

  // Reconcile an accepted start immediately, then only after a quiet interval.
  // An automatic resume may already have displaced our last live snapshot.
  useEffect(() => {
    const id = acceptedRun ?? runSnapshot?.runId;
    if (!id || (!acceptedRun && isYouTubeRunTerminal(runSnapshot?.state))) return;
    let disposed = false;
    let delay = acceptedRun ? 0 : 15000;
    let timer = window.setTimeout(reconcile, delay);
    const current = () => !disposed && latestRunIdRef.current === id;
    async function reconcile() {
      if (!id || !current()) return;
      const snapshot = await getYouTubeDownloadState({ runId: id }).catch(() => null);
      if (!current()) return;
      if (snapshot?.runId === id && snapshot.revision > latestRevisionRef.current) {
        applyRunSnapshot(snapshot);
        return;
      }
      if (snapshot?.runId !== id || isYouTubeRunSuspended(snapshot)) {
        const outcome = await getYouTubeRunOutcome(id).catch(() => null);
        if (!current()) return;
        if (outcome) {
          // Ignore late nonterminal events for this run. A fresh start resets
          // the revision before asking for its own snapshot.
          latestRevisionRef.current = Number.MAX_SAFE_INTEGER;
          setAcceptedRun(null);
          setRunSnapshot(null);
          if (outcome === "cancelled") settleCancellation(id);
          else {
            if (outcome === "failed") toast.error("Download failed. See YouTube history for details.");
            void batches.onRunTerminal(id);
          }
          return;
        }
      }
      delay = Math.min(Math.max(500, delay * 2), 15000);
      timer = window.setTimeout(reconcile, delay);
    }
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, [acceptedRun, runSnapshot, applyRunSnapshot, batches, settleCancellation]);

  useEffect(() => {
    if (!runSnapshot) return;
    const failures = [runSnapshot.error, ...runSnapshot.items.map((item) => item.error)];
    if (!failures.some((failure) => helperRecoveryKind(failure) === "reinstall")) return;
    if (helperRecoveryRunRef.current === runSnapshot.runId) return;
    helperRecoveryRunRef.current = runSnapshot.runId; // once per run, not per revision
    // A check already in flight reads the same helper files and will see the same state.
    if (helperRefreshInFlightRef.current === 0) void refreshHelperStatus();
  }, [runSnapshot, refreshHelperStatus]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        // Subscribe before the state request so a revision cannot land between them.
        const cleanup = await subscribeYouTubeRunChanged((event) => {
          if (disposed) return;
          const currentRunId = latestRunIdRef.current;
          const mockRun = event.runId.startsWith(YOUTUBE_UI_MOCK_RUN_PREFIX);
          if (currentRunId !== null && currentRunId !== event.runId && !mockRun) return;
          // Live/preview emit full snapshots; apply them directly to avoid a refetch per revision.
          if (isYouTubeRunSnapshot(event)) {
            applyRunSnapshot(event, mockRun);
            return;
          }
          void getYouTubeDownloadState({ runId: event.runId })
            .then((snapshot) => {
              if (!disposed) applyRunSnapshot(snapshot, mockRun);
            })
            .catch(() => undefined);
        });
        if (disposed) cleanup();
        else unlisten = cleanup;
        const snapshot = await getYouTubeDownloadState({ runId: null });
        if (!disposed && latestRunIdRef.current === null) {
          // The first-load helper check already covers a run that finished before this mount.
          if (snapshot && isYouTubeRunTerminal(snapshot.state)) helperRecoveryRunRef.current = snapshot.runId;
          applyRunSnapshot(snapshot, true);
        }
      } catch (error) {
        if (!disposed && nativeRuntime) {
          toast.error("YouTube runtime state unavailable", { description: formatYouTubeInvokeError(error) });
        }
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applyRunSnapshot, nativeRuntime]);

  useEffect(() => {
    if (!runSnapshot?.runId.startsWith(YOUTUBE_UI_MOCK_RUN_PREFIX)) return;
    if (!runOutputDirRef.current.trim()) {
      runOutputDirRef.current = outputDir.trim() || "C:\\Users\\Public\\Videos";
    }
    const scan = readActiveYouTubePreviewScan();
    if (scan) {
      setScanPlans([scan]);
      setVideos(scan.items.map((item) => ({ scanPlanId: scan.scanPlanId, item })));
      setSelectedOccurrenceIds(new Set(scan.items.map((item) => item.occurrenceId)));
      setSourceUrl(scan.canonicalUrl);
      return;
    }
    setVideos(runSnapshot.items.map((item) => ({
      scanPlanId: "youtube-ui-mock",
      item: {
        occurrenceId: item.occurrenceId,
        videoId: item.videoId,
        sourceUrl: `https://www.youtube.com/watch?v=${item.videoId}`,
        title: item.title,
        ordinal: item.ordinal,
        channelName: null,
        channelId: null,
        durationSeconds: null,
        thumbnailAvailable: false,
        availability: "available" as const,
        metadataDigest: item.artifactFingerprint
      }
    })));
  }, [runSnapshot?.runId, outputDir]);

  const availableVideos = useMemo(
    () => videos.filter((video) => video.item.availability === "available"),
    [videos]
  );
  const runItems = useMemo(
    () => new Map((runSnapshot?.items ?? []).map((item) => [item.occurrenceId, item])),
    [runSnapshot]
  );
  const videosWithSection = useMemo(
    () => mode !== "downloads" ? [] : videos.map((video) => {
      const outcome = runItems.get(video.item.occurrenceId);
      const available = video.item.availability === "available";
      const state: YouTubeItemState = outcome?.state ?? (available ? "pending" : "skipped");
      return { video, state, section: queueSectionForItemState(state) };
    }),
    [mode, videos, runItems]
  );
  const scanNotes = useMemo(
    () => scanPlans.flatMap((plan) => {
      const text = playlistTruncationNote(plan);
      return text ? [{ key: plan.scanPlanId, text }] : [];
    }),
    [scanPlans]
  );
  const queueCounts = useMemo(() => {
    const counts = { queue: 0, active: 0, completed: 0, failed: 0 };
    for (const entry of videosWithSection) {
      counts[entry.section] += 1;
    }
    return counts;
  }, [videosWithSection]);
  const sectionVideos = useMemo(
    () => videosWithSection.filter((entry) => entry.section === queueSection),
    [videosWithSection, queueSection]
  );
  const queueWindow = useQueueWindow(sectionVideos);
  const planKinds = useMemo(
    () => new Map(scanPlans.map(plan => [plan.scanPlanId, plan.kind])),
    [scanPlans]
  );
  // A run suspended after a failed resumed attempt is waiting for Continue in
  // the interrupted-downloads panel; it is neither running nor finished.
  const activeRun = runSnapshot !== null
    && !isYouTubeRunTerminal(runSnapshot.state)
    && !isYouTubeRunSuspended(runSnapshot);
  // A run that failed before any item could report an error (for example a bad
  // request) still has to say why; otherwise the rows just look stalled.
  const runFailureNotice = runSnapshot !== null
    && runSnapshot.state === "failed"
    && runSnapshot.error !== null
    && runSnapshot.items.every((item) => item.error === null)
    ? formatYouTubeFailure(runSnapshot.error)
    : null;
  const downloadBusy = activeRun || isStarting || acceptedRun !== null;
  const suspended = isYouTubeRunSuspended(runSnapshot);
  const pendingBatches = pendingBatchVideos > 0;
  const hasQueue = downloadBusy || autoStartPending || deferredLinkCount > 0
    || pendingInput || drainingLink || pendingBatches || queueFailure !== null;
  downloadBusyRef.current = hasQueue;
  useLayoutEffect(() => onRetainQueue(hasQueue), [hasQueue, onRetainQueue]);
  const canPauseRun = activeRun && runSnapshot?.state === "running";
  const canResumeRun = activeRun && (runSnapshot?.state === "paused" || runSnapshot?.state === "pause_requested");
  const currentProgress = runSnapshot?.progress.fraction === null || runSnapshot?.progress.fraction === undefined
    ? 0
    : Math.max(0, Math.min(1, runSnapshot.progress.fraction)) * 100;
  const multipleResults = videos.length > 1;
  const showQueueDownloads = queueSection === "queue" && !isScanning && (!hasQueue || isStarting);
  const fallbackLanguages = useMemo(
    () => languageOptions
      .map((option) => option.tag)
      // The "No caption" placeholder has an empty tag; the backend rejects empty languages.
      .filter((tag) => tag !== "" && tag !== preferredLanguage)
      .slice(0, 8),
    [languageOptions, preferredLanguage]
  );
  const liveAnnouncement = isScanning && videos.length === 0
    ? "Finding videos…"
    : runSnapshot
      ? `${runSnapshot.state}. ${runSnapshot.counts.completed} of ${runSnapshot.counts.selected} complete${runSnapshot.item ? `. ${runSnapshot.item.title}` : ""}.`
      : videos.length > 0
        ? `${videos.length} video${videos.length === 1 ? "" : "s"} detected.`
        : "Paste a YouTube link to detect videos.";

  const failedTabRunRef = useRef<string | null>(null);
  useEffect(() => {
    if (!runSnapshot || !isYouTubeRunTerminal(runSnapshot.state)) return;
    if (failedTabRunRef.current === runSnapshot.runId) return;
    failedTabRunRef.current = runSnapshot.runId;
    // A failed row leaves the Active tab; follow it so the failure is not hidden
    // behind an empty "No active videos" panel.
    const target: YouTubeQueueSection | null = queueCounts.failed > 0
      ? "failed"
      : runSnapshot.state === "failed" ? "queue" : null;
    if (target) setQueueSection((current) => (current === "active" ? target : current));
  }, [runSnapshot, queueCounts.failed]);

  useEffect(() => {
    if (!runSnapshot || runSnapshot.state !== "completed_with_warnings") return;
    if (warnedRunIdRef.current === runSnapshot.runId) return;
    warnedRunIdRef.current = runSnapshot.runId;
    const warnings = [
      ...runSnapshot.warnings,
      ...runSnapshot.items.flatMap((item) => item.warnings)
    ];
    const first = warnings.find((warning) => warning.code === "TRANSCRIPT_MISSING")
      ?? warnings.find((warning) => warning.code === "TRANSCRIPT_INVALID")
      ?? warnings[0]
      ?? null;
    if (!first) return;
    toast.warning("Saved with warnings", { description: formatYouTubeWarning(first) });
  }, [runSnapshot]);

  function resetDetectedResults(): void {
    previousSources.current.clear();
    // Editing the field never revokes accepted links. Cancel owns the queue.
    if (downloadBusyRef.current) return;
    transcriptInspectionGenerationRef.current += 1;
    scanGenerationRef.current += 1;
    languageProbeTokenRef.current += 1;
    lastFingerprintRef.current = "";
    setScanPlans([]);
    setVideos([]);
    setSelectedOccurrenceIds(new Set());
    setLanguageOptions([NO_CAPTION_OPTION]);
    setPreferredLanguage(null);
    setIsDetectingLanguages(false);
    batches.clear();
  }

  function applySourceText(next: string): DetectedYouTubeLink[] {
    const links = detectYouTubeLinks(next);
    setSourceUrl(next);
    setDetectedLinks(links);
    if (!next.trim()) {
      resetDetectedResults();
    }
    return links;
  }

  async function refreshDetectedLanguages(
    nextVideos: ResultVideo[],
    generation: number,
    occurrenceLimit = YOUTUBE_LANGUAGE_PROBE_LIMIT
  ): Promise<void> {
    const groups = groupsForVideos(nextVideos);
    if (groups.length === 0 || occurrenceLimit <= 0) {
      setLanguageOptions([NO_CAPTION_OPTION]);
      setPreferredLanguage(null);
      return;
    }
    let remaining = occurrenceLimit;
    const limitedGroups: DownloadGroup[] = [];
    for (const group of groups) {
      if (remaining <= 0) break;
      const occurrenceIds = group.occurrenceIds.slice(0, remaining);
      if (occurrenceIds.length === 0) continue;
      limitedGroups.push({ scanPlanId: group.scanPlanId, occurrenceIds });
      remaining -= occurrenceIds.length;
    }
    if (limitedGroups.length === 0) {
      setLanguageOptions([NO_CAPTION_OPTION]);
      setPreferredLanguage(null);
      return;
    }
    const probeToken = ++languageProbeTokenRef.current;
    setIsDetectingLanguages(true);
    const tracks: YouTubeTranscriptTrack[] = [];
    try {
      for (const group of limitedGroups) {
        if (generation !== scanGenerationRef.current) return;
        try {
          const response = await inspectYouTubeTranscripts({
            clientOperationId: createClientId("youtube-transcript-operation"),
            scanPlanId: group.scanPlanId,
            occurrenceIds: group.occurrenceIds
          });
          if (generation !== scanGenerationRef.current) return;
          for (const occurrence of response.occurrences) {
            tracks.push(...occurrence.tracks);
          }
        } catch (error) {
          recoverFromHelperFailure(error);
          // Every remaining probe would hit the same broken helper.
          if (helperRecoveryKind(error) === "reinstall") break;
          continue;
        }
      }
      if (generation !== scanGenerationRef.current) return;
      const options = collectLanguageOptions(tracks);
      setLanguageOptions(options);
      setPreferredLanguage((current) => pickPreferredLanguage(options, current));
    } finally {
      // Only the latest probe may clear the flag; an aborted probe must not
      // clobber a newer in-flight detect (which would re-enable Language mid-work).
      if (probeToken === languageProbeTokenRef.current) {
        setIsDetectingLanguages(false);
      }
    }
  }

  function ensureLanguageOptionsForSelection(): void {
    if (isDetectingLanguages || activeRun) return;
    if (languageOptions.some((option) => option.tag !== "")) return;
    const selected = videos.filter((video) => selectedOccurrenceIds.has(video.item.occurrenceId));
    const targets = selected.length > 0 ? selected : availableVideos;
    if (targets.length === 0) return;
    const generation = scanGenerationRef.current;
    void refreshDetectedLanguages(targets, generation, YOUTUBE_LANGUAGE_PROBE_LIMIT);
  }

  async function handleScan(urlOverride?: string, nextPlaylistMode?: YouTubePlaylistMode): Promise<void> {
    const raw = (urlOverride ?? sourceUrl).trim();
    const links = detectYouTubeLinks(raw);
    const complete = links.filter((link) => link.complete);
    const fallback = complete.length > 0 ? complete : links.filter((link) => Boolean(firstCompleteYouTubeLink(link.canonicalUrl)));
    await scanCompleteLinks(fallback.length > 0 ? fallback : complete, nextPlaylistMode);
  }

  async function scanCompleteLinks(
    links: DetectedYouTubeLink[],
    nextPlaylistMode?: YouTubePlaylistMode,
    autoStart = false
  ): Promise<void> {
    if (!ensureDestinationFolder()) return;
    const unique = links.filter((link, index) => links.findIndex((candidate) => candidate.canonicalUrl === link.canonicalUrl) === index);
    const complete = unique.filter((link) => link.complete);
    if (complete.length === 0) {
      toast.error("Enter a YouTube URL first");
      return;
    }
    if (!helperReady) {
      toast.error("YouTube helper is not ready", { description: helperError?.message ?? "Native discovery is blocked until helper integrity passes." });
      return;
    }
    if (!autoStart && downloadBusyRef.current) {
      // An edit must not opt in unselected rows from a pre-existing playlist
      // or other URLs that were already in the field when Download was clicked.
      // A temporarily malformed URL (e.g. a missing newline) must not
      // erase the selection boundary when the user corrects it.
      const previous = previousSources.current;
      for (const link of complete) {
        if (previous.has(link.canonicalUrl)) continue;
        if (link.playlistId && [...previous].some(url => url.startsWith(link.canonicalUrl))) continue;
        previous.add(link.canonicalUrl);
        if (link.kind === "video" && link.videoId && submittedVideos.current.has(link.videoId)) continue;
        deferredLinksRef.current.set(link.canonicalUrl, link);
      }
      setDeferredLinkCount(deferredLinksRef.current.size);
      return;
    }
    const fingerprint = completeLinkFingerprint(complete);
    lastFingerprintRef.current = fingerprint;
    transcriptInspectionGenerationRef.current += 1;
    languageProbeTokenRef.current += 1;
    setScanPlans([]);
    setVideos([]);
    setSelectedOccurrenceIds(new Set());
    setLanguageOptions([NO_CAPTION_OPTION]);
    setPreferredLanguage(null);
    setIsDetectingLanguages(false);
    setIsScanning(true);
    setQueueSection("queue");
    const generation = ++scanGenerationRef.current;
    const mergedPlans: ScanYouTubeSourceResponse[] = [];
    const mergedVideos: ResultVideo[] = [];
    const seenVideoIds = new Set<string>();
    try {
      for (const link of complete) {
        const resolvedPlaylistMode = nextPlaylistMode ?? playlistModeRef.current;
        const nextScan = await retryWhileBusy(() => scanYouTubeSource({
          clientOperationId: createClientId("youtube-operation"),
          url: link.canonicalUrl,
          playlistMode: isAmbiguousWatchPlaylist(link.canonicalUrl) ? resolvedPlaylistMode : undefined
        }), { isCurrent: () => generation === scanGenerationRef.current && helperViewMountedRef.current });
        if (generation !== scanGenerationRef.current) return;
        transcriptInspectionGenerationRef.current += 1;
        mergedPlans.push(nextScan);
        for (const item of nextScan.items) {
          if (seenVideoIds.has(item.videoId)) continue;
          seenVideoIds.add(item.videoId);
          mergedVideos.push({ scanPlanId: nextScan.scanPlanId, item });
        }
        setScanPlans([...mergedPlans]);
        setVideos([...mergedVideos]);
        const available = mergedVideos
          .filter((video) => video.item.availability === "available")
          .map((video) => video.item);
        setSelectedOccurrenceIds(new Set(available.map((item) => item.occurrenceId)));
      }
      if (generation === scanGenerationRef.current) {
        // A video scan already carries its captions, so this probe answers instantly. Playlist
        // entries carry none: probing a sample would launch yt-dlp per entry and hold the single
        // discovery slot for a minute, so playlists are probed lazily (Language focus, or Download).
        const videoPlans = new Set(mergedPlans.filter(plan => plan.kind === "video").map(plan => plan.scanPlanId));
        const captionedVideos = mergedVideos.filter(video => videoPlans.has(video.scanPlanId));
        // Probe a bounded sample only — never full-playlist caption inspection after scan.
        if (captionedVideos.length > 0) {
          await refreshDetectedLanguages(captionedVideos, generation, YOUTUBE_LANGUAGE_PROBE_LIMIT);
        }
      }
      if (autoStart && generation === scanGenerationRef.current) setAutoStartPending(true);
    } catch (error) {
      if (generation !== scanGenerationRef.current) return;
      const message = formatYouTubeInvokeError(error);
      if (autoStart) setQueueFailure({ stage: "scan", message });
      toast.error("YouTube scan failed", { description: message });
      recoverFromHelperFailure(error);
    } finally {
      if (generation === scanGenerationRef.current) setIsScanning(false);
    }
  }

  useEffect(() => {
    if (!runSnapshot) return;
    if (!isYouTubeRunTerminal(runSnapshot.state)) return;
    if (runSnapshot.state === "cancelled") settleCancellation(runSnapshot.runId);
    for (const item of runSnapshot.items) {
      if (!["completed", "completed_with_warnings", "skipped_existing"].includes(item.state)) {
        submittedVideos.current.delete(item.videoId);
      }
    }
  }, [runSnapshot, settleCancellation]);

  // Discover one waiting source at a time. Large pastes cannot evict
  // each other's plans or spend the entire scan TTL waiting in line.
  useEffect(() => {
    if (downloadBusy || suspended || queueFailure || isScanning || autoStartPending || drainingLink
        || batches.pendingVideos() > 0 || !helperReady || isCancelling) return;
    const next = deferredLinksRef.current.values().next().value;
    if (!next) return;
    setDrainingLink(true);
    void scanCompleteLinks([next], undefined, true).finally(() => {
      setDrainingLink(false);
    });
  }, [downloadBusy, suspended, queueFailure, deferredLinkCount, isScanning, autoStartPending, drainingLink, helperReady, isCancelling, batches]);

  useEffect(() => {
    if (!autoStartPending || isScanning || downloadBusy || queueFailure) return;
    setAutoStartPending(false);
    // Transfer ownership to the sequencer only after a successful scan.
    removeWaitingLink();
    const targets = videos.filter((video) => video.item.availability === "available"
      && !submittedVideos.current.has(video.item.videoId));
    if (targets.length === 0) {
      toast.message("Nothing to download", { description: "No new downloadable videos in the waiting link." });
      return;
    }
    void startDownloads(targets, true);
  }, [autoStartPending, isScanning, downloadBusy, queueFailure, videos]);

  function removeWaitingLink() {
    const url = deferredLinksRef.current.keys().next().value;
    if (url !== undefined) deferredLinksRef.current.delete(url);
    setDeferredLinkCount(deferredLinksRef.current.size);
  }

  function resolveQueueFailure(skip: boolean) {
    if (!queueFailure || batches.isStarting()) return;
    setQueueFailure(null);
    if (queueFailure.stage === "scan") {
      if (skip) removeWaitingLink();
      return;
    }
    if (skip) void batches.skip();
    else void batches.retry();
  }

  function requestAutoScan(links: DetectedYouTubeLink[]): void {
    const fingerprint = completeLinkFingerprint(links);
    if (!fingerprint) return;
    if (!downloadBusyRef.current && fingerprint === lastFingerprintRef.current) return;
    void scanCompleteLinks(links.filter((link) => link.complete));
  }

  function scheduleAutoScan(links: DetectedYouTubeLink[]): void {
    if (autoScanTimerRef.current !== null) {
      window.clearTimeout(autoScanTimerRef.current);
    }
    setPendingInput(downloadBusyRef.current);
    autoScanTimerRef.current = window.setTimeout(() => {
      autoScanTimerRef.current = null;
      setPendingInput(false);
      requestAutoScan(links);
    }, YOUTUBE_AUTO_SCAN_DEBOUNCE_MS);
  }

  function openDestinationFolderGate(): void {
    setFolderGateOpen(true);
  }

  function ensureDestinationFolder(): boolean {
    if (hasDestinationFolder) return true;
    openDestinationFolderGate();
    return false;
  }

  function handleSourcePointerDown(event: PointerEvent<HTMLTextAreaElement>): void {
    if (hasDestinationFolder) return;
    event.preventDefault();
    openDestinationFolderGate();
  }

  function handleSourceFocus(event: FocusEvent<HTMLTextAreaElement>): void {
    if (hasDestinationFolder) return;
    event.currentTarget.blur();
    openDestinationFolderGate();
  }

  function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>): void {
    if (!ensureDestinationFolder()) {
      event.preventDefault();
      return;
    }
    const pasted = event.clipboardData.getData("text");
    if (!pasted) return;
    const target = event.currentTarget;
    const start = target.selectionStart ?? sourceUrl.length;
    const end = target.selectionEnd ?? sourceUrl.length;
    const replacingAll = start === 0 && end >= sourceUrl.length;
    const next = replacingAll || !sourceUrl.trim()
      ? pasted
      : `${sourceUrl.slice(0, start)}${pasted}${sourceUrl.slice(end)}`;
    event.preventDefault();
    if (autoScanTimerRef.current !== null) {
      window.clearTimeout(autoScanTimerRef.current);
      autoScanTimerRef.current = null;
      setPendingInput(false);
    }
    const links = detectYouTubeLinks(next);
    setSourceUrl(next);
    setDetectedLinks(links);
    window.setTimeout(() => syncSearchInputHeight(true), 0);
    if (!next.trim()) {
      resetDetectedResults();
      return;
    }
    const complete = links.find((link) => link.complete) ?? null;
    if (!complete) return;
    // Replacing the field with one explicit URL may intentionally select a
    // previously skipped source. Already submitted videos are still filtered.
    if (replacingAll && links.length === 1) previousSources.current.delete(complete.canonicalUrl);
    requestAutoScan(links);
  }

  function handleSourceChange(next: string): void {
    if (!ensureDestinationFolder()) return;
    const links = applySourceText(next);
    if (!next.trim()) {
      if (autoScanTimerRef.current !== null) {
        window.clearTimeout(autoScanTimerRef.current);
        autoScanTimerRef.current = null;
        setPendingInput(false);
      }
      return;
    }
    scheduleAutoScan(links);
  }

  function handleSearchKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    if (!ensureDestinationFolder()) {
      event.preventDefault();
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      if (autoScanTimerRef.current !== null) {
        window.clearTimeout(autoScanTimerRef.current);
        autoScanTimerRef.current = null;
        setPendingInput(false);
      }
      void handleScan();
    }
  }

  /**
   * Inspects the captions of a Download click's occurrences. Every outcome is explicit so the
   * click is never dropped silently: `failed` has already toasted its reason, and the caller
   * reports `superseded`. While another lookup holds the discovery slot this waits and retries
   * for a bounded time instead of failing.
   */
  async function requestTranscriptInspection(
    scanPlanId: string,
    occurrenceIds: string[]
  ): Promise<InspectionOutcome<InspectYouTubeTranscriptsResponse>> {
    if (occurrenceIds.length === 0) {
      toast.error("Choose at least one public occurrence");
      return { kind: "failed" };
    }
    if (!helperReady) {
      toast.error("YouTube helper is not ready", {
        description: helperError?.message ?? "Download YouTube helpers to continue."
      });
      return { kind: "failed" };
    }
    const requestGeneration = transcriptInspectionGenerationRef.current + 1;
    transcriptInspectionGenerationRef.current = requestGeneration;
    // Stop waiting, and never launch another attempt, once the view is gone or a newer request or scan replaced this one.
    const isCurrent = () => helperViewMountedRef.current
      && requestGeneration === transcriptInspectionGenerationRef.current;
    try {
      const response = await retryWhileBusy(
        () => inspectYouTubeTranscripts({
          clientOperationId: createClientId("youtube-transcript-operation"),
          scanPlanId,
          occurrenceIds
        }),
        { isCurrent, onWaiting: () => setWaitingForLookup(true) }
      );
      if (!isCurrent()) return { kind: "superseded" };
      const requestedOccurrenceIds = occurrenceIds;
      const responseMatchesRequest = response.occurrences.length === requestedOccurrenceIds.length
        && response.occurrences.every((occurrence, index) => occurrence.occurrenceId === requestedOccurrenceIds[index]);
      if (!responseMatchesRequest) throw new Error("Transcript inspection response did not match the current occurrence selection.");
      return { kind: "ready", response };
    } catch (error) {
      if (!isCurrent()) return { kind: "superseded" };
      if (needsPlanRefresh(error)) throw error;
      toast.error("Transcript inspection failed", {
        description: describeBusyFailure(error) ?? formatYouTubeInvokeError(error)
      });
      recoverFromHelperFailure(error);
      return { kind: "failed" };
    } finally {
      setWaitingForLookup(false);
    }
  }

  async function pickOutputDirectory(): Promise<string | null> {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: outputDir || undefined });
      if (typeof picked === "string" && picked.trim()) {
        const nextOutputDir = await persistYouTubeOutputDir(picked.trim());
        setOutputDir(nextOutputDir);
        return nextOutputDir;
      }
      return null;
    } catch (error) {
      toast.error("Folder picker failed", { description: formatYouTubeInvokeError(error) });
      return null;
    }
  }

  async function confirmDestinationFolderFromGate(): Promise<void> {
    const picked = await pickOutputDirectory();
    if (!picked) return;
    setFolderGateOpen(false);
    window.setTimeout(() => sourceInputRef.current?.focus(), 0);
  }

  /** Starts one batch.  The reason it did not start is returned so a sequence can report it. */
  async function startGroup(group: DownloadGroup, context: BatchContext): Promise<BatchStartResult> {
    const scan = scanPlans.find((plan) => plan.scanPlanId === group.scanPlanId);
    if (!scan || group.occurrenceIds.length === 0) {
      toast.error("Choose at least one public occurrence");
      return { started: false, reason: "no public videos were selected" };
    }
    if (!helperReady) {
      if (helperStatus === "pending") {
        toast.error("Checking YouTube helpers…", { description: "Start the download again in a moment." });
      } else {
        toast.error("YouTube helper is not ready", {
          description: helperError?.message ?? "Download YouTube helpers to continue."
        });
      }
      return { started: false, reason: "the YouTube helpers are not ready" };
    }
    if (context.batchNumber === 1) captionsNoticeShownRef.current = false;
    setSelectedOccurrenceIds(new Set(group.occurrenceIds));
    setIsStarting(true);
    setStartingOccurrenceIds(new Set(group.occurrenceIds));
    // A click belongs to the scan it was made on, even during navigation.
    const clickScanGeneration = scanGenerationRef.current;
    const clickStillWanted = () => helperViewMountedRef.current && scanGenerationRef.current === clickScanGeneration;
    try {
      const resolvedOutputDir = outputDir.trim() || await pickOutputDirectory();
      if (!resolvedOutputDir) {
        toast.message("Download not started", { description: "Choose a destination folder to start downloading." });
        return { started: false, reason: "no destination folder was chosen" };
      }
      const send = (request: StartYouTubeDownloadRequest) => retryWhileBusy(
        () => startYouTubeDownload(request),
        { isCurrent: clickStillWanted, onWaiting: () => setWaitingForLookup(true) }
      );
      const submit = async (scanPlanId: string) => {
        if (downloadMode !== "video_only") {
          const inspection = await requestTranscriptInspection(scanPlanId, group.occurrenceIds);
          if (inspection.kind === "superseded") {
            if (helperViewMountedRef.current) {
              const notice = supersededClickMessage();
              toast.message(notice.title, { description: notice.description });
            }
            return { started: false as const, reason: "the video list changed" };
          }
          // A failed inspection has already told the user why.
          if (inspection.kind !== "ready") return { started: false as const, reason: "transcript inspection failed" };
          const inspected = inspection.response;
          const missingCaptions = inspected.occurrences.some((occurrence) => occurrence.tracks.length === 0);
          // Once per Download all, not once per batch.
          if (missingCaptions && downloadMode === "video_and_transcript" && !captionsNoticeShownRef.current) {
            captionsNoticeShownRef.current = true;
            toast.message("No captions on YouTube", {
              description: "This video has no uploader or automatic captions. The download will continue and save the video only."
            });
          }
        }
        // Preserve the exact request across an ambiguous IPC failure. Native
        // replay is keyed by submission ID AND the request fingerprint.
        group.submission = {
          clientSubmissionId: createClientId("youtube-submission"),
          scanPlanId,
          selectedOccurrenceIds: group.occurrenceIds,
          outputDir: resolvedOutputDir,
          mode: downloadMode,
          maxHeight,
          preferredLanguage,
          fallbackLanguages,
          allowAutomaticCaptions: true,
          continueWithoutTranscript: true
        };
        return send(group.submission);
      };
      let response;
      try {
        response = await (group.submission ? send(group.submission) : submit(scan.scanPlanId));
      } catch (error) {
        if (!needsPlanRefresh(error)) throw error;
        group.submission = undefined;
        // Only an explicit eviction/expiry permits a new plan. A transport
        // failure could hide an already accepted submission.
        const refreshed = await retryWhileBusy(() => scanYouTubeSource({
          clientOperationId: createClientId("youtube-operation"),
          url: scan.canonicalUrl,
          playlistMode: scan.kind
        }), { isCurrent: clickStillWanted });
        const selected = new Map(scan.items.map(item => [item.occurrenceId, item.videoId]));
        const current = new Map(refreshed.items.filter(item => item.availability === "available")
          .map(item => [item.occurrenceId, item.videoId]));
        if (!group.occurrenceIds.every(id => current.has(id) && current.get(id) === selected.get(id))) {
          throw new Error("The selected videos changed. Scan the links again.");
        }
        response = await submit(refreshed.scanPlanId);
      }
      if ("started" in response) return response;
      const selected = new Set(group.occurrenceIds);
      for (const item of scan.items) {
        if (selected.has(item.occurrenceId)) submittedVideos.current.add(item.videoId);
      }
      setAcceptedRun(response.receipt.runId);
      latestRunIdRef.current = response.receipt.runId;
      latestRevisionRef.current = 0;
      runOutputDirRef.current = resolvedOutputDir;
      setQueueSection("active");
      setRunSnapshot(null);
      return { started: true, runId: response.receipt.runId };
    } catch (error) {
      if (error instanceof BusyRetryCancelled) {
        // Nothing was started: say so unless the view is already gone.
        if (helperViewMountedRef.current) {
          const notice = supersededClickMessage();
          toast.message(notice.title, { description: notice.description });
        }
        return { started: false, reason: "the video list changed" };
      }
      const reason = describeBusyFailure(error) ?? formatYouTubeInvokeError(error);
      toast.error("YouTube download could not start", { description: reason });
      recoverFromHelperFailure(error);
      // Only this explicit pre-admission rejection allows changing a frozen
      // request. Transport failures may hide a successful submission.
      const changeFolder = youtubeErrorFromUnknown(error).code === "OUTPUT_ROOT_INVALID";
      if (changeFolder) group.submission = undefined;
      return { started: false, reason, changeFolder };
    } finally {
      setIsStarting(false);
      setStartingOccurrenceIds(NO_OCCURRENCES);
      setWaitingForLookup(false);
    }
  }

  async function startDownloads(targets: ResultVideo[], deferred = false): Promise<void> {
    // A repeat click while a start is in flight is ignored: its button already shows the loading
    // state, and a second call would supersede the first one's inspection and drop that click.
    if (batches.isStarting()) return;
    if (acceptedRun || isScanning || (!deferred && (drainingLink || autoStartPending))) return;
    const planGroups = groupsForVideos(targets);
    if (planGroups.length === 0) {
      toast.error("Choose at least one public occurrence");
      return;
    }
    // One run takes at most 100 videos: a larger selection queues as batches, one after another.
    const groups = splitIntoRuns(planGroups);
    const batching = batchingNotice(
      planGroups.reduce((total, group) => total + group.occurrenceIds.length, 0),
      planGroups.length,
      groups.length
    );
    if (batching) toast.message(batching.title, { description: batching.description });
    // Failed starts retain their batch and every successor for explicit retry.
    if (!deferred) {
      previousSources.current = new Set(detectedLinks.filter(link => link.complete).map(link => link.canonicalUrl));
      submittedVideos.current.clear();
    }
    await batches.begin(groups);
  }

  // `isStarting` is a dependency so a run that ended while its start was still finishing is seen.
  useEffect(() => {
    if (!runSnapshot || !isYouTubeRunTerminal(runSnapshot.state)) return;
    void batches.onRunTerminal(runSnapshot.runId);
  }, [runSnapshot, isStarting, batches]);

  async function handleStart(): Promise<void> {
    await startDownloads(videos.filter((video) => selectedOccurrenceIds.has(video.item.occurrenceId)));
  }

  async function handleDownloadOne(video: ResultVideo): Promise<void> {
    await startDownloads([video]);
  }

  async function handleCancel(): Promise<void> {
    if (!runSnapshot || !activeRun) return;
    cancelledHere.current = runSnapshot.runId;
    clearWaiting();
    setIsCancelling(true);
    try {
      const snapshot = await cancelYouTubeDownload({ runId: runSnapshot.runId });
      applyRunSnapshot(snapshot);
    } catch (error) {
      cancelledHere.current = null;
      toast.error("Could not cancel YouTube run", { description: formatYouTubeInvokeError(error) });
    } finally {
      setIsCancelling(false);
    }
  }

  async function handlePause(): Promise<void> {
    if (!runSnapshot || !canPauseRun) return;
    setIsPausing(true);
    try {
      const snapshot = await pauseYouTubeDownload({ runId: runSnapshot.runId, expectedRevision: runSnapshot.revision });
      applyRunSnapshot(snapshot);
    } catch (error) {
      toast.error("Could not pause YouTube run", { description: formatYouTubeInvokeError(error) });
    } finally {
      setIsPausing(false);
    }
  }

  async function handleResume(): Promise<void> {
    if (!runSnapshot || !canResumeRun) return;
    setIsResuming(true);
    try {
      const snapshot = await resumeYouTubeDownload({ runId: runSnapshot.runId, expectedRevision: runSnapshot.revision });
      applyRunSnapshot(snapshot);
    } catch (error) {
      toast.error("Could not resume YouTube run", { description: formatYouTubeInvokeError(error) });
    } finally {
      setIsResuming(false);
    }
  }

  async function openCompletedOccurrenceFolder(occurrenceId: string): Promise<void> {
    const fallbackPath = (runOutputDirRef.current.trim() || outputDir).trim();
    if (!fallbackPath) {
      toast.warning("Folder unavailable", {
        description: "Choose a download folder before opening completed files."
      });
      return;
    }
    try {
      // V1 item snapshots omit per-occurrence media paths; open the run outputDir.
      const opened = await openYouTubeDownloadFolder({
        runId: runSnapshot?.runId ?? null,
        occurrenceId,
        outputDir: fallbackPath
      });
      if (isTauriRuntime() && !(runSnapshot?.runId.startsWith(YOUTUBE_UI_MOCK_RUN_PREFIX))) {
        toast.success("Folder opened", { description: opened.path });
      } else {
        toast.info("Folder opener is only available in the Tauri desktop runtime", {
          description: opened.path
        });
      }
    } catch (error) {
      toast.error("Open folder failed", { description: formatYouTubeInvokeError(error) });
    }
  }

  function handlePlaylistModeChange(nextMode: YouTubePlaylistMode): void {
    setPlaylistMode(nextMode);
    const complete = detectedLinks.filter((link) => link.complete);
    if (complete.length > 0) {
      lastFingerprintRef.current = "";
      void scanCompleteLinks(complete, nextMode);
    }
  }

  function renderRunControls() {
    if (activeRun) {
      return (
        <>
          <Button type="button" size="xs" variant="outline" onClick={() => void (canResumeRun ? handleResume() : handlePause())} loading={isPausing || isResuming} loadingLabel={canResumeRun ? "Resuming" : "Pausing"} disabled={(!canPauseRun && !canResumeRun) || isCancelling}>
            {canResumeRun ? <Play aria-hidden="true" /> : <Pause aria-hidden="true" />}
            {canResumeRun ? "Resume" : "Pause"}
          </Button>
          <Button type="button" size="xs" variant="outline" onClick={() => void handleCancel()} loading={isCancelling} loadingLabel="Cancelling" disabled={!activeRun}>
            <Square aria-hidden="true" />
            Cancel
          </Button>
        </>
      );
    }
    return null;
  }

  function retryHistoryVideo() {
    if (!retrySource) return;
    const source = retrySource;
    setRetrySource(null);
    const links = detectYouTubeLinks(source);
    const link = links[0];
    if (links.length !== 1 || !link.complete || link.kind !== "video" || link.playlistId) {
      toast.error("This history entry has no individual video link.");
      return;
    }
    onShowDownloads?.();
    if (hasQueue || suspended || isScanning || !helperReady || !hasDestinationFolder) {
      toast.message("Finish the queue and check the helper and download folder before retrying.");
      return;
    }
    submittedVideos.current.clear();
    previousSources.current = new Set([link.canonicalUrl]);
    applySourceText(link.canonicalUrl);
    deferredLinksRef.current.set(link.canonicalUrl, link);
    setDeferredLinkCount(deferredLinksRef.current.size);
  }

  if (mode === "background") return null;
  if (mode === "history") {
    return (
      <>
      {player ? (
        <div
          className="lv-workspace youtube-history-workspace youtube-player-workspace"
          data-player-open="true"
        >
          <YouTubePlayerPane
            session={player}
            onClose={() => {
              setPlayer(null);
              setPlayerClosedCount((count) => count + 1);
            }}
          />
        </div>
      ) : null}
      <Dialog open={retrySource !== null} onOpenChange={open => { if (!open) setRetrySource(null); }}
        title="Download again?" description="This starts a new scan using your current settings.">
        <p>{downloadMode === "video_only" ? "Video only" : downloadMode === "transcript_only" ? "Transcript only" : "Video and transcript"} · {maxHeight ? maxHeight + "p" : "Best quality"}</p>
        <p>{outputDir || "Choose a destination in Downloads first."}</p>
        <p>If a partial folder remains, move it aside or choose another destination before retrying.</p>
        {videos.length > 0 && <p>This will replace your current scan and selection.</p>}
        <div className="youtube-folder-gate-actions">
          <Button variant="ghost" onClick={() => setRetrySource(null)}>Cancel</Button>
          <Button onClick={retryHistoryVideo}>Start new download</Button>
        </div>
      </Dialog>
      <YouTubeHistoryPage
        hidden={player !== null}
        playerClosedCount={playerClosedCount}
        onPlay={setPlayer}
        onRetry={setRetrySource}
        onOpenFolder={async (entry) => {
          try {
            await openYouTubeDownloadFolder({
              runId: entry.runId,
              occurrenceId: null,
              outputDir: entry.outputDir
            });
          } catch (error) {
            toast.error("Could not open folder", { description: formatYouTubeInvokeError(error) });
          }
        }}
      />
      </>
    );
  }

  return (
    <div className="youtube-view" data-has-results={videos.length > 0 || isScanning || undefined}>
      <div className="youtube-live-announcer" role="status" aria-live="polite">{liveAnnouncement}</div>
      <YouTubeResumePanel />
      {helperStatus !== "ready" && nativeRuntime ? (
        <div className="youtube-helper-error" role="alert">
          {helperStatus === "pending" ? (
            <p>Checking signed YouTube helpers…</p>
          ) : (
            <>
              <p>
                {helperError?.message ??
                  "YouTube needs a one-time signed helper pack (~220 MB). It installs inside LinkVaultData and is not bundled in the app installer."}
              </p>
              <Button
                type="button"
                variant="outline"
                disabled={isInstallingHelpers}
                onClick={() => void installYouTubeHelpers()}
              >
                {isInstallingHelpers ? "Downloading helpers…" : "Download YouTube helpers"}
              </Button>
            </>
          )}
        </div>
      ) : null}

      <div className="youtube-search-stage">
        <div className="youtube-search-field">
          <Textarea
            ref={sourceInputRef}
            value={sourceUrl}
            onChange={(event) => handleSourceChange(event.target.value)}
            onPaste={handlePaste}
            onPointerDown={handleSourcePointerDown}
            onFocus={handleSourceFocus}
            onKeyDown={handleSearchKeyDown}
            placeholder="Paste a YouTube URL, or several links at once"
            aria-label="Public YouTube URL"
            spellCheck={false}
            rows={1}
            className="youtube-search-input min-h-0"
          />
        </div>

        <div className="youtube-control-cluster youtube-options-row">
          <label className="youtube-cluster-field youtube-option-mode">
            <span>Mode</span>
            <Select value={downloadMode} onChange={(event) => setDownloadMode(event.target.value as YouTubeDownloadMode)} disabled={hasQueue} aria-label="YouTube capture mode">
              <option value="video_and_transcript">Video + transcript</option>
              <option value="video_only">Video only</option>
              <option value="transcript_only">Transcript only</option>
            </Select>
          </label>
          <label className="youtube-cluster-field youtube-option-quality">
            <span>Quality</span>
            <Select value={String(maxHeight ?? "best")} onChange={(event) => setMaxHeight(event.target.value === "best" ? null : Number(event.target.value) as StartYouTubeDownloadRequest["maxHeight"])} disabled={hasQueue} aria-label="Maximum video height">
              <option value="best">Best available</option>
              <option value="2160">2160p</option>
              <option value="1440">1440p</option>
              <option value="1080">1080p</option>
              <option value="720">720p</option>
              <option value="480">480p</option>
            </Select>
          </label>
          <label className="youtube-cluster-field youtube-option-language">
            <span>{isDetectingLanguages ? "Language…" : "Language"}</span>
            <Select
              value={preferredLanguage ?? ""}
              onChange={(event) => setPreferredLanguage(event.target.value.trim() || null)}
              onFocus={() => ensureLanguageOptionsForSelection()}
              disabled={hasQueue || isDetectingLanguages}
              aria-label="Preferred transcript language"
            >
              {languageOptions.map((option) => (
                <option key={option.tag || "no-caption"} value={option.tag}>{option.label}</option>
              ))}
            </Select>
          </label>
          <label className="youtube-cluster-field youtube-cluster-folder">
            <span>Save to</span>
            <button
              type="button"
              className="youtube-folder-field"
              onClick={() => void pickOutputDirectory()}
              disabled={hasQueue && !queueFailure?.changeFolder}
              aria-label="YouTube output directory"
              title={outputDir || "Choose a folder"}
            >
              <Folder aria-hidden="true" />
              <span className="youtube-folder-path">{outputDir || "Choose a folder"}</span>
            </button>
          </label>
          {ambiguousPlaylistSource ? (
            <label className="youtube-cluster-field youtube-option-playlist">
              <span>Video + playlist</span>
              <Select
                value={playlistMode}
                onChange={(event) => handlePlaylistModeChange(event.target.value as YouTubePlaylistMode)}
                disabled={isScanning || hasQueue}
                aria-label="When URL includes a video and playlist"
              >
                <option value="video">This video only</option>
                <option value="playlist">Entire playlist</option>
              </Select>
            </label>
          ) : null}
        </div>
      </div>

      <section className="youtube-results" aria-label="Detected YouTube links">
          {multipleResults || activeRun ? (
            <div className="youtube-results-toolbar">
              {multipleResults && showQueueDownloads ? (
                <Button
                  type="button"
                  size="xs"
                  variant="primary"
                  className="youtube-download-overlay-button"
                  onClick={() => void handleStart()}
                  loading={isStarting}
                  loadingLabel="Starting"
                  disabled={availableVideos.length === 0 || !helperReady || activeRun}
                >
                  Download all
                </Button>
              ) : null}
              {renderRunControls()}
            </div>
          ) : null}
          {runFailureNotice ? (
            <p className="youtube-run-error" role="alert">{runFailureNotice}</p>
          ) : null}
          {/* One persistent live region, so a note added later is announced. */}
          <div className="youtube-scan-notes" role="status" aria-live="polite">
            {scanNotes.map((note) => (
              <p key={note.key} className="youtube-scan-note">{note.text}</p>
            ))}
            {queueFailure ? (
              <div className="youtube-scan-note">
                <p>Queue paused. {queueFailure.message}{queueFailure.changeFolder ? " Choose a new Save to folder before retrying." : ""}</p>
                <Button type="button" size="xs" variant="primary" disabled={!helperReady} onClick={() => resolveQueueFailure(false)}>
                  Retry
                </Button>{" "}
                <Button type="button" size="xs" variant="outline" onClick={() => resolveQueueFailure(true)}>
                  {queueFailure.stage === "scan" ? "Skip link" : "Skip batch"}
                </Button>{" "}
                <Button type="button" size="xs" variant="outline" onClick={clearWaiting}>Clear queue</Button>
              </div>
            ) : suspended && hasQueue ? (
              <div className="youtube-scan-note">
                Continue the interrupted download to resume this queue.{" "}
                <Button type="button" size="xs" variant="outline" onClick={clearWaiting}>Clear queue</Button>
              </div>
            ) : null}
            {deferredLinkCount > 0 ? (
              <p className="youtube-scan-note">
                {deferredLinkCount === 1 ? "1 new link is" : `${deferredLinkCount} new links are`} waiting. Keep the app open to download queued links.
              </p>
            ) : null}
          </div>
          <div className="queue-section-tabs youtube-queue-section-tabs" role="group" aria-label="YouTube download queue sections">
            <YouTubeQueueSectionTab
              section="queue"
              label="Queue"
              value={queueCounts.queue}
              tone="queue"
              selected={queueSection === "queue"}
              onClick={() => setQueueSection("queue")}
            />
            <YouTubeQueueSectionTab
              section="active"
              label="Active"
              value={queueCounts.active}
              tone="primary"
              selected={queueSection === "active"}
              onClick={() => setQueueSection("active")}
            />
            <YouTubeQueueSectionTab
              section="completed"
              label="Completed"
              value={queueCounts.completed}
              tone="success"
              selected={queueSection === "completed"}
              onClick={() => setQueueSection("completed")}
            />
            <YouTubeQueueSectionTab
              section="failed"
              label="Failed"
              value={queueCounts.failed}
              tone="danger"
              selected={queueSection === "failed"}
              onClick={() => setQueueSection("failed")}
            />
          </div>
          <div
            className={`queue-section-panel queue-section-panel-${queueSection}`}
            aria-label={`${queueSection} YouTube downloads`}
          >
            <ol
              ref={queueWindow.listRef}
              style={queueWindow.style}
              className="youtube-result-list"
              aria-label="Scanned YouTube occurrences"
            >
              {queueWindow.rows.map(({ index, style }) => {
                const { video, state } = sectionVideos[index];
                const outcome = runItems.get(video.item.occurrenceId);
                const available = video.item.availability === "available";
                const availabilityLabel = video.item.availability === "unknown" ? "Unconfirmed" : "Unavailable";
                const rowRunContext: YouTubeRowRunContext = !outcome ? "idle" : activeRun ? "active" : "terminal";
                const status = youtubeItemStatusText(state, outcome?.phase ?? null, available, rowRunContext);
                const warningTexts = Array.from(new Set(
                  (outcome?.warnings ?? []).map((warning) => formatYouTubeWarning(warning))
                ));
                const errorText = state === "failed" && outcome?.error
                  ? formatYouTubeFailure(outcome.error)
                  : null;
                const percent = itemProgressPercent(video.item.occurrenceId, state, runSnapshot, currentProgress);
                // Byte counts describe the item that is downloading now; browser-only runs reuse the fields for item counts.
                const runBytes = state === "running"
                  && runSnapshot?.item?.occurrenceId === video.item.occurrenceId
                  && !isYouTubeSimulatedRun(runSnapshot.runId)
                  ? runSnapshot.progress
                  : null;
                const progressDetail = percent !== null ? youtubeProgressDetail(percent, runBytes) : "";
                const duration = formatDuration(video.item.durationSeconds);
                const kind = planKinds.get(video.scanPlanId) === "playlist" ? "playlist" : "video";
                const meta = [detectedKindLabel(kind), video.item.channelName, duration].filter(Boolean).join(" · ");
                const showRowDownload = showQueueDownloads && !multipleResults;
                const showInlineDownload = showQueueDownloads && multipleResults && available;
                const showFileAction = queueSection === "completed"
                  && (state === "completed" || state === "completed_with_warnings" || state === "skipped_existing");
                return (
                  <li
                    key={video.item.occurrenceId}
                    className="youtube-result-row"
                    ref={queueWindow.measure}
                    style={style}
                    data-index={index}
                    aria-posinset={index + 1}
                    aria-setsize={sectionVideos.length}
                    onFocus={() => queueWindow.setFocused(video.item.occurrenceId)}
                    onBlur={event => {
                      // A blur runs before the next focus. Keep both rows mounted during Tab.
                      if (!queueWindow.listRef.current?.contains(event.relatedTarget)) queueWindow.setFocused(null);
                    }}
                    data-state={state}
                    data-unavailable={!available || undefined}
                  >
                    <div className="youtube-result-copy">
                      <strong>{video.item.title}</strong>
                      <span>{meta || video.item.sourceUrl}</span>
                      {percent !== null ? (
                        <div className="youtube-result-progress">
                          <Progress value={percent} />
                          <span className="youtube-result-stage">
                            {state === "running" ? <LoaderCircle aria-hidden="true" className="lv-button-spinner youtube-result-spinner" /> : null}
                            <span aria-live="polite">{status}</span>
                            {progressDetail ? <span>{` · ${progressDetail}`}</span> : null}
                          </span>
                        </div>
                      ) : status ? (
                        <span className="youtube-result-status youtube-result-stage">
                          {state === "running" ? <LoaderCircle aria-hidden="true" className="lv-button-spinner youtube-result-spinner" /> : null}
                          <span aria-live="polite">{status}</span>
                        </span>
                      ) : null}
                      {warningTexts.map((text) => <span key={text} className="youtube-result-warning">{text}</span>)}
                      {errorText ? <span className="youtube-result-error" title={errorText}>{errorText}</span> : null}
                      {!available ? <span className="youtube-result-status">{availabilityLabel}</span> : null}
                    </div>
                    <div className="youtube-result-overlay">
                      {showFileAction ? (
                        <Button
                          type="button"
                          size="xs"
                          variant="ghost"
                          className="youtube-file-action"
                          onClick={() => void openCompletedOccurrenceFolder(video.item.occurrenceId)}
                          aria-label={`Open download folder for ${video.item.title}`}
                        >
                          <FolderOpen aria-hidden="true" />
                          File
                        </Button>
                      ) : null}
                      {showRowDownload ? (
                        <Button
                          type="button"
                          size="xs"
                          variant="primary"
                          className="youtube-download-overlay-button"
                          onClick={() => void handleDownloadOne(video)}
                          loading={startingOccurrenceIds.has(video.item.occurrenceId)}
                          loadingLabel="Starting"
                          disabled={isRowDownloadDisabled({ available, activeRun, helperReady, startInFlight: isStarting })}
                          aria-label={`Download occurrence ${video.item.ordinal}: ${video.item.title}`}
                        >
                          Download
                        </Button>
                      ) : null}
                      {showInlineDownload ? (
                        <Button
                          type="button"
                          size="xs"
                          variant="ghost"
                          onClick={() => void handleDownloadOne(video)}
                          loading={startingOccurrenceIds.has(video.item.occurrenceId)}
                          loadingLabel="Starting"
                          disabled={isRowDownloadDisabled({ available, activeRun, helperReady, startInFlight: isStarting })}
                          aria-label={`Download occurrence ${video.item.ordinal}: ${video.item.title}`}
                        >
                          Download
                        </Button>
                      ) : null}
                      {!multipleResults && queueSection === "active" ? renderRunControls() : null}
                    </div>
                  </li>
                );
              })}
              {queueSection === "queue" && isScanning && videos.length === 0 ? (
                <YouTubeScanSkeletonRows count={YOUTUBE_SCAN_SKELETON_COUNT} />
              ) : null}
              {!isScanning && sectionVideos.length === 0 ? (
                <li className="youtube-result-empty" aria-live="polite">
                  {queueSection === "queue" && videos.length === 0
                    ? "Paste a URL to scan"
                    : `No ${queueSection} videos`}
                </li>
              ) : null}
            </ol>
            {queueSection === "queue" && isScanning && videos.length > 0 ? (
              <ol className="youtube-result-list" aria-hidden="true">
                <YouTubeScanSkeletonRows count={1} />
              </ol>
            ) : null}
            {isScanning && queueSection === "queue" ? (
              <p className="youtube-scanning" role="status">Finding videos…</p>
            ) : null}
            {waitingForLookup ? (
              <p className="youtube-scanning" role="status">{WAITING_FOR_LOOKUP_MESSAGE}</p>
            ) : null}
          </div>
        </section>

      <Dialog
        open={folderGateOpen}
        onOpenChange={setFolderGateOpen}
        title="Choose a destination folder"
        description="Pick where YouTube downloads should be saved before pasting a link."
        className="youtube-folder-gate-dialog"
      >
        <div className="youtube-folder-gate-actions">
          <Button type="button" variant="outline" onClick={() => setFolderGateOpen(false)}>
            Cancel
          </Button>
          <Button type="button" variant="primary" onClick={() => void confirmDestinationFolderFromGate()}>
            <Folder aria-hidden="true" />
            Choose destination folder
          </Button>
        </div>
      </Dialog>
    </div>
  );
}

function formatYouTubeHistoryDate(timestamp: number): string {
  if (!timestamp) return "—";
  return new Date(timestamp * 1000).toLocaleString([], {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit"
  });
}

function formatYouTubeHistoryState(state: string): string {
  return state.split("_").join(" ");
}

const HISTORY_PAGE_SIZE = 50;

function YouTubeHistoryPage({
  hidden,
  playerClosedCount,
  onRetry,
  onOpenFolder,
  onPlay
}: {
  hidden: boolean;
  playerClosedCount: number;
  onRetry: (source: string) => void;
  onOpenFolder: (entry: YouTubeHistoryEntry) => void | Promise<void>;
  onPlay: (session: YouTubePlayerSession) => void;
}) {
  const [cursors, setCursors] = useState<YouTubeHistoryCursor[]>([]);
  const [entries, setEntries] = useState<YouTubeHistoryEntry[]>([]);
  const [hasOlder, setHasOlder] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    setLoading(true);
    setError(null);
    setEntries([]);
    // The extra row is a lookahead. Seek from the last displayed row.
    void listYouTubeHistory({ limit: HISTORY_PAGE_SIZE + 1, before: cursors[cursors.length - 1] })
      .then(page => {
        if (disposed) return;
        setHasOlder(page.length > HISTORY_PAGE_SIZE);
        setEntries(page.slice(0, HISTORY_PAGE_SIZE));
      })
      .catch((failure: unknown) => {
        if (!disposed) setError(formatYouTubeInvokeError(failure));
      })
      .finally(() => {
        if (!disposed) setLoading(false);
      });
    return () => { disposed = true; };
  }, [cursors]);

  const last = entries[entries.length - 1];
  return (
    <div
      className="lv-workspace download-history-workspace youtube-history-workspace"
      style={hidden ? { display: "none" } : undefined}
    >
      <div className="download-history-header youtube-history-header">
        <p className="download-history-count">
          {loading
            ? "Loading history…"
            : `Page ${cursors.length + 1} · ${entries.length} download${entries.length === 1 ? "" : "s"}`}
        </p>
        {(cursors.length > 0 || hasOlder || error) && (
          <nav aria-label="YouTube history pages">
            <Button size="xs" variant="ghost" disabled={loading || !cursors.length}
              onClick={() => setCursors(cursors.slice(0, -1))}>Newer</Button>
            <Button size="xs" variant="ghost" disabled={loading || !hasOlder || !last}
              onClick={() => setCursors([...cursors, { createdAt: last.createdAt, runId: last.runId }])}>Older</Button>
            {error && <Button size="xs" variant="ghost" onClick={() => setCursors([...cursors])}>Retry</Button>}
          </nav>
        )}
      </div>
      {error ? (
        <div className="youtube-helper-error" role="alert">{error}</div>
      ) : null}
      {!loading && entries.length === 0 && !error ? (
        <div className="download-history-empty youtube-history-empty" role="status">
          No downloaded YouTube history yet.
        </div>
      ) : null}
      {entries.length > 0 ? (
        <ol className="download-history-list youtube-history-list" aria-label="YouTube download history">
          {entries.map((entry) => {
            const when = formatYouTubeHistoryDate(entry.completedAt ?? entry.createdAt);
            const meta = [
              formatYouTubeHistoryState(entry.state),
              when,
              `${entry.videoCount} video${entry.videoCount === 1 ? "" : "s"}`
            ].join(" · ");
            return (
              <YouTubeHistoryRow
                key={entry.runId}
                entry={entry}
                meta={meta}
                onRetry={onRetry}
                refreshKey={playerClosedCount}
                onOpenFolder={onOpenFolder}
                onPlay={onPlay}
              />
            );
          })}
        </ol>
      ) : null}
    </div>
  );
}
