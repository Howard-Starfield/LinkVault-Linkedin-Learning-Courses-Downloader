import { LibraryTitle } from "../newspaper/EditionName";
import { useEffect, useState, type ReactNode } from "react";
import { ChevronLeft } from "lucide-react";
import { Button } from "../primitives";
import { sources, type Item } from "./home-api";
import { searchLibrary, type Cursor, type Hit } from "./search-api";

export function LibrarySearch({ query, cover, open, close, local }: {
  local:boolean;
  query: string; cover: (item: Item) => ReactNode;
  open: (item: Item, button: HTMLElement) => void; close: () => void;
}) {
  const [hits, setHits] = useState<Hit[]>([]);
  const [skipped, setSkipped] = useState(0);
  const [error, setError] = useState("");
  const [cursor, setCursor] = useState<Cursor>([0, 0]);
  const [more, setMore] = useState<Cursor | null>(null);
  const [busy, setBusy] = useState(true);

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      let current = cursor;
      let added = 0;
      setBusy(true);
      setError("");
      try {
        for (;;) {
          const page = await searchLibrary(query, current, signal, local);
          if (signal.aborted) return;
          if (page.hits.length) setHits(old => old.concat(page.hits));
          setSkipped(n => n + page.skipped);
          added += page.hits.length;
          if (!page.next || added >= 48) { setMore(page.next); break; }
          current = page.next;
        }
      } catch (reason) {
        if (!signal.aborted) {
          setMore([...current]);
          setError(typeof reason === "string" ? reason : reason instanceof Error ? reason.message : "Search failed.");
        }
      } finally {
        if (!signal.aborted) setBusy(false);
      }
    }
    const timer = window.setTimeout(() => void load(), 0);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [query, cursor, local]);

  return <section className="library-search" aria-label="Library results">
    <div className="library-heading">
      <h2>{local ? "On this device" : "Library results"}</h2>
      <Button variant="ghost" onClick={close} aria-label={busy ? "Stop search" : "Back to Home matches"}>
        {!busy && <ChevronLeft size={16}/>}{busy ? "Stop search" : "Home matches"}
      </Button>
    </div>
    <p role="status">{hits.length} {hits.length === 1 ? "match" : "matches"}{busy ? " · Searching…" : ""}
      {skipped > 0 && " · Some files were unavailable or unreadable."}</p>
    {hits.map(({ item, source, before, matched, after }, i) =>
      <button key={i} className="library-match" onClick={event => open(item.target?.startsWith("ocr:") ? {...item,ocrMatch:matched} : item, event.currentTarget)}>
        {cover(item)}
        <span>
          <small>{[sources[item.kind], item.issue, source].filter(Boolean).join(" · ")}</small>
          {(source !== "Title" || item.kind === "newspaper") && <strong><LibraryTitle item={item}/></strong>}
          <span dir="auto">{before}<mark>{matched}</mark>{after}</span>
        </span>
      </button>)}
    {error && <p role="alert">{error}</p>}
    {!error && !busy && !hits.length && <p>Try fewer words or search by title or date.</p>}
    {!busy && more && <Button onClick={() => setCursor(more)}>{error ? "Try again" : "Load more matches"}</Button>}
  </section>;
}
