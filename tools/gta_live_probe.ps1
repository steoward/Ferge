# Observe or drive a running GTA V window from an agent session.
#
# The game may be running minimized in the background. This probe restores it
# only for the duration of an action, captures the screen or sends one key,
# and then minimizes it again so the desktop is left as it was found.
#
# Examples:
#   powershell -File tools/gta_live_probe.ps1 status
#   powershell -File tools/gta_live_probe.ps1 capture -Out .rea-analysis/gta.png
#   powershell -File tools/gta_live_probe.ps1 key -Key ESC -CaptureAfter
#
# Notes:
#  - Captures use CopyFromScreen, so the game must be foreground and not in an
#    exclusive-fullscreen mode that bypasses desktop composition.
#  - No game files are modified; this only observes the window or sends input.

[CmdletBinding()]
param(
    [ValidateSet('status', 'capture', 'key')]
    [string]$Action = 'status',
    [string]$Out = '.rea-analysis\gta_live.png',
    [string]$Key = 'ESC',
    [int]$WaitMs = 2000,
    [switch]$CaptureAfter
)

$ErrorActionPreference = 'Stop'

if (-not ('GtaWindow' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;

public class GtaWindow {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
}
'@
}

$SW_RESTORE = 9
$SW_MINIMIZE = 6
$KEYEVENTF_KEYUP = 2

$process = Get-Process GTA5 -ErrorAction SilentlyContinue
if (-not $process) {
    Write-Error 'GTA5.exe is not running.'
    exit 1
}
$hwnd = $process.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) {
    Write-Error 'GTA5 has no main window handle (still starting?).'
    exit 1
}

$rect = New-Object GtaWindow+RECT
[GtaWindow]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
$state = if ([GtaWindow]::IsIconic($hwnd)) { 'minimized' } else { 'visible' }
$size = "$($rect.Right - $rect.Left)x$($rect.Bottom - $rect.Top)"

if ($Action -eq 'status') {
    Write-Output "pid=$($process.Id) hwnd=$hwnd state=$state rect=$($rect.Left),$($rect.Top) $size cpu=$([math]::Round($process.CPU, 1))s ram=$([math]::Round($process.WorkingSet64 / 1MB))MB"
    exit 0
}

function Capture-Screen([string]$path) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $parent = Split-Path -Parent $path
    if ($parent) { New-Item -ItemType Directory -Force $parent | Out-Null }
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($bmp)
    $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $ext = [System.IO.Path]::GetExtension($path).ToLowerInvariant()
    $format = if ($ext -eq '.bmp') { [System.Drawing.Imaging.ImageFormat]::Bmp } else { [System.Drawing.Imaging.ImageFormat]::Png }
    $bmp.Save((Resolve-Path -LiteralPath $parent).Path + '\' + (Split-Path -Leaf $path), $format)
    $graphics.Dispose()
    $bmp.Dispose()
    Write-Output "captured $path ($($bounds.Width)x$($bounds.Height))"
}

function Get-VirtualKey([string]$name) {
    switch ($name.ToUpperInvariant()) {
        'ESC' { 0x1B }
        'ESCAPE' { 0x1B }
        'ENTER' { 0x0D }
        'SPACE' { 0x20 }
        'TAB' { 0x09 }
        'UP' { 0x26 }
        'DOWN' { 0x28 }
        'LEFT' { 0x25 }
        'RIGHT' { 0x27 }
        'W' { 0x57 }
        'A' { 0x41 }
        'S' { 0x53 }
        'D' { 0x44 }
        'F' { 0x46 }
        'E' { 0x45 }
        'R' { 0x52 }
        default {
            if ($name -match '^0x[0-9a-fA-F]+$') { [Convert]::ToByte($name.Substring(2), 16) }
            else { throw "unknown key '$name' (use a known name or 0xNN)" }
        }
    }
}

$restored = $false
try {
    if ([GtaWindow]::IsIconic($hwnd)) {
        [GtaWindow]::ShowWindow($hwnd, $SW_RESTORE) | Out-Null
        $restored = $true
    }
    [GtaWindow]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Milliseconds $WaitMs

    switch ($Action) {
        'capture' { Capture-Screen $Out }
        'key' {
            $vk = Get-VirtualKey $Key
            [GtaWindow]::keybd_event($vk, 0, 0, [UIntPtr]::Zero)
            Start-Sleep -Milliseconds 80
            [GtaWindow]::keybd_event($vk, 0, $KEYEVENTF_KEYUP, [UIntPtr]::Zero)
            Write-Output "sent key $Key (vk=$vk)"
            Start-Sleep -Milliseconds 500
            if ($CaptureAfter) { Capture-Screen $Out }
        }
    }
}
finally {
    if ($restored) {
        [GtaWindow]::ShowWindow($hwnd, $SW_MINIMIZE) | Out-Null
        Write-Output 'game minimized again'
    }
}
