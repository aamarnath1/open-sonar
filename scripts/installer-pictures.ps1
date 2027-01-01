# Pictures of the installer's pages, to look at them before a release (used by .github/workflows/release.yml).
# It clicks through all pages, so open-sonar is installed after it.
param([Parameter(Mandatory)][string]$Setup, [string]$To = "dist\pictures")
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace W -Name U -MemberDefinition '
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, out System.Drawing.Rectangle r);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr w);' -ReferencedAssemblies System.Drawing, System.Drawing.Primitives
New-Item -ItemType Directory -Force $To | Out-Null
Start-Process $Setup "/LOG=$To\setup.log"
$window = $null
for ($i = 0; $i -lt 40 -and -not $window; $i++) {
    Start-Sleep -Milliseconds 500
    $window = Get-Process | Where-Object { $_.MainWindowTitle -like "Setup*open-sonar*" } | Select-Object -First 1
}
if (-not $window) { throw "the installer's window did not open" }
$handle = $window.MainWindowHandle
$n = 0
function Save-Picture([string]$name) {
    [W.U]::SetForegroundWindow($handle) | Out-Null
    Start-Sleep -Milliseconds 700
    $r = New-Object System.Drawing.Rectangle
    [W.U]::GetWindowRect($handle, [ref]$r) | Out-Null
    # GetWindowRect gives right and bottom where Rectangle has width and height.
    $b = New-Object System.Drawing.Bitmap ($r.Width - $r.X), ($r.Height - $r.Y)
    $g = [System.Drawing.Graphics]::FromImage($b)
    $g.CopyFromScreen($r.X, $r.Y, 0, 0, $b.Size)
    $b.Save((Join-Path (Resolve-Path $To) "$name.png"))
}
Save-Picture "1-welcome"
Save-Picture "2-welcome-later"
foreach ($page in "3-beta", "4-tasks", "5-ready") {
    [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
    Save-Picture $page
}
# Install, and the last page.
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
Start-Sleep -Milliseconds 400
Save-Picture "6-installing"
Start-Sleep 25
Save-Picture "7-finished"
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
Get-ChildItem $To
