import { unzipSync } from "fflate";
import { initKf8File, initMobiFile } from "@lingo-reader/mobi-parser";
import type { Book } from "./book-api";

// Keep container parsing and decompression away from the UI thread. No archive
// entry is written to the filesystem or interpreted as a browser URL.
export type Unpacked = { files: Map<string, string | Blob> } | { chapters: string[] };
self.onmessage = async ({ data }: MessageEvent<{ kind: Book["fileType"]; bytes: ArrayBuffer }>) => {
  try {
    const input = new Uint8Array(data.bytes);
    if (data.kind === "epub") {
      let remaining = 192 * 1024 * 1024;
      const entries = unzipSync(input, { filter: entry => {
        remaining -= entry.originalSize;
        if (remaining < 0 || entry.originalSize > 16 * 1024 * 1024) throw new Error();
        return /\.(xml|opf|xhtml|html?|jpeg|jpg|png|webp|gif)$/i.test(entry.name);
      }});
      const files = new Map<string, string | Blob>();
      for (const [key, bytes] of Object.entries(entries)) {
        const type = /\.(jpe?g|png|webp|gif)$/i.exec(key)?.[1].toLowerCase();
        files.set(key, type ? new Blob([bytes.slice().buffer], { type: "image/" + (type === "jpg" ? "jpeg" : type) })
          : new TextDecoder().decode(bytes));
      }
      self.postMessage({ files } satisfies Unpacked);
    } else {
      const book = data.kind === "azw3" ? await initKf8File(input) : await initMobiFile(input);
      try {
        let remaining = 48 * 1024 * 1024;
        const chapters = book.getSpine().map(chapter => {
          const html = "text" in chapter ? chapter.text : book.loadChapter(chapter.id)?.html ?? "";
          remaining -= html.length;
          if (remaining < 0) throw new Error();
          return html;
        });
        self.postMessage({ chapters } satisfies Unpacked);
      } finally { book.destroy(); }
    }
  } catch { self.postMessage(null); }
};
