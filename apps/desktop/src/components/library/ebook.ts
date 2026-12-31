import type { Unpacked } from "./ebook-worker";
import type { Book } from "./book-api";

type Block = { type: "heading" | "quote" | "body"; text: string } | { type: "image"; url: string; text: string };
export type Ebook = { sections: { title: string; blocks: Block[] }[]; destroy: () => void };

function unpack(kind: Book["fileType"], bytes: ArrayBuffer, signal: AbortSignal) {
  return new Promise<Unpacked>((resolve,reject) => {
    const worker = new Worker(new URL("./ebook-worker.ts", import.meta.url), { type: "module" });
    const stop = () => { worker.terminate(); clearTimeout(timer); signal.removeEventListener("abort", cancel); };
    const cancel = () => { stop(); reject(new Error("Could not read ebook.")); };
    const timer = window.setTimeout(cancel, 30000);
    worker.onmessage = (event: MessageEvent<Unpacked | null>) => {
      if (!event.data) return cancel();
      stop();
      resolve(event.data);
    };
    worker.onerror = cancel;
    signal.addEventListener("abort", cancel, { once: true });
    if (signal.aborted) return cancel();
    worker.postMessage({kind,bytes},[bytes]);
  });
}

// Resolve references only against archive entries. Never fetch a book's URLs.
function entry(base: string, href: string) {
  if (!href || /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(href.trim())) return "";
  try {
    const url = new URL(href, "https://book.invalid/" + base);
    return url.origin === "https://book.invalid" ? decodeURIComponent(url.pathname.slice(1)) : "";
  } catch { return ""; }
}

function spine(files: Map<string,string | Blob>) {
  const xml = (key: string) => {
    const text = files.get(key);
    if (typeof text !== "string" || /<!ENTITY/i.test(text)) throw new Error("Invalid book metadata.");
    return new DOMParser().parseFromString(text, "application/xml");
  };
  const path = xml("META-INF/container.xml").getElementsByTagNameNS("*","rootfile")[0]?.getAttribute("full-path");
  if (!path) throw new Error("Missing EPUB package.");
  const opf = xml(path);
  const manifest = new Map(Array.from(opf.getElementsByTagNameNS("*","item"),
    node => [node.getAttribute("id"),entry(path,node.getAttribute("href") ?? "")]));
  return Array.from(opf.getElementsByTagNameNS("*","itemref"), node => manifest.get(node.getAttribute("idref")) ?? "");
}

// The template contents stay inert. Only text and explicitly supported local
// raster images cross into React. No author HTML, CSS or handlers are mounted.
function blocks(html: string, image: (src: string) => string | undefined): Block[] {
  const template = document.createElement("template");
  template.innerHTML = html;
  const root = template.content;
  root.querySelectorAll("script,style,title,template,noscript,iframe,object,audio,video,form,[hidden]").forEach(node => node.remove());
  const result: Block[] = [];
  let text = "";
  let type: "body" | "heading" | "quote" = "body";
  function flush() {
    const clean = text.replace(/\s+/g," ").trim();
    if (clean) result.push({type,text:clean});
    text = "";
  }
  function visit(node: Node, depth: number) {
    if (node.nodeType === Node.TEXT_NODE) { text += node.nodeValue; return; }
    if (node.nodeType !== Node.ELEMENT_NODE || depth > 80) return;
    const element = node as Element;
    const tag = element.localName;
    if (tag === "img" || tag === "image") {
      flush();
      const url = image(element.getAttribute("src") ?? element.getAttribute("href") ?? element.getAttribute("xlink:href") ?? "");
      if (url) result.push({type:"image",url,text:element.getAttribute("alt") ?? ""});
      return;
    }
    const block = /^(h[1-6]|p|br|li|div|article|section|blockquote|pre|hr|tr|figcaption)$/.test(tag);
    const parent = type;
    if (block) flush();
    if (/^h[1-6]$/.test(tag)) type = "heading";
    if (tag === "blockquote") type = "quote";
    if (tag === "li") text += "• ";
    for (const child of element.childNodes) visit(child,depth+1);
    if (tag === "td" || tag === "th") text += " ";
    if (block) flush();
    type = parent;
  }
  for (const child of root.childNodes) visit(child,0);
  flush();
  return result;
}

export async function openEbook(kind: Book["fileType"], bytes: ArrayBuffer, signal: AbortSignal): Promise<Ebook> {
  const raw = await unpack(kind,bytes,signal);
  const images = new Map<string,string>();
  const destroy = () => images.forEach(url => URL.revokeObjectURL(url));
  const sections: Ebook["sections"] = [];
  try {
    const files = "files" in raw ? raw.files : undefined;
    const paths = files ? spine(files) : [];
    const chapters = "chapters" in raw ? raw.chapters : paths.map(path => files?.get(path));
    if (chapters.length > 8192) throw new Error();
    let remaining = 48 * 1024 * 1024;
    for (const [i,html] of chapters.entries()) {
      if (signal.aborted || typeof html !== "string" || (remaining -= html.length) < 0) throw new Error();
      const parts = blocks(html,src => {
        const key = entry(paths[i] ?? "",src);
        const image = files?.get(key);
        if (!(image instanceof Blob)) return;
        if (!images.has(key)) images.set(key,URL.createObjectURL(image));
        return images.get(key);
      });
      if (parts.length > 100000) throw new Error();
      if (parts.length) sections.push({
        title: parts.find(p => p.type === "heading")?.text.slice(0,100) ?? "Section " + (sections.length + 1),
        blocks: parts
      });
      if (i % 20 === 19) await new Promise(resolve => setTimeout(resolve,0));
    }
    if (!sections.length) throw new Error();
    return {sections,destroy};
  } catch (error) { destroy(); throw error; }
}
