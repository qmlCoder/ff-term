[CmdletBinding()]
param(
    [string]$SourceExe = (Join-Path $PSScriptRoot '..\target\release\ff-term.exe'),
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\FF Term'),
    [switch]$NoDesktopShortcut,
    [switch]$NoLaunch
)

$ErrorActionPreference = 'Stop'

$source = (Resolve-Path -LiteralPath $SourceExe).Path
if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
    throw "找不到要安装的程序：$source。请先运行 cargo build --release。"
}
$InstallDir = [System.IO.Path]::GetFullPath($InstallDir)
$target = Join-Path $InstallDir 'ff-term.exe'

# Copying over a running executable fails on Windows; fail with a clear message
# instead of leaving a half-installed shortcut.
$running = Get-Process -Name 'ff-term' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -eq $target } catch { $false }
}
if ($running) {
    throw 'FF Term 正在运行。请先退出 FF Term，再重新运行安装脚本。'
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
if ($source -ne $target) {
    Copy-Item -LiteralPath $source -Destination $target -Force
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'uninstall.ps1') -Destination (Join-Path $InstallDir 'uninstall.ps1') -Force
if (Test-Path -LiteralPath (Join-Path $PSScriptRoot '..\README.md')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\README.md') -Destination (Join-Path $InstallDir 'README.md') -Force
}

$version = (Get-Item -LiteralPath $target).VersionInfo.ProductVersion
    if ([string]::IsNullOrWhiteSpace($version)) { $version = '0.1.6' }

$shell = New-Object -ComObject WScript.Shell
function New-FFTermShortcut {
    param([string]$Path)
    $parent = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    $shortcut = $shell.CreateShortcut($Path)
    $shortcut.TargetPath = $target
    $shortcut.WorkingDirectory = $InstallDir
    $shortcut.Description = 'FF Term - 终端与 SSH 设备管理器'
    $shortcut.IconLocation = "$target,0"
    $shortcut.Save()
}

$startMenuShortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\FF Term.lnk'
New-FFTermShortcut -Path $startMenuShortcut

$desktopShortcut = $null
if (-not $NoDesktopShortcut) {
    $desktop = [Environment]::GetFolderPath('Desktop')
    if (-not [string]::IsNullOrWhiteSpace($desktop)) {
        $desktopShortcut = Join-Path $desktop 'FF Term.lnk'
        New-FFTermShortcut -Path $desktopShortcut
    }
}

# Make `Win+R -> ff-term` and "Open with" style discovery work without admin.
$appPathKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\ff-term.exe'
New-Item -Path $appPathKey -Force | Out-Null
Set-Item -Path $appPathKey -Value $target
New-ItemProperty -Path $appPathKey -Name 'Path' -Value $InstallDir -PropertyType String -Force | Out-Null

# Register in Settings > Apps so the app can be uninstalled like any other.
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FFTerm'
New-Item -Path $uninstallKey -Force | Out-Null
$uninstaller = Join-Path $InstallDir 'uninstall.ps1'
$uninstallCommand = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f $uninstaller
$uninstallProps = @{
    DisplayName = 'FF Term'
    DisplayVersion = $version
    Publisher = 'FF Apps'
    DisplayIcon = "$target,0"
    InstallLocation = $InstallDir
    UninstallString = $uninstallCommand
    QuietUninstallString = $uninstallCommand
}
foreach ($name in $uninstallProps.Keys) {
    New-ItemProperty -Path $uninstallKey -Name $name -Value $uninstallProps[$name] -PropertyType String -Force | Out-Null
}
foreach ($name in @('NoModify', 'NoRepair', 'EstimatedSize')) {
    $value = if ($name -eq 'EstimatedSize') {
        [int][Math]::Ceiling((Get-Item -LiteralPath $target).Length / 1KB)
    } else {
        1
    }
    New-ItemProperty -Path $uninstallKey -Name $name -Value $value -PropertyType DWord -Force | Out-Null
}

if (-not $NoLaunch) {
    Start-Process -FilePath $target -WorkingDirectory $InstallDir | Out-Null
}

[pscustomobject]@{
    Installed = $target
    Version = $version
    StartMenu = $startMenuShortcut
    Desktop = $desktopShortcut
    Uninstall = $uninstallCommand
    Launched = (-not $NoLaunch)
}
