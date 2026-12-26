import assert from "node:assert/strict";
import { chromium } from "playwright";
import { preview } from "vite";

// Run the built UI against its browser-only IPC adapter. Hold preview progress
// until the test explicitly completes each run, independent of machine speed.
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" });
let server;
try {
  server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
  const base = server.resolvedUrls.local[0];
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => route.request().url().startsWith(base)
    ? route.continue() : route.abort());
  await page.addInitScript(() => {
    localStorage.setItem("linkvault.youtube.outputDir", "C:/Preview");
    const realTimeout = window.setTimeout.bind(window);
    const steps = [];
    window.setTimeout = (fn, delay, ...args) => {
      if (delay !== 360) return realTimeout(fn, delay, ...args);
      steps.push(fn);
      return -steps.length;
    };
    window.advancePreview = () => steps.shift()?.();
    window.starts = [];
    const getItem = Storage.prototype.getItem;
    Storage.prototype.getItem = function (key) {
      if (key === "linkvault.youtube.preview.run" && window.failStatus && window.starts.length) {
        window.failStatus = false;
        throw new Error("Simulated lost status reply");
      }
      return getItem.call(this, key);
    };
    const setItem = Storage.prototype.setItem;
    Storage.prototype.setItem = function (key, value) {
      if (key === "linkvault.youtube.preview.scans" && window.failScan) {
        window.failScan = false;
        throw new Error("Simulated scan failure");
      }
      if (key === "linkvault.youtube.preview.run") {
        const run = JSON.parse(value);
        if (run.revision === 1) window.starts.push(run.items.map(item => item.videoId));
      }
      return setItem.call(this, key, value);
    };
  });
  const link = id => "https://www.youtube.com/watch?v=" + id.repeat(11);
  const field = page.getByLabel("Public YouTube URL");
  const open = async () => page.getByLabel("Download YouTube video", { exact: true }).click();
  const paste = async (text, append = false) => field.evaluate((input, { value, append }) => {
    if (append) input.setSelectionRange(input.value.length, input.value.length);
    else input.select();
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", value);
    input.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  }, { value: text, append });
  const expectRuns = async ids => {
    await page.waitForFunction(n => window.starts.length >= n, ids.length);
    assert.deepEqual(await page.evaluate(() => window.starts), ids.map(id => [id.repeat(11)]));
  };
  const advance = async () => {
    await page.evaluate(() => window.advancePreview());
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  };
  const reset = async () => {
    await page.goto(base);
    await page.evaluate(() => sessionStorage.clear());
    await open();
  };
  const startA = async () => {
    await reset();
    await paste(link("A"));
    await page.getByRole("button", { name: /Download occurrence 1/ }).click();
    await expectRuns(["A"]);
  };

  await startA();
  await paste(link("A") + "\n" + link("B"));
  await page.getByText(/1 new link is waiting/).waitFor();
  await paste(link("C"));
  await paste(link("C"));
  await page.getByText(/2 new links are waiting/).waitFor();
  await page.getByLabel("Download LinkedIn courses").click();
  await field.waitFor({ state: "detached" });
  await advance();
  await expectRuns(["A", "B"]);
  await open();
  await page.getByText(/1 new link is waiting/).waitFor();
  await page.getByLabel("YouTube downloaded history").click();
  await advance();
  await expectRuns(["A", "B", "C"]);
  await advance();
  await expectRuns(["A", "B", "C"]);

  await startA();
  await field.fill(link("B"));
  await page.getByText(/1 new link is waiting/).waitFor();
  await page.locator(".youtube-results-toolbar").getByRole("button", { name: "Cancel", exact: true }).click();
  await page.waitForFunction(() => JSON.parse(sessionStorage.getItem("linkvault.youtube.preview.run")).state === "cancelled");
  await advance();
  await expectRuns(["A"]);
  await page.getByText(/new link is waiting/).waitFor({ state: "hidden" });

  await reset();
  await page.evaluate(() => { window.failStatus = true; });
  await paste(link("A"));
  await page.getByRole("button", { name: /Download occurrence 1/ }).click();
  await expectRuns(["A"]);
  await paste(link("B"));
  await page.getByText(/1 new link is waiting/).waitFor();
  await page.locator(".youtube-results-toolbar").getByRole("button", { name: "Cancel" }).waitFor();
  await expectRuns(["A"]);
  // Losing a scan must not permanently suppress a later retry.
  await paste(link("C"));
  await page.evaluate(() => { window.failScan = true; });
  await advance();
  await expectRuns(["A", "C"]);
  await paste(link("B"));
  await page.getByText(/1 new link is waiting/).waitFor();
  await advance();
  await expectRuns(["A", "C", "B"]);
  await advance();

  // Select just one result. The unselected source must still be accepted.
  await reset();
  await paste(link("A") + "\n" + link("B"));
  await page.getByRole("button", { name: /Download occurrence 1: A/ }).click();
  await expectRuns(["A"]);
  await paste(link("B"));
  await field.fill("");
  await page.getByText(/1 new link is waiting/).waitFor();
  await advance();
  await expectRuns(["A", "B"]);
  await advance();

  // Editing the field must never opt in the rest of a partial selection.
  await reset();
  const playlist = "https://www.youtube.com/playlist?list=PLabcdefgh";
  await paste(playlist);
  await page.getByRole("button", { name: /Download occurrence 1: Video 1/ }).click();
  await page.waitForFunction(() => window.starts.length === 1);
  await field.press("Enter");
  await field.fill(playlist.slice(0, -1));
  await field.press("Enter");
  await field.fill(playlist);
  await paste("\n" + link("C"), true);
  await page.getByText(/1 new link is waiting/).waitFor();
  await advance();
  await page.waitForFunction(() => window.starts.length >= 2);
  assert.deepEqual(await page.evaluate(() => window.starts), [["preview-PLabcdefgh-1"], ["CCCCCCCCCCC"]]);
  await advance();

  await reset();
  await paste(link("A") + "\n" + link("B"));
  await page.getByRole("button", { name: /Download occurrence 1: A/ }).click();
  await expectRuns(["A"]);
  // A missing newline temporarily makes B invalid. Fixing it must not opt B in.
  await paste(link("C"), true);
  await field.fill([link("A"), link("B"), link("C")].join("\n"));
  await page.getByText(/1 new link is waiting/).waitFor();
  await advance();
  await expectRuns(["A", "C"]);
  await advance();

  // Simulate individual input events, not one synthetic fill of the whole URL.
  await startA();
  await field.fill("");
  await field.pressSequentially("https://www.youtube.com/playlist?list=PLabcdefgh");
  await page.getByText(/1 new link is waiting/).waitFor();
  await page.locator(".youtube-results-toolbar").getByRole("button", { name: "Cancel", exact: true }).click();
  await advance();
  await expectRuns(["A"]);

  // The first run may finish before the field debounce fires.
  await startA();
  await field.fill(link("B"));
  await advance();
  await expectRuns(["A", "B"]);
  await advance();

  await reset();
  const ids = [..."ABCDEFGHI"];
  await paste(ids.map(link).join("\n"));
  await page.getByText("9 videos detected.", { exact: true }).first().waitFor({ state: "attached" });
  await page.getByRole("button", { name: "Download all", exact: true }).click();
  await page.getByLabel("Download LinkedIn courses").click();
  for (let index = 0; index < ids.length; index++) {
    await expectRuns(ids.slice(0, index + 1));
    await advance();
  }
  await expectRuns(ids);
  assert.deepEqual(errors, []);
  console.log("YouTube navigation, append, FIFO, cancellation and nine-source batching passed.");
} finally {
  await browser.close();
  await server?.close();
}
