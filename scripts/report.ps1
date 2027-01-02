# open-sonar problem report: what this PC is, what open-sonar sees, and why it may not start.
#
#   powershell -ExecutionPolicy Bypass -File report.ps1
#
# It only looks, except that it starts open-sonar if that is not running. Nothing is sent: the report is
# shown first, and you choose to open GitHub with it, to save it as a file, or to close it.
# Left out: your user name, the PC's name, serial numbers, and the names of your other programs.
# -Out <file> writes the report there without a window, with -Link the address that opens GitHub, with -Link -NoAccount the one of the form.
# -Try opens the window and closes it again. All of these are for the tests.

param([string]$Out, [string]$App = $PSScriptRoot, [switch]$Link, [switch]$NoAccount, [switch]$Try)
$ErrorActionPreference = "SilentlyContinue"
$cli = Join-Path $App "open-sonar-cli.exe"
$exe = Join-Path $App "open-sonar.exe"
$api = "http://127.0.0.1:47800/api/v1"
$text = New-Object System.Text.StringBuilder
# What the tools print is UTF-8. Read as anything else, "Anna's AirPods" with a curly apostrophe keeps its name.
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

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
    if (Test-Path $log) { Get-Content $log -Tail 80 -Encoding UTF8 }
}

# The page to send a report on, filled in: GitHub's, or the maker's form for people without an account there.
# Someone who is not signed in goes through GitHub's sign-in page, which forgets an address of more than about
# 4000 characters; the form takes about 7000. So the parts that say the most go first, as far as they fit. The
# whole report is on the clipboard.
function Get-Address([string]$said, [string]$report, [switch]$NoAccount) {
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
    $body = "(Shortened. The whole report is on your clipboard: Ctrl+A, then Ctrl+V here.)`n"
    $left = $(if ($NoAccount) { 6700 } else { 3700 }) - (& $size $said) - (& $size $body)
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
    $page, $what, $whole = if ($NoAccount) { "https://docs.google.com/forms/d/e/1FAIpQLSeoRnFak8Yrz4eWWSl34GC64_7FtPsMInpb0bnLLkkpstZrxQ/viewform?usp=pp_url", "entry.1302648883", "entry.1518229517" }
        else { "https://github.com/aamarnath1/open-sonar/issues/new?template=report.yml", "what", "report" }
    "$page&$what=" + [uri]::EscapeDataString($said).Replace("%20", "+") + "&$whole=" + [uri]::EscapeDataString($body).Replace("%20", "+")
}

$report = Hide-Private $text.ToString()
if ($Out -and $Link) { Set-Content -Path $Out -Value (Get-Address "test" $report -NoAccount:$NoAccount) -Encoding ASCII; return }
if ($Out) { Set-Content -Path $Out -Value $report -Encoding UTF8; return }

# ---- show it, and let the person decide ----
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
$form = New-Object System.Windows.Forms.Form -Property @{ Text = "open-sonar: report a problem"; ClientSize = "820,700"; StartPosition = "CenterScreen"; MinimumSize = "640,480"; Font = (New-Object System.Drawing.Font "Segoe UI", 10) }
$icon = Join-Path $App "open-sonar.ico"
if (Test-Path $icon) { $form.Icon = New-Object System.Drawing.Icon $icon }
$intro = New-Object System.Windows.Forms.Label -Property @{ Location = "16,14"; Size = "788,44"; Anchor = "Top,Left,Right"; Text = "What went wrong? Fill in what you can:" }
$intro.Height = 22
$said = New-Object System.Windows.Forms.TextBox -Property @{ Location = "16,40"; Size = "788,84"; Anchor = "Top,Left,Right"; Multiline = $true; ScrollBars = "Vertical"; AcceptsReturn = $true; Text = "What I did: `r`nWhat happened: `r`nWhat I expected: " }
$below = New-Object System.Windows.Forms.Label -Property @{ Location = "16,134"; Size = "788,42"; Anchor = "Top,Left,Right"; Text = "This is everything in the report. Nothing leaves this PC until you press Send. Your name, serial numbers and other programs' names are left out; delete what you do not want to share." }
$box = New-Object System.Windows.Forms.TextBox -Property @{ Location = "16,180"; Size = "788,400"; Anchor = "Top,Bottom,Left,Right"; Multiline = $true; ScrollBars = "Both"; WordWrap = $false; AcceptsReturn = $true; Font = (New-Object System.Drawing.Font "Consolas", 9); Text = ($report -replace "(?<!`r)`n", "`r`n") }
# One line that says what just happened, or what to do next; words in it can be links.
$next = New-Object System.Windows.Forms.LinkLabel -Property @{ Location = "16,590"; Size = "788,42"; Anchor = "Bottom,Left,Right"; TextAlign = "MiddleLeft" }
$at = @(@("Send with GitHub", 16, 160), @("Send without an account", 184, 200), @("Copy everything", 392, 140), @("Save as a file", 540, 130), @("Close", 714, 90))
$send, $private, $copy, $save, $close = foreach ($b in $at) { New-Object System.Windows.Forms.Button -Property @{ Text = $b[0]; Location = "$($b[1]),644"; Size = "$($b[2]),36"; Anchor = "Bottom,Left" } }
$close.Anchor = "Bottom,Right"
$hop = Join-Path $env:TEMP "open-sonar-report.html"
function Get-Whole { "$($said.Text.Trim())`r`n`r`n$($box.Text)" }
function Show-Next([string]$line, [hashtable]$links = @{}) {
    $next.Links.Clear()
    $next.Text = $line
    foreach ($word in $links.Keys) { [void]$next.Links.Add($line.IndexOf($word), $word.Length, $links[$word]) }
}
function Open-Page([switch]$NoAccount) {
    # Windows does not start a browser with an address this long, so a small page passes it on.
    $address = (Get-Address $said.Text $box.Text -NoAccount:$NoAccount).Replace("&", "&amp;")
    Set-Content -Path $hop -Value "<!doctype html><meta http-equiv=`"refresh`" content=`"0;url=$address`"><title>Opening the page</title>" -Encoding UTF8
    Start-Process $hop
}
$file = Join-Path ([Environment]::GetFolderPath("Desktop")) "open-sonar-report.txt"
$next.Add_LinkClicked({ param($s, $e) if ($e.Link.LinkData -eq "github") { Open-Page } else { Start-Process explorer.exe "/select,`"$file`"" } })
$send.Add_Click({
    [System.Windows.Forms.Clipboard]::SetText((Get-Whole))
    Open-Page
    Show-Next "GitHub opens, filled in: press Create there. The whole report is copied too, if you want to paste it (Ctrl+V)."
})
$private.Add_Click({
    [System.Windows.Forms.Clipboard]::SetText((Get-Whole))
    Open-Page -NoAccount
    Show-Next "A Google form opens, filled in: press Submit there. Only the maker of open-sonar reads it. The whole report is copied too (Ctrl+V)."
})
$copy.Add_Click({
    [System.Windows.Forms.Clipboard]::SetText((Get-Whole))
    Show-Next "Copied. Paste it anywhere with Ctrl+V: a chat, an email, or open GitHub with it filled in." @{ "open GitHub" = "github" }
})
$save.Add_Click({
    Set-Content -Path $file -Value (Get-Whole) -Encoding UTF8
    Show-Next "Saved on your desktop as open-sonar-report.txt: show the file. Send it to someone, or open GitHub and drag the file into the page." @{ "show the file" = "file"; "open GitHub" = "github" }
})
$close.Add_Click({ $form.Close() })
Show-Next "GitHub: everybody can read it, and you see what becomes of it. Without an account: only the maker of open-sonar reads it."
$form.Controls.AddRange(@($intro, $said, $below, $box, $next, $send, $private, $copy, $save, $close))
$form.Add_Shown({ $form.Activate(); $said.Focus(); $said.Select(12, 0) })
if ($Try) { $form.Show(); "window: $($form.Visible), buttons: $(@($send, $private, $copy, $save, $close).Count)"; $form.Close(); return }
[void]$form.ShowDialog()
Start-Sleep -Seconds 3 # a browser that is only starting still needs the page
Remove-Item $hop
