import { useCallback, useState, type RefObject } from "react";
import { BookmarkCheck, BookmarkPlus } from "lucide-react";
import { Button, Dialog } from "../primitives";
import { saveMoment, timeLabel, type Moment } from "./notebook-api";
import "./media-bookmark.css";

export function MomentEditor({moment,before,close}:{
  moment:Moment; before:string|null; close:(saved:boolean)=>void;
}) {
  const [note,setNote]=useState(before ?? "");
  const [saving,setSaving]=useState(false);
  const [confirm,setConfirm]=useState(false);
  const [error,setError]=useState("");
  const cancel=useCallback(()=>{ if (!saving) close(false); },[saving,close]);
  const edit=before!==null;
  async function save() {
    if (saving) return;
    const text=confirm ? null : note.trim();
    if (text && new TextEncoder().encode(text).length>8192) {
      setError("This note is too long. Shorten it and try again.");
      return;
    }
    setSaving(true);
    try {
      await saveMoment({moment,before,note:text});
      close(true);
    } catch {
      setError("Couldn’t save this bookmark. Check your connection or refresh Notebook to see if this time was already saved.");
      setSaving(false);
    }
  }
  return <Dialog open title={confirm ? "Remove bookmark?" : edit ? "Edit bookmark" : "Save bookmark"}
    description={"At "+timeLabel(moment.at)} onOpenChange={cancel} portal={document.body}>
    {confirm ? <p>This will remove the bookmark and its note from all devices.</p> :
      <label className="moment-note">Note (optional)
        <textarea maxLength={8192} rows={4} value={note} disabled={saving}
          onChange={e=>setNote(e.target.value)} placeholder="What do you want to remember?"/>
      </label>}
    {error && <p role="alert">{error}</p>}
    <div className="moment-actions">
      {edit && !confirm && <Button variant="ghost" disabled={saving} onClick={()=>setConfirm(true)}>Remove</Button>}
      <Button variant="ghost" disabled={saving} onClick={cancel}>Cancel</Button>
      <Button disabled={saving} onClick={()=>void save()}>{saving ? "Saving…" : confirm ? "Remove bookmark" : edit ? "Save changes" : "Save bookmark"}</Button>
    </div>
  </Dialog>;
}

export function MomentButton({kind,source,track,video}:Omit<Moment,"at">&{video:RefObject<HTMLVideoElement|null>}) {
  const [at,setAt]=useState<number>();
  const [saved,setSaved]=useState<number>();
  const close=useCallback((ok:boolean)=>{
    if (ok) setSaved(at);
    setAt(undefined);
  },[at]);
  function capture() {
    const el=video.current;
    if (!el || !Number.isFinite(el.duration) || !Number.isFinite(el.currentTime)) return;
    el.pause();
    setAt(Math.round(el.currentTime*1000));
  }
  return <>
    <button type="button" className="moment-button" aria-label="Bookmark this time"
      title={saved===undefined ? "Bookmark this time" : "Saved at "+timeLabel(saved)+" · Bookmark this time"} onClick={capture}>
      {saved===undefined ? <BookmarkPlus/> : <BookmarkCheck/>}
      <span aria-live="polite">{saved===undefined ? "Bookmark" : "Saved at "+timeLabel(saved)}</span>
    </button>
    {at!==undefined && <MomentEditor moment={{kind,source,track,at}} before={null} close={close}/>}
  </>;
}
