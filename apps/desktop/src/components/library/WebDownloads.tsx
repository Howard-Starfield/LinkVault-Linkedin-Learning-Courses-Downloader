import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Download, Plus, RotateCw } from "lucide-react";
import { Button, Dialog, IconButton, Input } from "../primitives";
import { libraryRequest, pcBrowser } from "./browser-session";
import "./web-downloads.css";

const actions = { pause: "Pause", resume: "Resume", cancel: "Cancel", continue: "Continue", retry: "Retry", cancelBatch: "Cancel batch" };
const providers = { newspaper: "World Journal", youtube: "YouTube", linkedin: "LinkedIn Learning", coursera: "Coursera" };
type Command = keyof typeof actions;
type Job = {
  id: string; provider: keyof typeof providers; state: string; title: string; progress: number | null;
  revision: number; commands: Command[];
};
type Queue = { jobs: Job[]; editions: {code:string; name:string}[] };

function queue(value: unknown): value is Queue {
  if (!value || typeof value !== "object" || !("jobs" in value) || !("editions" in value)) return false;
  return Array.isArray(value.editions) && value.editions.every((entry: unknown) =>
    !!entry && typeof entry === "object" && "code" in entry && typeof entry.code === "string"
      && "name" in entry && typeof entry.name === "string")
    && Array.isArray(value.jobs) && value.jobs.every((job: unknown) => {
      if (!job || typeof job !== "object") return false;
      const row = job as Record<string,unknown>;
      return typeof row.id === "string" && typeof row.title === "string" && typeof row.state === "string"
        && typeof row.provider === "string" && Object.prototype.hasOwnProperty.call(providers,row.provider)
        && typeof row.revision === "number" && (typeof row.progress === "number" || row.progress === null)
        && Array.isArray(row.commands) && row.commands.every((c:unknown) => typeof c === "string" && Object.prototype.hasOwnProperty.call(actions,c));
    });
}

const api = "/api/library/downloads";

export default function WebDownloads({ quick, onClose }: { quick: boolean; onClose: () => void }) {
  const [adding, setAdding] = useState(quick);
  const [paper, setPaper] = useState(false);
  const [url, setUrl] = useState("");
  const [edition, setEdition] = useState("");
  const [date, setDate] = useState(() => new Date().toLocaleDateString("sv-SE"));
  const [data, setData] = useState<Queue>();
  const [confirm, setConfirm] = useState<Job>();
  const [message, setMessage] = useState("");
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const close = useCallback(() => { if (!busy) onClose(); }, [busy, onClose]);
  useEffect(() => {
    if (busy) return;
    const controller = new AbortController();
    let timer: number;
    async function load() {
      try {
        const res = await libraryRequest(api, {signal:controller.signal});
        if (!res.ok) throw new Error();
        const next: unknown = await res.json();
        if (!queue(next)) throw new Error();
        if (controller.signal.aborted) return;
        setData(next);
        setFailed(false);
      } catch {
        if (!controller.signal.aborted) { setData(undefined); setFailed(true); }
      } finally {
        if (!controller.signal.aborted) timer = window.setTimeout(load, 5000);
      }
    }
    void load();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [busy, refresh]);

  async function send(job?: Job, command?: Command) {
    if (busy) return;
    setBusy(true);
    setMessage("");
    const body = job ? { action:"change", provider:job.provider, id:job.id, state:job.state, revision:job.revision, command }
      : { action:"add", url:paper ? "https://ep.worldjournal.com/" + edition + "/" + date : url.trim() };
    try {
      const result = await libraryRequest(api,{method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(body)});
      if (result.ok) {
        setMessage(job ? "Queue updated." : "Added to the PC’s download queue.");
        if (!job) { setAdding(false); setUrl(""); }
      } else setMessage(result.status === 400 ? "Use an HTTPS video, course or dated edition link."
        : result.status === 403 ? "Download access is off. Check permissions on your PC."
        : result.status === 412 ? "Check the download folder, saved account and tools on your PC. The item may already be queued."
        : "The queue changed or the provider couldn’t start. Review the current queue before retrying.");
    } catch { setMessage("Connection lost. Check the queue before trying again."); }
    finally { setBusy(false); setConfirm(undefined); }
  }

  function add(event: FormEvent) { event.preventDefault(); void send(); }
  return <Dialog open title={pcBrowser ? "Downloads" : "Downloads on your PC"} className="web-downloads" onOpenChange={close}>
    <div className="queue-line">
      <Button onClick={() => {setAdding(!adding);setMessage("");}} disabled={busy} variant={adding ? "ghost" : "primary"}>
        {!adding && <Plus/>}{adding ? "Close Quick Add" : "Quick Add"}</Button>
      <IconButton aria-label="Refresh downloads" disabled={busy} onClick={() => setRefresh(n => n + 1)}><RotateCw/></IconButton>
    </div>
    {adding && <form onSubmit={add}>
      <fieldset disabled={busy}>
        {paper ? <div className="queue-line">
          <label>Edition<select required value={edition} onChange={e => setEdition(e.target.value)}>
            <option value="">Choose edition</option>
            {data?.editions.map((e,i) => <option key={e.code+i} value={e.code}>{e.name}</option>)}
          </select></label>
          <label>Issue date<Input type="date" required value={date} onChange={e => setDate(e.target.value)}/></label>
        </div> : <label>Video, course or newspaper link<Input type="url" value={url} onChange={e => setUrl(e.target.value)}
          placeholder="Paste an HTTPS link" maxLength={2000} required/></label>}
        <p>{paper ? "Your PC will use the last newspaper batch’s folder and image settings." :
          "Send one YouTube video, LinkedIn Learning or Coursera course, or dated World Journal issue. Your PC saves it in the configured download folder."}</p>
        <div className="queue-line">
          <Button type="button" variant="ghost" onClick={() => setPaper(!paper)}>{paper ? "Paste a link" : "Add a newspaper"}</Button>
          <Button type="submit" variant="primary" disabled={!data} loading={busy}><Download/>{pcBrowser ? "Queue download" : "Download on PC"}</Button>
        </div>
      </fieldset>
    </form>}
    {message && <p role="status">{message}</p>}
    {failed ? <p role="alert">Unable to read downloads. Check sharing and permissions.</p> :
      !data ? <p>Loading queue…</p> : !data.jobs.length ? <p>No downloads yet.</p> :
      <div>{data.jobs.map(job => <article key={job.provider+job.id}>
        <h3>{job.title || providers[job.provider]}</h3>
        <p>{providers[job.provider]} · {job.state === "suspended" ? "paused" : job.state.replace(/_/g," ")}
          {job.progress !== null && " · " + Math.round(job.progress*100) + "%"}</p>
        {confirm?.id === job.id && confirm.provider === job.provider ? <>
          <p>{job.provider === "newspaper" ? "Cancel every remaining edition in this batch?" :
            job.provider === "youtube" ? "Cancel this video download? Partial files may be removed." : "Cancel this download?"}</p>
          <div className="queue-actions">
            <Button disabled={busy} onClick={() => setConfirm(undefined)}>Keep download</Button>
            <Button disabled={busy} variant="danger" onClick={() => void send(confirm, job.provider === "newspaper" ? "cancelBatch":"cancel")}>Confirm cancellation</Button>
          </div>
        </> : !!job.commands.length && <div className="queue-actions">
          {job.commands.map(cmd => <Button key={cmd} disabled={busy} size="sm"
            onClick={() => cmd.startsWith("cancel") ? setConfirm(job) : void send(job, cmd)}>{actions[cmd]}</Button>)}
        </div>}
      </article>)}</div>}
  </Dialog>;
}
