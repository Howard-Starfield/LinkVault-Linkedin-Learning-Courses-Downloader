import "./clipping-touch.css";
import { useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { Button, IconButton } from "../primitives";
import type { ClippingAnnotation, NormalizedCropRect } from "./newspaper-api";

import { LibraryImage } from "../library/browser-session";
import { NewspaperClippingSelectionOverlay } from "./NewspaperClippingSelectionOverlay";

function names(input: string) {
  return [...new Set(input.split(/[,，]/).map(s => s.trim()).filter(Boolean))];
}

export function ClippingAnnotationDialog({ value, done, keep, close, preview, book, readOnly = false }: {
  value?: ClippingAnnotation;
  preview?: { url?: string; rect: NormalizedCropRect; local?: boolean };
  book?: { title:string; error?:string; labels:boolean; quote:string; image?:string|null; required:boolean };
  done: (next: ClippingAnnotation, rect?: NormalizedCropRect) => void;
  keep?: (next: ClippingAnnotation) => void;
  close: () => void;
  readOnly?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [rect, setRect] = useState(preview?.rect);
  const [noteMarkdown, note] = useState(value?.noteMarkdown ?? "");
  const [tags, tag] = useState(value?.tags.join(", ") ?? "");
  const [collections, collect] = useState(value?.collections.join(", ") ?? "");
  const annotation = { noteMarkdown, tags: names(tags), collections: names(collections) };
  const title = book?.title ?? "Clipping details";
  const invalid = [annotation.tags, annotation.collections].some(group =>
    group.length > 16 || group.some(name => [...name].length > 64));
  useEffect(() => { ref.current?.showModal(); }, []);
  return <dialog ref={ref} aria-label={title} className="clip-annotation"
    onKeyDown={e => e.stopPropagation()} onCancel={close}>
    <div><strong>{title}</strong>
      <IconButton aria-label="Close clipping details" onClick={close}><X/></IconButton></div>
    {book?.quote && <blockquote dir="auto">{book.quote}</blockquote>}
    {book?.image && <img alt="Saved area" src={"data:image/jpeg;base64,"+book.image}/>}
    {preview && (preview.url && rect ? <div className="clip-draft-page">
      {preview.local ? <img alt="Choose an area" src={preview.url}/> : <LibraryImage alt="Draft source page" src={preview.url}/>}
      <NewspaperClippingSelectionOverlay rect={rect} estimatedSize={null} adjust={readOnly ? undefined : setRect}/>
    </div> : <small>The original page version is no longer cached. Your note and selection are still here.</small>)}
    <label>Note<textarea aria-label="Note" readOnly={readOnly} rows={4} maxLength={8000}
      placeholder="What would you like to remember?" value={noteMarkdown} onChange={e => note(e.target.value)}/></label>
    {(!book || book.labels) && <><label>Tags<input readOnly={readOnly} value={tags} placeholder="Design, typography" onChange={e => tag(e.target.value)}/></label>
    <label>Collections<input readOnly={readOnly} value={collections} placeholder="Reading list, research" onChange={e => collect(e.target.value)}/></label>
    {!readOnly && <small role="status">{invalid ? "Use up to 16 names per field and 64 characters per name." :
      "Separate names with commas. New names are created when the clipping saves."}</small>}</>}
    {book?.error && <p role="alert">{book.error}</p>}
    {!readOnly && <div>
      {keep && <Button variant="ghost" disabled={invalid} onClick={() => keep(annotation)}>Keep draft</Button>}
      <Button disabled={invalid || (book?.required && !noteMarkdown.trim())} onClick={() => done(annotation, rect)}>{book ? "Save" : "Done"}</Button>
    </div>}
  </dialog>;
}
