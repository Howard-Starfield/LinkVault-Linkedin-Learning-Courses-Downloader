import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, Play } from "lucide-react";
import { Button } from "../primitives";
import { createSerialRunner } from "../../lib/progress";
import { libraryRequest } from "./browser-session";
import { MomentButton } from "./MediaBookmark";
import { saveMoment, timeLabel } from "./notebook-api";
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
  const [quickNote, setQuickNote] = useState("");
  const [noteSaving, setNoteSaving] = useState(false);
  const [noteStatus, setNoteStatus] = useState("");
  const [autoplayCountdown, setAutoplayCountdown] = useState<number | null>(null);
  const [saves] = useState(createSerialRunner);
  const video = useRef<HTMLVideoElement>(null);
  const played = useRef(false);
  const at = useRef(item.at);
  const failed = useRef(false);
  const last = useRef(-1);
  const autoplayTimer = useRef<number | null>(null);
  const autoplayNext = useRef(false);
  const quickNoteDrafts = useRef(new Map<string, string>());
  const noteTrack = useRef<string | null>(null);
  const currentRow = useRef<HTMLButtonElement>(null);
  const active = tracks[index];

  useEffect(() => {
    const next = active?.id ?? null;
    const row = currentRow.current;
    const nav = row?.closest("nav");
    if (row && nav && nav.scrollHeight > nav.clientHeight) row.scrollIntoView({ block: "nearest" });
    noteTrack.current = next;
    setQuickNote(next ? quickNoteDrafts.current.get(next) ?? "" : "");
    setNoteStatus("");
  }, [active?.id]);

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

  function cancelAutoplay() {
    if (autoplayTimer.current !== null) {
      window.clearTimeout(autoplayTimer.current);
      autoplayTimer.current = null;
    }
    setAutoplayCountdown(null);
  }

  function scheduleAutoplay() {
    if (index >= tracks.length - 1) return;
    cancelAutoplay();
    setAutoplayCountdown(2);
    autoplayTimer.current = window.setTimeout(() => {
      setAutoplayCountdown(1);
      autoplayTimer.current = window.setTimeout(() => {
        autoplayTimer.current = null;
        setAutoplayCountdown(null);
        void leave(index + 1, true);
      }, 1000);
    }, 1000);
  }

  async function saveQuickNote() {
    const note = quickNote.trim();
    const el = video.current;
    const trackId = active?.id;
    if (noteSaving || !canBookmark || !note || !el || !trackId || !Number.isFinite(el.currentTime)) return;
    if (new TextEncoder().encode(note).length > 8192) {
      setNoteStatus("This note is too long. Shorten it and try again.");
      return;
    }
    const atMs = Math.max(0, Math.round(el.currentTime * 1000));
    setNoteSaving(true);
    setNoteStatus("");
    try {
      await saveMoment({
        moment: { kind: item.kind, source: item.id, track: trackId, at: atMs },
        before: null,
        note,
      });
      quickNoteDrafts.current.delete(trackId);
      if (noteTrack.current === trackId) {
        setQuickNote("");
        setNoteStatus(`Saved at ${timeLabel(atMs)}`);
      }
    } catch {
      if (noteTrack.current === trackId) setNoteStatus("Couldn’t save this note. Check your connection or see if this time is already saved in Notebook.");
    } finally {
      setNoteSaving(false);
    }
  }

  useEffect(() => () => {
    if (autoplayTimer.current !== null) window.clearTimeout(autoplayTimer.current);
  }, []);

  useEffect(() => {
    const hidden = () => { if (document.hidden) save(); };
    document.addEventListener("visibilitychange", hidden);
    window.addEventListener("pagehide", save);
    return () => {
      document.removeEventListener("visibilitychange", hidden);
      window.removeEventListener("pagehide", save);
    };
  });

  async function leave(next?: number, shouldAutoplay = false) {
    if (busy) return;
    cancelAutoplay();
    setBusy(true);
    video.current?.pause();
    save();
    await saves.drain();
    if (failed.current) { setBusy(false); return; }
    played.current = false;
    if (next === undefined) { back(); return; }
    autoplayNext.current = shouldAutoplay;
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
      <div className="web-stage-media">
        {active && <video key={active.id} ref={video} src={active.src} controls playsInline preload="metadata"
          aria-label={active.title}
          onLoadedMetadata={event => {
            const el = event.currentTarget;
            const position = at.current !== undefined && item.target === active.id ? at.current/1000 : active.completed ? 0 : active.position;
            at.current = undefined;
            if (position > 0 && position <= el.duration) el.currentTime = position;
            if (autoplayNext.current) {
              autoplayNext.current = false;
              void el.play().catch(() => setFailure("Autoplay was blocked. Press Play to continue."));
            }
          }}
          onPlaying={event => {
            setFailure("");
            if (!played.current) last.current = event.currentTarget.currentTime;
            played.current = true;
          }}
          onTimeUpdate={e => { if (!e.currentTarget.paused && Math.abs(e.currentTarget.currentTime - last.current) >= 10) save(); }}
          onPlay={cancelAutoplay} onPause={save}
          onEnded={() => { save(); scheduleAutoplay(); }}
          onError={() => setFailure("Playback unavailable. Check the file, browser format support and device access.")}>
          {active.captions && <track kind="captions" label="Downloaded captions" src={active.captions}/>}
        </video>}
        {autoplayCountdown !== null && <div className="web-autoplay-warning" role="status" aria-live="polite">
          Next video starts in {autoplayCountdown} second{autoplayCountdown === 1 ? "" : "s"}.
          <Button type="button" size="sm" variant="ghost" onClick={cancelAutoplay}>Cancel autoplay</Button>
        </div>}
      </div>
      {failure ? <p role="alert">{failure}</p> : !active && <p role="status">Loading videos…</p>}
      <h1 className="web-stage-title">{active?.title ?? item.title}</h1>
      {canBookmark && <div className="web-quick-note">
        <label htmlFor="web-quick-note-input">Quick note</label>
        <div className="web-quick-note-row">
          <textarea id="web-quick-note-input" rows={2} maxLength={8192} value={quickNote}
            disabled={!active || noteSaving}
            placeholder="Add a note at the current time…"
            onChange={event => {
              const value = event.target.value;
              setNoteStatus("");
              setQuickNote(value);
              if (active) quickNoteDrafts.current.set(active.id, value);
            }}
            onKeyDown={event => {
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault();
                void saveQuickNote();
              }
            }}/>
          <Button type="button" size="sm" disabled={!active || !quickNote.trim() || noteSaving} onClick={() => void saveQuickNote()}>
            {noteSaving ? "Saving…" : "Save note"}
          </Button>
        </div>
        {noteStatus && <p className="web-quick-note-status" role="status" aria-live="polite">{noteStatus}</p>}
      </div>}
      {unsaved ? <div>
        <p role="alert">Progress couldn’t sync. Check your connection and permissions.</p>
        <Button onClick={save} disabled={busy}>Retry save</Button>
        <Button variant="ghost" disabled={busy} onClick={() => { played.current = false; video.current?.pause(); back(); }}>Leave without saving</Button>
      </div>
        : !sync && <p>Progress sync is off for this device.</p>}
    </div>
    {active && <nav aria-label="Playlist">
      <h2 title={item.title}>{item.title}</h2>
      <small>{index + 1} of {tracks.length}</small>
      {tracks.map((t, i) => <div key={t.id}>
        {t.chapter && tracks[i - 1]?.chapter !== t.chapter && <h3>{t.chapter}</h3>}
        <button ref={index === i ? currentRow : undefined} disabled={busy} aria-current={index === i || undefined} onClick={() => { if (index !== i) void leave(i); }}>
          {index === i ? <Play size={16}/> : t.completed ? <Check size={16} aria-label="Completed"/> : <span>{i + 1}</span>}
          <span className="web-track-title" title={t.title}>{t.title}</span>
        </button>
      </div>)}
    </nav>}
  </section>;
}
