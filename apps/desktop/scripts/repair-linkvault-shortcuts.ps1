# Repair stale per-user shortcuts after the LinkVault -> LinkedVault rename.
[CmdletBinding(SupportsShouldProcess)]
param([Parameter(Mandatory)][string]$BackupDirectory)
$ErrorActionPreference = 'Stop'
$old = Join-Path $env:LOCALAPPDATA 'LinkVault\linkvault.exe'
$current = Join-Path $env:LOCALAPPDATA 'LinkedVault\linkvault.exe'
if (!(Test-Path -LiteralPath $current -PathType Leaf)) { throw 'Install LinkedVault first.' }
if ((Test-Path -LiteralPath $old) -and
    ([version](Get-Item $current).VersionInfo.FileVersion -lt [version](Get-Item $old).VersionInfo.FileVersion)) {
    throw 'Refusing to downgrade shortcuts.'
}
$database = 'LinkVaultData\linkvault.sqlite3'
if ((Test-Path -LiteralPath (Join-Path (Split-Path $old) $database)) -and
    !(Test-Path -LiteralPath (Join-Path (Split-Path $current) $database))) {
    throw 'Check the library migration first. Only the older installation has a database.'
}
$shell = New-Object -ComObject WScript.Shell
foreach ($place in 'DesktopDirectory','Programs') {
    $path = Join-Path ([Environment]::GetFolderPath($place)) 'LinkVault.lnk'
    if (!(Test-Path -LiteralPath $path)) { continue }
    $link = $shell.CreateShortcut($path)
    if ($link.TargetPath -ne $old -or $link.Arguments) { continue }
    if ($PSCmdlet.ShouldProcess($path,"Point shortcut to $current")) {
        $backup = Join-Path $BackupDirectory "$place.lnk"
        [IO.Directory]::CreateDirectory($BackupDirectory) | Out-Null
        [IO.File]::Copy($path,$backup,$false)
        $link.TargetPath = $current
        $link.WorkingDirectory = Split-Path $current
        $link.IconLocation = "$current,0"
        $link.Save()
        if ($shell.CreateShortcut($path).TargetPath -ne $current) { throw "Check $path" }
        Write-Output "Updated $path"
    }
}
