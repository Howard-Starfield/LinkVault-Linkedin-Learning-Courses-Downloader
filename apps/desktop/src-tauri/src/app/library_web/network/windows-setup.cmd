@echo off
setlocal DisableDelayedExpansion
title LinkedVault - Windows setup
cd /d "%SystemRoot%\System32" || exit /b 1
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command ^
  "$ErrorActionPreference = 'Stop';" ^
  "try {" ^
  "  $ip = '@IP@'; $url = 'https://' + $ip + ':@PORT@/';" ^
  "  $data = '@ROOT@'; $expected = '@SHA256@';" ^
  "  $bytes = [Convert]::FromBase64String($data);" ^
  "  $digest = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes)).Replace('-','');" ^
  "  if ($digest -cne $expected) { throw 'Certificate checksum mismatch.' }" ^
  "  $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new($bytes);" ^
  "  if ($cert.HasPrivateKey -or [Convert]::ToBase64String($cert.RawData) -cne $data -or $cert.Subject -cne ('CN=LinkedVault Home ' + $ip) -or $cert.Issuer -cne $cert.Subject -or !$cert.Extensions['2.5.29.19'].CertificateAuthority) { throw 'Invalid LinkedVault home certificate.' }" ^
  "  if ($cert.NotBefore -gt [DateTime]::Now -or $cert.NotAfter -le [DateTime]::Now) { throw 'Check your clock or get a new setup file from your home PC.' }" ^
  "  Write-Host ('LinkedVault Home   ' + $url) -ForegroundColor Cyan;" ^
  "  Write-Host ('Certificate SHA-256   ' + $digest);" ^
  "  $store = [Security.Cryptography.X509Certificates.X509Store]::new('Root', 'CurrentUser');" ^
  "  try {" ^
  "    $store.Open('ReadWrite');" ^
  "    if (!$store.Certificates.Contains($cert)) {" ^
  "      Write-Host 'Verify the fingerprint in Browser access before approving Windows trust for this account.';" ^
  "      $store.Add($cert);" ^
  "    }" ^
  "    if (!$store.Certificates.Contains($cert)) { throw 'Windows did not trust the certificate.' }" ^
  "  } finally { $store.Close() }" ^
  "  Start-Process -FilePath ($url + '#windows-setup');" ^
  "} catch { Write-Host ('Setup stopped. ' + $_.Exception.Message) -ForegroundColor Red; exit 1 }"
if errorlevel 1 goto failed
if not errorlevel 0 goto failed
exit /b 0
:failed
echo Windows setup did not finish. Use a fresh setup file copied directly from your LinkedVault PC.
pause
exit /b 1
