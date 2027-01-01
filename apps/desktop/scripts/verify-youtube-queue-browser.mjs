import assert from "node:assert/strict";
import { chromium } from "playwright";
import { preview } from "vite";
import { installClippingNoteExitBrowserHarness } from "./clipping-note-exit-browser-harness.mjs";

// Run the built UI against its browser-only IPC adapter. Hold preview progress
// until the test explicitly completes each run, independent of machine speed.
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" });
let server;
try {
  server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
  const base = server.resolvedUrls.local[0];
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(20000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => route.request().url().startsWith(base)
    ? route.continue() : route.abort());
  await page.addInitScript(installClippingNoteExitBrowserHarness);
  await page.addInitScript(() => {
    localStorage.setItem("linkvault.youtube.outputDir", "C:/Preview");
    const realTimeout = window.setTimeout.bind(window);
    const realClearTimeout = window.clearTimeout.bind(window);
    const steps = new Map();
    let nextTimer = -1;
    window.clearTimeout = id => {
      if (!steps.delete(id)) realClearTimeout(id);
    };
    window.setTimeout = (fn, delay, ...args) => {
      if (window.busyAttempts && [200, 400, 800, 1200, 1600, 2000].includes(delay)) {
        return realTimeout(fn, 1, ...args);
      }
      if (delay !== 360) return realTimeout(fn, delay, ...args);
      const id = nextTimer--;
      steps.set(id, fn);
      return id;
    };
    window.advancePreview = () => {
      const [id, fn] = steps.entries().next().value ?? [];
      steps.delete(id);
      fn?.();
    };
    window.starts = [];
    window.submissions = [];
    window.busyAttempts = 0;
    window.changeState = state => {
      const run = JSON.parse(sessionStorage.getItem("linkvault.youtube.preview.run"));
      run.revision++;
      run.state = state;
      run.error = state === "paused" ? { code: "STAGING_BUSY", message: "Interrupted" } : null;
      sessionStorage.setItem("linkvault.youtube.preview.run", JSON.stringify(run));
      window.dispatchEvent(new CustomEvent("linkvault://youtube-run-changed", { detail: run }));
    };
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
        if (run.revision === 1) {
          window.submissions.push(run.clientSubmissionId);
          if (window.rejectFolder) {
            window.rejectFolder = false;
            throw { code: "OUTPUT_ROOT_INVALID", message: "Destination unavailable" };
          }
          if (window.busyAttempts > 0) {
            window.busyAttempts--;
            throw { code: "RUNTIME_BUSY", message: "Simulated busy slot" };
          }
          window.starts.push(run.items.map(item => item.videoId));
        }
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
  // The preview records a submission before React receives the run and
  // subscribes to changes. Pause only after the running UI has committed.
  const pauseRunning = async () => {
    await page.locator(".youtube-results-toolbar").getByRole("button", { name: "Pause", exact: true, disabled: false }).waitFor();
    await page.evaluate(() => window.changeState("paused"));
  };
  const waitForManualSelection = () =>
    page.getByRole("button", { name: "YouTube output directory", exact: true, disabled: false }).waitFor();
  const reset = async () => {
    await page.goto(base + "?preview=desktop");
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
  await page.route("**/api/library/home", route => route.fulfill({json:{items:[],sections:null}}));
  await page.getByRole("button", { name: "Home", exact: true }).click();
  await page.getByText("Your library starts here").waitFor();
  await expectRuns(["A"]);
  // A rejected lazy import must leave the app shell and pending queue alive.
  await page.route("**/CourseraView-*.js", route => route.abort());
  await page.getByLabel("Download Coursera courses").click();
  await page.getByRole("alert").filter({ hasText: "This workspace couldn’t load" }).waitFor();
  await page.getByLabel("Download LinkedIn courses").click();
  await page.getByLabel("Course URLs", { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.__CLIPPING_NOTE_EXIT_BRIDGE__.listenerCounts()),
    { prepare: 1, blocked: 1 });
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
  // Keep a failed scan at the front even while the queue owner is hidden.
  await paste(link("C"));
  await page.evaluate(() => { window.failScan = true; });
  await page.getByLabel("Download LinkedIn courses").click();
  await advance();
  await open();
  const retry = page.getByRole("button", { name: "Retry", exact: true });
  await retry.waitFor();
  await expectRuns(["A"]);
  await page.getByText(/2 new links are waiting/).waitFor();
  await retry.click();
  await expectRuns(["A", "B"]);
  await advance();
  await expectRuns(["A", "B", "C"]);
  await advance();

  await startA();
  await paste(link("B"));
  await paste(link("C"));
  await page.evaluate(() => { window.failScan = true; });
  await advance();
  await page.getByRole("button", { name: "Skip link", exact: true }).click();
  await expectRuns(["A", "C"]);
  await advance();

  // Exhaust the bounded runtime-busy retries between batches. The click
  // after the failure must use the exact same submission ID.
  await reset();
  await paste(["A", "B", "C"].map(link).join("\n"));
  await page.getByRole("button", { name: "Download all", exact: true }).click();
  await expectRuns(["A"]);
  await page.evaluate(() => { window.busyAttempts = 9; });
  await advance();
  await retry.waitFor();
  await expectRuns(["A"]);
  await retry.click();
  await expectRuns(["A", "B"]);
  const idsOnRetry = await page.evaluate(() => window.submissions.slice(1));
  assert.equal(idsOnRetry.length, 10);
  assert.equal(new Set(idsOnRetry).size, 1);
  await advance();
  await expectRuns(["A", "B", "C"]);
  await advance();

  // Interrupted work keeps both later batches and appended links until
  // the original run resumes. Cancelling that run must discard both.
  for (const cancel of [false, true]) {
    await reset();
    await paste(["A", "B"].map(link).join("\n"));
    await page.getByRole("button", { name: "Download all", exact: true }).click();
    await expectRuns(["A"]);
    await paste(link("C"));
    await page.evaluate(() => window.changeState("paused"));
    await page.getByText(/Continue the interrupted download/).waitFor();
    await page.getByLabel("Download LinkedIn courses").click();
    await expectRuns(["A"]);
    await page.evaluate(state => window.changeState(state), cancel ? "cancelled" : "running");
    await advance();
    await open();
    if (cancel) {
      await expectRuns(["A"]);
      await page.getByText(/new link is waiting/).waitFor({ state: "hidden" });
    } else {
      await expectRuns(["A", "B"]);
      await advance();
      await expectRuns(["A", "B", "C"]);
      await advance();
    }
  }

  // Clearing only sequenced batches must re-enable manual selection.
  for (const tail of [false, true]) {
    await reset();
    await paste((tail ? ["A", "B"] : ["A"]).map(link).join("\n"));
    await page.getByRole("button", { name: tail ? /^Download all$/ : /Download occurrence 1/ }).click();
    await expectRuns(["A"]);
    await pauseRunning();
    if (tail) await page.getByRole("button", { name: "Clear queue" }).click();
    // Until the queue releases the folder control, paste would append C
    // to the suspended queue instead of scanning it for manual selection.
    await waitForManualSelection();
    await paste(link("C"));
    const row = page.getByRole("button", { name: /Download occurrence 1: C/ });
    await row.waitFor();
    await expectRuns(["A"]);
    await row.click();
    await expectRuns(["A", "C"]);
  }

  await reset();
  await paste(link("A"));
  await page.evaluate(() => { window.rejectFolder = true; });
  await page.getByRole("button", { name: /Download occurrence 1/ }).click();
  await retry.waitFor();
  assert.equal(await page.getByLabel("YouTube output directory").isEnabled(), true);
  await retry.click();
  await expectRuns(["A"]);
  assert.equal(await page.evaluate(() => new Set(window.submissions).size), 2);
  await advance();

  // Cancelling a previous interrupted run cannot clear a newer stalled
  // queue, even before the new run has a receipt to take over the live slot.
  await startA();
  await pauseRunning();
  await waitForManualSelection();
  await paste(["B", "C"].map(link).join("\n"));
  await page.evaluate(() => { window.busyAttempts = 9; });
  await page.getByRole("button", { name: "Download all", exact: true }).click();
  await retry.waitFor();
  await page.evaluate(() => window.changeState("cancelled"));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.ok(await retry.isVisible(), "Cancelling the previous run cleared the new queue");
  await retry.click();
  await expectRuns(["A", "B"]);
  await advance();
  await expectRuns(["A", "B", "C"]);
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
  console.log("YouTube navigation, FIFO, scan and start retry, suspension, cancellation and nine-source batching passed.");
} finally {
  await browser.close();
  await server?.close();
}
