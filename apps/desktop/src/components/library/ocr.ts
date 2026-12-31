import { invoke } from "@tauri-apps/api/core";
import { isTauriRuntime, type NewspaperReaderPage } from "../newspaper/newspaper-api";
import { libraryRequest, pageBlob } from "./browser-session";
import { cacheTranscript, localTranscript, offline } from "./offline";
import type { Pdf } from "./pdf";

export type Language = "eng" | "chi_tra" | "chi_sim";
export type Transcript = { language:Language; text:string };
export type Paper = { pages:NewspaperReaderPage[]; jobId:string };
export type ScanSource = Pdf | Paper;
type Source = {kind:"pdf"; id:string; digest:string; page:number} |
  {kind:"newspaper"; id:string; pageId:string; version:number};

export async function pageSource(input:ScanSource, id:string, page:number):Promise<Source> {
  if ("digest" in input) return {kind:"pdf",id,digest:await input.digest(),page};
  const p=input.pages[page-1];
  if (!p?.mediaUrl || p.status!=="completed") throw new Error("Unavailable page");
  return {kind:"newspaper",id:input.jobId,pageId:p.id,version:p.mediaVersion};
}

function valid(value:unknown):value is Transcript {
  return !!value && typeof value==="object" && "language" in value &&
    (value.language==="eng" || value.language==="chi_tra" || value.language==="chi_sim")
    && "text" in value && typeof value.text==="string";
}

export async function transcript(source:Source, signal:AbortSignal, save?:Transcript) {
  const device=offline()?.grant.id;
  const id=source.kind==="pdf" ? source.id : "paper-"+source.id;
  const key=source.kind==="pdf" ? source.digest+":"+source.page : source.pageId+":"+source.version;
  const request={source,save};
  let data:unknown;
  signal.throwIfAborted();
  if (isTauriRuntime()) data=await invoke<unknown>("library_ocr",{request});
  else {
    try {
      const response=await libraryRequest("/api/library/ocr",{
        method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(request),
        signal:AbortSignal.any([signal,AbortSignal.timeout(15000)])
      });
      if (!response.ok) throw new Error("Check access to this page.");
      data=await response.json();
    } catch (error) {
      if (save || signal.aborted || !(error instanceof TypeError || error instanceof DOMException)) throw error;
      data=await localTranscript(id,key) ?? null;
    }
  }
  signal.throwIfAborted();
  const result=save ?? data;
  if (result===null) return null;
  if (!valid(result)) throw new Error("Invalid page text.");
  if (device) await cacheTranscript(id,key,result,device).catch(()=>undefined);
  return result;
}

async function paperRaster(page:NewspaperReaderPage,signal:AbortSignal) {
  if (!page.mediaUrl) throw new Error("No image");
  const blob=isTauriRuntime() ? await (await fetch(page.mediaUrl,{signal})).blob() : await pageBlob(page.mediaUrl,signal);
  signal.throwIfAborted();
  const image=await createImageBitmap(blob);
  try {
    signal.throwIfAborted();
    const {width,height}=image;
    // Upsampling helps small type, but doubling an already legible Chinese
    // headline hurts recognition and quadruples the canvas allocation.
    const edge=Math.max(width,height);
    const scale=Math.min(2,Math.max(1,1800/edge),4200/edge,Math.sqrt(10000000/(width*height)));
    const canvas=document.createElement("canvas");
    canvas.width=Math.round(width*scale);
    canvas.height=Math.round(height*scale);
    const ctx=canvas.getContext("2d");
    if (!ctx) throw new Error("No drawing surface");
    ctx.fillStyle="white";
    ctx.fillRect(0,0,canvas.width,canvas.height);
    ctx.drawImage(image,0,0,canvas.width,canvas.height);
    return canvas;
  } finally { image.close(); }
}

// Start only after finding a page that needs recognition. The worker can
// finish starting after cancellation, in which case nobody else owns it.
async function start(language:Language,signal:AbortSignal) {
  const {createWorker,OEM,PSM}=await import("tesseract.js");
  signal.throwIfAborted();
  const startup=AbortSignal.any([signal,AbortSignal.timeout(30000)]);
  const worker=await new Promise<import("tesseract.js").Worker>((resolve,reject)=>{
    startup.onabort=()=>reject(startup.reason);
    void createWorker(language,OEM.LSTM_ONLY,{
      workerPath:"/assets/ocr-worker.js",corePath:"/assets/ocr-core.js",langPath:"/assets",
      workerBlobURL:false,cacheMethod:"none",errorHandler:reject
    }).then(w=>{
      if (startup.aborted) void w.terminate();
      else resolve(w);
    },reject).finally(()=>{startup.onabort=null;});
  });
  try { await worker.setParameters({tessedit_pageseg_mode:PSM.AUTO,user_defined_dpi:"220"}); }
  catch (error) { await worker.terminate(); throw error; }
  return worker;
}

// One scan owns its abort signal, at most one worker and one raster at a time.
export function recognizer(input:ScanSource,language:Language,signal:AbortSignal) {
  let worker:Awaited<ReturnType<typeof start>>|undefined;
  return {
    close:()=>worker?.terminate(),
    async scan(page:number,skipText:boolean) {
      signal.throwIfAborted();
      const canvas="pages" in input ? await paperRaster(input.pages[page-1],signal) : await input.raster(page,skipText,signal);
      if (!canvas) return null;
      try {
        worker ??= await start(language,signal);
        signal.throwIfAborted();
        // Tesseract does not settle a pending recognition on termination.
        const stop=new Promise<never>((_,reject)=>{signal.onabort=()=>reject(signal.reason);});
        const {data}=await Promise.race([worker.recognize(canvas),stop]);
        const text=data.text.normalize("NFKC").replace(/(\p{Script=Han})[ \t]+(?=\p{Script=Han})/gu,"$1").trim();
        return {language,text};
      } finally {
        signal.onabort=null;
        canvas.width=canvas.height=0;
      }
    }
  };
}
