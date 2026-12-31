# Install, update, uninstall: tried on the build machine for every installer. It really installs, so
# do not run it on a PC where open-sonar is in use.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"
if (-not $env:CI) { throw "This is for the build machine: it installs and uninstalls open-sonar." }

$dir = "$env:LOCALAPPDATA\Programs\open-sonar"
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
function Get-Pids { @(Get-Process open-sonar -ErrorAction SilentlyContinue).Id | Sort-Object }
function Start-Quiet($exe, $arguments) {
    $p = Start-Process $exe -ArgumentList $arguments -PassThru
    if (-not $p.WaitForExit(60000)) { throw "$exe did not finish within a minute" }
    if ($p.ExitCode) { throw "$exe ended with code $($p.ExitCode)" }
}
function Wait-Api {
    for ($i = 0; $i -lt 60; $i++) {
        try { return Invoke-RestMethod http://127.0.0.1:47800/api/v1/state -TimeoutSec 2 } catch { Start-Sleep -Milliseconds 500 }
    }
    throw "open-sonar does not answer"
}
$quiet = "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"

Start-Quiet $Setup $quiet
$s = Wait-Api
if ($s.enabled) { throw "a new install must start paused" }
$sounds = (Invoke-RestMethod http://127.0.0.1:47800/api/v1/profiles/media).profiles.Count
if ($sounds -ne 5) { throw "expected 5 built-in sounds, got $sounds" }
if (-not (Get-ItemProperty $run)."open-sonar") { throw "Start with Windows is not set" }
$first = Get-Pids
Write-Host "Installed and running."

Invoke-RestMethod -Method Put http://127.0.0.1:47800/api/v1/channels/media -Body '{"volume": 0.4}' | Out-Null
Start-Quiet $Setup $quiet
$s = Wait-Api
$second = Get-Pids
if ($second | Where-Object { $_ -in $first }) { throw "the old open-sonar is still running" }
if ([math]::Abs(($s.channels | Where-Object id -eq media).volume - 0.4) -gt 0.01) { throw "the update lost a setting" }
Write-Host "Updated while running, settings kept."

Start-Quiet "$dir\unins000.exe" $quiet
for ($i = 0; $i -lt 20 -and (Test-Path "$dir\open-sonar.exe"); $i++) { Start-Sleep -Milliseconds 500 }
if (Get-Pids) { throw "still running after uninstall" }
if (Test-Path "$dir\open-sonar.exe") { throw "the exe is still there after uninstall" }
if ((Get-ItemProperty $run -ErrorAction SilentlyContinue)."open-sonar") { throw "Start with Windows is still set after uninstall" }
Write-Host "Uninstalled."
