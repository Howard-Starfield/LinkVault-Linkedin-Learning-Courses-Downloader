import { useEffect, useRef } from "react";
import { Button } from "../primitives";
import { invitationCode } from "./browser-session";

export type ScanResult = { token: string } | { error: string } | null;

export function InvitationScanner({ finish }: { finish: (result: ScanResult) => void }) {
  const camera = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const video = camera.current;
    if (!video) return;
    let closed = false;
    let stream: MediaStream | undefined;
    let timer: number;
    const cancel = () => finish(null);
    const hide = () => { if (document.hidden) cancel(); };
    const stop = () => stream?.getTracks().forEach(track => track.stop());

    async function scan(preview: HTMLVideoElement) {
      try {
        stream = await navigator.mediaDevices.getUserMedia({
          video: { facingMode: { ideal: "environment" } }, audio: false
        });
        if (closed) return stop();
        preview.srcObject = stream;
        await preview.play();
        const { default: decode } = await import("jsqr");
        if (closed) return;
        // Decode only the square shown in the finder, locally, at five frames per second.
        const canvas = document.createElement("canvas");
        const size = 480;
        canvas.width = canvas.height = size;
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        if (!ctx) throw new Error("Camera preview unavailable");
        timer = window.setInterval(() => {
          if (closed || preview.readyState < 2) return;
          const w = preview.videoWidth, h = preview.videoHeight;
          const side = Math.min(w, h);
          if (!side) return;
          ctx.drawImage(preview, (w-side)/2, (h-side)/2, side, side, 0, 0, size, size);
          const qr = decode(ctx.getImageData(0,0,size,size).data, size, size, { inversionAttempts: "dontInvert" });
          if (!qr) return;
          const token = invitationCode(qr.data);
          finish(token ? { token } : { error: "That QR code isn’t for this PC. Scan the invitation in Browser access." });
        }, 200);
      } catch {
        if (!closed) finish({ error: "Camera unavailable. Allow camera access for this site or enter the eight-digit code." });
      }
    }
    queueMicrotask(() => { if (!closed) void scan(video); });
    const timeout = window.setTimeout(cancel, 90000);
    window.addEventListener("pagehide", cancel);
    document.addEventListener("visibilitychange", hide);
    return () => {
      closed = true;
      window.clearInterval(timer);
      window.clearTimeout(timeout);
      window.removeEventListener("pagehide", cancel);
      document.removeEventListener("visibilitychange", hide);
      stop();
      video.srcObject = null;
    };
  }, [finish]);

  return <>
    <div className="pair-camera">
      <video ref={camera} muted playsInline aria-label="QR camera preview"/>
    </div>
    <small>Keep the whole QR code in view. Video stays on this device.</small>
    <Button type="button" onClick={() => finish(null)}>Use pairing code</Button>
  </>;
}
