# YouTube history recovery on Windows

For a failed or cancelled single-video run, choose **Download again**. Check the folder and capture settings, then confirm to start a fresh scan of that video. Move an incomplete output folder aside first to prevent a naming conflict. It leaves previous attempts in history. For a completed run whose files have moved, the same action appears after playback reports the missing file.

## Shortcuts after an upgrade

If both installations exist, first verify which data folder contains the current library. To point default per-user LinkVault shortcuts at the newer LinkedVault executable, preview the changes from the repository root with PowerShell.

```powershell
./apps/desktop/scripts/repair-linkvault-shortcuts.ps1 -BackupDirectory "$HOME/shortcut-backup" -WhatIf
```

Omit `-WhatIf` to back up and update the matching shortcuts. The script skips custom arguments and unrelated targets. It leaves both data folders intact.

## Checking restored history

Back up each database with the SQLite online backup API and check integrity before recovery. Rehearse on a copy. Match missing entries by video and occurrence IDs against the verified manifest, and compare each artifact's size and SHA-256. Keep failed attempts distinct. Never make a failed row look successful by editing its state.

To validate restored entries, set `LINKVAULT_RECOVERY_DB` to the absolute path of the database copy and `LINKVAULT_RECOVERY_RUNS` to a comma-separated list of recovered run IDs. Run the following from the repository root.

```powershell
npm run cargo:test -- --locked --lib verify_recovered_youtube_runs -- --ignored
```

The check opens SQLite read-only and exercises the player’s folder, manifest, and file resolution. It does not decode the streams or rehash media. Verify playback separately. Repeat the check on the live database after applying the recovery.
