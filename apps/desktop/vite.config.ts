import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Keep the worker, its binary WASM runtime and compact language models on
// our own origin. The worker resolves language names relative to /assets.
const recognition = new Map([
  ["ocr-worker.js", "tesseract.js/dist/worker.min.js"],
  ["ocr-core.js", "tesseract.js-core/tesseract-core-simd-lstm.js"],
  ["tesseract-core-simd-lstm.wasm", "tesseract.js-core/tesseract-core-simd-lstm.wasm"],
  ...["eng","chi_tra","chi_sim"].map(code=>[code+".traineddata.gz",
    `@tesseract.js-data/${code}/4.0.0_best_int/${code}.traineddata.gz`] as const)
]);
const dependency = (file:string) => readFileSync(new URL("./node_modules/"+file,import.meta.url));
function resource(file:string) {
  const bytes=dependency(file);
  if (file!=="tesseract.js/dist/worker.min.js") return bytes;
  // Keep upstream notices with the worker in both desktop and web builds.
  return Buffer.concat([bytes,Buffer.from("\n"),dependency(file+".LICENSE.txt"),
    Buffer.from("\n/* Tesseract.js, Tesseract.js Core and tessdata\n"),dependency("tesseract.js-core/LICENSE"),Buffer.from("\n*/\n")]);
}

export default defineConfig({
  plugins: [react(), tailwindcss(), {
    name: "local-ocr",
    configureServer(server) {
      server.middlewares.use("/assets", (req,res,next)=>{
        const file=recognition.get(req.url?.slice(1) ?? "");
        if (!file) return next();
        res.setHeader("Content-Type",file.endsWith(".js") ? "text/javascript" : file.endsWith(".wasm") ? "application/wasm" : "application/octet-stream");
        res.end(resource(file));
      });
    }
  }, {
    name: "offline-reader",
    apply: "build",
    generateBundle(_, bundle) {
      const assets = ["/", ...Object.keys(bundle).filter(name => /\.(m?js|css)$/.test(name)).map(name => "/" + name)];
      const optional = [];
      const code = readFileSync(new URL("./offline-worker.js", import.meta.url), "utf8");
      const hash = createHash("sha256").update(assets.join()).update(code);
      for (const [name,file] of recognition) {
        const source=resource(file);
        hash.update(name).update(source);
        this.emitFile({type:"asset",fileName:"assets/"+name,source});
        optional.push("/assets/"+name);
      }
      const version = hash.digest("hex");
      this.emitFile({ type: "asset", fileName: "offline-worker.js",
        source: `const version = "${version}", assets = ${JSON.stringify(assets)}, optional = ${JSON.stringify(optional)};\n${code}` });
    }
  }],
  clearScreen: false,
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          // Keep the editing engine cacheable and behind the existing lazy editor.
          groups: [
            { name: "prosemirror", test: /[\\/]node_modules[\\/]prosemirror-/ },
            { name: "pdfjs", test: /[\\/]node_modules[\\/]pdfjs-dist[\\/]legacy[\\/]build[\\/]pdf\.mjs$/ }
          ]
        }
      }
    }
  },
  server: {
    strictPort: true,
    host: "127.0.0.1",
    port: 1420
  },
  envPrefix: ["VITE_", "TAURI_"]
});

