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

# The problem report: with open-sonar running, and with one that cannot start.
$ps = "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
if (-not (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\open-sonar - report a problem.lnk")) { throw "no Start menu entry for reports" }
& $ps -NoProfile -ExecutionPolicy Bypass -File "$dir\report.ps1" -Out "$env:TEMP\report-ok.txt"
$r = Get-Content "$env:TEMP\report-ok.txt" -Raw
if ($r -notmatch "(?m)^running" -or $r -notmatch "Processor:" -or $r -notmatch "own checks") { Write-Host $r; throw "the report misses something" }
$window = & $ps -NoProfile -ExecutionPolicy Bypass -File "$dir\report.ps1" -Try
if ("$window" -notmatch "window: True, buttons: 5") { throw "the report window does not open: $window" }
& $ps -NoProfile -ExecutionPolicy Bypass -File "$dir\report.ps1" -Out "$env:TEMP\report-link.txt" -Link
$link = (Get-Content "$env:TEMP\report-link.txt" -Raw).Trim()
if ($link.Length -gt 4000 -or $link -notmatch "Does\+it\+run") { Write-Host $link; throw "the link to GitHub is too long or empty" }
& $ps -NoProfile -ExecutionPolicy Bypass -File "$dir\report.ps1" -Out "$env:TEMP\report-form.txt" -Link -NoAccount
$link = (Get-Content "$env:TEMP\report-form.txt" -Raw).Trim()
if ($link.Length -gt 7000 -or $link -notmatch "docs.google.com.*Does\+it\+run") { Write-Host $link; throw "the link to the form is too long or empty" }
if ($r -match [regex]::Escape($env:USERNAME) -or $r -match [regex]::Escape($env:COMPUTERNAME)) { throw "the report names the user or the PC" }
$broken = New-Item -ItemType Directory -Force "$env:TEMP\broken app"
Copy-Item "$dir\report.ps1" $broken
& "$dir\open-sonar.exe" quit | Out-Null; Start-Sleep 2
& $ps -NoProfile -ExecutionPolicy Bypass -File "$broken\report.ps1" -Out "$env:TEMP\report-missing.txt"
if ((Get-Content "$env:TEMP\report-missing.txt" -Raw) -notmatch "open-sonar.exe is missing") { throw "the report does not say that the exe is missing" }
Copy-Item "$env:WINDIR\System32\whoami.exe" "$broken\open-sonar.exe"
& $ps -NoProfile -ExecutionPolicy Bypass -File "$broken\report.ps1" -Out "$env:TEMP\report-broken.txt"
if ((Get-Content "$env:TEMP\report-broken.txt" -Raw) -notmatch "it closed again, code") { Get-Content "$env:TEMP\report-broken.txt"; throw "the report does not say that it closed" }
Write-Host "Reports work, also when open-sonar does not start."
Start-Process "$dir\open-sonar.exe"; $s = Wait-Api; $first = Get-Pids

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
