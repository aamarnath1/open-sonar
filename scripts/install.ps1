# Install or update open-sonar for the current user (no admin).
#
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1
#
# 1. Builds the release exe (in a separate target folder, so a running dev build never blocks it),
#    unless -Exe gives one.
# 2. Stops the running open-sonar: a clean Quit over the API (apps leave the EQ device first),
#    else ends the watchdog and then the mixer.
# 3. Copies the exe to %LOCALAPPDATA%\Programs\open-sonar\open-sonar.exe.
# 4. Points "Start with Windows" (HKCU Run value "open-sonar") at the installed copy.
# 5. Adds a Start menu shortcut (opens the mixer).
# 6. Starts the installed copy.
# Run it again to update. Settings stay in %APPDATA%\open-sonar.

param(
    [string]$Exe,                                                        # use this exe instead of building
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\open-sonar",
    [string]$Name = "open-sonar",                                        # process / exe name
    [string]$RunValue = "open-sonar",                                    # HKCU Run value name
    [switch]$NoAutostart,
    [switch]$NoStart
)
$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent

if (-not $Exe) {
    $targetDir = Join-Path $env:TEMP "open-sonar-build"
    Write-Host "Building release exe in $targetDir ..."
    Push-Location $repo
    try { cargo build --release --target-dir $targetDir; if ($LASTEXITCODE) { throw "cargo build failed" } }
    finally { Pop-Location }
    $Exe = Join-Path $targetDir "release\open-sonar.exe"
}
if (-not (Test-Path $Exe)) { throw "No exe at $Exe" }

function Get-Instances {
    Get-CimInstance Win32_Process -Filter "Name='$Name.exe'" | Select-Object ProcessId, CommandLine
}

# ---- stop the running instance ----
$running = @(Get-Instances)
if ($running.Count) {
    $url = $null
    $serverJson = Join-Path $env:LOCALAPPDATA "open-sonar\server.json"
    if (Test-Path $serverJson) { $url = (Get-Content $serverJson -Raw | ConvertFrom-Json).url }
    if ($url) {
        try { Invoke-RestMethod -Method Post -Uri "$url/api/v1/quit" -TimeoutSec 3 | Out-Null; Write-Host "Asked open-sonar to quit." }
        catch { Write-Host "Clean quit not available ($($_.Exception.Message)); ending the processes instead." }
    }
    for ($i = 0; $i -lt 50 -and @(Get-Instances).Count; $i++) { Start-Sleep -Milliseconds 100 }
    # Older builds have no quit API: end the watchdog first (or it restarts the mixer), then the rest.
    $left = @(Get-Instances)
    $left | Where-Object { $_.CommandLine -match ' watchdog ' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    $left | Where-Object { $_.CommandLine -notmatch ' watchdog ' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    for ($i = 0; $i -lt 30 -and @(Get-Instances).Count; $i++) { Start-Sleep -Milliseconds 100 }
}

# ---- copy ----
New-Item -ItemType Directory -Force $InstallDir | Out-Null
$dest = Join-Path $InstallDir "$Name.exe"
for ($i = 0; ; $i++) {
    try { Copy-Item $Exe $dest -Force; break }
    catch { if ($i -ge 20) { throw }; Start-Sleep -Milliseconds 200 }
}
# Console front end for the CLI commands (PowerShell does not wait for or show a GUI exe's output).
$cli = Join-Path (Split-Path $Exe -Parent) "open-sonar-cli.exe"
if (Test-Path $cli) { Copy-Item $cli (Join-Path $InstallDir "open-sonar-cli.exe") -Force }
Copy-Item (Join-Path $repo "scripts\report.ps1") (Join-Path $InstallDir "report.ps1") -Force
Write-Host "Installed $dest"

# ---- Start menu ----
$icon = Join-Path $InstallDir "$Name.ico"
Copy-Item (Join-Path $repo "assets\open-sonar.ico") $icon -Force
$link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath("Programs")) "$Name.lnk"))
$link.TargetPath = $dest
$link.IconLocation = $icon
$link.Description = "Open the open-sonar mixer"
$link.Save()

# ---- start with Windows ----
if (-not $NoAutostart) {
    Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name $RunValue -Value "`"$dest`""
    Write-Host "Start with Windows -> $dest"
}

# ---- start ----
if (-not $NoStart) {
    # Through Explorer, so it keeps running when the app or terminal that ran this script closes.
    explorer.exe $dest
    for ($i = 0; $i -lt 50; $i++) {
        Start-Sleep -Milliseconds 200
        $serverJson = Join-Path $env:LOCALAPPDATA "open-sonar\server.json"
        try {
            $url = (Get-Content $serverJson -Raw | ConvertFrom-Json).url
            $s = Invoke-RestMethod "$url/api/v1/state" -TimeoutSec 1
            Write-Host "open-sonar is running at $url (routing $(if ($s.enabled) {'on'} else {'off'}))."
            break
        } catch {}
    }
}
