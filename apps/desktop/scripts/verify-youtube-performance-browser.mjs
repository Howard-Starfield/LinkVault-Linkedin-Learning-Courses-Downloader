import assert from "node:assert/strict";
import { chromium } from "playwright";
import { preview } from "vite";

// For comparison against an older build, set YOUTUBE_BASELINE_DIST to its absolute dist path.
const baseline = process.env.YOUTUBE_BASELINE_DIST;
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" });
let server;
try {
  server = await preview({
    build: { outDir: baseline || "dist" },
    preview: { host: "127.0.0.1", port: 0 }
  });
  const base = server.resolvedUrls.local[0];
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => route.request().url().startsWith(base)
    ? route.continue() : route.abort());
  await page.goto(base + "?preview=desktop");
  await page.getByLabel("Download YouTube video", { exact: true }).click();
  await page.getByLabel("Public YouTube URL").waitFor();
  const stats = await page.evaluate(async () => {
    const list = document.querySelector(".youtube-result-list");
    const items = Array.from({ length: 501 }, (_, i) => ({
      occurrenceId: "occ-" + i, artifactFingerprint: "item-" + i, videoId: "vid" + i,
      ordinal: i + 1, title: "Playlist clip " + i,
      state: i === 0 ? "running" : "pending", phase: i === 0 ? "downloading" : "waiting",
      warnings: [], error: null, publishedArtifactKinds: []
    }));
    window.tick = (revision, completed = 0) => {
      const done = completed === items.length;
      for (const [index, item] of items.entries()) {
        item.state = index < completed ? "completed" : index === completed ? "running" : "pending";
      }
      // Change one visible marker on each full progress snapshot to time the actual React commit.
      items[1].warnings = [{ code: "TRANSCRIPT_MISSING", message: "Revision " + revision }];
      const detail = structuredClone({
        schemaVersion: 1, clientSubmissionId: "mock-test", planFingerprint: "test",
        runId: "youtube-ui-mock-perf", state: done ? "completed" : "running", revision, items, item: done ? null : items[completed],
        counts: { selected: items.length, completed, failed: 0, cancelled: 0, skipped: 0, completedWithWarnings: 0 },
        progress: { fraction: revision / 100, bytesCompleted: revision, bytesTotal: 100 },
        warnings: [], error: null
      });
      const start = performance.now();
      window.dispatchEvent(new CustomEvent("linkvault://youtube-run-changed", { detail }));
      return start;
    };
    const samples = [];
    for (let i = 1; i <= 24; i++) {
      await new Promise(resolve => requestAnimationFrame(resolve));
      samples.push(await new Promise((resolve, reject) => {
        const timeout = setTimeout(() => reject(new Error("Missing revision " + i)), 5000);
        const observer = new MutationObserver(() => {
          if (list.querySelector(".youtube-result-warning")?.textContent !== "Revision " + i) return;
          observer.disconnect();
          clearTimeout(timeout);
          list.getBoundingClientRect();
          resolve(performance.now() - start);
        });
        observer.observe(list, { childList: true, characterData: true, subtree: true });
        const start = window.tick(i);
      }));
    }
    const sorted = samples.slice(4).sort((a, b) => a - b);
    return { mounted: list.children.length, firstMs: samples[0], medianMs: (sorted[9] + sorted[10]) / 2,
      p95Ms: sorted[18] };
  });
  console.log(JSON.stringify(stats));
  if (baseline) {
    assert.equal(stats.mounted, 500);
  } else {
    assert.ok(stats.mounted > 0 && stats.mounted < 50);
    const pane = page.locator(".lv-content").filter({ has: page.locator(".youtube-result-list") });
    const jump = async fraction => {
      await pane.evaluate(async (node, value) => {
        node.scrollTop = node.scrollHeight * value;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      }, fraction);
    };
    const firstVisible = () => pane.evaluate(node => {
      const top = node.getBoundingClientRect().top;
      return [...node.querySelectorAll(".youtube-result-row")].find(row =>
        row.getBoundingClientRect().bottom > top)?.querySelector("strong")?.textContent;
    });
    for (let i = 1; i <= 10; i++) await jump(i / 100);
    const clip = await firstVisible();
    assert.ok(clip && clip !== "Playlist clip 1");
    await page.setViewportSize({ width: 1439, height: 900 });
    const settle = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await settle();
    assert.equal(await firstVisible(), clip);
    await page.evaluate(() => window.tick(25, 2));
    await page.locator('.youtube-queue-section-tabs [data-section="queue"] strong').filter({ hasText: "498" }).waitFor();
    await settle();
    assert.equal(await firstVisible(), clip);
    await page.evaluate(() => window.tick(26));
    await page.locator('.youtube-queue-section-tabs [data-section="queue"] strong').filter({ hasText: "500" }).waitFor();
    // Revisit both layouts after their offscreen row heights have been cached.
    for (const width of [1440, 900, 650, 900, 650]) {
      await page.setViewportSize({ width, height: 900 });
      await jump(0);
      await page.getByText("Playlist clip 1", { exact: true }).waitFor();
      await jump(0.5);
      await page.waitForFunction(() => {
        const pane = document.querySelector(".youtube-result-list").closest(".lv-content");
        const center = pane.getBoundingClientRect().top + pane.clientHeight / 2;
        const rows = [...pane.querySelectorAll(".youtube-result-row")];
        return rows.length < 50 && Number(rows[0]?.dataset.index) > 150
          && rows[0].getBoundingClientRect().top <= center && rows.at(-1).getBoundingClientRect().bottom >= center
          && rows.every((row, i) => !i || row.getBoundingClientRect().top >= rows[i - 1].getBoundingClientRect().bottom);
      });
      await jump(1);
      await page.waitForFunction(() => {
        const last = document.querySelector('.youtube-result-row[aria-posinset="500"]');
        if (!last || last.getAttribute("aria-setsize") !== "500" || !last.textContent.includes("Playlist clip 500")) return false;
        const bounds = last.getBoundingClientRect();
        const pane = last.closest(".lv-content").getBoundingClientRect();
        return bounds.bottom <= pane.bottom && bounds.top >= pane.top;
      });
    }
    await jump(0);
    await page.locator('.youtube-queue-section-tabs [data-section="active"]').click();
    await page.getByText("Playlist clip 0", { exact: true }).waitFor();
    assert.equal(await page.locator(".youtube-result-row").count(), 1);
    await page.evaluate(() => window.tick(27, 40));
    await page.locator('.youtube-queue-section-tabs [data-section="completed"]').click();
    const folder = index => page.getByLabel("Open download folder for Playlist clip " + index, { exact: true });
    await folder(32).focus();
    await settle();
    const anchor = await firstVisible();
    await page.evaluate(() => window.tick(28, 41));
    await page.locator('.youtube-result-row[aria-setsize="41"]').first().waitFor();
    await settle();
    assert.equal(await folder(32).evaluate(el => el === document.activeElement), true);
    assert.equal(await firstVisible(), anchor);
    await jump(1);
    const anchorTop = () => folder(39).evaluate(el => el.closest("li").getBoundingClientRect().top);
    const beforeAppend = await anchorTop();
    await page.evaluate(() => window.tick(29, 42));
    await folder(41).waitFor({ state: "attached" });
    await settle();
    const afterAppend = await anchorTop();
    assert.ok(Math.abs(afterAppend - beforeAppend) <= 1, `Append shifted a visible row from ${beforeAppend} to ${afterAppend}`);
    await page.evaluate(() => window.tick(30, 501));
    await jump(0);
    await folder(0).focus();
    await jump(1);
    await folder(500).waitFor({ state: "attached" });
    assert.equal(await folder(0).evaluate(el => el === document.activeElement), true);
    await page.keyboard.press("Tab");
    assert.equal(await folder(1).evaluate(el => el === document.activeElement), true);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.getByLabel("YouTube downloaded history").click();
    await page.locator(".youtube-history-workspace").waitFor();
    await page.getByLabel("Download YouTube video", { exact: true }).click();
    await folder(0).waitFor({ state: "attached" });
    await verifyHistory(browser, base, errors);
  }
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
  await server?.close();
}

async function verifyHistory(browser, base, errors) {
  // Exercise the typed native boundary without a live database or real files.
  const history = await browser.newPage({ viewport: { width: 1000, height: 800 } });
  history.setDefaultTimeout(10000);
  history.on("pageerror", error => errors.push(error.message));
  await history.route("**/*", route => route.request().url().startsWith(base)
    ? route.continue() : route.abort());
  await history.addInitScript(() => {
    const entries = Array.from({ length: 101 }, (_, i) => ({
      runId: "run-" + (1000 - i), createdAt: 1234, completedAt: 2345,
      videoCount: 1, title: "History " + i, state: "succeeded", outputDir: "out", sourceUrl: ""
    }));
    Object.assign(entries[0], {state:"failed", sourceUrl:"https://www.youtube.com/watch?v=abc123ABC12",
      errorMessage:"INVALID_REQUEST: invalid transcript language"});
    window.requests = [];
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
      transformCallback: () => 1, unregisterCallback() {}, convertFileSrc: x => x,
      async invoke(command, args) {
        if (command === "bootstrap_state") return {
          default_resolution: "P720", browser_sources: ["Chrome"], stores_plaintext_tokens_in_sqlite: false,
          has_saved_token: true, saved_download_preferences: null, persisted_jobs: [],
          recent_events: [], download_history: [], download_history_file_path: ""
        };
        if (command === "get_newspaper_activity_snapshot") {
          return { jobs: [], batches: [], schedules: [], hasLiveActivity: false, revision: 1 };
        }
        if (command === "plugin:event|listen") return 1;
        if (command === "get_youtube_helper_status") return {status:"ready",code:null,message:""};
        if (command === "get_youtube_preferences") return {output_dir:"out"};
        if (command === "scan_youtube_source") {
          window.retryUrl = args.request.url;
          throw new Error("Stop after observing the fresh scan");
        }
        if (command === "list_youtube_history") {
          const { limit, before } = args.request;
          const start = before ? entries.findIndex(e => e.runId === before.runId && e.createdAt === before.createdAt) + 1 : 0;
          window.requests.push([limit, start]);
          if (window.failNext) {
            window.failNext = false;
            throw new Error("Test read failure");
          }
          return entries.slice(start, start + limit);
        }
        return null;
      }
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  });
  await history.goto(base);
  await history.getByLabel("YouTube downloaded history").click();
  const newer = history.getByRole("button", { name: "Newer", exact: true });
  const older = history.getByRole("button", { name: "Older", exact: true });
  const checkPage = async (index, count) => {
    await history.getByText("History " + index, { exact: true }).waitFor();
    assert.equal(await history.locator(".youtube-history-row").count(), count);
    assert.equal(await newer.isDisabled(), index === 0);
    assert.equal(await older.isDisabled(), index === 100);
  };
  await checkPage(0, 50);
  await older.click();
  await checkPage(50, 50);
  await history.evaluate(() => { window.failNext = true; });
  await older.click();
  await history.getByRole("button", { name: "Retry", exact: true }).click();
  await checkPage(100, 1);
  await newer.click();
  await checkPage(50, 50);
  await newer.click();
  await checkPage(0, 50);
  assert.deepEqual(await history.evaluate(() => window.requests), [0, 50, 100, 100, 50, 0].map(i => [51, i]));
  assert.equal(await history.getByRole("button", {name:"Play History 0",exact:true}).count(), 0);
  await history.getByRole("button", {name:"Download again History 0",exact:true}).click();
  await history.getByText(/If a partial folder remains/).waitFor();
  assert.equal(await history.evaluate(() => window.retryUrl),undefined);
  await history.getByRole("button",{name:"Start new download"}).click();
  await history.waitForFunction(() => !!window.retryUrl);
  assert.equal(await history.evaluate(() => window.retryUrl), "https://www.youtube.com/watch?v=abc123ABC12");
}
