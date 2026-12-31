import assert from "node:assert/strict";
import { readFile, readdir, stat } from "node:fs/promises";
import { chromium } from "playwright";
import { preview } from "vite";
import { installClippingLibraryBrowserHarness } from "./clipping-library-browser-harness.mjs";
import { installClippingNoteExitBrowserHarness } from "./clipping-note-exit-browser-harness.mjs";

const assets = new URL("../dist/assets/", import.meta.url);
const sizes = new Map();
const vendorWorker = await readFile(new URL("../node_modules/pdfjs-dist/legacy/build/pdf.worker.min.mjs",import.meta.url));
let pdfWorker;
for (const name of await readdir(assets)) {
  if (/^pdf\.worker\.min-[\w-]+\.mjs$/.test(name)) {
    assert.equal(pdfWorker,undefined,"Duplicate PDF worker");
    assert.ok(vendorWorker.equals(await readFile(new URL(name,assets))),"Expected the original PDF.js module worker");
    pdfWorker=name;
    continue;
  }
  if (!/\.m?js$/.test(name)) continue;
  const { size } = await stat(new URL(name, assets));
  assert.ok(size < 500_000, `${name} exceeds 500 kB (${size} bytes)`);
  sizes.set(name, size);
}
assert.ok(pdfWorker,"Missing PDF.js module worker");
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" });
let server;
try {
  server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
  const base = server.resolvedUrls.local[0];
  const page = await browser.newPage({ viewport: { width: 1440, height: 960 } });
  const errors = [];
  const loaded = new Set();
  page.on("pageerror", error => errors.push(error.message));
  page.on("response", response => {
    const name = new URL(response.url()).pathname.split("/").at(-1);
    loaded.add(name);
  });
  page.setDefaultTimeout(20000);
  await page.route("**/*", route => route.request().url().startsWith(base) ? route.continue() : route.abort());
  await page.addInitScript(() => {
    // Invalid values must not crash the queue or hide valid sibling rows.
    sessionStorage.setItem("linkvault.preview.jobs", JSON.stringify([null, {
      id: "fixture", course_slug: "preview-queue", source_url: "", title: "Preview queue",
      status: "queued", paused: true, scheduled_at: Math.floor(Date.now() / 1000) + 3600
    }]));
    sessionStorage.setItem("linkvault.preview.events", "{}");
    sessionStorage.setItem("linkvault.preview.preferences", "{");
  });
  const button = name => page.getByRole("button", { name, exact: true });
  await page.goto(base + "?preview=queue");
  await button("Resume Preview queue").waitFor();
  const requested = group => [...loaded].some(name => name.startsWith(group + "-"));
  for (const name of ["LinkedinHistory", "CourseraView", "NewspaperView", "YouTubeView", "ClippingNoteEditor", "prosemirror"]) {
    assert.ok([...sizes.keys()].some(file => file.startsWith(name + "-")), `Missing chunk for ${name}`);
    assert.ok(!requested(name), `${name} loaded at startup`);
  }
  assert.ok(!loaded.has(pdfWorker) && ![...loaded].some(name=>/^(?:ocr-(?:core|worker)\.js|tesseract-|pdfjs-|Notebook-)|\.traineddata\.gz$/.test(name)),
    "Reader, notebook and scan tools must be lazy");
  const startup = [...loaded].reduce((total, name) => total + (sizes.get(name) ?? 0), 0);
  assert.ok(startup > 0 && startup < 500_000, `Initial JS including shared chunks: ${startup} bytes`);
  await button("Resume Preview queue").click();
  await button("Pause Preview queue").waitFor();
  assert.deepEqual(await page.evaluate(() => {
    const jobs = JSON.parse(sessionStorage.getItem("linkvault.preview.jobs"));
    const events = JSON.parse(sessionStorage.getItem("linkvault.preview.events"));
    return [jobs.length, jobs[0].paused, events[0].event_type];
  }), [1, false, "job.resumed"]);

  for (const [action, target, chunk] of [
    ["LinkedIn download history", ".linkedin-library-workspace", "LinkedinHistory"],
    ["Download Coursera courses", ".coursera-downloads-workspace", "CourseraView"],
    ["World Journal", ".newspaper-downloads-workspace", "NewspaperView"],
    ["Download YouTube video", ".youtube-view", "YouTubeView"]
  ]) {
    assert.ok(!requested(chunk), `Loaded ${chunk} before selecting its route`);
    await button(action).click();
    await page.locator(target).waitFor();
    assert.ok(requested(chunk), `Expected the ${chunk} route chunk`);
  }
  assert.ok(!requested("ClippingNoteEditor") && !requested("prosemirror"), "The editor should load only for notes");
  await button("Download LinkedIn courses").click();
  await button("Pause Preview queue").waitFor();
  // Even with ?preview= and stored rows present, a failed native read
  // must leave the desktop queue empty and never read browser fixtures.
  await page.addInitScript(() => {
    window.previewReads = 0;
    const read = Storage.prototype.getItem;
    Storage.prototype.getItem = function (key) {
      if (key === "linkvault.preview.jobs") window.previewReads++;
      return read.call(this, key);
    };
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" } },
      transformCallback: () => 1,
      invoke: async command => {
        if (command === "bootstrap_state") {
          window.nativeReadFailed = true;
          throw new Error("Simulated native read failure");
        }
        return null;
      }
    };
  });
  await page.reload();
  await page.waitForFunction(() => window.nativeReadFailed);
  await page.getByLabel("Course URLs", { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.previewReads), 0);
  assert.equal(await button("Resume Preview queue").count(), 0);
  // Delay editor delivery until a title is dirty, then reject the import.
  // The title, its save controller and the cooperative exit listener must survive.
  const notes = await browser.newPage({ viewport: { width: 1600, height: 960 } });
  notes.on("pageerror", error => errors.push(error.message));
  await notes.addInitScript(installClippingLibraryBrowserHarness);
  await notes.addInitScript(installClippingNoteExitBrowserHarness);
  await notes.route("**/*", route => route.request().url().startsWith(base) ? route.continue() : route.abort());
  const editor = Promise.withResolvers();
  await notes.route("**/ClippingNoteEditor-*.js", async route => {
    await editor.promise;
    await route.abort();
  }, { times: 1 });
  await notes.goto(base + "?preview=desktop");
  await notes.getByRole("button", { name: "Clippings", exact: true }).click();
  await notes.locator(".clipping-gallery__card").first().click();
  const title = notes.getByLabel("Clipping note title");
  await notes.getByText("Loading note editor…").waitFor();
  await title.fill("Title before import failure");
  editor.resolve();
  await notes.getByRole("alert").filter({ hasText: "The note editor couldn’t load" }).waitFor();
  assert.equal(await title.inputValue(), "Title before import failure");
  assert.deepEqual(await notes.evaluate(async () => {
    const bridge = window.__CLIPPING_NOTE_EXIT_BRIDGE__;
    await bridge.emitPrepare({ token: 55, reason: "close", deadlineMs: 15000 });
    return [bridge.resolutions, window.__CLIPPING_LIBRARY_TEST__.details[0].title];
  }), [[{ token: 55, durable: true }], "Title before import failure"]);

  // Hold the first reader frame. Early viewport notifications from page one
  // must not replace the exact source page chosen from the manifest.
  await notes.reload();
  await notes.getByRole("button", { name: "Clippings", exact: true }).click();
  await notes.locator(".clipping-gallery__card").first().click();
  await notes.locator(".clipping-source-card__media").hover();
  await notes.evaluate(() => {
    const api = window.__NEWSPAPER_CLIPPINGS_API__;
    const manifest = api.getReaderManifest;
    api.getReaderManifest = async job => {
      const pages = await manifest(job);
      const raf = window.requestAnimationFrame.bind(window);
      const pending = new Map();
      let id = 0;
      window.requestAnimationFrame = callback => {
        pending.set(--id, callback);
        return id;
      };
      window.resumeReader = () => {
        window.requestAnimationFrame = raf;
        for (const callback of pending.values()) raf(callback);
      };
      return pages;
    };
  });
  await notes.getByRole("button", { name: "Open source newspaper page" }).click();
  await notes.waitForFunction(() => document.querySelectorAll(".newspaper-reader-page-select option").length === 3,
    undefined, { polling: 20 });
  await notes.evaluate(() => {
    document.querySelector(".newspaper-reader-canvas").dispatchEvent(new Event("scroll"));
  });
  await notes.waitForFunction(() => window.__CLIPPING_LIBRARY_TEST__.progressCalls.length > 0,
    undefined, { polling: 20 });
  assert.equal(await notes.evaluate(() => window.__CLIPPING_LIBRARY_TEST__.progressCalls[0].pageId), "source-page-1");
  await notes.evaluate(() => window.resumeReader());
  await notes.getByTestId("newspaper-source-highlight").waitFor();
  assert.equal(await notes.getByLabel("Select newspaper page").inputValue(), "2");
  assert.deepEqual(errors, []);
  console.log(`Initial JS ${startup} bytes, largest chunk ${Math.max(...sizes.values())} bytes. Queue and provider navigation passed.`);
} finally {
  await browser.close();
  await server?.close();
}
