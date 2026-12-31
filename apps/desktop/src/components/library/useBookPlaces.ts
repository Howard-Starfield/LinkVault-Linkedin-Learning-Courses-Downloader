import { useEffect, useState } from "react";
import { savePlace, waiting } from "./offline-books";
import { useOffline } from "./offline";
import type { Edit, Place, Places } from "./book-api";

type Change = Omit<Extract<Edit, { action: "progress" }>, "revision"> | Extract<Edit, { action: "bookmark" }>;

export function useBookPlaces(id: string, initial: Places | null) {
  const local = useOffline()?.books?.get(id);
  const [places, setPlaces] = useState(initial);
  const [status, setStatus] = useState<"saved" | "saving" | "conflict" | "failed">("saved");
  const [pending] = useState(() => {
    // Only one in-flight edit. Coalesce scroll changes, retaining explicit
    // bookmark operations in order even if progress is temporarily blocked.
    let revision = initial?.revision ?? 0;
    let conflict: Places | null = null;
    let queued = waiting(local);
    let flight: Promise<void> | undefined;
    const queue: Change[] = [];
    async function send() {
      while (queue.length && !conflict) {
        const change = queue[0];
        const reply = await savePlace(id, change.action === "progress" ? { ...change, revision } : change, revision);
        if (change.action === "progress") revision = reply.revision;
        if (reply.conflict) conflict = reply;
        setPlaces(reply);
        queue.shift();
      }
      setStatus(conflict ? "conflict" : "saved");
    }
    function flush() {
      if (!flight && queue.length && !conflict) {
        setStatus("saving");
        flight = send().catch(() => setStatus("failed")).finally(() => { flight = undefined; });
      }
      return flight;
    }
    let timer: number | undefined;
    function add(change: Change, debounce = false) {
      if (!initial) return;
      window.clearTimeout(timer);
      if (debounce && change.action === "progress" && queue.length > (flight ? 1 : 0) && queue[queue.length - 1].action === "progress")
        queue.pop();
      queue.push(change);
      if (debounce) timer = window.setTimeout(flush, 450);
      else void flush();
    }
    return {
      add, flush,
      synced(record: typeof local) {
        if (queued && record && !waiting(record)) revision = record.places.revision;
        queued = waiting(record);
      },
      async choose(event: string, accept: boolean) {
        await flush();
        if (queue.length || conflict) return;
        const result = await savePlace(id,{action:"resolve",event,accept},revision);
        revision = result.revision;
        setPlaces(result);
        return result.last;
      },
      discard() { window.clearTimeout(timer); queue.length = 0; },
      async close() { await flush(); return !queue.length && !conflict; },
      resolve(place: Place | null, total: number) {
        conflict = null;
        for (let i = queue.length - 1; i >= 0; i--) if (queue[i].action === "progress") queue.splice(i,1);
        setStatus("saved");
        if (place) add({ action: "progress", place, total });
        else void flush();
      }
    };
  });
  useEffect(() => pending.synced(local), [local, pending]);
  useEffect(() => {
    function flush() { if (document.hidden) void pending.flush(); }
    document.addEventListener("visibilitychange", flush);
    window.addEventListener("pagehide", pending.flush);
    return () => {
      document.removeEventListener("visibilitychange", flush);
      window.removeEventListener("pagehide", pending.flush);
      void pending.flush();
    };
  }, [pending]);
  return { places: initial && local ? local.places : places, status, ...pending };
}
