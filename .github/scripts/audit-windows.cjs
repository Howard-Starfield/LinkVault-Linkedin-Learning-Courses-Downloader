// Windows candidate only. The two Tauri plugins currently resolve zbus 5
// for Linux/BSD. Remove this exception once their lockfile audits cleanly.
const { spawnSync } = require("node:child_process");

const target = "x86_64-pc-windows-msvc";
const advisory = "RUSTSEC-2026-0724";
const manifest = "apps/desktop/src-tauri/Cargo.toml";
const audit = ["audit", "--file", "apps/desktop/src-tauri/Cargo.lock"];

function cargo(args) {
  const result = spawnSync("cargo", args, {
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
    stdio: ["ignore", "pipe", "inherit"],
  });
  if (result.error) throw result.error;
  if (result.status === null) throw new Error(`cargo terminated by ${result.signal}`);
  return result;
}

function onlyReviewedFinding(report) {
  const findings = report.vulnerabilities;
  const entry = findings?.list?.[0];
  return findings?.found === true && findings.count === 1
    && Array.isArray(findings.list) && findings.list.length === 1
    && entry?.advisory?.id === advisory && entry.advisory.package === "zbus"
    && entry.package?.name === "zbus" && entry.package.version === "5.19.0"
    && entry.package.source === "registry+https://github.com/rust-lang/crates.io-index";
}

function verifyWindowsGraph(metadata) {
  const { packages, resolve } = metadata;
  if (!Array.isArray(packages) || !Array.isArray(resolve?.nodes) || !resolve.root
      || !packages.some(p => p.id === resolve.root && p.name === "linkvault")
      || !resolve.nodes.some(node => node.id === resolve.root && node.dependencies?.length > 0)) {
    throw new Error("Cannot verify the LinkedVault Windows dependency graph");
  }
  const ids = new Set(packages.map(p => p.id));
  if (ids.size !== packages.length || ids.size !== new Set(resolve.nodes.map(n => n.id)).size
      || packages.some(p => !p.id || !p.name)
      || resolve.nodes.some(node => !ids.has(node.id) || !Array.isArray(node.dependencies)
        || node.dependencies.some(id => !ids.has(id)))) {
    throw new Error("Incomplete Windows dependency graph");
  }
  if (packages.some(p => p.name === "zbus")) {
    throw new Error("zbus is present in the Windows dependency graph");
  }
}

function runAudit(run = cargo, platform = process.platform, buildTarget = process.env.CARGO_BUILD_TARGET, log = console) {
  // Always audit the full lockfile first. A clean audit needs no exception.
  const result = run([...audit, "--json"]);
  const report = JSON.parse(result.stdout);
  if (result.status === 0 && report.vulnerabilities?.found === false) {
    log.log("Cargo audit passed without exceptions.", report.warnings ?? {});
    return;
  }
  if (result.status !== 1 || !onlyReviewedFinding(report)
      || platform !== "win32" || (buildTarget && buildTarget !== target)) {
    throw new Error(`Cargo audit failed: ${result.stdout}`);
  }

  const host = run(["-vV"]);
  if (host.status !== 0 || !host.stdout.split(/\r?\n/).includes(`host: ${target}`)) {
    throw new Error("Unexpected Cargo host for the Windows audit exception");
  }
  const graph = run(["metadata", "--locked", "--format-version", "1", "--all-features",
    "--filter-platform", target, "--manifest-path", manifest]);
  if (graph.status !== 0) throw new Error("Windows cargo metadata failed");
  verifyWindowsGraph(JSON.parse(graph.stdout));

  log.warn(`::warning::${advisory} affects locked zbus 5.19.0, absent from ${target} with all features. Recheck when Tauri plugins update.`);
  // Reuse the database fetched above and let cargo-audit enforce every other finding.
  const checked = run([...audit, "--no-fetch", "--ignore", advisory]);
  log.log(checked.stdout);
  if (checked.status !== 0) throw new Error("Cargo audit failed after the Windows exception");
}

if (require.main === module) runAudit();
module.exports = { runAudit };
