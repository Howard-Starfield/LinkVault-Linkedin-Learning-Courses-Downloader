# Developing LinkedVault

[Back to the user guide](../README.md)

## Requirements

- Node.js with npm (Node 20.19+ or 22.12+ recommended)
- Rust toolchain (MSRV **1.94.0**)
- Microsoft C++ Build Tools or Visual Studio Build Tools
- Microsoft WebView2 Runtime

## Technology

- Rust and Tauri for the native desktop shell, provider workflows, persistence,
  scheduling, downloads, and Windows integration.
- React, TypeScript, and Vite for the desktop interface.
- SQLite for durable local application state.

## Documentation

| Doc | Purpose |
| --- | --- |
| [docs/architecture/README.md](architecture/README.md) | Architecture source of truth (ADRs, ownership, layout) |
| [CONTRIBUTING.md](../CONTRIBUTING.md) | Setup, verify commands, PR expectations |
| [SECURITY.md](../SECURITY.md) | Vulnerability reporting and supported versions |
| [CHANGELOG.md](../CHANGELOG.md) | Release notes |
| [AGENTS.md](../AGENTS.md) | Contributor and coding-agent invariants |
| [CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md) | Community standards |

## Contributing

Issues and pull requests are welcome. Start with
[CONTRIBUTING.md](../CONTRIBUTING.md). Before changing provider behavior, read the
ownership and persistence contracts in
[`docs/architecture`](architecture/README.md) and the invariants in
[AGENTS.md](../AGENTS.md). For newspaper clippings, the native Tauri window is
required; the frontend-only preview cannot prove native persistence, window,
tray, or input behavior.

## Run Locally

Use this when you want to work on the app from source.

```powershell
git clone https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader.git LinkedVault
cd LinkedVault
npm ci --prefix apps\desktop
npm run dev
```

If PowerShell blocks the npm script, use `npm.cmd run dev`.

The desktop app opens from Tauri. The Vite frontend runs at:

```text
http://127.0.0.1:1420
```

Stop the development app with `Ctrl+C` in the terminal that launched it.

### Developer test: Newspaper Clippings

Run this test in the native Tauri window, not the frontend-only browser preview.
Desktop commands, managed snapshot files, and native input behavior require the
Tauri runtime.

Before testing, make sure **World Journal → Newspaper library** contains at
least one downloaded edition with a readable completed page.

1. Open an edition, choose **Clip**, and drag over part of one newspaper page.
   Confirm that the selection follows the pointer, then choose **Save clipping**.
   The reader must remain open and offer **Open note** after the save succeeds.
2. Open **World Journal → Clippings**. At the default desktop width, confirm
   that four thumbnails fit on each row. Resize the window and confirm that the
   responsive column count changes without stretching the crop. Thumbnails
   should replace their placeholders without flashing back to an empty image.
3. Hover a thumbnail. Only its image should enlarge slightly; the card must not
   jump upward. Select the thumbnail to open its separate note page.
4. Confirm the detail page has a compact **Back** action with the editable note
   title beside it, no search box, and no boxed editor card. The saved crop
   should be the large read-only header above its provenance and note body.
   Save state plus Undo/Redo belong in the bottom-right note footer.
5. At the start of a paragraph or after a space, type `/`. Confirm the popup is
   visible above the note, then filter it and exercise **Text**,
   **To-do list**, **Heading 1–4**, **Bullet list**, **Numbered list**,
   **Quote**, and **Divider** with both pointer selection and the arrow keys
   plus `Enter`. Confirm `/h` selects **Heading 1**, `/todo` selects
   **To-do list**, `/hr` selects **Divider**, and a close typo such as
   `/heding` still ranks **Heading 1** first without executing it automatically.
6. Drag across note text with the left mouse button. No formatting toolbar
   should appear during the drag. After release, it should appear above the
   selection, aligned with the first selected word. Check **Bold**, **Italic**,
   **Strikethrough**, and **Link**.
7. Paste plain text, then try pasting an image or file. Text must remain usable;
   image/file paste must be rejected without replacing the saved clipping.
8. Edit the title and note, wait for **Saved**, choose **Back**, and reopen the
   clipping. Confirm that the title, Markdown formatting, and note content were
   persisted. Optionally repeat typing with a Chinese IME to verify native
   composition does not duplicate or lose committed text.
9. Open that clipping's snapshot directory. Confirm `note.md` sits beside
   `clipping-v1.webp` and contains the saved Markdown. SQLite remains canonical:
   editing `note.md` externally is not imported and may be overwritten by the
   next save or startup repair.
10. Use the Clippings search box. Search separately for words found in the title,
   note, edition, date, and page. Confirm the matching field tags are correct,
   lower-confidence results are separated as **Possible matches**, and more
   results load while scrolling. The search box must remain exclusive to the
   gallery/search surface.
11. In **Settings → Snapshot locations**, confirm the derived root is connected.
    On disk, the clipping belongs under the same newspaper download destination
    at `Newspaper snapshots/<edition>/`; Settings must not offer an arbitrary
    global snapshot-folder override.
12. Add a unique title/body suffix and click the window **X** before the footer
    reaches **Saved**. The window should hide instead of exiting. Choose
    **Show LinkedVault** from the tray, reopen the clipping, and confirm the exact
    suffix is canonical or appears in the explicit recovery state. There must
    still be only one main window.
13. Type continuously, click **X** while the footer says **Saving…**, then show
    LinkedVault from the tray. Confirm the newest text—not an earlier keystroke—is
    present. Repeat the hide/show cycle once to catch duplicate close handlers.
14. While LinkedVault is running, launch it again from the Start menu or installed
    executable. Confirm the existing window is shown and focused, Task Manager
    still reports one `linkvault.exe`, and the current clipping note remains
    visible after its durability flush/refresh.
15. Add another unique suffix and immediately choose **Quit** from the tray.
    Relaunch LinkedVault and confirm the exact latest text is saved or explicitly
    offered for recovery. Tray Quit must exit; window X must only hide.
16. Do not use Task Manager against a real user database to test crash recovery.
    Forced-termination and injected save/checkpoint failures belong to the
    isolated automated harness or a disposable test profile.

Focused automated checks for this workflow:

```powershell
npm --prefix apps\desktop run verify:clipping-note-editor-markdown
npm --prefix apps\desktop run verify:clipping-note-editor
npm --prefix apps\desktop run verify:clipping-note-autosave
npm --prefix apps\desktop run verify:clipping-note-lifecycle
npm --prefix apps\desktop run verify:clipping-note-durability-structure
npm --prefix apps\desktop run verify:clipping-note-durability-browser
npm --prefix apps\desktop run verify:newspaper-clipping-library
```

## Architecture

Backend ownership, the unified workflow decision, and the provider migration
roadmap live only under
[`docs/architecture`](architecture/README.md) — that directory is the
source of truth (there is no separate root `ARCHITECTURE.md`). Read that
contract before adding a provider, queue, scheduler, background worker, or
persisted job state.

## Build The App

Use this when you want a production executable or Windows installer.

```powershell
npm run tauri -- build
```

Production outputs:

```text
apps\desktop\src-tauri\target\release\linkvault.exe
apps\desktop\src-tauri\target\release\bundle\nsis\LinkedVault_<version>_x64-setup.exe
```

## Publish An Update

Pull requests run Windows verification. A version tag such as `vX.Y.Z` must point to a commit on `main` before the publishing job can run. The workflow builds a draft release and checks the installer and uploaded updater metadata before publication.
Tags with a prerelease suffix, such as `vX.Y.Z-rc.1`, are published as GitHub prereleases and do not replace the stable `latest` release.

1. Update the release notes in `CHANGELOG.md`. Under `apps/desktop`, synchronize `package.json`, `package-lock.json`, `src/App.tsx` (`APP_VERSION`), `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, and `src-tauri/tauri.conf.json`.
2. Run:

```powershell
npm run verify:release-manifest
npm run build
npm run cargo:test
```

3. Merge the reviewed version bump into `main` and check out that exact commit.
4. Push the matching version tag only after approval to publish. The tag workflow downloads the draft installer, compares its hash to the build, verifies the updater signature with the configured public key and checks the update metadata. A successful run automatically publishes the draft.

```powershell
git tag vX.Y.Z
git push origin vX.Y.Z
```

The updater verifies Tauri signatures. Windows publisher verification uses a separate Authenticode signature.

## Frontend-Only Preview

This is useful for UI work, but desktop-only features need Tauri.

```powershell
npm run web:dev
# Visit http://127.0.0.1:1420/?preview=live-polling-progress in your browser.
```

## Verify A Release

Useful checks before sharing a build:

```powershell
npm run cargo:test
npm run verify:visual
npm run verify:ui
npm run verify:release
npm run verify:installer
npm run verify:release-manifest
```
