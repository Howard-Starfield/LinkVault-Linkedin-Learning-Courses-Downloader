import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

export function verifyUpdaterManifest(manifest, version, repository, signature) {
  assert.equal(manifest.version, version, "Updater version does not match the app");
  const file = `LinkedVault_${version}_x64-setup.exe`;
  const url = `https://github.com/${repository}/releases/download/v${version}/${file}`;
  assert.ok(signature.trim(), "Missing installer signature");
  for (const target of ["windows-x86_64", "windows-x86_64-nsis"]) {
    const platform = manifest.platforms?.[target];
    assert.equal(platform?.url, url, `Unexpected installer URL for ${target}`);
    assert.equal(platform?.signature, signature.trim(), `Wrong installer signature for ${target}`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { version } = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  const directory = process.argv[2];
  const manifest = JSON.parse(await readFile(join(directory, "latest.json"), "utf8"));
  const signature = await readFile(join(directory, `LinkedVault_${version}_x64-setup.exe.sig`), "utf8");
  verifyUpdaterManifest(manifest, version, process.env.GITHUB_REPOSITORY, signature);
  console.log("Updater version, NSIS URLs and detached signature match the draft.");
}
