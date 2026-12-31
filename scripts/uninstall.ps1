# Uninstall open-sonar for the current user.
#
#   powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1
#
# Puts every app back where it was (Reset routing), quits open-sonar, removes "Start with Windows"
# and the installed exe. Asks before deleting the settings (%APPDATA%\open-sonar) and the log
# (%LOCALAPPDATA%\open-sonar); -Yes deletes them without asking, -KeepSettings keeps them.

param(
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\open-sonar",
    [string]$Name = "open-sonar",
    [string]$RunValue = "open-sonar",
    [switch]$Yes,
    [switch]$KeepSettings,
    [switch]$SkipRestorePins                                             # testing only
)
$ErrorActionPreference = "Stop"

function Get-Instances {
    Get-CimInstance Win32_Process -Filter "Name='$Name.exe'" | Select-Object ProcessId, CommandLine
}

$serverJson = Join-Path $env:LOCALAPPDATA "open-sonar\server.json"
$url = if (Test-Path $serverJson) { (Get-Content $serverJson -Raw | ConvertFrom-Json).url }
if ($url -and @(Get-Instances).Count) {
    try {
        Invoke-RestMethod -Method Post -Uri "$url/api/v1/reset-routing" -TimeoutSec 3 | Out-Null
        Write-Host "Reset routing: apps go back to where they were."
        Start-Sleep -Seconds 2
        Invoke-RestMethod -Method Post -Uri "$url/api/v1/quit" -TimeoutSec 3 | Out-Null
    } catch { Write-Host "API not available ($($_.Exception.Message))." }
    for ($i = 0; $i -lt 50 -and @(Get-Instances).Count; $i++) { Start-Sleep -Milliseconds 100 }
}
$left = @(Get-Instances)
if ($left.Count) {
    $left | Where-Object { $_.CommandLine -match ' watchdog ' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    $left | Where-Object { $_.CommandLine -notmatch ' watchdog ' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 500
    # Ended without a clean quit: move apps off the silent EQ device ourselves.
    $installed = Join-Path $InstallDir "$Name.exe"
    if ((Test-Path $installed) -and -not $SkipRestorePins) { & $installed restore-pins; Start-Sleep -Milliseconds 500 }
}

$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
if (Get-ItemProperty -Path $runKey -Name $RunValue -ErrorAction SilentlyContinue) {
    Remove-ItemProperty -Path $runKey -Name $RunValue
    Write-Host "Removed Start with Windows."
}
if (Test-Path $InstallDir) { Remove-Item -Recurse -Force $InstallDir; Write-Host "Removed $InstallDir" }

if (-not $KeepSettings) {
    foreach ($dir in @((Join-Path $env:APPDATA "open-sonar"), (Join-Path $env:LOCALAPPDATA "open-sonar"))) {
        if (-not (Test-Path $dir)) { continue }
        $ok = $Yes -or ((Read-Host "Delete $dir (settings, profiles, log)? [y/N]") -match '^(y|yes)$')
        if ($ok) { Remove-Item -Recurse -Force $dir; Write-Host "Removed $dir" } else { Write-Host "Kept $dir" }
    }
}
Write-Host "open-sonar is uninstalled."
