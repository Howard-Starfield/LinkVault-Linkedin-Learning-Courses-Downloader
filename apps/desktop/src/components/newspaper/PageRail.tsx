import { useState, type PointerEvent } from "react";
import type { NewspaperReaderPage } from "./newspaper-api";

export function PageRail({ pages, active, jump }: {
  pages: NewspaperReaderPage[];
  active: number;
  jump: (index: number) => void;
}) {
  // Scrubbing previews a printed folio without loading pages or saving progress.
  const [preview, setPreview] = useState<number | null>(null);
  const last = pages.length - 1;
  const index = preview ?? active;
  const number = pages[index].pageNumber;
  function pageAt(event: PointerEvent) {
    const line = event.currentTarget.querySelector(".paper-line");
    if (!line) return active;
    const { top, height } = line.getBoundingClientRect();
    return Math.round(Math.min(1, Math.max(0, (event.clientY - top) / height)) * last);
  }

  return <div className="paper-rail" role="slider" tabIndex={0} aria-label="Jump to newspaper page"
    aria-orientation="vertical" aria-valuemin={1} aria-valuemax={pages.length}
    aria-valuenow={index + 1} aria-valuetext={number}
    onContextMenu={event => event.preventDefault()}
    onPointerDown={event => {
      if (!event.isPrimary || event.button !== 0) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      setPreview(pageAt(event));
    }}
    onPointerMove={event => {
      if (event.isPrimary && event.currentTarget.hasPointerCapture(event.pointerId)) setPreview(pageAt(event));
    }}
    onPointerUp={event => {
      if (event.isPrimary && event.currentTarget.hasPointerCapture(event.pointerId)) {
        setPreview(null);
        const target = pageAt(event);
        if (target !== active) jump(target);
      }
    }}
    onLostPointerCapture={() => setPreview(null)}
    onKeyDown={event => {
      const keys: Record<string, number> = {
        Home: 0, End: last, ArrowUp: active - 1, ArrowDown: active + 1,
        ArrowLeft: active - 1, ArrowRight: active + 1, PageUp: active - 1, PageDown: active + 1
      };
      if (typeof keys[event.key] !== "number") return;
      event.preventDefault();
      event.stopPropagation();
      jump(keys[event.key]);
    }}>
    <div className="paper-line">
      <div className="paper-thumb" style={{ top: (100 * index / last) + "%" }}>
        {preview !== null && <output>{number}</output>}
      </div>
    </div>
  </div>;
}
