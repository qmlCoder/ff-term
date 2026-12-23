# Capture a top-level window with PrintWindow (no focus change, no screen grab).
# The flag 2 is PW_RENDERFULLCONTENT, which includes DirectComposition content.
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [Parameter(Mandatory = $true)][string]$Out,
    [switch]$ClientOnly
)

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class FFTermCapture {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT point);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@

$process = Get-Process -Id $ProcessId -ErrorAction Stop
$hwnd = $process.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) { throw "Process $ProcessId has no main window yet." }

$window = New-Object FFTermCapture+RECT
[FFTermCapture]::GetWindowRect($hwnd, [ref]$window) | Out-Null
$width = $window.Right - $window.Left
$height = $window.Bottom - $window.Top
if ($width -lt 200 -or $height -lt 200) { throw "Window is minimized or has unexpected bounds." }

$bitmap = New-Object System.Drawing.Bitmap $width, $height
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$hdc = $graphics.GetHdc()
$ok = [FFTermCapture]::PrintWindow($hwnd, $hdc, 2)
$graphics.ReleaseHdc($hdc)
$graphics.Dispose()
if (-not $ok) {
    $bitmap.Dispose()
    throw "PrintWindow failed."
}

if ($ClientOnly) {
    $client = New-Object FFTermCapture+RECT
    [FFTermCapture]::GetClientRect($hwnd, [ref]$client) | Out-Null
    $origin = New-Object FFTermCapture+POINT
    [FFTermCapture]::ClientToScreen($hwnd, [ref]$origin) | Out-Null
    $rect = New-Object System.Drawing.Rectangle `
        ($origin.X - $window.Left), ($origin.Y - $window.Top), `
        ($client.Right - $client.Left), ($client.Bottom - $client.Top)
    $crop = $bitmap.Clone($rect, $bitmap.PixelFormat)
    $crop.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
    $crop.Dispose()
} else {
    $bitmap.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
}
$bitmap.Dispose()
"Captured $Out (${width}x${height}, clientOnly=$ClientOnly)"
