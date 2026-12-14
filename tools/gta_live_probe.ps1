# OBSERVATION-ONLY TOOL — `status` is safe, `capture`/`key` are NOT.
#
# The running GTA V process is treated as observation-only: it must never
# receive input, must never have its focus changed, and its assets must never be
# read or extracted. Sampling its counters is fine; driving it is not.
#
#   status   read-only: queries the pid, window handle, rect, CPU time and
#            working set with Get-Process and GetWindowRect, then exits before
#            any ShowWindow/SetForegroundWindow/keybd_event call. Always allowed.
#   capture  INTERACTIVE: restores the window, calls SetForegroundWindow and
#            screen-captures the desktop. It steals focus from whatever the
#            human is doing, so it is refused unless -AllowInteractive is given.
#   key      INTERACTIVE: the same focus theft PLUS a keybd_event keystroke
#            injected into the game. Refused unless -AllowInteractive is given.
#
# Only pass -AllowInteractive when a human has explicitly sanctioned driving the
# game (it is a deliberate, visible exception to the observation-only rule). A
# bare `capture`/`key` exits with an error and touches nothing.
#
# The game may be running minimized in the background. An interactive action
# restores it for the duration of that action only and minimizes it again, so
# the desktop is left as it was found.
#
# Examples:
#   powershell -File tools/gta_live_probe.ps1 status
#   powershell -File tools/gta_live_probe.ps1 capture -AllowInteractive -Out .rea-analysis/gta.png
#   powershell -File tools/gta_live_probe.ps1 key -AllowInteractive -Key ESC -CaptureAfter
#
# Notes:
#  - Captures use CopyFromScreen, so the game must be foreground and not in an
#    exclusive-fullscreen mode that bypasses desktop composition.
#  - No game files are modified or read; the probe only observes the window or,
#    when explicitly allowed, sends input.

[CmdletBinding()]
param(
    [ValidateSet('status', 'capture', 'key')]
    [string]$Action = 'status',
    [string]$Out = '.rea-analysis\gta_live.png',
    [string]$Key = 'ESC',
    [int]$WaitMs = 2000,
    [switch]$CaptureAfter,
    [switch]$AllowInteractive
)

$ErrorActionPreference = 'Stop'

# Refuse the interactive actions up front — before any Win32 type registration,
# process lookup or window call — because `capture`/`key` restore the window,
# take foreground focus and (for `key`) inject input, which the observation-only
# rule forbids by default. `status` never enters this branch, so its behaviour
# is byte-for-byte unchanged.
if ($Action -ne 'status' -and -not $AllowInteractive) {
    $danger = if ($Action -eq 'key') {
        'and injects a keystroke into the game'
    } else {
        'and screen-captures the desktop'
    }
    throw ("The '{0}' action is interactive: it restores the GTA V window and takes foreground focus {1}. " +
        'The running game is observation-only, so this is refused by default. ' +
        "Use 'status' for a read-only probe, or pass -AllowInteractive when a human has explicitly " +
        'sanctioned driving the game.') -f $Action, $danger
}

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
