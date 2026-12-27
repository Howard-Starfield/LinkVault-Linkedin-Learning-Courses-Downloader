const assert = require("node:assert/strict");
const test = require("node:test");
const { runAudit } = require("./audit-windows.cjs");

const target = "x86_64-pc-windows-msvc";
const advisory = "RUSTSEC-2026-0724";
const audit = ["audit", "--file", "apps/desktop/src-tauri/Cargo.lock"];
const finding = {
  advisory: { id: advisory, package: "zbus" },
  package: { name: "zbus", version: "5.19.0", source: "registry+https://github.com/rust-lang/crates.io-index" },
};
const graph = {
  packages: [{ id: "app", name: "linkvault" }, { id: "plugin", name: "tauri-plugin-opener" }],
  resolve: { root: "app", nodes: [
    { id: "app", dependencies: ["plugin"] },
    { id: "plugin", dependencies: [] },
  ] },
};

function simulate({ entries = [finding], status = 1, platform = "win32", buildTarget = target,
  host = target, metadata = graph, metadataStatus = 0, finalStatus = 0, raw } = {}) {
  const calls = [];
  function run(args) {
    calls.push(args);
    if (calls.length === 1) return { status, stdout: raw ?? JSON.stringify({
      vulnerabilities: { found: entries.length > 0, count: entries.length, list: entries },
    }) };
    if (calls.length === 2) return { status: 0, stdout: `host: ${host}\r\n` };
    if (calls.length === 3) return { status: metadataStatus, stdout: JSON.stringify(metadata) };
    return { status: finalStatus, stdout: "" };
  }
  return { calls, execute: () => runAudit(run, platform, buildTarget, { log() {}, warn() {} }) };
}

test("a clean full audit never applies an exception", () => {
  const { calls, execute } = simulate({ entries: [], status: 0 });
  execute();
  assert.deepEqual(calls, [[...audit, "--json"]]);
});

test("only the reviewed advisory can be excluded after locked all-feature resolution", () => {
  const { calls, execute } = simulate();
  execute();
  assert.deepEqual(calls, [
    [...audit, "--json"],
    ["-vV"],
    ["metadata", "--locked", "--format-version", "1", "--all-features",
      "--filter-platform", target, "--manifest-path", "apps/desktop/src-tauri/Cargo.toml"],
    [...audit, "--no-fetch", "--ignore", advisory],
  ]);
});

test("other targets, findings, versions, sources and tool failures fail closed", () => {
  const other = { ...finding, advisory: { ...finding.advisory, id: "RUSTSEC-2099-0001" } };
  for (const options of [
    { platform: "linux" }, { buildTarget: "x86_64-unknown-linux-gnu" },
    { entries: [other] }, { entries: [finding, other] },
    ...[{ name: "other" }, { version: "5.20.0" }, { source: "git+example" }].map(change =>
      ({ entries: [{ ...finding, package: { ...finding.package, ...change } }] })),
    { status: 2 }, { raw: "invalid" }, { raw: "{}" },
  ]) {
    const { calls, execute } = simulate(options);
    assert.throws(execute);
    assert.equal(calls.length, 1);
  }
});

test("an unexpected or unknown Cargo host cannot apply the exception", () => {
  for (const host of ["aarch64-pc-windows-msvc", "x86_64-unknown-linux-gnu", ""]) {
    const { calls, execute } = simulate({ host });
    assert.throws(execute, /Unexpected Cargo host/);
    assert.equal(calls.length, 2);
  }
});

test("a transitive Windows zbus or unverified graph never reaches the exception", () => {
  const affected = structuredClone(graph);
  affected.packages.push({ id: "transitive", name: "zbus" });
  affected.resolve.nodes[1].dependencies.push("transitive");
  affected.resolve.nodes.push({ id: "transitive", dependencies: [] });
  for (const options of [
    { metadata: affected }, { metadataStatus: 1 }, { metadata: {} },
    { metadata: { ...graph, packages: graph.packages.slice(0, 1) } },
    { metadata: { ...graph, resolve: { ...graph.resolve, nodes: graph.resolve.nodes.slice(0, 1) } } },
    { metadata: { ...graph, resolve: { ...graph.resolve, root: "plugin" } } },
  ]) {
    const { calls, execute } = simulate(options);
    assert.throws(execute);
    assert.equal(calls.length, 3);
  }
});

test("a failed second audit still fails the job", () => {
  const { execute } = simulate({ finalStatus: 1 });
  assert.throws(execute, /failed after the Windows exception/);
});
