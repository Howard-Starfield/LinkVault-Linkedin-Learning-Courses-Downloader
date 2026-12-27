#!/usr/bin/env node
// This file also runs as a standalone Git commit-msg hook.
const { execFileSync } = require("node:child_process");
const { appendFileSync, readFileSync } = require("node:fs");

function isDocumentation(path) {
  return /^(?:AGENTS|CHANGELOG|CODE_OF_CONDUCT|CODE_SIGNING|CONTRIBUTING|PRIVACY|README|SECURITY)\.md$/.test(path)
    || /^docs\/(?!third-party\/).+\.md$/.test(path)
    || /^docs\/images\/.+\.(?:gif|png|webp|jpe?g)$/.test(path)
    || /^\.github\/ISSUE_TEMPLATE\/[^/]+\.md$/.test(path);
}

function checkAuthors(trailers) {
  for (const line of trailers.split(/\r?\n/)) {
    if (!/^co-authored-by:\s*/i.test(line)) continue;
    const identity = line.slice(line.indexOf(":") + 1).trim();
    if (/^(?:Claude (?:Opus|Sonnet|Haiku)[\d. ]*|Cursor(?: Agent)?|(?:GitHub )?Copilot|(?:OpenAI )?Codex)(?:\s*<|$)/i.test(identity)
      || /<(?:noreply@anthropic\.com|cursoragent@cursor\.com|(?:\d+\+)?(?:claude|cursoragent|copilot(?:\[bot\])?|openai-codex)@users\.noreply\.github\.com)>/i.test(identity)) {
      throw new Error("Remove AI Co-authored-by trailers before committing. Keep human credits.");
    }
  }
}

function git(args, input) {
  return execFileSync("git", args, { input, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
}

function checkPullRequest(base, head) {
  if (![base, head].every(sha => /^[0-9a-f]{40}$/.test(sha))) throw new Error("Expected two commit SHAs");
  checkAuthors(git(["log", "--format=%(trailers:key=Co-authored-by)", `${base}..${head}`]));
  // Check both paths of a rename and the full diff, including very large PRs.
  const files = git(["diff", "--no-renames", "--name-only", "-z", `${base}...${head}`]).split("\0").filter(Boolean);
  return files.length > 0 && files.every(isDocumentation);
}

if (require.main === module) {
  const [mode, base, head] = process.argv.slice(2);
  if (mode === "--pr") {
    const result = `docs_only=${checkPullRequest(base, head)}`;
    console.log(result);
    if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, result + "\n");
  } else {
    const trailers = git(["interpret-trailers", "--parse"], readFileSync(mode));
    try {
      checkAuthors(trailers);
    } catch (error) {
      console.error(error.message);
      process.exitCode = 1;
    }
  }
}

module.exports = { isDocumentation, checkAuthors, checkPullRequest };
