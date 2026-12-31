import type { YouTubeItemState, YouTubeScanItem } from "../../lib/youtube/types";
import { defaultRangeExtractor, useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useLayoutEffect, useRef, useState, type CSSProperties } from "react";

interface QueueEntry {
  video: { item: YouTubeScanItem };
  state: YouTubeItemState;
}

function hasAction({ video, state }: QueueEntry) {
  return (state === "pending" && video.item.availability === "available")
    || state === "completed" || state === "completed_with_warnings" || state === "skipped_existing";
}

// Large lists share the workspace scroll owner. Keep tracking small lists in
// normal flow so a 40 → 41 transition has a viewport and measured rows.
export function useQueueWindow(entries: readonly QueueEntry[]) {
  const listRef = useRef<HTMLOListElement>(null);
  const [margin, setMargin] = useState(0);
  const [focused, setFocused] = useState<string | null>(null);
  const windowed = entries.length > 40;
  const enabled = entries.length > 0;
  const getItemKey = useCallback((index: number) => entries[index].video.item.occurrenceId, [entries]);
  const virtualizer = useVirtualizer<HTMLElement, HTMLLIElement>({
    enabled,
    count: entries.length,
    // Anchor by occurrence when earlier items leave the queue. Disable the
    // separate end-pinning correction on measurement: the pane also contains
    // the header, so its offset overstates how close we are to the list end.
    anchorTo: windowed ? "end" : "start",
    scrollEndThreshold: -1,
    initialOffset: () => listRef.current?.closest(".lv-content")?.scrollTop ?? 0,
    getScrollElement: () => listRef.current?.closest<HTMLElement>(".lv-content") ?? null,
    getItemKey,
    // Estimate above a normal wrapped row so End lands on the final item.
    estimateSize: () => 112,
    gap: 6,
    scrollMargin: margin,
    overscan: 4,
    rangeExtractor(range) {
      const visible = defaultRangeExtractor(range);
      const index = focused === null ? -1 : entries.findIndex((_, i) => getItemKey(i) === focused);
      if (index < 0) return visible;
      // Preserve keyboard focus and both Tab destinations even after wheel scrolling.
      const keep = new Set(visible).add(index);
      for (const step of [-1, 1]) {
        for (let i = index + step; i >= 0 && i < entries.length; i += step) {
          if (!hasAction(entries[i])) continue;
          keep.add(i);
          break;
        }
      }
      return [...keep].sort((a, b) => a - b);
    }
  });

  useLayoutEffect(() => {
    if (!enabled) return;
    const list = listRef.current;
    const pane = list?.closest<HTMLElement>(".lv-content");
    const view = list?.closest<HTMLElement>(".youtube-view");
    if (!list || !pane || !view) return;
    // The 520px lv-main container query stacks queue actions below the title.
    // Reusing the old heights for offscreen rows can put End above the last
    // item. Keep the measurements on ordinary resizes to preserve the anchor.
    const main = pane.closest<HTMLElement>(".lv-main") ?? pane;
    let stacked = main.clientWidth <= 520;
    const update = () => {
      const nextStacked = main.clientWidth <= 520;
      if (stacked !== nextStacked) {
        stacked = nextStacked;
        virtualizer.measure();
      }
      setMargin(list.getBoundingClientRect().top - pane.getBoundingClientRect().top + pane.scrollTop);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(pane);
    observer.observe(view);
    return () => observer.disconnect();
  }, [enabled, virtualizer]);

  const rows: { index: number; style?: CSSProperties }[] = windowed
    ? virtualizer.getVirtualItems().map(row => ({
        index: row.index,
        style: { position: "absolute", top: row.start - margin, left: 0 }
      }))
    : entries.map((_, index) => ({ index }));

  return {
    listRef,
    rows,
    style: windowed ? { position: "relative", height: virtualizer.getTotalSize() } as const : undefined,
    measure: enabled ? virtualizer.measureElement : undefined,
    setFocused
  };
}
