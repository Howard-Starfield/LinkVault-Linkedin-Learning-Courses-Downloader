# Disposable GitHub-hosted Windows VM only. Never install over a developer's copy.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_EVENT_NAME -ne 'pull_request' -or !$IsWindows) {
    throw 'Upgrade verification requires a hosted Windows PR runner.'
}
if ($env:TAURI_SIGNING_PRIVATE_KEY -or $env:LINKVAULT_DATA_DIR) {
    throw 'Expected a clean runner without release credentials or an existing data directory.'
}

Set-Location (Split-Path -Parent $PSScriptRoot)
$work = Join-Path $env:RUNNER_TEMP 'linkedvault-upgrade'
New-Item -ItemType Directory -Path $work | Out-Null
$install = Join-Path $work 'installed'
$exe = Join-Path $install 'linkvault.exe'
$data = Join-Path $install 'LinkVaultData'
$db = Join-Path $data 'linkvault.sqlite3'
$baseline = Join-Path $work 'baseline.exe'
$oldUrl = 'https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/releases/download/v0.2.30/LinkedVault_0.2.30_x64-setup.exe'
Invoke-WebRequest -Uri $oldUrl -OutFile $baseline -MaximumRetryCount 2
if ((Get-FileHash -LiteralPath $baseline).Hash -ne 'a80d7669ba886c0656254e89b9c0bcb03962bc12e744dd8243f7662cf6ee5a90') {
    throw 'Published baseline installer digest mismatch.'
}

# Override only this build. No keys, executables or update feeds are uploaded.
$key = Join-Path $work 'test.key'
$config = Join-Path $work 'smoke.json'
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = 'disposable-test-only'
npm run tauri -- signer generate --ci -p $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -w $key *> $null
if ($LASTEXITCODE) { throw 'Could not generate temporary updater key.' }
$env:LINKVAULT_SMOKE_PUBLIC_KEY = (Get-Content -LiteralPath "$key.pub" -Raw).Trim()
$env:TAURI_SIGNING_PRIVATE_KEY = $key
$package = Get-Content -LiteralPath 'package.json' -Raw | ConvertFrom-Json
$version = $package.version
if ([version]($version.Split('-')[0]) -le [version]'0.2.30') {
    throw 'The candidate must be newer than the published upgrade fixture.'
}
@{
    plugins = @{ updater = @{ pubkey = $env:LINKVAULT_SMOKE_PUBLIC_KEY } }
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $config -Encoding utf8
npm run tauri -- build --ci --bundles nsis --config $config
if ($LASTEXITCODE) { throw 'Test NSIS build failed.' }
Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD
Remove-Item -LiteralPath $key
$env:LINKVAULT_SMOKE_INSTALLER = (Resolve-Path "src-tauri/target/release/bundle/nsis/LinkedVault_${version}_x64-setup.exe").Path
cargo test --locked --release --manifest-path src-tauri/Cargo.toml --test installer_signature -- --ignored
if ($LASTEXITCODE) { throw 'Updater signature verification failed.' }

function Install-SmokeCandidate([string]$file, [string]$switches) {
    $setup = Start-Process -FilePath $file -WindowStyle Hidden -PassThru -ArgumentList "$switches /D=$install"
    if (!$setup.WaitForExit(180000) -or $setup.ExitCode -ne 0) { throw "Installer failed: $file" }
    if (!(Test-Path -LiteralPath $exe)) { throw 'Installed application missing.' }
}

function Test-SmokeStartup([int]$minimumSchema) {
    $process = Start-Process -FilePath $exe -WindowStyle Hidden -PassThru
    try {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 750
            if ($process.HasExited) { throw "Application exited during startup: $($process.ExitCode)" }
            if (!(Test-Path -LiteralPath $db)) { continue }
            $schema = node --disable-warning=ExperimentalWarning --input-type=module -e '
                import { DatabaseSync } from "node:sqlite";
                const db = new DatabaseSync(process.argv[1], {readOnly:true});
                const version = db.prepare("PRAGMA user_version").get().user_version;
                db.close();
                console.log(version);
            ' $db
            if ($LASTEXITCODE -eq 0 -and [int]$schema -ge $minimumSchema) {
                Start-Sleep -Seconds 3
                if ($process.HasExited) { throw 'Application exited after database initialization.' }
                return [int]$schema
            }
        } while ($watch.Elapsed.TotalSeconds -lt 90)
        throw 'Timed out waiting for the installed application database.'
    } finally {
        # Only terminate the process started above, on this disposable VM.
        if (!$process.HasExited) { $process.Kill($true); $process.WaitForExit() }
    }
}

Install-SmokeCandidate $baseline '/S'
$previous = Test-SmokeStartup 13
if ($previous -ne 13) { throw 'Expected schema 13 from the published 0.2.30 installer.' }
# Seed only this temporary VM's stopped baseline, before the installer upgrade.
node --disable-warning=ExperimentalWarning --input-type=module -e '
    import { DatabaseSync } from "node:sqlite";
    const db = new DatabaseSync(process.argv[1]);
    db.prepare("INSERT INTO settings (key,value_json,updated_at) VALUES (?,?,?)").run("upgrade.test", "42", 123);
    db.close();
' $db
if ($LASTEXITCODE) { throw 'Could not seed baseline preference.' }
$marker = Join-Path $data 'upgrade-sentinel.txt'
Set-Content -LiteralPath $marker -Value 'preserve this user file'
Install-SmokeCandidate $env:LINKVAULT_SMOKE_INSTALLER '/S /UPDATE'
# Cargo can rebuild the loose executable when compiling the signature test.
# Check the installed product against the exact candidate version.
$installedVersion = (Get-Item -LiteralPath $exe).VersionInfo.ProductVersion
if ($installedVersion -cne $version) {
    throw "Expected installed product version $version, got $installedVersion."
}
$current = Test-SmokeStartup 18
if ($current -ne 18) { throw 'Expected schema 18 in the upgraded library.' }
if ((Test-SmokeStartup 18) -ne $current) { throw 'Schema changed again on restart.' }
if ((Get-Content -LiteralPath $marker) -ne 'preserve this user file') { throw 'Upgrade lost user data.' }
$backup = @(Get-ChildItem -LiteralPath $data -Filter "linkvault.sqlite3.pre-migration-v${previous}-to-v${current}-*.bak")
if ($backup.Count -ne 1) { throw 'Expected exactly one migration backup.' }
node --disable-warning=ExperimentalWarning --input-type=module -e '
    import {DatabaseSync} from "node:sqlite";
    import assert from "node:assert/strict";
    for (const [path, expected] of [[process.argv[1], Number(process.argv[3])], [process.argv[2], Number(process.argv[4])]]) {
        const db = new DatabaseSync(path, {readOnly:true});
        assert.equal(db.prepare("PRAGMA user_version").get().user_version, expected);
        assert.equal(db.prepare("PRAGMA quick_check").get().quick_check, "ok");
        assert.equal(db.prepare("SELECT value_json FROM settings WHERE key=? AND updated_at=123").get("upgrade.test")?.value_json,"42");
        assert.equal(db.prepare("PRAGMA foreign_key_check").get(), undefined);
        for (const name of ["idx_workflow_terminal_history","newspaper_clipping_labels","library_collections","library_labels","library_files","library_folders","library_ocr"]) {
            assert.equal(!!db.prepare("SELECT name FROM sqlite_schema WHERE name=?").get(name),expected === 18,name);
        }
        db.close();
    }
' $db $backup[0].FullName $current $previous
if ($LASTEXITCODE) { throw 'Installed database or backup verification failed.' }
Write-Output "Passed signed test upgrade from v0.2.30, schema $previous to $current, backup and sentinel preserved."
