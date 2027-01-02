import { useVirtualizer, type Range } from "@tanstack/react-virtual";
import { ClippingAnnotationDialog } from "./ClippingAnnotationDialog";
import { postClipping, storeDraft } from "../library/clipping-drafts";
import { ReadingPlaces } from "../library/ReadingPlaces";
import { PageRail } from "./PageRail";
import { EditionName } from "./EditionName";
import { OcrReader, type TextAccess } from "../library/OcrReader";
import { offline, useOffline, type Places } from "../library/offline";
import { readPlaces, recordReadingChange } from "../library/reading-sync";
import type { Item } from "../library/home-api";
import { LibraryImage } from "../library/browser-session";
import {
  ArrowLeft,
  ChevronLeft,
  ChevronRight,
  Contrast,
  FolderOpen,
  Maximize2,
  Moon,
  RotateCcw,
  ScanText,
  Crop,
  X,
  SlidersHorizontal,
  Sun,
  SunDim,
  ZoomIn,
  ZoomOut
} from "lucide-react";
import {
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState
} from "react";
import { createPortal, flushSync } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { createSerialRunner } from "../../lib/progress";
import { Button, Select } from "../primitives";
import {
  createNewspaperClipping,
  getReaderManifest,
  isTauriRuntime,
  saveReadingProgress,
  type ClippingAnnotation,
  type CreateNewspaperClippingFailure,
  type NewspaperLibraryItem,
  type NewspaperReaderPage,
  type NewspaperReadingProgress
} from "./newspaper-api";
import {
  clampNewspaperReaderZoom,
  type NewspaperPageTone
} from "./newspaper-reader-preferences";
import {
  clientRectSizesMateriallyDiffer,
  estimateSourceCropSize,
  isEstimatedCropLargeEnough,
  normalizedCropRectFromClientPoints,
  type ClientPoint
} from "./newspaper-clipping-geometry";
import {
  clippingModeName,
  initialNewspaperClippingInteraction,
  newspaperClippingReducer,
  type ClippingTarget,
  type NewspaperClippingInteraction
} from "./newspaper-clipping-state";
import {
  NewspaperClippingConfirmationControls,
  NewspaperClippingSelectionOverlay
} from "./NewspaperClippingSelectionOverlay";
import { NewspaperSourceHighlight } from "./NewspaperSourceHighlight";
import type { NewspaperReaderSourceTarget } from "./newspaper-navigation";
import { useNewspaperSourceHighlight } from "./useNewspaperSourceHighlight";
import { threePageRange } from "./newspaper-virtualization";
import "./newspaper-reader-toolbar.css";

const PAGE_GAP = 2;
const PAN_DRAG_THRESHOLD = 5;
const toneIcons = { original: Sun, soft: SunDim, dim: Moon, inverted: Contrast };
const toneLabels = { original: "Tone", soft: "Soft", dim: "Dim", inverted: "Invert" };
// A retry belongs to the original save, even if the reader is reopened.
const readingSaves = createSerialRunner();

type ZoomAnchor = {
  pageIndex: number;
  image: HTMLImageElement;
  clientX: number;
  clientY: number;
  xRatio: number;
  yRatio: number;
};

type PanGesture = {
  pointerId: number;
  startClientX: number;
  startClientY: number;
  startScrollLeft: number;
  startScrollTop: number;
  previousScrollBehavior: string;
  anchor: ZoomAnchor;
  panEnabled: boolean;
  dragged: boolean;
};

type ClippingDrawingGesture = {
  pointerId: number;
  pageId: string;
  pageIndex: number;
  expectedMediaVersion: number;
  image: HTMLImageElement;
  imageRectAtStart: DOMRectReadOnly;
  start: ClientPoint;
  current: ClientPoint;
};

export type NewspaperClippingCapability = {
  web?: boolean;
  enabled: boolean;
  onCreated?: (clippingId: string) => void;
};

function isEditableKeyboardTarget(target: EventTarget | null) {
  if (!(target instanceof Element)) return false;
  if (target.closest("input, textarea, select, [data-editor-root='true']")) return true;
  const editable = target.closest<HTMLElement>("[contenteditable]");
  return editable !== null && editable.getAttribute("contenteditable") !== "false";
}

function clippingFailure(value: unknown): CreateNewspaperClippingFailure | null {
  if (!value || typeof value !== "object") return null;
  const candidate = value as Partial<CreateNewspaperClippingFailure>;
  return typeof candidate.code === "string"
    && typeof candidate.safeMessage === "string"
    && typeof candidate.retryable === "boolean"
    && typeof candidate.operationId === "string"
    ? candidate as CreateNewspaperClippingFailure
    : null;
}

export function NewspaperReader({
  item,
  offlineItem,
  syncProgress = true,
  textAccess,
  defaultZoom,
  clickZoom,
  pageTone,
  onPageToneChange,
  clippingCapability,
  sourceTarget,
  onClose
}: {
  item: Pick<NewspaperLibraryItem, "jobId" | "editionName" | "publicationDate" | "lastPageId" | "lastPageIndex"> & { editionEn?: string; outputDir?: string; initialPageId?: string; ocrMatch?:string; annotation?:string };
  textAccess?:TextAccess;
  defaultZoom: number;
  offlineItem?: Item;
  syncProgress?: boolean;
  clickZoom: number;
  pageTone: NewspaperPageTone;
  onPageToneChange: (tone: NewspaperPageTone) => void;
  clippingCapability?: NewspaperClippingCapability;
  sourceTarget?: NewspaperReaderSourceTarget | null;
  onClose: (progress?: NewspaperReadingProgress) => void;
}) {
  const [places, setPlaces] = useState<Places>();
  const local = useOffline()?.reading.get(item.jobId);
  const current = local ?? places;
  const initialResume = useRef<string | null>(null);
  const baselineZoom = clampNewspaperReaderZoom(defaultZoom);
  const scrollRef = useRef<HTMLDivElement>(null);
  const headerRef = useRef<HTMLElement>(null);
  const toolsRef = useRef<HTMLDivElement>(null);
  const headerHeight = useRef(0);
  const [toolsHidden, setToolsHidden] = useState(false);
  const scrollAnchor = useRef(0);
  const clipAnchor = useRef({ x: 1, y: 1 });
  const resizeTop = useRef<number | null>(null);
  const progressTimerRef = useRef<number | null>(null);
  const closingRef = useRef(false);
  const latestProgressRef = useRef<NewspaperReadingProgress | undefined>(undefined);
  const pendingPageRef = useRef<NewspaperReaderPage | null>(null);
  const initialScrollDoneRef = useRef(false);
  const readerManifestKeyRef = useRef<string | null>(null);
  const onCloseRef = useRef(onClose);
  const zoomingRef = useRef(false);
  const pagesLayer = useRef<HTMLDivElement>(null);
  const zoomAnimation = useRef<Animation | null>(null);
  const clickZoomRestoreRef = useRef<number | null>(null);
  const panGestureRef = useRef<PanGesture | null>(null);
  const clippingDrawingRef = useRef<ClippingDrawingGesture | null>(null);
  const clippingFrameRef = useRef<number | null>(null);
  const clippingSaveRef = useRef<Promise<void> | null>(null);
  const clippingWaitTimerRef = useRef<number | null>(null);
  const [annotation, setAnnotation] = useState<ClippingAnnotation>();
  const [editingClip, setEditingClip] = useState(false);
  const [clippingInteraction, dispatchClipping] = useReducer(
    newspaperClippingReducer,
    initialNewspaperClippingInteraction
  );
  const clippingInteractionRef = useRef<NewspaperClippingInteraction>(clippingInteraction);
  const sourceRevealKeyRef = useRef<string | null>(null);
  const [pages, setPages] = useState<NewspaperReaderPage[]>([]);
  const input=useMemo(()=>({pages,jobId:item.jobId}),[pages,item.jobId]);
  const [showText,setShowText]=useState(!!(item.ocrMatch || item.annotation));
  const [initialText,setInitialText]=useState(true);
  const [activeIndex, setActiveIndex] = useState(0);
  const activeIndexRef = useRef(0);
  const [zoom, setZoom] = useState(baselineZoom);
  const [containerWidth, setContainerWidth] = useState(() => (
    typeof window === "undefined" ? 900 : Math.max(320, window.innerWidth - 16)
  ));
  const [loading, setLoading] = useState(true);
  const [failedImages, setFailedImages] = useState<Set<string>>(() => new Set());
  const [isClickZoomed, setIsClickZoomed] = useState(false);
  const [isPanning, setIsPanning] = useState(false);
  const [sourceMediaChanged, setSourceMediaChanged] = useState(false);
  const {
    clear: clearSourceHighlight,
    show: showSourceHighlight,
    visiblePageId: sourceHighlightPageId
  } = useNewspaperSourceHighlight(sourceTarget);

  activeIndexRef.current = activeIndex;
  clippingInteractionRef.current = clippingInteraction;
  onCloseRef.current = onClose;

  useEffect(() => {
    sourceRevealKeyRef.current = null;
  }, [sourceTarget?.generation]);

  useEffect(() => {
    let stale = false;
    const manifestKey = `${item.jobId}:${sourceTarget?.generation ?? "library"}`;
    if (readerManifestKeyRef.current !== manifestKey) {
      readerManifestKeyRef.current = manifestKey;
      initialScrollDoneRef.current = false;
      activeIndexRef.current = 0;
      setActiveIndex(0);
      setPages([]);
      setFailedImages(new Set());
    }
    setLoading(true);
    void Promise.all([
      getReaderManifest(item.jobId),
      syncProgress && !sourceTarget ? readPlaces(item.jobId).catch(() => undefined) : undefined
    ]).then(([manifest, state]) => {
        if (stale) return;
        setPlaces(state);
        setPages(manifest);
        const targetIndex = sourceTarget
          ? manifest.findIndex((page) => page.id === sourceTarget.pageId && page.status === "completed")
          : -1;
        if (sourceTarget && targetIndex < 0) {
          toast.error("Original page is unavailable", {
            description: "Your clipping and note are still saved."
          });
          void onCloseRef.current();
          return;
        }
        const resume = item.initialPageId ?? state?.progress?.lastPageId ?? item.lastPageId;
        const savedIndex = resume
          ? manifest.findIndex((page) => page.id === resume && page.status === "completed")
          : -1;
        const fallback = item.lastPageIndex ?? -1;
        const firstCompleted = manifest.findIndex((page) => page.status === "completed");
        const nextIndex = targetIndex >= 0
          ? targetIndex
          : savedIndex >= 0 ? savedIndex
          : !item.lastPageId && manifest[fallback]?.status === "completed" ? fallback : Math.max(0, firstCompleted);
        const targetPage = targetIndex >= 0 ? manifest[targetIndex] : null;
        // Landing on a search result or notebook entry is a preview. Save
        // normally once the reader moves to a different page.
        initialResume.current = item.initialPageId || item.annotation
          ? manifest[nextIndex]?.id ?? null : offline() ? resume ?? null : null;
        setSourceMediaChanged(Boolean(
          targetPage && sourceTarget
          && targetPage.mediaVersion !== sourceTarget.sourceMediaVersionSnapshot
        ));
        setActiveIndex(nextIndex);
        activeIndexRef.current = nextIndex;
      })
      .catch((error) => {
        if (!stale) toast.error("Could not open newspaper", { description: String(error) });
      })
      .finally(() => {
        if (!stale) setLoading(false);
      });
    return () => {
      stale = true;
    };
  }, [item.jobId, sourceTarget?.generation]);

  useEffect(() => {
    const element = scrollRef.current;
    const header = headerRef.current;
    if (!element || !header) return;
    // Only notices need the toolbar inset. The page canvas starts at the top.
    const observer = new ResizeObserver(entries => {
      for (const entry of entries) {
        if (entry.target === element) {
          // Scroll offsets are rounded to pixels. Re-anchor an aligned page by
          // index so successive rotations don't magnify that rounding error.
          const page = element.querySelector(`[data-index="${activeIndexRef.current}"]`);
          const aligned = page && Math.abs(page.getBoundingClientRect().top - element.getBoundingClientRect().top) < 1;
          resizeTop.current = initialScrollDoneRef.current && !aligned ? element.scrollTop : null;
          setContainerWidth(Math.max(280, entry.contentRect.width));
        } else {
          headerHeight.current = header.offsetHeight;
          element.parentElement?.style.setProperty("--reader-inset", `${headerHeight.current}px`);
        }
      }
    });
    observer.observe(element);
    observer.observe(header, { box: "border-box" });
    return () => observer.disconnect();
  }, []);

  const pageWidth = Math.max(280, containerWidth * zoom);
  const previousWidth = useRef(pageWidth);
  const estimatePageSize = useCallback((index: number) => {
    const page = pages[index];
    const width = page?.pixelWidth ?? 2500;
    const height = page?.pixelHeight ?? 4384;
    return pageWidth * (height / Math.max(1, width));
  }, [pageWidth, pages]);
  const rangeExtractor = useCallback((range: Range) => {
    // The old pixel scroll offset can point many pages away after a zoom.
    const visibleIndex = zoomingRef.current ? activeIndexRef.current : Math.floor((range.startIndex + range.endIndex) / 2);
    return threePageRange(visibleIndex, pages.length);
  }, [pages.length]);

  const virtualizer = useVirtualizer({
    count: pages.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: estimatePageSize,
    getItemKey: (index) => pages[index]?.id ?? index,
    overscan: 0,
    gap: PAGE_GAP,
    rangeExtractor,
    onChange: (instance) => {
      if (zoomingRef.current) return;
      if (!initialScrollDoneRef.current) return;
      const measurements = instance.measurementsCache;
      if (measurements.length === 0) return;
      // Use the viewport midpoint, capped inside the page on tall phones.
      const midpoint = Math.min((instance.scrollRect?.height ?? 0) / 2, measurements[0].size - 1);
      const center = (scrollRef.current?.scrollTop ?? 0) + midpoint;
      // The viewport center can land in the gap between pages.
      const atCenter = measurements.findIndex(page => center < page.end + PAGE_GAP / 2);
      const nextIndex = atCenter < 0 ? measurements.length - 1 : atCenter;
      if (nextIndex !== activeIndexRef.current) {
        activeIndexRef.current = nextIndex;
        setActiveIndex(nextIndex);
      }
    }
  });

  useLayoutEffect(() => {
    const oldWidth = previousWidth.current;
    previousWidth.current = pageWidth;
    if (oldWidth === pageWidth || !initialScrollDoneRef.current || zoomingRef.current) return;
    // A rotation rescales the page images, but the gaps stay fixed. Leaving
    // scrollTop in the old pixels can save a different page without a scroll.
    const gap = activeIndexRef.current * PAGE_GAP;
    const top = resizeTop.current;
    if (top === null) virtualizer.scrollToIndex(activeIndexRef.current, { align: "start" });
    else virtualizer.scrollToOffset(gap + (top - gap) * pageWidth / oldWidth);
    scrollAnchor.current = scrollRef.current?.scrollTop ?? 0;
  }, [pageWidth, virtualizer]);

  useEffect(() => {
    if (loading || pages.length === 0 || initialScrollDoneRef.current) return;
    // Keep viewport callbacks gated until we actually scroll. A resize before
    // the first frame otherwise overwrites the manifest target with page one.
    const frame = requestAnimationFrame(() => {
      virtualizer.scrollToIndex(activeIndexRef.current, { align: "start", behavior: "auto" });
      scrollAnchor.current = scrollRef.current?.scrollTop ?? 0;
      initialScrollDoneRef.current = true;
    });
    return () => cancelAnimationFrame(frame);
  }, [loading, pages, virtualizer]);

  const goToPage = useCallback((index: number) => {
    if (index < 0 || index >= pages.length) return;
    zoomAnimation.current?.cancel();
    // A selection before first paint replaces the pending resume target.
    if (!initialScrollDoneRef.current) {
      activeIndexRef.current = index;
      setActiveIndex(index);
      return;
    }
    virtualizer.scrollToIndex(index, { align: "start" });
    scrollAnchor.current = scrollRef.current?.scrollTop ?? 0;
  }, [pages.length, virtualizer]);

  const flushProgress = useCallback(async () => {
    if (progressTimerRef.current !== null) {
      window.clearTimeout(progressTimerRef.current);
      progressTimerRef.current = null;
    }
    const page = pendingPageRef.current;
    pendingPageRef.current = null;
    if (page) {
      await readingSaves.run(async () => {
        const save = async () => {
          if (offline()) return (await recordReadingChange(page.jobId, { page }))?.progress ?? undefined;
          const progress = await saveReadingProgress(page.jobId, page.id);
          setPlaces(state => state && { ...state, progress });
          return progress;
        };
        try {
          latestProgressRef.current = await save().catch(async () => {
            await new Promise(resolve => window.setTimeout(resolve, 250));
            return save();
          });
        } catch (error) {
          toast.error("Could not save reading progress", { description: String(error) });
        }
      });
    } else {
      // A blur or debounce may already have taken the page being closed.
      await readingSaves.drain();
    }
    return latestProgressRef.current;
  }, []);

  const closeReader = useCallback(() => {
    if (closingRef.current) return;
    closingRef.current = true;
    void flushProgress().then(onCloseRef.current);
  }, [flushProgress]);

  useEffect(() => () => { void flushProgress(); }, [flushProgress]);

  useEffect(() => {
    const page = pages[activeIndex];
    if (!syncProgress || closingRef.current || !page || page.status !== "completed") return;
    if (initialResume.current === page.id) return;
    initialResume.current = null;
    pendingPageRef.current = page;
    if (progressTimerRef.current !== null) window.clearTimeout(progressTimerRef.current);
    progressTimerRef.current = window.setTimeout(() => {
      progressTimerRef.current = null;
      void flushProgress();
    }, 400);
    return () => {
      if (progressTimerRef.current !== null) {
        window.clearTimeout(progressTimerRef.current);
        progressTimerRef.current = null;
      }
    };
  }, [activeIndex, flushProgress, pages, syncProgress]);

  const clearPanGesture = useCallback(() => {
    const gesture = panGestureRef.current;
    const element = scrollRef.current;
    if (!gesture || !element) return;
    panGestureRef.current = null;
    setIsPanning(false);
    element.style.scrollBehavior = gesture.previousScrollBehavior;
    if (element.hasPointerCapture(gesture.pointerId)) element.releasePointerCapture(gesture.pointerId);
  }, []);

  const releaseClippingPointer = useCallback(() => {
    const drawing = clippingDrawingRef.current;
    const element = scrollRef.current;
    clippingDrawingRef.current = null;
    if (clippingFrameRef.current !== null) {
      window.cancelAnimationFrame(clippingFrameRef.current);
      clippingFrameRef.current = null;
    }
    if (drawing && element?.hasPointerCapture(drawing.pointerId)) {
      element.releasePointerCapture(drawing.pointerId);
    }
  }, []);

  const cancelClipping = useCallback((announcement?: string) => {
    releaseClippingPointer();
    if (clippingWaitTimerRef.current !== null) {
      window.clearTimeout(clippingWaitTimerRef.current);
      clippingWaitTimerRef.current = null;
    }
    dispatchClipping({ type: "CANCEL", announcement });
  }, [releaseClippingPointer]);

  const enterClipMode = useCallback(() => {
    const page = pages[activeIndexRef.current];
    if (!clippingCapability?.enabled || !page || page.status !== "completed" || !page.mediaUrl) {
      toast.error("This page is not ready to clip.");
      return;
    }
    clearPanGesture();
    zoomAnimation.current?.cancel();
    clearSourceHighlight();
    setToolsHidden(false);
    setAnnotation(undefined);
    setEditingClip(false);
    dispatchClipping({ type: "ENTER" });
    scrollRef.current?.focus({ preventScroll: true });
  }, [clearPanGesture, clearSourceHighlight, clippingCapability?.enabled, pages]);

  useEffect(() => {
    const handleBlur = () => {
      void flushProgress();
      if (clippingInteractionRef.current.type === "clip-drawing") {
        cancelClipping("Selection cancelled because the reader lost focus.");
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.target instanceof Element && event.target.closest("dialog")) return;
      if (toolsRef.current?.matches(":popover-open")) return;
      if (event.key === "Tab") setToolsHidden(false);
      const interaction = clippingInteractionRef.current;
      if (event.key === "Escape") {
        clearSourceHighlight();
        event.preventDefault();
        if (interaction.type === "clip-saving") return;
        if (interaction.type !== "browse") {
          cancelClipping();
          return;
        }
        closeReader();
        return;
      }
      if (isEditableKeyboardTarget(event.target)) return;
      if (
        event.key.toLowerCase() === "c"
        && !event.ctrlKey
        && !event.metaKey
        && !event.altKey
        && !event.shiftKey
        && !event.repeat
      ) {
        if (event.target instanceof Element && event.target.closest("button, [role='dialog']")) return;
        if (!clippingCapability?.enabled) return;
        const canvas = scrollRef.current;
        if (!canvas || (document.activeElement !== canvas && !canvas.contains(document.activeElement))) return;
        event.preventDefault();
        if (interaction.type === "browse") enterClipMode();
        else if (interaction.type === "clip-selecting") cancelClipping();
        return;
      }
      if (interaction.type === "clip-drawing" || interaction.type === "clip-confirming" || interaction.type === "clip-saving") {
        if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
          event.preventDefault();
        }
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        goToPage(activeIndexRef.current - 1);
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        goToPage(activeIndexRef.current + 1);
      }
    };
    const hide = () => { if (document.hidden) void flushProgress(); };
    document.addEventListener("visibilitychange", hide);
    window.addEventListener("pagehide", handleBlur);
    window.addEventListener("blur", handleBlur);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("visibilitychange", hide);
      window.removeEventListener("pagehide", handleBlur);
      window.removeEventListener("blur", handleBlur);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [cancelClipping, clearSourceHighlight, clippingCapability?.enabled, closeReader, enterClipMode, flushProgress, goToPage]);

  useEffect(() => () => {
    releaseClippingPointer();
    if (clippingWaitTimerRef.current !== null) window.clearTimeout(clippingWaitTimerRef.current);
  }, [releaseClippingPointer]);

  const changeZoom = (nextZoom: number, anchor?: ZoomAnchor) => {
    setToolsHidden(false);
    clearSourceHighlight();
    const bounded = clampNewspaperReaderZoom(nextZoom);
    const element = scrollRef.current;
    const targetIndex = anchor?.pageIndex ?? activeIndexRef.current;
    if (!element || bounded === zoom) return;
    zoomAnimation.current?.cancel();
    const oldWidth = anchor?.image.getBoundingClientRect().width;
    activeIndexRef.current = targetIndex;
    zoomingRef.current = true;
    // Commit the new page geometry once, before the browser paints. Animate
    // only the visible scale, never the virtualizer's page widths or offsets.
    flushSync(() => {
      setActiveIndex(targetIndex);
      setZoom(bounded);
      virtualizer.measure();
    });
    const layer = pagesLayer.current;
    if (anchor?.image.isConnected && layer && oldWidth) {
      const rect = anchor.image.getBoundingClientRect();
      element.scrollLeft += rect.left + rect.width * anchor.xRatio - anchor.clientX;
      element.scrollTop += rect.top + rect.height * anchor.yRatio - anchor.clientY;
      if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches && rect.width) {
        // Account for clamping at the document edges when returning to fit.
        const final = anchor.image.getBoundingClientRect();
        const x = final.left + final.width * anchor.xRatio;
        const y = final.top + final.height * anchor.yRatio;
        const bounds = layer.getBoundingClientRect();
        const transformOrigin = `${x - bounds.left}px ${y - bounds.top}px`;
        const from = `translate(${anchor.clientX - x}px, ${anchor.clientY - y}px) scale(${oldWidth / final.width})`;
        zoomAnimation.current = layer.animate([
          { transformOrigin, transform: from },
          { transformOrigin, transform: "translate(0px, 0px) scale(1)" }
        ], { duration: 260, easing: "cubic-bezier(.22, .75, .25, 1)" });
      }
    } else {
      element.scrollLeft = Math.max(0, (element.scrollWidth - element.clientWidth) / 2);
      virtualizer.scrollToIndex(targetIndex, { align: "center", behavior: "auto" });
    }
    scrollAnchor.current = element.scrollTop;
    zoomingRef.current = false;
  };

  const changeZoomFromControls = (nextZoom: number) => {
    clickZoomRestoreRef.current = null;
    setIsClickZoomed(false);
    changeZoom(nextZoom);
  };

  const toggleClickZoom = (anchor: ZoomAnchor) => {
    if (isClickZoomed && clickZoomRestoreRef.current !== null) {
      const restoreZoom = clickZoomRestoreRef.current;
      clickZoomRestoreRef.current = null;
      setIsClickZoomed(false);
      changeZoom(restoreZoom, anchor);
      return;
    }
    const nextZoom = clampNewspaperReaderZoom(clickZoom > zoom ? clickZoom : zoom * 1.5);
    if (nextZoom <= zoom) return;
    clickZoomRestoreRef.current = zoom;
    setIsClickZoomed(true);
    changeZoom(nextZoom, anchor);
  };

  const panEnabled = isClickZoomed || zoom > baselineZoom + .001;

  const finishPanGesture = (element: HTMLDivElement, pointerId: number) => {
    const gesture = panGestureRef.current;
    if (!gesture || gesture.pointerId !== pointerId) return null;
    panGestureRef.current = null;
    setIsPanning(false);
    element.style.scrollBehavior = gesture.previousScrollBehavior;
    if (element.hasPointerCapture(pointerId)) element.releasePointerCapture(pointerId);
    return gesture;
  };

  // Only scrolls initiated in the canvas should tuck the tools. Page jumps,
  // zoom and reflow change the same scroll offset programmatically.
  function trackScroll(canvas: HTMLDivElement) {
    const start = scrollAnchor.current;
    if (!initialScrollDoneRef.current || clipping || zoomingRef.current || toolsRef.current?.matches(":popover-open")) return;
    const top = Math.max(0, canvas.scrollTop);
    if (top && Math.abs(top - start) < 10) return;
    scrollAnchor.current = top;
    if (toolsHidden !== (top > start)) setToolsHidden(top > start);
  }

  const handlePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    clearSourceHighlight();
    if (!event.isPrimary || event.button !== 0 || zoomingRef.current) return;
    zoomAnimation.current?.cancel();
    if (toolsHidden && !clipping && event.clientY <= Math.max(64, headerHeight.current)) {
      setToolsHidden(false);
      return;
    }
    const target = event.target;
    if (!(target instanceof Element)) return;
    const image = target.closest<HTMLImageElement>('[data-testid="newspaper-reader-page-image"]');
    const pageElement = image?.closest<HTMLElement>(".newspaper-reader-page");
    const pageIndex = Number(pageElement?.dataset.index);
    if (!image || !Number.isInteger(pageIndex)) return;
    const rect = image.getBoundingClientRect();
    const element = event.currentTarget;
    element.focus({ preventScroll: true });
    const interaction = clippingInteractionRef.current;
    if (interaction.type === "clip-selecting") {
      const page = pages[pageIndex];
      if (
        !page
        || page.id !== pageElement?.dataset.pageId
        || page.status !== "completed"
        || page.mediaVersion <= 0
        || !image.isConnected
        || !image.complete
        || image.naturalWidth <= 0
        || image.naturalHeight <= 0
        || rect.width <= 0
        || rect.height <= 0
      ) return;
      const start = { x: event.clientX, y: event.clientY };
      clippingDrawingRef.current = {
        pointerId: event.pointerId,
        pageId: page.id,
        pageIndex,
        expectedMediaVersion: page.mediaVersion,
        image,
        imageRectAtStart: rect,
        start,
        current: start
      };
      dispatchClipping({
        type: "START",
        pointerId: event.pointerId,
        pageId: page.id,
        pageIndex,
        expectedMediaVersion: page.mediaVersion,
        rect: { x: 0, y: 0, width: 0, height: 0 },
        estimatedSize: null
      });
      element.setPointerCapture(event.pointerId);
      event.preventDefault();
      return;
    }
    if (interaction.type !== "browse") {
      event.preventDefault();
      return;
    }
    const previousScrollBehavior = element.style.scrollBehavior;
    if (panEnabled) element.style.scrollBehavior = "auto";
    panGestureRef.current = {
      pointerId: event.pointerId,
      startClientX: event.clientX,
      startClientY: event.clientY,
      startScrollLeft: element.scrollLeft,
      startScrollTop: element.scrollTop,
      previousScrollBehavior,
      anchor: {
        pageIndex,
        image,
        clientX: event.clientX,
        clientY: event.clientY,
        xRatio: (event.clientX - rect.left) / Math.max(1, rect.width),
        yRatio: (event.clientY - rect.top) / Math.max(1, rect.height)
      },
      panEnabled,
      dragged: false
    };
    element.setPointerCapture(event.pointerId);
    event.preventDefault();
  };

  const handlePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drawing = clippingDrawingRef.current;
    if (drawing?.pointerId === event.pointerId) {
      drawing.current = { x: event.clientX, y: event.clientY };
      if (clippingFrameRef.current === null) {
        clippingFrameRef.current = window.requestAnimationFrame(() => {
          clippingFrameRef.current = null;
          const current = clippingDrawingRef.current;
          if (!current || !current.image.isConnected) {
            cancelClipping("Selection cancelled because the page is no longer available.");
            return;
          }
          const imageRect = current.image.getBoundingClientRect();
          const rect = normalizedCropRectFromClientPoints(current.start, current.current, imageRect);
          if (!rect) return;
          const page = pages[current.pageIndex];
          dispatchClipping({
            type: "DRAW",
            rect,
            estimatedSize: estimateSourceCropSize(rect, page?.pixelWidth, page?.pixelHeight)
          });
        });
      }
      event.preventDefault();
      return;
    }
    const gesture = panGestureRef.current;
    if (!gesture || gesture.pointerId !== event.pointerId) return;
    const deltaX = event.clientX - gesture.startClientX;
    const deltaY = event.clientY - gesture.startClientY;
    if (!gesture.dragged && Math.hypot(deltaX, deltaY) >= PAN_DRAG_THRESHOLD) {
      gesture.dragged = true;
      if (gesture.panEnabled) setIsPanning(true);
    }
    if (!gesture.dragged || !gesture.panEnabled) return;
    event.currentTarget.scrollLeft = gesture.startScrollLeft - deltaX;
    event.currentTarget.scrollTop = gesture.startScrollTop - deltaY;
    event.preventDefault();
  };

  const handlePointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drawing = clippingDrawingRef.current;
    if (drawing?.pointerId === event.pointerId) {
      drawing.current = { x: event.clientX, y: event.clientY };
      const imageRect = drawing.image.getBoundingClientRect();
      const rect = normalizedCropRectFromClientPoints(drawing.start, drawing.current, imageRect);
      const page = pages[drawing.pageIndex];
      const estimatedSize = rect
        ? estimateSourceCropSize(rect, page?.pixelWidth, page?.pixelHeight)
        : null;
      releaseClippingPointer();
      event.preventDefault();
      if (!rect || !isEstimatedCropLargeEnough(estimatedSize)) {
        dispatchClipping({ type: "REJECT_SMALL" });
        return;
      }
      clipAnchor.current = {
        x: Number(drawing.current.x >= drawing.start.x),
        y: Number(drawing.current.y >= drawing.start.y)
      };
      dispatchClipping({ type: "CONFIRM", rect, estimatedSize });
      return;
    }
    const gesture = finishPanGesture(event.currentTarget, event.pointerId);
    if (!gesture) return;
    event.preventDefault();
    if (!gesture.dragged) toggleClickZoom(gesture.anchor);
  };

  const handlePointerCancel = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (clippingDrawingRef.current?.pointerId === event.pointerId) {
      cancelClipping("Selection cancelled.");
      return;
    }
    finishPanGesture(event.currentTarget, event.pointerId);
  };

  const saveClipping = useCallback((keep?: ClippingAnnotation) => {
    const interaction = clippingInteractionRef.current;
    if (!clippingCapability?.enabled || interaction.type !== "clip-confirming" || clippingSaveRef.current) return;
    const operationId = interaction.operationId ?? crypto.randomUUID();
    const target: ClippingTarget = interaction;
    dispatchClipping({ type: "SAVE", operationId });
    clippingWaitTimerRef.current = window.setTimeout(() => {
      clippingWaitTimerRef.current = null;
      dispatchClipping({ type: "WAITING", operationId });
    }, 300);

    const task = (async () => {
      try {
        const request = {
          operationId, pageId: target.pageId, expectedMediaVersion: target.expectedMediaVersion,
          rect: target.rect, annotation: keep ?? annotation
        };
        if (clippingCapability.web) {
          let announcement = "Clipping saved on PC";
          if (offline()?.grant.createClippings) {
            const title = [item.editionName, item.publicationDate, pages[target.pageIndex]?.pageNumber].join(" · ");
            await storeDraft({ job: item.jobId, request, title, queued: !keep });
            announcement = keep ? "Draft kept in Offline editions" : "Clipping queued for sync";
          } else {
            if (keep) throw new Error("Device storage is unavailable.");
            await postClipping(item.jobId, request);
          }
          dispatchClipping({ type: "SAVED", announcement });
          toast.success(announcement);
          return;
        }
        const response = await createNewspaperClipping(request);
        dispatchClipping({
          type: "SAVED",
          announcement: `Clipping saved from ${response.editionName}, ${response.publicationDate}, page ${response.pageNumber}.`
        });
        toast.success("Clipping saved", {
          description: `${response.editionName} · ${response.publicationDate} · ${response.pageNumber}`,
          action: clippingCapability?.onCreated ? {
            label: "Open note",
            onClick: () => clippingCapability.onCreated?.(response.clippingId)
          } : undefined
        });
      } catch (error) {
        const failure = clippingFailure(error);
        if (failure?.code === "SOURCE_MEDIA_STALE") {
          try {
            const manifest = await getReaderManifest(item.jobId);
            const refreshedPage = manifest.find((page) => page.id === target.pageId);
            setPages(manifest);
            if (!refreshedPage || refreshedPage.status !== "completed") {
              cancelClipping("The source page is no longer available.");
              toast.error("Source page unavailable");
              return;
            }
            const announcement = "The page changed. Select a new area to clip.";
            dispatchClipping({ type: "REFRESHED", announcement });
            scrollRef.current?.focus({ preventScroll: true });
            toast.error(announcement);
            return;
          } catch {
            cancelClipping("The source page could not be refreshed.");
            toast.error("Could not refresh the source page");
            return;
          }
        }
        if (failure?.code === "CROP_TOO_SMALL") {
          dispatchClipping({
            type: "SAVE_FAILED",
            error: "Select a larger area. The saved region must be at least 32 × 32 source pixels.",
            retainOperationId: false
          });
          return;
        }
        if (failure && ["SOURCE_PAGE_NOT_FOUND", "SOURCE_PAGE_NOT_READY", "SOURCE_MEDIA_UNAVAILABLE"].includes(failure.code)) {
          cancelClipping(failure.safeMessage);
          toast.error("Source page unavailable", { description: failure.safeMessage });
          void getReaderManifest(item.jobId).then(setPages).catch(() => undefined);
          return;
        }
        if (failure && !failure.retryable) {
          cancelClipping(failure.safeMessage);
          toast.error("Clipping was not saved", { description: failure.safeMessage });
          return;
        }
        dispatchClipping({
          type: "SAVE_FAILED",
          error: failure?.safeMessage ?? (clippingCapability.web && error instanceof Error ? error.message : "The save result is unknown. Retry uses the same operation safely."),
          retainOperationId: true
        });
      } finally {
        if (clippingWaitTimerRef.current !== null) {
          window.clearTimeout(clippingWaitTimerRef.current);
          clippingWaitTimerRef.current = null;
        }
      }
    })();
    clippingSaveRef.current = task;
    void task.finally(() => {
      if (clippingSaveRef.current === task) clippingSaveRef.current = null;
    });
  }, [annotation, cancelClipping, clippingCapability, item, pages]);

  useEffect(() => {
    if (!clippingCapability?.enabled && clippingInteractionRef.current.type !== "browse") cancelClipping();
  }, [cancelClipping, clippingCapability?.enabled]);

  const clippingLocksGeometry = clippingInteraction.type === "clip-drawing"
    || clippingInteraction.type === "clip-confirming"
    || clippingInteraction.type === "clip-saving";

  useEffect(() => {
    if (!clippingLocksGeometry) return;
    const element = scrollRef.current;
    if (!element) return;
    const frozenLeft = element.scrollLeft;
    const frozenTop = element.scrollTop;
    const prevent = (event: Event) => event.preventDefault();
    const restore = () => {
      if (element.scrollLeft !== frozenLeft) element.scrollLeft = frozenLeft;
      if (element.scrollTop !== frozenTop) element.scrollTop = frozenTop;
    };
    element.addEventListener("wheel", prevent, { passive: false });
    element.addEventListener("touchmove", prevent, { passive: false });
    element.addEventListener("scroll", restore);
    return () => {
      element.removeEventListener("wheel", prevent);
      element.removeEventListener("touchmove", prevent);
      element.removeEventListener("scroll", restore);
    };
  }, [clippingLocksGeometry]);

  useEffect(() => {
    if (clippingInteraction.type !== "clip-drawing") return;
    const drawing = clippingDrawingRef.current;
    if (!drawing) return;
    const observer = new ResizeObserver(() => {
      if (clientRectSizesMateriallyDiffer(drawing.imageRectAtStart, drawing.image.getBoundingClientRect())) {
        cancelClipping("Selection cancelled because the page size changed.");
      }
    });
    observer.observe(drawing.image);
    return () => observer.disconnect();
  }, [cancelClipping, clippingInteraction.type]);

  useEffect(() => {
    if (clippingInteraction.type !== "clip-drawing") return;
    const page = pages[clippingInteraction.pageIndex];
    if (
      !page
      || page.id !== clippingInteraction.pageId
      || page.mediaVersion !== clippingInteraction.expectedMediaVersion
      || page.status !== "completed"
    ) {
      cancelClipping("Selection cancelled because the newspaper page changed.");
    }
  }, [cancelClipping, clippingInteraction, pages]);

  const activePage = pages[activeIndex];
  const pcPage = current?.progress && pages[current.progress.lastPageIndex];
  const offer = current?.offer;
  const offered = offer && pages.find(page => page.id === offer.pageId);
  async function resolve(accept: boolean) {
    if (!offer) return;
    try {
      await flushProgress();
      const next = await readPlaces(item.jobId, { action: "resolve", eventId: offer.eventId, accept });
      setPlaces(next);
      if (next.progress) {
        latestProgressRef.current = next.progress;
        initialResume.current = next.progress.lastPageId;
        goToPage(next.progress.lastPageIndex);
      }
    } catch { toast.error("Reconnect to choose a reading position."); }
  }
  const clippingConfirmation = clippingInteraction.type === "clip-confirming"
    || clippingInteraction.type === "clip-saving"
    ? clippingInteraction
    : null;
  const virtualItems = virtualizer.getVirtualItems();
  const maxMountedImages = useMemo(
    () => virtualItems.filter((virtualItem) => pages[virtualItem.index]?.mediaUrl).length,
    [pages, virtualItems]
  );
  const revealSourceHighlight = useCallback((image: HTMLImageElement, pageId: string) => {
    if (!sourceTarget || pageId !== sourceTarget.pageId) return;
    const revealKey = `${sourceTarget.generation}:${pageId}`;
    if (sourceRevealKeyRef.current === revealKey) return;
    sourceRevealKeyRef.current = revealKey;
    window.requestAnimationFrame(() => {
      const scroller = scrollRef.current;
      if (!scroller || !image.isConnected) {
        if (sourceRevealKeyRef.current === revealKey) sourceRevealKeyRef.current = null;
        return;
      }
      const imageRect = image.getBoundingClientRect();
      const scrollerRect = scroller.getBoundingClientRect();
      const highlightCenter = sourceTarget.highlight.y + sourceTarget.highlight.height / 2;
      scroller.scrollTo({
        top: Math.max(0, scroller.scrollTop + imageRect.top - scrollerRect.top
          + imageRect.height * highlightCenter - (scroller.clientHeight + headerHeight.current) / 2),
        behavior: "auto"
      });
      scrollAnchor.current = scroller.scrollTop;
      window.requestAnimationFrame(() => showSourceHighlight(pageId));
    });
  }, [showSourceHighlight, sourceTarget]);
  useEffect(() => {
    if (loading || !sourceTarget) return;
    const image = scrollRef.current?.querySelector<HTMLImageElement>(
      `[data-page-id="${CSS.escape(sourceTarget.pageId)}"] [data-testid="newspaper-reader-page-image"]`
    );
    if (image?.complete && image.naturalWidth > 0) {
      revealSourceHighlight(image, sourceTarget.pageId);
    }
  }, [loading, revealSourceHighlight, sourceTarget]);

  const ToneIcon = toneIcons[pageTone];
  const compactTools = containerWidth <= 984;
  const clipping = clippingInteraction.type !== "browse";
  const backLabel = sourceTarget ? "Back to clipping" : "Back to library";
  return createPortal(
    <section
      className="newspaper-reader"
      aria-label={`${item.editionName} reader`}
      data-mounted-page-images={maxMountedImages}
      data-page-tone={pageTone}
      data-pan-enabled={panEnabled ? "true" : "false"}
      data-panning={isPanning ? "true" : "false"}
      data-clipping-mode={clippingModeName(clippingInteraction)}
    >
      <header ref={headerRef} className="newspaper-reader-header" data-tucked={toolsHidden && !clipping && !showText}>
        <div className="newspaper-reader-identity reader-glass">
          <Button
            className="newspaper-reader-back reader-tool"
            aria-label={backLabel}
            title={backLabel}
            size="xs"
            variant="ghost"
            disabled={clippingLocksGeometry}
            onClick={closeReader}
          >
            <ArrowLeft /><span className="reader-tool-label" aria-hidden="true">Back</span>
          </Button>
          <div>
            <EditionName name={item.editionName} english={item.editionEn}/>
            <span>{item.publicationDate} · {activePage?.pageNumber ?? "Loading"}</span>
          </div>
          {activePage && !sourceTarget && <ReadingPlaces item={offlineItem} pages={pages} active={activePage}
            edition={item}
            places={syncProgress ? current : undefined} onBookmarkChange={bookmark => setPlaces(state => state && { ...state, bookmark })}
            jump={goToPage} disabled={clippingLocksGeometry}/>}
        </div>
        <div className="newspaper-reader-pagination reader-glass" aria-label="Newspaper page navigation">
          <Button
            size="xs"
            variant="ghost"
            aria-label="Previous page"
            title="Previous page"
            disabled={clippingLocksGeometry || activeIndex <= 0}
            onClick={() => goToPage(activeIndex - 1)}
          >
            <ChevronLeft />
          </Button>
          <Select
            className="newspaper-reader-page-select"
            value={String(activeIndex)}
            onChange={(event) => goToPage(Number(event.target.value))}
            aria-label="Select newspaper page"
            title={pages.length ? `Page ${activeIndex + 1} of ${pages.length}` : undefined}
            disabled={clippingLocksGeometry}
          >
            {pages.map((page, index) => (
              <option key={page.id} value={index}>{page.pageNumber} · {index + 1} / {pages.length}</option>
            ))}
          </Select>
          <span className="sr-only" aria-live="polite">{pages.length ? activeIndex + 1 : 0} / {pages.length}</span>
          <Button
            size="xs"
            variant="ghost"
            aria-label="Next page"
            title="Next page"
            disabled={clippingLocksGeometry || activeIndex >= pages.length - 1}
            onClick={() => goToPage(activeIndex + 1)}
          >
            <ChevronRight />
          </Button>
        </div>
        {compactTools && (
          <div className="reader-glass reader-more">
            <Button size="xs" variant="ghost" aria-label="Reader tools"
              title="Reader tools" popoverTarget="newspaper-tools"
              disabled={clippingLocksGeometry}>
              <SlidersHorizontal />
            </Button>
          </div>
        )}
        <div className="newspaper-reader-controls" id="newspaper-tools" ref={toolsRef}
          popover={compactTools ? "auto" : undefined}>
          <div className="newspaper-reader-zoom-controls reader-glass">
            <Button size="xs" variant="ghost" aria-label="Zoom out 20 percent" title="Zoom out" disabled={clippingLocksGeometry} onClick={() => changeZoomFromControls(zoom - .2)}>
              <ZoomOut />
            </Button>
            <label className="newspaper-reader-zoom">
              <span className="sr-only">Reader zoom</span>
              <input
                type="range"
                min="50"
                max="300"
                step="10"
                value={Math.round(zoom * 100)}
                disabled={clippingLocksGeometry}
                onChange={(event) => changeZoomFromControls(Number(event.target.value) / 100)}
              />
              <output>{Math.round(zoom * 100)}%</output>
            </label>
            <Button size="xs" variant="ghost" aria-label="Zoom in 20 percent" title="Zoom in" disabled={clippingLocksGeometry} onClick={() => changeZoomFromControls(zoom + .2)}>
              <ZoomIn />
            </Button>
          </div>
          <div className="newspaper-reader-tools reader-glass">
            <Button className="reader-tool" size="xs" variant="ghost" aria-label="Fit page width" title="Fit page width"
              disabled={clippingLocksGeometry} onClick={() => changeZoomFromControls(1)}>
              <Maximize2 /><span className="reader-tool-label" aria-hidden="true">Fit</span>
            </Button>
            <Button className="reader-tool" size="xs" variant="ghost" title="Page text (local OCR)" aria-label="Page text"
              disabled={clippingLocksGeometry || clippingInteraction.type !== "browse" || !activePage}
              onClick={() => {
                if (compactTools) toolsRef.current?.hidePopover();
                setShowText(true);
              }}>
              <ScanText /><span className="reader-tool-label" aria-hidden="true">Text</span>
            </Button>
            <div className="reader-tool reader-tone" title="Newspaper page tone" data-active={pageTone !== "original"}>
              <ToneIcon aria-hidden="true" />
              <span className="reader-tool-label" aria-hidden="true">{toneLabels[pageTone]}</span>
              <Select
                className="newspaper-reader-tone-select"
                value={pageTone}
                onChange={(event) => onPageToneChange(event.target.value as NewspaperPageTone)}
                aria-label="Newspaper page tone"
                disabled={clippingLocksGeometry}
              >
                <option value="original">Original</option>
                <option value="soft">Soft paper</option>
                <option value="dim">Dim paper</option>
                <option value="inverted">Inverted</option>
              </Select>
            </div>
          </div>
        </div>
        {syncProgress && offered && !local?.pending && !clippingLocksGeometry && <div className="reading-offer reader-glass">
          <Button size="xs" onClick={() => void resolve(true)}>Resume from {offer.device} · {offered.pageNumber}</Button>
          <Button variant="ghost" size="xs" onClick={() => void resolve(false)}>
            Keep PC position{pcPage && " · " + pcPage.pageNumber}
          </Button>
        </div>}
      </header>
      {!showText && !loading && !clipping && pages.length > 1 && activePage &&
        <PageRail pages={pages} active={activeIndex} jump={goToPage}/>}
      {!showText && clippingCapability?.enabled && !clippingLocksGeometry && (
        <button type="button" className="newspaper-reader-clip reader-glass"
          aria-label="Clip part of this newspaper page" aria-pressed={clipping}
          title={clipping ? "Cancel crop" : "Crop page (C)"}
          data-testid="newspaper-reader-clip"
          disabled={!clipping && (activePage?.status !== "completed" || !activePage.mediaUrl)}
          onClick={() => clipping ? cancelClipping() : enterClipMode()}>
          {clipping ? <X/> : <Crop/>}
          <span className="reader-tool-label" aria-hidden="true">{clipping ? "Cancel" : "Crop"}</span>
        </button>
      )}
      {showText && !loading && activePage && <OcrReader
        item={{id:"paper-"+item.jobId,title:item.editionName+" · "+item.publicationDate,
          fileType:"newspaper",annotation:initialText?item.annotation:undefined}}
        input={input} target={{position:activeIndex+1,match:initialText?item.ocrMatch:undefined}}
        onTurn={position=>goToPage(position-1)}
        access={textAccess ?? {read:isTauriRuntime(),save:isTauriRuntime(),annotate:isTauriRuntime(),labels:isTauriRuntime()}}
        close={position=>{
          setShowText(false); setInitialText(false);
          if (position!==activeIndex+1) goToPage(position-1);
        }}/>}
      {sourceMediaChanged ? (
        <div className="newspaper-source-version-notice" role="status">
          This page image has changed since the clipping was saved.
        </div>
      ) : null}
      {sourceHighlightPageId ? (
        <span className="sr-only" role="status">Saved clipping location highlighted</span>
      ) : null}
      <div
        ref={scrollRef}
        className="newspaper-reader-canvas"
        data-testid="newspaper-reader-scroll"
        tabIndex={-1}
        onWheel={() => { zoomAnimation.current?.cancel(); clearSourceHighlight(); }}
        onScroll={event => trackScroll(event.currentTarget)}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onLostPointerCapture={handlePointerCancel}
      >
        {loading ? <div className="newspaper-reader-loading">Loading newspaper…</div> : null}
        <div
          ref={pagesLayer}
          className="newspaper-reader-virtual"
          style={{
            height: `${virtualizer.getTotalSize()}px`,
            minWidth: `${pageWidth}px`
          }}
        >
          {virtualItems.map((virtualItem) => {
            const page = pages[virtualItem.index];
            if (!page) return null;
            const failed = failedImages.has(page.id);
            const clippingForPage = (
              clippingInteraction.type === "clip-drawing"
              || clippingInteraction.type === "clip-confirming"
              || clippingInteraction.type === "clip-saving"
            ) && clippingInteraction.pageId === page.id
              ? clippingInteraction
              : null;
            return (
              <article
                key={page.id}
                className="newspaper-reader-page"
                data-index={virtualItem.index}
                data-page-id={page.id}
                data-page-index={virtualItem.index}
                data-media-version={page.mediaVersion}
                data-source-width={page.pixelWidth ?? undefined}
                data-source-height={page.pixelHeight ?? undefined}
                style={{
                  width: `${pageWidth}px`,
                  minHeight: `${Math.max(0, virtualItem.size)}px`,
                  transform: `translate(-50%, ${virtualItem.start}px)`
                }}
              >
                {page.status === "completed" && page.mediaUrl && !failed ? (
                  <div className="newspaper-reader-page-media">
                    <LibraryImage
                      src={page.mediaUrl}
                      alt={`Page ${page.pageNumber}`}
                      draggable={false}
                      loading="eager"
                      decoding="async"
                      width={page.pixelWidth ?? 2500}
                      height={page.pixelHeight ?? 4384}
                      data-testid="newspaper-reader-page-image"
                      data-click-zoomed={isClickZoomed ? "true" : undefined}
                      onLoad={(event) => revealSourceHighlight(event.currentTarget, page.id)}
                      onError={() => setFailedImages((current) => new Set(current).add(page.id))}
                    />
                    {sourceTarget?.pageId === page.id && sourceHighlightPageId === page.id ? (
                      <NewspaperSourceHighlight rect={sourceTarget.highlight} />
                    ) : null}
                    {clippingForPage && clippingForPage.rect.width > 0 && clippingForPage.rect.height > 0 ? (
                      <NewspaperClippingSelectionOverlay
                        anchor={clipAnchor}
                        rect={clippingForPage.rect}
                        estimatedSize={clippingForPage.estimatedSize}
                        lens={clippingForPage.type === "clip-drawing" && clippingDrawingRef.current
                          ? { image: clippingDrawingRef.current.image, ...clippingDrawingRef.current.current } : undefined}
                        adjust={clippingForPage.type === "clip-confirming" && !clippingForPage.operationId
                          ? (rect, estimatedSize) => dispatchClipping({ type: "ADJUST", rect, estimatedSize }) : undefined}
                      />
                    ) : null}
                  </div>
                ) : (
                  <div className="newspaper-reader-page-error" role="status">
                    <strong>Page {page.pageNumber} is unavailable.</strong>
                    <span>{page.error ?? "The local image could not be loaded."}</span>
                    <div>
                      <Button size="xs" variant="ghost" onClick={() => {
                        setFailedImages((current) => {
                          const next = new Set(current);
                          next.delete(page.id);
                          return next;
                        });
                      }}><RotateCcw /> Retry</Button>
                      {item.outputDir && <Button size="xs" variant="ghost" onClick={() => void invoke("open_newspaper_download_folder", { path: item.outputDir })}>
                        <FolderOpen /> Folder
                      </Button>}
                    </div>
                  </div>
                )}
              </article>
            );
          })}
        </div>
      </div>
      {editingClip && clippingConfirmation && <ClippingAnnotationDialog value={annotation}
        close={() => setEditingClip(false)} done={next => { setAnnotation(next); setEditingClip(false); }}
        keep={clippingCapability?.web && offline()?.grant.createClippings ? next => {
          setEditingClip(false);
          setAnnotation(next);
          saveClipping(next);
        } : undefined}/>}
      {clippingConfirmation ? (
        <NewspaperClippingConfirmationControls
          anchor={clipAnchor}
          saving={clippingConfirmation.type === "clip-saving"}
          waiting={clippingConfirmation.type === "clip-saving" && clippingConfirmation.waiting}
          error={clippingConfirmation.type === "clip-confirming" ? clippingConfirmation.error : undefined}
          onDetails={clippingConfirmation.type === "clip-confirming" && !clippingConfirmation.operationId
            ? () => setEditingClip(true) : undefined}
          onSave={() => saveClipping()}
          onCancel={() => cancelClipping()}
        />
      ) : null}
      <div className="sr-only" aria-live="polite" aria-atomic="true">
        {"announcement" in clippingInteraction ? clippingInteraction.announcement : ""}
      </div>
      <div className="newspaper-reader-tone-overlay" aria-hidden="true" />
    </section>,
    document.body
  );
}
