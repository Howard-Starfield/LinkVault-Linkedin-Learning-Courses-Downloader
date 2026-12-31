import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, Play } from "lucide-react";
import { Button } from "../primitives";
import { createSerialRunner } from "../../lib/progress";
import { libraryRequest } from "./browser-session";
import { MomentButton } from "./MediaBookmark";
import { sources, type Item } from "./home-api";
import "./web-player.css";

type Track = {
  id: string; title: string; chapter: string; position: number; completed: boolean;
  src: string; captions: string | null;
};

function track(value: unknown): value is Track {
  if (!value || typeof value !== "object") return false;
  const row = value as Record<string, unknown>;
  const stream = (s: unknown) => typeof s === "string" && s.startsWith("/api/library/stream/");
  return typeof row.id === "string" && typeof row.title === "string" && typeof row.chapter === "string"
    && typeof row.position === "number" && Number.isFinite(row.position) && typeof row.completed === "boolean"
    && stream(row.src) && (row.captions === null || stream(row.captions));
}

export default function WebPlayer({ item, sync, canBookmark, back }: { item: Item; sync: boolean; canBookmark:boolean; back: () => void }) {
  const encoded = btoa(String.fromCharCode(...new TextEncoder().encode(item.id))).replace(/\//g, "_").replace(/\+/g, "-").replace(/=+$/, "");
  const url = "/api/library/play/" + item.kind + "/" + encoded;
  const [tracks, setTracks] = useState<Track[]>([]);
  const [index, setIndex] = useState(0);
  const [failure, setFailure] = useState("");
  const [unsaved, setUnsaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [saves] = useState(createSerialRunner);
  const video = useRef<HTMLVideoElement>(null);
  const played = useRef(false);
  const at = useRef(item.at);
  const failed = useRef(false);
  const last = useRef(-1);
  const active = tracks[index];

  useEffect(() => {
    const controller = new AbortController();
    libraryRequest(url, { signal: controller.signal }).then(async result => {
      if (!result.ok) throw new Error();
      const data: unknown = await result.json();
      if (!data || typeof data !== "object" || !("tracks" in data) || !Array.isArray(data.tracks)
        || !data.tracks.every(track) || !("resume" in data)) throw new Error();
      if (controller.signal.aborted) return;
      const list: Track[] = data.tracks;
      if (!list.length) { setFailure("No playable downloads found. Check the files on your PC."); return; }
      const resume = list.findIndex(t => t.id === (item.target ?? data.resume));
      if (item.target && resume < 0) { setFailure("This match has no playable video on your PC."); return; }
      setIndex(resume >= 0 ? resume : Math.max(0, list.findIndex(t => !t.completed)));
      setTracks(list);
    }).catch(() => {
      if (!controller.signal.aborted) setFailure("Couldn’t load these videos. Check sharing and device permissions.");
    });
    return () => controller.abort();
  }, [url, item.target]);

  function save() {
    const el = video.current;
    if (!active || !el || !played.current || !Number.isFinite(el.duration) || !el.duration) return;
    const position = Math.min(el.duration, el.currentTime);
    if (position === last.current) return;
    last.current = position;
    const body = JSON.stringify({ id: active.id, position, duration: el.duration });
    const completed = el.ended;
    setTracks(list => list.map(t => t.id === active.id ? { ...t, position, completed } : t));
    if (sync) void saves.run(async () => {
      try {
        const result = await libraryRequest(url, {
          method: "PUT", headers: { "Content-Type": "application/json" }, body, keepalive: true
        });
        if (!result.ok) throw new Error();
        failed.current = false;
        setUnsaved(false);
      } catch {
        failed.current = true;
        last.current = -1;
        setUnsaved(true);
      }
    });
  }

  useEffect(() => {
    const hidden = () => { if (document.hidden) save(); };
    document.addEventListener("visibilitychange", hidden);
    window.addEventListener("pagehide", save);
    return () => {
      document.removeEventListener("visibilitychange", hidden);
      window.removeEventListener("pagehide", save);
    };
  });

  async function leave(next?: number) {
    if (busy) return;
    setBusy(true);
    video.current?.pause();
    save();
    await saves.drain();
    if (failed.current) { setBusy(false); return; }
    played.current = false;
    if (next === undefined) { back(); return; }
    last.current = -1;
    setIndex(next);
    setFailure("");
    setBusy(false);
  }

  return <section className="web-player">
    <header>
      <Button variant="ghost" disabled={busy} onClick={() => void leave()}><ArrowLeft/>Back to library</Button>
      <span>{sources[item.kind]}</span>
      {active && canBookmark && <MomentButton key={active.id} kind={item.kind} source={item.id} track={active.id} video={video}/>}
    </header>
    <div className="web-stage">
      {active && <video key={active.id} ref={video} src={active.src} controls playsInline preload="metadata"
        aria-label={active.title}
        onLoadedMetadata={event => {
          const el = event.currentTarget;
          const position = at.current !== undefined && item.target === active.id ? at.current/1000 : active.completed ? 0 : active.position;
          at.current = undefined;
          if (position > 0 && position <= el.duration) el.currentTime = position;
        }}
        onPlaying={event => {
          if (!played.current) last.current = event.currentTarget.currentTime;
          played.current = true;
        }}
        onTimeUpdate={e => { if (!e.currentTarget.paused && Math.abs(e.currentTarget.currentTime - last.current) >= 10) save(); }}
        onPause={save} onEnded={save}
        onError={() => setFailure("Playback unavailable. Check the file, browser format support and device access.")}>
        {active.captions && <track kind="captions" label="Downloaded captions" src={active.captions}/>}
      </video>}
      {failure ? <p role="alert">{failure}</p> : !active && <p role="status">Loading videos…</p>}
      <h1>{active?.title ?? item.title}</h1>
      {unsaved ? <div>
        <p role="alert">Progress couldn’t sync. Check your connection and permissions.</p>
        <Button onClick={save} disabled={busy}>Retry save</Button>
        <Button variant="ghost" disabled={busy} onClick={() => { played.current = false; video.current?.pause(); back(); }}>Leave without saving</Button>
      </div>
        : !sync && <p>Progress sync is off for this device.</p>}
    </div>
    {active && <nav aria-label="Playlist">
      <h2>{item.title}</h2>
      <small>{index + 1} of {tracks.length}</small>
      {tracks.map((t, i) => <div key={t.id}>
        {t.chapter && tracks[i - 1]?.chapter !== t.chapter && <h3>{t.chapter}</h3>}
        <button disabled={busy} aria-current={index === i || undefined} onClick={() => { if (index !== i) void leave(i); }}>
          {index === i ? <Play size={16}/> : t.completed ? <Check size={16} aria-label="Completed"/> : <span>{i + 1}</span>}
          {t.title}
        </button>
      </div>)}
    </nav>}
  </section>;
}
