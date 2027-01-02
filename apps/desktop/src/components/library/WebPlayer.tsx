import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Check, Play, Plus, PenLine } from "lucide-react";
import { Button } from "../primitives";
import { createSerialRunner } from "../../lib/progress";
import { libraryRequest } from "./browser-session";
import { MomentButton } from "./MediaBookmark";
import { saveMoment, timeLabel } from "./notebook-api";
import { sources, type Item } from "./home-api";
import { TrackPreview } from "./TrackPreview";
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
  const [noteError, setNoteError] = useState(false);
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
  const drafts = useRef(new Map<string, { text: string; at: number; saved: string | null; pending?: Promise<boolean> }>());
  const savedTimes = useRef(new Map<string, Set<number>>());
  const noteTimer = useRef<number | undefined>(undefined);
  const composing = useRef(false);
  const noteInput = useRef<HTMLTextAreaElement>(null);
  const currentRow = useRef<HTMLButtonElement>(null);
  const active = tracks[index];

  useEffect(() => {
    const next = active?.id ?? null;
    const row = currentRow.current;
    const nav = row?.closest("nav");
    if (row && nav && nav.scrollHeight > nav.clientHeight) row.scrollIntoView({ block: "nearest" });
    const draft = next && drafts.current.get(next);
    setQuickNote(draft ? draft.text : "");
    setNoteStatus(draft && draft.saved ? "Saved · " + timeLabel(draft.at) : "");
    setNoteError(false);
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
    if (index >= tracks.length - 1 || document.activeElement === noteInput.current ||
        document.querySelector("dialog[open], [role=dialog]")) return;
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

  function editNote(text: string) {
    if (!active || !video.current) return;
    window.clearTimeout(noteTimer.current);
    setQuickNote(text);
    setNoteError(false);
    setNoteStatus("");
    let draft = drafts.current.get(active.id);
    if (!draft) {
      // Notebook keys include the millisecond. Keep distinct notes at a paused frame.
      let at = Math.round(video.current.currentTime * 1000);
      const used = savedTimes.current.get(active.id);
      const step = at >= Math.floor(video.current.duration * 1000) ? -1 : 1;
      while (used?.has(at)) at += step;
      draft = {at, text: "", saved: null};
    }
    draft.text = text;
    if (!text.trim() && !draft.saved && !draft.pending) drafts.current.delete(active.id);
    else drafts.current.set(active.id, draft);
    if (!composing.current) noteTimer.current = window.setTimeout(() => void flushNote(), 650);
  }

  function flushNote(pageHiding = false): Promise<boolean> {
    window.clearTimeout(noteTimer.current);
    const track = active?.id;
    const draft = track && drafts.current.get(track);
    if (composing.current && !pageHiding) return Promise.resolve(false);
    if (!track || !draft || !canBookmark) return Promise.resolve(true);
    if (draft.pending) return draft.pending;
    const write = async () => {
      while (draft.text.trim() && draft.text.trim() !== draft.saved) {
        const note = draft.text.trim();
        if (composing.current && !pageHiding) return false;
        if (new TextEncoder().encode(note).length > 8192) {
          setNoteError(true);
          setNoteStatus("This note is too long. Shorten it and try again.");
          return false;
        }
        setNoteStatus("Saving…");
        try {
          await saveMoment({moment:{kind:item.kind, source:item.id, track, at:draft.at}, before:draft.saved, note});
          draft.saved = note;
          const used = savedTimes.current.get(track) ?? new Set<number>();
          used.add(draft.at);
          savedTimes.current.set(track, used);
        } catch {
          setNoteError(true);
          setNoteStatus("Not saved. Check your connection or the existing note at this time.");
          return false;
        }
      }
      setNoteError(false);
      // Clearing the composer starts a fresh note. Removal belongs to Notebook.
      if (!draft.text.trim()) drafts.current.delete(track);
      setNoteStatus(draft.saved ? "Saved · " + timeLabel(draft.at) : "");
      return true;
    };
    draft.pending = write().finally(() => { draft.pending = undefined; });
    return draft.pending;
  }

  function newNote() {
    if (!active || busy || drafts.current.get(active.id)?.pending) return;
    window.clearTimeout(noteTimer.current);
    drafts.current.delete(active.id);
    setQuickNote("");
    setNoteStatus("");
    setNoteError(false);
    noteInput.current?.focus();
  }

  useEffect(() => () => {
    window.clearTimeout(noteTimer.current);
    if (autoplayTimer.current !== null) window.clearTimeout(autoplayTimer.current);
  }, []);

  useEffect(() => {
    const persist = () => { save(); void flushNote(true); };
    const hidden = () => { if (document.hidden) persist(); };
    document.addEventListener("visibilitychange", hidden);
    window.addEventListener("pagehide", persist);
    return () => {
      document.removeEventListener("visibilitychange", hidden);
      window.removeEventListener("pagehide", persist);
    };
  });

  async function leave(next?: number, shouldAutoplay = false) {
    if (busy) return;
    cancelAutoplay();
    setBusy(true);
    video.current?.pause();
    save();
    const [saved] = await Promise.all([flushNote(), saves.drain()]);
    if (!saved || failed.current) { setBusy(false); return; }
    played.current = false;
    if (next === undefined) { back(); return; }
    autoplayNext.current = shouldAutoplay;
    last.current = -1;
    setIndex(next);
    setFailure("");
    setBusy(false);
  }

  return <section className="web-player">
    <header onClickCapture={cancelAutoplay}>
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
          onSeeking={cancelAutoplay} onPlay={cancelAutoplay} onPause={save}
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
      {canBookmark && active && <div className="web-quick-note">
        <PenLine size={16} aria-hidden="true"/>
        <textarea ref={noteInput} aria-label="Quick note" rows={2} maxLength={8192} value={quickNote}
          disabled={busy} placeholder="Add a quick note…"
          onFocus={cancelAutoplay}
          onCompositionStart={() => { composing.current = true; window.clearTimeout(noteTimer.current); }}
          onCompositionEnd={event => { composing.current = false; editNote(event.currentTarget.value); }}
          onChange={event => editNote(event.target.value)}
          onBlur={() => { if (!noteError) void flushNote(); }}/>
        <span role="status" data-error={noteError}>{noteStatus}</span>
        {noteError ? <button type="button" onClick={newNote}>Discard edits</button>
          : quickNote.trim() && drafts.current.get(active.id)?.saved === quickNote.trim() &&
            <button type="button" title="New note" aria-label="New note" onClick={newNote}><Plus size={18}/></button>}
      </div>}
      {unsaved ? <div>
        <p role="alert">Progress couldn’t sync. Check your connection and permissions.</p>
        <Button onClick={save} disabled={busy}>Retry save</Button>
        <Button variant="ghost" disabled={busy} onClick={async () => { if (await flushNote()) { played.current = false; video.current?.pause(); back(); } }}>Leave without saving</Button>
      </div>
        : !sync && <p>Progress sync is off for this device.</p>}
    </div>
    {active && <nav aria-label="Playlist">
      <div className="web-playlist-heading">
        <h2 title={item.title}>{item.title}</h2>
        <small>{index + 1} / {tracks.length}</small>
      </div>
      {tracks.map((t, i) => <button key={t.id} ref={index === i ? currentRow : undefined}
        disabled={busy} aria-current={index === i || undefined} onClick={() => { if (index !== i) void leave(i); }}>
        <span className="web-track-art">
          <TrackPreview src={t.src} position={t.position} completed={t.completed}/>
          {index === i ? <Play size={15} fill="currentColor"/> : t.completed && <Check size={15} aria-label="Completed"/>}
        </span>
        <span className="web-track-info">
          <span className="web-track-title" title={t.title}>{t.title}</span>
          <small>{index === i ? "Now playing" : t.chapter || sources[item.kind]}</small>
        </span>
      </button>)}
    </nav>}
  </section>;
}
