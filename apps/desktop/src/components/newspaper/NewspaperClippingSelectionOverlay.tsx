import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, LoaderCircle, StickyNote, X } from "lucide-react";
import { estimateSourceCropSize, type EstimatedCropSize } from "./newspaper-clipping-geometry";
import type { NormalizedCropRect } from "./newspaper-api";

type Lens = { image: HTMLImageElement; x: number; y: number };
function Magnifier({ image, x, y }: Lens) {
  const box = image.getBoundingClientRect();
  // Reuse the reader image for display only. Rust always creates the asset.
  return createPortal(<div className="clip-lens" aria-hidden="true" style={{
    left: Math.max(6, Math.min(window.innerWidth - 118, x - 56)),
    top: y > 160 ? y - 150 : y + 36,
    backgroundImage: "url(" + JSON.stringify(image.currentSrc) + ")",
    backgroundSize: box.width*2.5 + "px " + box.height*2.5 + "px",
    backgroundPosition: (53 + (box.left-x)*2.5) + "px " + (53 + (box.top-y)*2.5) + "px"
  }}/>, image.closest("dialog") ?? document.body);
}

type Adjust = (rect: NormalizedCropRect, size: EstimatedCropSize | null) => void;
type Anchor = { current: { x: number; y: number } };

function Handles({ rect, adjust, anchor }: { rect: NormalizedCropRect; adjust: Adjust; anchor?: Anchor }) {
  const [lens, setLens] = useState<Lens>();
  const drag = useRef<{ pointer: number; dx: number; dy: number } | null>(null);
  return <>
    {["top left", "top right", "bottom left", "bottom right", "move"].map(corner => {
      const move = corner === "move";
      const left = move || corner.endsWith("left"), top = move || corner.startsWith("top");
      const x = left ? rect.x : rect.x + rect.width;
      const y = top ? rect.y : rect.y + rect.height;
      function update(image: HTMLImageElement, nextX: number, nextY: number) {
        if (move) {
          const x = Math.max(0, Math.min(nextX, 1 - rect.width));
          const y = Math.max(0, Math.min(nextY, 1 - rect.height));
          const next = { ...rect, x, y };
          adjust(next, estimateSourceCropSize(next, image.naturalWidth, image.naturalHeight));
          return { x, y };
        }
        if (anchor) anchor.current = { x: Number(!left), y: Number(!top) };
        const w = 32 / image.naturalWidth, h = 32 / image.naturalHeight;
        const x1 = left ? Math.max(0, Math.min(nextX, rect.x + rect.width - w)) : rect.x;
        const x2 = left ? rect.x + rect.width : Math.min(1, Math.max(nextX, rect.x + w));
        const y1 = top ? Math.max(0, Math.min(nextY, rect.y + rect.height - h)) : rect.y;
        const y2 = top ? rect.y + rect.height : Math.min(1, Math.max(nextY, rect.y + h));
        const next = { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
        adjust(next, estimateSourceCropSize(next, image.naturalWidth, image.naturalHeight));
        return { x: left ? x1 : x2, y: top ? y1 : y2 };
      }
      const source = (el: HTMLElement) => el.closest(".newspaper-reader-page-media, .clip-draft-page")?.querySelector("img");
      return <button type="button" key={corner} aria-label={move ? "Move clipping" : "Adjust " + corner + " corner"}
        className={move ? "clip-move" : "clip-handle"}
        style={move ? undefined : { left: left ? "0%" : "100%", top: top ? "0%" : "100%" }}
        onPointerDown={e => {
          const image = source(e.currentTarget);
          if (!image || !e.isPrimary || e.button !== 0) return;
          e.stopPropagation();
          e.currentTarget.setPointerCapture(e.pointerId);
          const box = image.getBoundingClientRect();
          const px = box.left + x * box.width, py = box.top + y * box.height;
          drag.current = { pointer: e.pointerId, dx: px-e.clientX, dy: py-e.clientY };
          if (move && anchor) anchor.current = {
            x: (e.clientX - px) / (rect.width * box.width),
            y: (e.clientY - py) / (rect.height * box.height)
          };
          if (!move) setLens({ image, x: px, y: py });
        }}
        onPointerMove={e => {
          const active = drag.current;
          const image = source(e.currentTarget);
          if (!image || !active || active.pointer !== e.pointerId) return;
          const box = image.getBoundingClientRect();
          const point = update(image, (e.clientX+active.dx-box.left)/box.width, (e.clientY+active.dy-box.top)/box.height);
          if (!move) setLens({ image, x: box.left+point.x*box.width, y: box.top+point.y*box.height });
        }}
        onLostPointerCapture={() => { drag.current = null; setLens(undefined); }}
        onKeyDown={e => {
          const image = source(e.currentTarget);
          if (!image || !e.key.startsWith("Arrow")) return;
          e.preventDefault();
          e.stopPropagation();
          const step = e.shiftKey ? 10 : 1;
          update(image, x + (Number(e.key === "ArrowRight") - Number(e.key === "ArrowLeft")) * step/image.naturalWidth,
            y + (Number(e.key === "ArrowDown") - Number(e.key === "ArrowUp")) * step/image.naturalHeight);
        }}/>;
    })}
    {lens && <Magnifier {...lens}/>}
  </>;
}

export function NewspaperClippingSelectionOverlay({
  rect, estimatedSize, adjust, lens, anchor
}: {
  anchor?: Anchor;
  adjust?: Adjust;
  lens?: Lens;
  rect: NormalizedCropRect;
  estimatedSize: EstimatedCropSize | null;
}) {
  const style = {
    left: `${rect.x * 100}%`,
    top: `${rect.y * 100}%`,
    width: `${rect.width * 100}%`,
    height: `${rect.height * 100}%`
  };
  return (
    <div className="newspaper-clipping-overlay" data-testid="newspaper-clipping-selection">
      <div className="newspaper-clipping-selection" style={style}>
        {adjust && <Handles rect={rect} adjust={adjust} anchor={anchor}/>}
        {lens && <Magnifier {...lens}/>}
        {estimatedSize ? (
          <span className="newspaper-clipping-size">
            Approximately {estimatedSize.width} × {estimatedSize.height} px
          </span>
        ) : null}
      </div>
    </div>
  );
}

export function NewspaperClippingConfirmationControls({
  anchor,
  saving,
  waiting,
  error,
  onDetails,
  onSave,
  onCancel
}: {
  anchor: Anchor;
  saving: boolean;
  waiting: boolean;
  error?: string;
  onDetails?: () => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  const groupRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const group = groupRef.current;
    const selection = group?.closest(".newspaper-reader")?.querySelector(".newspaper-clipping-selection");
    if (!group || !selection) return;
    const position = () => {
      const box = selection.getBoundingClientRect();
      const { x, y } = anchor.current;
      const width = group.offsetWidth, height = group.offsetHeight;
      const clamp = (value: number, limit: number) => Math.max(8, Math.min(value, limit - 8));
      const releaseX = box.left + x * box.width;
      const releaseY = box.top + y * box.height;
      let left = releaseX - width / 2;
      const above = box.top - height - 26, below = box.bottom + 26;
      let top = y < .5 ? above : below;
      if (top < 64 || top + height > window.innerHeight - 8) {
        // Near a screen edge, stay beside the release instead of crossing a tall crop.
        const side = x < .5 ? box.left - width - 26 : box.right + 26;
        if (side >= 8 && side + width <= window.innerWidth - 8) {
          left = side;
          top = releaseY - height / 2;
        } else if (box.height >= height + 52) {
          top = y < .5 ? box.top + 26 : box.bottom - height - 26;
        } else {
          top = y < .5 ? below : above;
        }
      }
      group.style.left = clamp(left, window.innerWidth - width) + "px";
      group.style.top = clamp(top, window.innerHeight - height) + "px";
    };
    position();
    window.addEventListener("resize", position);
    return () => window.removeEventListener("resize", position);
  });
  const saveRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!saving) saveRef.current?.focus({ preventScroll: true });
  }, [saving]);

  return (
    <div ref={groupRef} className="newspaper-clipping-confirm" data-testid="newspaper-clipping-confirm" role="group" aria-label="Confirm clipping">
      {error ? <p role="alert">{error}</p> : null}
      <div className="reader-glass">
        <button type="button" aria-label="Cancel" title="Cancel" disabled={saving}
          data-testid="newspaper-clipping-cancel" onClick={onCancel}><X/></button>
        {onDetails && <button type="button" aria-label="Notes & tags" title="Notes & tags"
          disabled={saving} onClick={onDetails}><StickyNote/></button>}
        <button type="button" aria-label={saving ? (waiting ? "Waiting to save" : "Saving") : "Save clipping"}
          ref={saveRef} title="Save clipping" disabled={saving} data-testid="newspaper-clipping-save" onClick={onSave}>
          {saving ? <LoaderCircle className="animate-spin"/> : <Check/>}
        </button>
      </div>
    </div>
  );
}
