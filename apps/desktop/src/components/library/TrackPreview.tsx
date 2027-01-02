import { useEffect, useRef, useState } from "react";
import { Film } from "lucide-react";
import { createSerialRunner } from "../../lib/progress";
import { timeLabel } from "./notebook-api";

// Decode just one visible preview at a time and release the stream after drawing.
const previews = createSerialRunner();

export function TrackPreview({src, position, completed}: {src:string; position:number; completed:boolean}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [duration, setDuration] = useState(0);
  useEffect(() => {
    const surface = canvas.current;
    if (!surface) return;
    let cancel: (() => void) | undefined;
    let visible = false;
    let queued = false;
    const observer = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      if (!visible || queued) return;
      queued = true;
      void previews.run(async () => {
        if (!visible) { queued = false; return; }
        observer.disconnect();
        return new Promise<void>(resolve => {
          const clip = document.createElement("video");
          const finish = () => {
            window.clearTimeout(timeout);
            clip.onseeked = clip.onerror = clip.onloadedmetadata = null;
            clip.removeAttribute("src");
            clip.load();
            cancel = undefined;
            resolve();
          };
          cancel = finish;
          const timeout = window.setTimeout(finish, 5000);
          clip.muted = clip.playsInline = true;
          clip.preload = "metadata";
          clip.onerror = finish;
          clip.onloadedmetadata = () => {
            if (!Number.isFinite(clip.duration) || !clip.duration) return finish();
            clip.currentTime = Math.min(2, clip.duration / 4);
          };
          clip.onseeked = () => {
            const scale = Math.max(surface.width / clip.videoWidth, surface.height / clip.videoHeight);
            const w = clip.videoWidth * scale, h = clip.videoHeight * scale;
            surface.getContext("2d")?.drawImage(clip, (surface.width-w)/2, (surface.height-h)/2, w, h);
            setDuration(clip.duration);
            finish();
          };
          clip.src = src;
        });
      });
    });
    observer.observe(surface);
    return () => { visible = false; observer.disconnect(); cancel?.(); };
  }, [src]);
  return <>
    {!duration && <Film size={18}/>}
    <canvas ref={canvas} width={288} height={162} aria-hidden="true"/>
    {duration > 0 && <>
      <span>{timeLabel(Math.round(duration * 1000))}</span>
      <i style={{width: completed ? "100%" : Math.min(100, position / duration * 100) + "%"}}/>
    </>}
  </>;
}
