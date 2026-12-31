import { isBook } from "./book-api";
import type { Item } from "./home-api";
import { localBook, localTranscript, noteKey, offline, offlineSnapshot, type Edition, type Library } from "./offline";
import { clippingDrafts, names, savedNotes, type Note } from "./offline-notes";
import type { Cursor, Hit } from "./search-api";

const clean=(s:string)=>s.normalize("NFKC").replace(/[\s\p{Cc}]+/gu," ").trim();

// Match the PC's literal words, quoted phrases and title context. Never
// pass a user's operators through to the regular-expression engine.
export function keywords(query:string) {
  const text=clean(query);
  const words=text.split('"').flatMap((p,i)=>i%2 ? p.trim() : p.split(" ")).filter(Boolean);
  if (!words.length || words.length>12 || [...text].length>160)
    throw new Error("Enter up to 12 words or quoted phrases within 160 characters.");
  return words.map(word=>new RegExp(word.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"),"iu"));
}

function excerpt(terms:RegExp[],item:Item,source:string,raw:string):Hit|undefined {
  const text=clean(raw);
  let first:RegExpExecArray|null=null;
  for (const term of terms) {
    const match=term.exec(text);
    if (!match && !term.test(clean(item.title)) && !term.test(clean(item.titleZh ?? ""))) return;
    first ??= match;
  }
  if (!first) return;
  const i=first.index, matched=first[0], end=i+matched.length;
  const before=(i>64?"…":"")+text.slice(Math.max(0,i-64),i).replace(/^[\uDC00-\uDFFF]/,"");
  const after=text.slice(end,end+110).replace(/[\uD800-\uDBFF]$/,"")+(text.length>end+110?"…":"");
  return {item,source,matched,before,after};
}

function noteHit(terms:RegExp[],entry:Note) {
  const {item,kind,location,quote,note,tags,collections}=entry;
  return excerpt(terms,item,names[kind]+" · "+location,[quote,note,...tags,...collections,location].join(" "));
}

async function* pages(entry:Edition,terms:RegExp[],signal:AbortSignal) {
  const {item,transcripts}=entry;
  const book=noteKey(item);
  async function recognized(key:string,page:string,target:string) {
    if (!transcripts?.["ocr:"+book+":"+key]) return;
    const saved=await localTranscript(book,key);
    if (saved && typeof saved==="object" && "text" in saved && typeof saved.text==="string")
      return excerpt(terms,{...item,target:"ocr:"+target},"OCR · Page "+page,saved.text);
  }
  if (item.kind==="newspaper") {
    for (const page of entry.pages) {
      signal.throwIfAborted();
      const heading=excerpt(terms,{...item,target:page.id},"Page "+page.pageNumber,
        [page.pageNumber,page.sectionName].join(" "));
      if (heading) yield heading;
      const hit=await recognized(page.id+":"+page.mediaVersion,page.pageNumber,page.id);
      if (hit) yield hit;
    }
  } else if (isBook(item)) {
    const file=await localBook(item.id);
    if (!file) throw new Error("Offline copy unavailable");
    const bytes=await file.arrayBuffer();
    signal.throwIfAborted();
    if (item.fileType==="pdf") {
      const pdf=await (await import("./pdf")).openPdf(bytes,signal,file);
      signal.addEventListener("abort",pdf.destroy,{once:true});
      try {
        const digest=transcripts ? await pdf.digest() : "";
        for (let n=1;n<=pdf.total;n++) {
          signal.throwIfAborted();
          const hit=await recognized(digest+":"+n,String(n),String(n));
          if (hit) yield hit;
          const text=excerpt(terms,item,"Page "+n,await pdf.text(n));
          if (text) yield {...text,item:{...item,place:{position:n,block:0,offset:0},find:text.matched}};
        }
      } finally { signal.removeEventListener("abort",pdf.destroy); pdf.destroy(); }
    } else {
      const ebook=await (await import("./ebook")).openEbook(item.fileType,bytes,signal);
      try {
        for (const [i,section] of ebook.sections.entries()) {
          signal.throwIfAborted();
          const blocks=section.blocks.map(b=>b.type==="image" ? "" : clean(b.text));
          const prose=blocks.filter(Boolean).join(" ");
          const text=excerpt(terms,item,section.title,prose);
          if (text) {
            // A phrase can span two paragraphs. Anchor its first character.
            let at=prose.indexOf(text.matched);
            const block=blocks.findIndex(s=>{
              if (!s) return false;
              if (at<s.length) return true;
              at-=s.length+1;
              return false;
            });
            yield {...text,item:{...item,place:{position:i+1,block,offset:0},find:text.matched}};
          }
        }
      } finally { ebook.destroy(); }
    }
  }
}

async function* matches(data:Library,entry:Edition|undefined,terms:RegExp[],signal:AbortSignal) {
  if (entry) {
    const {item}=entry;
    const title=excerpt(terms,item,"Title",[item.title,item.issue,item.titleZh].filter(Boolean).join(" "));
    if (title) yield title;
  }
  for (const note of entry ? await savedNotes(data,entry) : clippingDrafts(data)) {
    const hit=noteHit(terms,note);
    if (hit) yield hit;
  }
  if (entry) yield* pages(entry,terms,signal);
}

// Keep only snippets. The reader's own decoders open one local copy at a
// time and are released even when a page fills or the search is cancelled.
export async function searchOffline(query:string,[offset,skip]:Cursor,signal:AbortSignal) {
  const terms=keywords(query);
  const data=await offlineSnapshot();
  if (!data.grant.searchContent) throw new Error("Text search is disabled for this device.");
  const hits:Hit[]=[];
  let skipped=0;
  const start=performance.now();
  const entries=[undefined,...data.editions];
  for (let i=offset;i<entries.length;i++) {
    signal.throwIfAborted();
    let found=0;
    try {
      for await (const result of matches(data,entries[i],terms,signal)) {
        signal.throwIfAborted();
        if (++found<=skip) continue;
        hits.push(result);
        if (hits.length===48) break;
      }
    } catch { signal.throwIfAborted(); skipped++; }
    if (offline()?.grant.id!==data.grant.id) throw new Error("Offline access expired.");
    if (hits.length===48) return {hits,skipped,next:[i,found] as Cursor};
    skip=0;
    if (hits.length && i+1<entries.length && performance.now()-start>350)
      return {hits,skipped,next:[i+1,0] as Cursor};
  }
  return {hits,skipped,next:null};
}
