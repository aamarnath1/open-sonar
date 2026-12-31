# open-sonar problem report: what this PC is, what open-sonar sees, and why it may not start.
#
#   powershell -ExecutionPolicy Bypass -File report.ps1
#
# It only looks, except that it starts open-sonar if that is not running. Nothing is sent: the report is
# shown first, and you choose to open GitHub with it, to save it as a file, or to close it.
# Left out: your user name, the PC's name, serial numbers, and the names of your other programs.
# -Out <file> writes the report there without a window, with -Link the address that opens GitHub (used by the tests).

param([string]$Out, [string]$App = $PSScriptRoot, [switch]$Link)
$ErrorActionPreference = "SilentlyContinue"
$cli = Join-Path $App "open-sonar-cli.exe"
$exe = Join-Path $App "open-sonar.exe"
$api = "http://127.0.0.1:47800/api/v1"
$text = New-Object System.Text.StringBuilder

function Add-Line([string]$line = "") { [void]$text.AppendLine($line) }
function Add-Part([string]$title, [scriptblock]$look) {
    Add-Line; Add-Line "## $title"
    $found = @()
    # What was found before something failed stays.
    try { & $look | ForEach-Object { "$_".TrimEnd() } | Where-Object { $_ } | ForEach-Object { $found += $_ } } catch { $found += "stopped here: $($_.Exception.Message)" }
    if (-not $found.Count) { $found = @("nothing found") }
    foreach ($line in $found) { Add-Line $line }
}
function Test-Running { try { [bool](Invoke-RestMethod "$api/state" -TimeoutSec 2) } catch { $false } }

# Takes out what is about the person and not about the problem.
function Hide-Private([string]$t) {
    foreach ($n in @($env:USERPROFILE, $env:USERNAME, $env:COMPUTERNAME, $env:USERDOMAIN)) {
        if ($n -and $n.Length -gt 2) { $t = $t -replace [regex]::Escape($n), "(hidden)" }
    }
    $t = $t -replace "(?i)[A-Z]:\\Users\\[^\\""\r\n]+", "(user folder)"
    $t = $t -replace "\{[0-9A-Fa-f.]+\}\.\{[0-9A-Fa-f-]{36}\}", "(device id)"
    $t = $t -replace "(?i)\b[\w.+-]+@[\w-]+\.[\w.]+\b", "(email)"
    # "Anna's iPhone" and the like
    $t = $t -replace "(?<![\w-])(?!Windows)[\p{L}\p{N}]+['\u2019]s (?=\p{L})", "(name)'s "
    # Other programs: app1.exe, app2.exe, the same number for the same program.
    $seen = @{}
    [regex]::Replace($t, "(?i)(?<![\w.-])[\w][\w .()+-]{0,40}?\.exe\b", {
        param($m)
        $n = $m.Value.Trim().ToLower()
        if ($n -match "open-sonar|steelseries|audiodg|svchost") { return $m.Value }
        if (-not $seen.ContainsKey($n)) { $seen[$n] = "app$($seen.Count + 1).exe" }
        $seen[$n]
    }.GetNewClosure())
}

# ---- does it run, and if not, why ----
$running = Test-Running
$start = @()
if ($running) { $start += "running" }
elseif (-not (Test-Path $exe)) { $start += "open-sonar.exe is missing. An antivirus may have removed it." }
else {
    $start += "was not running; started it to see"
    try {
        $p = Start-Process $exe -PassThru -ErrorAction Stop
        for ($i = 0; $i -lt 24 -and -not ($running = Test-Running); $i++) { Start-Sleep -Milliseconds 500 }
        if ($running) { $start += "it runs now" }
        elseif ($p.HasExited) { $start += "it closed again, code $($p.ExitCode) (0x$('{0:X8}' -f $p.ExitCode))" }
        else { $start += "it is there but does not answer on port 47800" }
    } catch { $start += "Windows did not start it: $($_.Exception.Message)" }
}

Add-Line "open-sonar report, $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
Add-Part "Does it run" {
    $start
    if (Test-Path $cli) { & $cli --version }
    $port = Get-NetTCPConnection -LocalPort 47800 -State Listen | Select-Object -First 1
    if ($port) { "port 47800 is used by $((Get-Process -Id $port.OwningProcess).ProcessName).exe" } else { "nobody uses port 47800" }
    $sig = Get-Item $exe -Stream Zone.Identifier
    if ($sig) { "the exe is still marked as downloaded" }
}
Add-Part "PC" {
    $os = Get-CimInstance Win32_OperatingSystem
    $ver = Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion"
    "$($os.Caption) $($ver.DisplayVersion), build $($ver.CurrentBuild).$($ver.UBR), $($os.OSArchitecture), language $((Get-Culture).Name)"
    "Processor: $((Get-CimInstance Win32_Processor | Select-Object -First 1).Name)"
    "Memory: $([math]::Round($os.TotalVisibleMemorySize / 1MB)) GB"
    Get-CimInstance Win32_VideoController | ForEach-Object { "Graphics: $($_.Name), driver $($_.DriverVersion)" }
    $board = Get-CimInstance Win32_ComputerSystem
    "Model: $($board.Manufacturer) $($board.Model)"
}
Add-Part "SteelSeries devices Windows sees" {
    # Only vendor, product, interface and state: the rest of the id can be a serial number.
    Get-PnpDevice -PresentOnly | Where-Object InstanceId -match "VID_1038" | ForEach-Object {
        $id = ([regex]::Match($_.InstanceId, "(?i)VID_1038&PID_[0-9A-F]{4}(&MI_[0-9A-F]{2})?(&COL[0-9A-F]{2})?")).Value
        "$id  $($_.Class)  $($_.FriendlyName)  $($_.Status)"
    } | Sort-Object -Unique
}
Add-Part "SteelSeries devices open-sonar sees" { if (Test-Path $cli) { & $cli gear } }
Add-Part "Headset" { if (Test-Path $cli) { & $cli headset } }
Add-Part "Other software that matters" {
    $gg = Get-Process SteelSeries* | Select-Object -ExpandProperty ProcessName -Unique
    if ($gg) { "SteelSeries GG is running: $($gg -join ', ') (it owns the keyboard and headset while it runs)" } else { "SteelSeries GG is not running" }
    if (Test-Path "$env:ProgramFiles\SteelSeries\GG") { "SteelSeries GG is installed" } else { "SteelSeries GG is not installed" }
    $names = Get-CimInstance Win32_PnPEntity | Where-Object { $_.PNPClass -in "AudioEndpoint", "MEDIA" } | Select-Object -ExpandProperty Name
    if ($names -match "Steam Streaming Speakers") { "Steam Streaming Speakers: found (presets and sound effects can work)" } else { "Steam Streaming Speakers: missing (presets and sound effects need Steam)" }
    if ($names -match "VB-Audio|CABLE") { "VB-Cable: found (mic processing can work)" } else { "VB-Cable: missing (mic processing needs it)" }
}
Add-Part "Sound devices" {
    Get-CimInstance Win32_PnPEntity | Where-Object PNPClass -eq "AudioEndpoint" | ForEach-Object { "$($_.Name)  $($_.Status)" } | Sort-Object -Unique
}
Add-Part "open-sonar's own checks" { if ($running -and (Test-Path $cli)) { & $cli doctor } }
Add-Part "Crashes Windows noted (30 days)" {
    Get-WinEvent -FilterHashtable @{ LogName = "Application"; ProviderName = "Application Error", "Windows Error Reporting"; StartTime = (Get-Date).AddDays(-30) } -MaxEvents 400 |
        Where-Object Message -match "open-sonar" | Select-Object -First 5 | ForEach-Object { "$($_.TimeCreated.ToString('yyyy-MM-dd HH:mm')) $(($_.Message -split "`r?`n" | Select-Object -First 5) -join ' | ')" }
}
Add-Part "Last lines of the log" {
    $log = Join-Path $env:LOCALAPPDATA "open-sonar\open-sonar.log"
    if (Test-Path $log) { Get-Content $log -Tail 80 }
}

# GitHub's page for a new report, filled in. Someone who is not signed in goes through GitHub's sign-in
# page, which forgets an address of more than about 4000 characters: so the parts that say the most go
# first, as far as they fit. The whole report is on the clipboard.
function Get-Address([string]$said, [string]$report) {
    $size = { param($t) [uri]::EscapeDataString($t).Replace("%20", "+").Length }
    $parts = @{}
    foreach ($p in ($report -replace "`r", "") -split "(?m)^## ") { $name, $rest = $p -split "`n", 2; $parts[$name.Trim()] = "$rest".Trim() }
    $log = @($parts["Last lines of the log"] -split "`n")
    [array]::Reverse($log) # the newest first
    $order = [ordered]@{
        "Does it run" = $parts["Does it run"]
        "PC" = $parts["PC"]
        "Crashes" = $parts["Crashes Windows noted (30 days)"]
        "Checks that did not pass" = (@($parts["open-sonar's own checks"] -split "`n") -match "^(FAIL|WARN)") -join "`n"
        "Devices" = $parts["SteelSeries devices open-sonar sees"]
        "Log, newest first" = $log -join "`n"
    }
    $said = $said.Trim()
    if ($said.Length -gt 900) { $said = $said.Substring(0, 900) + "..." }
    $body = "$said`n`n(Shortened. The whole report is on your clipboard: Ctrl+A, then Ctrl+V here.)`n"
    $left = 3700 - (& $size $body)
    foreach ($name in $order.Keys) {
        if (-not $order[$name]) { continue }
        $head = $true
        foreach ($line in $order[$name] -split "`n") {
            $add = if ($head) { "`n## $name`n$line`n" } else { "$line`n" }
            $n = & $size $add
            if ($n -gt $left) { break }
            $body += $add; $left -= $n; $head = $false
        }
    }
    "https://github.com/aamarnath1/open-sonar/issues/new?template=report.yml&report=" + [uri]::EscapeDataString($body).Replace("%20", "+")
}

$report = Hide-Private $text.ToString()
if ($Out -and $Link) { Set-Content -Path $Out -Value (Get-Address "test" $report) -Encoding ASCII; return }
if ($Out) { Set-Content -Path $Out -Value $report -Encoding UTF8; return }

# ---- show it, and let the person decide ----
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
$form = New-Object System.Windows.Forms.Form -Property @{ Text = "open-sonar: report a problem"; ClientSize = "820,640"; StartPosition = "CenterScreen"; MinimumSize = "640,480"; Font = (New-Object System.Drawing.Font "Segoe UI", 10) }
$icon = Join-Path $App "open-sonar.ico"
if (Test-Path $icon) { $form.Icon = New-Object System.Drawing.Icon $icon }
$intro = New-Object System.Windows.Forms.Label -Property @{ Location = "16,14"; Size = "788,44"; Anchor = "Top,Left,Right"; Text = "What went wrong? What did you do, and what happened instead?" }
$intro.Height = 22
$said = New-Object System.Windows.Forms.TextBox -Property @{ Location = "16,40"; Size = "788,84"; Anchor = "Top,Left,Right"; Multiline = $true; ScrollBars = "Vertical"; AcceptsReturn = $true }
$below = New-Object System.Windows.Forms.Label -Property @{ Location = "16,134"; Size = "788,42"; Anchor = "Top,Left,Right"; Text = "This is everything in the report. Nothing leaves this PC until you press Send. Your name, serial numbers and other programs' names are left out; delete what you do not want to share: reports on GitHub are public." }
$box = New-Object System.Windows.Forms.TextBox -Property @{ Location = "16,180"; Size = "788,400"; Anchor = "Top,Bottom,Left,Right"; Multiline = $true; ScrollBars = "Both"; WordWrap = $false; AcceptsReturn = $true; Font = (New-Object System.Drawing.Font "Consolas", 9); Text = ($report -replace "(?<!`r)`n", "`r`n") }
$send = New-Object System.Windows.Forms.Button -Property @{ Text = "Send with GitHub"; Location = "16,592"; Size = "190,34"; Anchor = "Bottom,Left" }
$save = New-Object System.Windows.Forms.Button -Property @{ Text = "Save as a file"; Location = "214,592"; Size = "140,34"; Anchor = "Bottom,Left" }
$done = New-Object System.Windows.Forms.Label -Property @{ Location = "366,592"; Size = "340,38"; Anchor = "Bottom,Left,Right"; TextAlign = "MiddleLeft"; Text = "No GitHub account? Save it and send the file to whoever gave you open-sonar." }
$close = New-Object System.Windows.Forms.Button -Property @{ Text = "Close"; Location = "714,592"; Size = "90,34"; Anchor = "Bottom,Right" }
$hop = Join-Path $env:TEMP "open-sonar-report.html"
function Get-Whole { "What went wrong:`r`n$($said.Text.Trim())`r`n`r`n$($box.Text)" }
$send.Add_Click({
    [System.Windows.Forms.Clipboard]::SetText((Get-Whole))
    # Windows does not start a browser with an address this long, so a small page passes it on.
    $address = (Get-Address $said.Text $box.Text).Replace("&", "&amp;")
    Set-Content -Path $hop -Value "<!doctype html><meta http-equiv=`"refresh`" content=`"0;url=$address`"><title>Opening GitHub</title>" -Encoding UTF8
    Start-Process $hop
    $done.Text = "GitHub opens, filled in: press Create there. The whole report is copied too."
})
$save.Add_Click({
    $file = Join-Path ([Environment]::GetFolderPath("Desktop")) "open-sonar-report.txt"
    Set-Content -Path $file -Value (Get-Whole) -Encoding UTF8
    $done.Text = "Saved on your desktop: open-sonar-report.txt"
})
$close.Add_Click({ $form.Close() })
$form.Controls.AddRange(@($intro, $said, $below, $box, $send, $save, $done, $close))
$form.Add_Shown({ $form.Activate(); $said.Focus() })
[void]$form.ShowDialog()
Start-Sleep -Seconds 3 # a browser that is only starting still needs the page
Remove-Item $hop
