[CmdletBinding()]
param(
    [switch]$RemoveUserData
)

$ErrorActionPreference = 'Stop'
$installDir = $PSScriptRoot
$target = Join-Path $installDir 'ff-term.exe'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FFTerm'
$appPathKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\ff-term.exe'

$running = Get-Process -Name 'ff-term' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -eq $target } catch { $false }
}
if ($running) {
    throw 'FF Term 正在运行。请先退出 FF Term，再卸载。'
}

$shortcuts = @(
    (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\FF Term.lnk')
)
$desktop = [Environment]::GetFolderPath('Desktop')
if (-not [string]::IsNullOrWhiteSpace($desktop)) {
    $shortcuts += (Join-Path $desktop 'FF Term.lnk')
}
foreach ($shortcut in $shortcuts) {
    if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut -Force }
}
Remove-Item -Path $uninstallKey -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -Path $appPathKey -Recurse -Force -ErrorAction SilentlyContinue

if ($RemoveUserData) {
    $dataDir = Join-Path $env:APPDATA 'ff-term'
    if (Test-Path -LiteralPath $dataDir) { Remove-Item -LiteralPath $dataDir -Recurse -Force }
}

# Remove the executable and docs now. The script itself may still be open, so
# let a short-lived helper remove the remaining files and the directory.
foreach ($file in @($target, (Join-Path $installDir 'README.md'))) {
    if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
}
$escapedDir = $installDir.Replace("'", "''")
$helper = "Start-Sleep -Milliseconds 600; Remove-Item -LiteralPath '$escapedDir' -Recurse -Force -ErrorAction SilentlyContinue"
Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile', '-WindowStyle', 'Hidden', '-Command', $helper) -WindowStyle Hidden | Out-Null
'FF Term 已卸载（用户设备配置保留在 %APPDATA%\ff-term，除非指定了 -RemoveUserData）。'
