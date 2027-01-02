import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { verifyRustTestResult } from "./rust-test-result.mjs";
import { verifyUpdaterManifest } from "./verify-updater-manifest.mjs";

test("release tags must match every app version", async () => {
  const { version } = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  const check = tag => spawnSync(process.execPath, ["scripts/verify-release-manifest.mjs"], {
    cwd: new URL("..", import.meta.url),
    env: { ...process.env, GITHUB_REF_TYPE: "tag", GITHUB_REF_NAME: tag },
    encoding: "utf8"
  });
  assert.equal(check("v" + version).status, 0);
  assert.match(check("v" + version + "-wrong").stderr, /Release tag differs/);
});

test("reject stale, incomplete or mismatched Windows updates", () => {
  const url = "https://github.com/example/app/releases/download/v1.0.0/LinkedVault_1.0.0_x64-setup.exe";
  const entry = { url, signature: "test" };
  const manifest = {
    version: "1.0.0",
    platforms: { "windows-x86_64": entry, "windows-x86_64-nsis": entry }
  };
  const check = value => verifyUpdaterManifest(value, "1.0.0", "example/app", "test\n");
  check(manifest);
  assert.throws(() => check({ ...manifest, version: "0.9.0" }));
  for (const key of Object.keys(manifest.platforms)) {
    for (const invalid of [undefined, { ...entry, url: url + ".zip" }, { ...entry, signature: "old" }]) {
      assert.throws(() => check({ ...manifest, platforms: { ...manifest.platforms, [key]: invalid } }));
    }
  }
});

test("release requires a complete Rust library run even on exit code zero", () => {
  const start = "running 3 tests\r\n";
  const end = "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s";
  verifyRustTestResult(start + end);
  assert.throws(() => verifyRustTestResult(start + "test first ... ok"));
  assert.throws(() => verifyRustTestResult(start + end.replace("2 passed", "1 passed")));
  assert.throws(() => verifyRustTestResult(start + end.replace("0 failed", "1 failed")));
});
