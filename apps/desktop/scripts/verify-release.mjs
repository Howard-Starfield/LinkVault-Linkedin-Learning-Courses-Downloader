import { spawnSync } from "node:child_process";

import { verifyRustTestResult } from "./rust-test-result.mjs";

const commands = [
  ["node", ["./scripts/verify-release-manifest.mjs"]],
  ["node", ["./scripts/verify-ui.mjs"]],
  ["npm.cmd", ["run", "build"]],
  ["cargo", ["test", "--locked", "--manifest-path", "src-tauri/Cargo.toml", "--lib", "--", "--color", "never"]]
];

for (const [command, args] of commands) {
  const result = spawnSync(command, args, {
    cwd: new URL("..", import.meta.url),
    encoding: "utf8",
    shell: process.platform === "win32",
    stdio: command === "cargo" ? ["ignore", "pipe", "inherit"] : "inherit",
    maxBuffer: 32 * 1024 * 1024,
    env: {
      ...process.env,
      CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS || "1",
      RUST_TEST_THREADS: process.env.RUST_TEST_THREADS || "3"
    }
  });
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
  if (command === "cargo") verifyRustTestResult(result.stdout);
}
console.log("Release verification passed.");
