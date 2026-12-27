const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { mkdtempSync, rmSync, writeFileSync, renameSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { isDocumentation, checkAuthors, checkPullRequest } = require("./check-pr.cjs");

test("only prose and documentation images qualify for the shortcut", () => {
  for (const file of ["README.md", "CHANGELOG.md", "docs/architecture/README.md",
    "docs/images/guides/history.gif", ".github/ISSUE_TEMPLATE/bug_report.md"]) {
    assert.equal(isDocumentation(file), true, file);
  }
  for (const file of ["apps/desktop/src/App.tsx", "docs/third-party/youtube-helpers-lock.json",
    "docs/third-party/THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.md", ".github/workflows/release.yml",
    "docs/images/run.js", "docs/performance/sample.json", "src/README.md"]) {
    assert.equal(isDocumentation(file), false, file);
  }
});

test("AI credits fail without rejecting people with similar names", () => {
  checkAuthors("Co-authored-by: Claude Martin <claude@example.org>\nSigned-off-by: Cursor");
  checkAuthors("Co-authored-by: Claude <claude@example.org>");
  for (const credit of ["Claude Opus 5.5 <noreply@anthropic.com>", "Cursor <cursoragent@cursor.com>",
    "GitHub Copilot <copilot@example.org>", "Codex <codex@example.org>"]) {
    assert.throws(() => checkAuthors("Co-Authored-By: " + credit), /AI Co-authored-by/);
  }
});

test("real PR ranges cover renames, mixed changes and all new commit trailers", t => {
  const before = process.cwd();
  const repo = mkdtempSync(join(tmpdir(), "linkedvault-pr-"));
  t.after(() => {
    process.chdir(before);
    rmSync(repo, { recursive: true, force: true });
  });
  process.chdir(repo);
  const git = (...args) => execFileSync("git", args, { encoding: "utf8" }).trim();
  git("init", "-q");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.org");
  const commit = message => {
    git("add", ".");
    git("commit", "-q", "--no-gpg-sign", "--no-verify", "-m", message);
    return git("rev-parse", "HEAD");
  };
  writeFileSync("code.js", "example");
  const ai = "Change\n\nCo-authored-by: Cursor <cursoragent@cursor.com>";
  const hook = join(__dirname, "check-pr.cjs");
  const message = join(repo, ".git", "COMMIT_EDITMSG");
  writeFileSync(message, ai + "\n");
  assert.throws(() => execFileSync(process.execPath, [hook, message], { stdio: "pipe" }), /Remove AI/);
  writeFileSync(message, "Discuss Co-authored-by: Cursor in the docs\n");
  execFileSync(process.execPath, [hook, message]);
  const base = commit(ai);
  assert.equal(checkPullRequest(base, base), false);
  renameSync("code.js", "README.md");
  const renamed = commit("Rename");
  assert.equal(checkPullRequest(base, renamed), false);
  writeFileSync("CHANGELOG.md", "Updated");
  const docs = commit("Docs\n\nCo-authored-by: Claude Martin <claude@example.org>");
  assert.equal(checkPullRequest(renamed, docs), true);
  writeFileSync("code.js", "new code");
  assert.equal(checkPullRequest(renamed, commit("Code")), false);
  writeFileSync("README.md", "Update");
  commit(ai);
  writeFileSync("CHANGELOG.md", "More changes");
  const end = commit("Another commit");
  assert.throws(() => checkPullRequest(docs, end), /AI Co-authored-by/);
});
