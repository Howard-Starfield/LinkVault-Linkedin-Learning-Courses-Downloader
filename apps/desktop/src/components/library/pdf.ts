import { getDocument, GlobalWorkerOptions, TextLayer, type PDFDocumentProxy } from "pdfjs-dist/legacy/build/pdf.mjs";
// PDF.js already supplies a standalone module worker. Serve it verbatim.
import worker from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";

GlobalWorkerOptions.workerSrc = worker;
export type Pdf = Awaited<ReturnType<typeof openPdf>>;
export async function openPdf(bytes: ArrayBuffer, signal: AbortSignal, file: Blob) {
  signal.throwIfAborted();
  const task = getDocument({ data: new Uint8Array(bytes), useWasm: false, useWorkerFetch: false,
    maxImageSize: 32_000_000, useSystemFonts: true });
  const destroy = () => { void task.destroy(); };
  signal.addEventListener("abort", destroy, { once: true });
  try {
    const doc = await task.promise;
    if (doc.numPages < 1 || doc.numPages > 100000) throw new Error();
    // PDF.js transfers the first buffer. Only hash the original when using
    // OCR, so a stale offline copy cannot write text into a newer edition.
    let hash:Promise<string>|undefined;
    const digest=()=>hash ??= file.arrayBuffer().then(data=>crypto.subtle.digest("SHA-256",data))
      .then(bytes=>Array.from(new Uint8Array(bytes),n=>n.toString(16).padStart(2,"0")).join(""));
    return { total: doc.numPages, render: render.bind(null, doc), raster:raster.bind(null,doc),
      text: async (position:number) => {
        const page = await doc.getPage(position);
        const {items} = await page.getTextContent();
        page.cleanup();
        return items.map(i=>"str" in i ? i.str + (i.hasEOL ? " " : "") : "").join("");
      }, digest, destroy };
  } catch (error) { destroy(); throw error; }
  finally { signal.removeEventListener("abort", destroy); }
}

async function raster(doc:PDFDocumentProxy, position:number, skipText:boolean, signal:AbortSignal) {
  const page=await doc.getPage(position);
  if (skipText) {
    const {items}=await page.getTextContent();
    if (items.reduce((n,i)=>n+("str" in i ? i.str.trim().length : 0),0)>=40) return null;
  }
  signal.throwIfAborted();
  const {width,height}=page.getViewport({scale:1});
  const viewport=page.getViewport({scale:Math.min(2800/Math.max(width,height),Math.sqrt(5200000/(width*height)))});
  if (!(viewport.width>=1 && viewport.height>=1)) throw new Error("Invalid page size");
  const canvas=document.createElement("canvas");
  canvas.width=Math.ceil(viewport.width);
  canvas.height=Math.ceil(viewport.height);
  const task=page.render({canvas,viewport});
  const cancel=()=>task.cancel();
  signal.addEventListener("abort",cancel,{once:true});
  try { await task.promise; return canvas; }
  finally { signal.removeEventListener("abort",cancel); }
}

function render(doc: PDFDocumentProxy, target: HTMLElement, position: number, width: number, failed: () => void, ready:()=>void) {
  let disposed = false;
  let cancel: (() => void) | undefined;
  void doc.getPage(position).then(page => {
    if (disposed) return;
    const viewport = page.getViewport({ scale: width / page.getViewport({ scale: 1 }).width });
    const height = viewport.height;
    if (!(height > 0 && height < 50000)) throw new Error();
    const ratio = Math.min(devicePixelRatio, 8192 / height, 8192 / width, Math.sqrt(12000000 / (width * height)));
    const canvas = document.createElement("canvas");
    canvas.width = Math.ceil(width * ratio);
    canvas.height = Math.ceil(height * ratio);
    canvas.style.width = width + "px";
    canvas.style.height = height + "px";
    const layer = document.createElement("div");
    layer.className = "book-text";
    layer.style.setProperty("--total-scale-factor", String(viewport.scale * viewport.userUnit));
    target.replaceChildren(canvas, layer);
    const task = page.render({ canvas, viewport, transform: [ratio,0,0,ratio,0,0] });
    const text = new TextLayer({ textContentSource: page.streamTextContent(), container: layer, viewport });
    cancel = () => { task.cancel(); text.cancel(); };
    void text.render().then(()=>{ if (!disposed) ready(); },()=>layer.remove());
    return task.promise.then(()=>{ if (!disposed) canvas.dataset.ready="true"; });
  }).catch(() => { if (!disposed) failed(); });
  return () => { disposed = true; cancel?.(); target.replaceChildren(); };
}
