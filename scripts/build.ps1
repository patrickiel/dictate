param([switch]$Offline, [string]$CompilerPath)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot

# App files only: the model downloads on first launch, and dist can hold private settings.
function New-PortableArchive([string]$DistPath, [string]$ArchivePath) {
    $files = 'dictate.exe', 'dictate-engine.exe', 'MODEL-NOTICE.txt', 'version.txt' | ForEach-Object { Join-Path $DistPath $_ }
    New-Item -ItemType Directory -Path (Split-Path -Parent $ArchivePath) -Force | Out-Null
    # A module does not see this script's $ErrorActionPreference.
    Compress-Archive -LiteralPath $files -DestinationPath $ArchivePath -ErrorAction Stop
}

function Get-InstallerCompiler {
    if ($CompilerPath) {
        if (-not (Test-Path -LiteralPath $CompilerPath -PathType Leaf)) { throw "Compiler not found: $CompilerPath" }
        return $CompilerPath
    }
    $cached = Join-Path $projectRoot 'target\tools\inno\ISCC.exe'
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    foreach ($candidate in @($cached, "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 7\ISCC.exe")) {
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    if ($Offline) { throw 'Inno Setup is not cached. Run build.ps1 once online or supply -CompilerPath path\to\ISCC.exe.' }
    $tools = Join-Path $projectRoot 'target\tools'
    New-Item -ItemType Directory -Path $tools -Force | Out-Null
    $bootstrap = Join-Path $tools 'innosetup-6.7.3.exe'
    & curl.exe --fail --location --retry 3 --connect-timeout 30 --output $bootstrap 'https://github.com/jrsoftware/issrc/releases/download/is-6_7_3/innosetup-6.7.3.exe'
    if ($LASTEXITCODE -ne 0) { throw 'Cannot download Inno Setup. Install it separately or supply -CompilerPath.' }
    if ((Get-FileHash -LiteralPath $bootstrap -Algorithm SHA256).Hash -ne '9c73c3bae7ed48d44112a0f48e66742c00090bdb5bef71d9d3c056c66e97b732') { throw 'Inno Setup checksum mismatch.' }
    $process = Start-Process -FilePath $bootstrap -ArgumentList @('/PORTABLE=1', '/CURRENTUSER', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', ('/DIR="' + (Join-Path $tools 'inno') + '"')) -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $cached)) { throw 'Cannot prepare the portable Inno Setup compiler.' }
    return $cached
}

function Get-NextBuildVersion([string]$StatePath, [string]$PackageVersion) {
    $base = [version]$PackageVersion
    $previous = $base
    if (Test-Path -LiteralPath $StatePath) { $previous = [version](Get-Content -LiteralPath $StatePath -Raw).Trim() }
    $patch = $base.Build + 1
    if ($previous.Major -eq $base.Major -and $previous.Minor -eq $base.Minor) { $patch = [Math]::Max($patch, $previous.Build + 1) }
    if ($patch -gt 65535) { throw 'Build version exhausted; increase the package minor version.' }
    $version = '{0}.{1}.{2}' -f $base.Major, $base.Minor, $patch
    Set-Content -LiteralPath $StatePath -Value $version -Encoding ASCII
    return $version
}

function Invoke-CargoBuild([string]$Manifest) {
    $cargoArgs = @('build', '--release', '--locked', '--manifest-path', $Manifest, '--target-dir', (Join-Path (Split-Path -Parent $Manifest) 'target'))
    if ($Offline) { $cargoArgs += '--offline' }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed for $Manifest" }
}

function Stop-DictateProcesses {
    $apps = @(Get-Process -Name dictate -ErrorAction SilentlyContinue)
    if ($apps.Count -gt 0 -and -not ('DictateBuild.Windows' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace DictateBuild {
    public static class Windows {
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        public static extern IntPtr FindWindow(string className, string title);
        [DllImport("user32.dll")]
        public static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);
        [DllImport("user32.dll")]
        public static extern bool PostMessage(IntPtr window, uint message, IntPtr wp, IntPtr lp);
    }
}
'@
    }
    foreach ($app in $apps) {
        Write-Host "Stopping Dictate (PID $($app.Id))..."
        # Use the tray's Quit action first to restore playback mute and cancel downloads.
        $window = [DictateBuild.Windows]::FindWindow('MinimalLocalDictate', [NullString]::Value)
        [uint32]$windowProcessId = 0
        [void][DictateBuild.Windows]::GetWindowThreadProcessId($window, [ref]$windowProcessId)
        if ($windowProcessId -eq $app.Id) {
            [void][DictateBuild.Windows]::PostMessage($window, 0x0111, [IntPtr]106, [IntPtr]::Zero)
            if ($app.WaitForExit(5000)) { continue }
        }
        Stop-Process -Id $app.Id -Force -ErrorAction Stop
        $app.WaitForExit()
    }
    Get-Process -Name dictate-engine -ErrorAction SilentlyContinue | ForEach-Object {
        Write-Host "Stopping engine (PID $($_.Id))..."
        Stop-Process -Id $_.Id -Force -ErrorAction Stop
        $_.WaitForExit()
    }
}

# Tests can load the helpers without starting a build.
if ($MyInvocation.InvocationName -eq '.') { return }
New-Item -ItemType Directory -Path (Join-Path $projectRoot 'target') -Force | Out-Null
try {
    $buildLock = [IO.File]::Open((Join-Path $projectRoot 'target\build.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    throw 'Another build is running. Wait for it to finish before starting a new build.'
}
$oldVersion = $env:DICTATE_BUILD_VERSION
try {
    Stop-DictateProcesses
    $compiler = Get-InstallerCompiler
    $manifest = Get-Content -LiteralPath (Join-Path $projectRoot 'Cargo.toml') -Raw
    $packageVersion = [regex]::Match($manifest, '(?m)^version\s*=\s*"([0-9.]+)"').Groups[1].Value
    # A release build gets its version from the tag.
    $version = $env:DICTATE_BUILD_VERSION
    if (-not $version) { $version = Get-NextBuildVersion (Join-Path $projectRoot '.build-version') $packageVersion }
    $env:DICTATE_BUILD_VERSION = $version
    Write-Host "Building Dictate $version..."
    Invoke-CargoBuild (Join-Path $projectRoot 'Cargo.toml')
    Invoke-CargoBuild (Join-Path $projectRoot 'engine\Cargo.toml')
    $distPath = Join-Path $projectRoot 'dist'
    New-Item -ItemType Directory -Path $distPath -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot 'target\release\dictate.exe') -Destination $distPath -Force
    Copy-Item -LiteralPath (Join-Path $projectRoot 'engine\target\release\dictate-engine.exe') -Destination $distPath -Force
    Copy-Item -LiteralPath (Join-Path $projectRoot 'MODEL-NOTICE.txt') -Destination $distPath -Force
    Set-Content -LiteralPath (Join-Path $distPath 'version.txt') -Value $version -Encoding ASCII
    & $compiler '/Qp' "/DBuildVersion=$version" "/DProjectRoot=$projectRoot" (Join-Path $projectRoot 'scripts\installer.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed.' }
    $installer = Join-Path $projectRoot "releases\Dictate-$version-Setup.exe"
    if (-not (Test-Path -LiteralPath $installer)) { throw "Installer was not created: $installer" }
    $portableArchive = Join-Path $projectRoot "releases\Dictate-$version-Portable.zip"
    New-PortableArchive $distPath $portableArchive
    Write-Host "Portable app: $distPath\dictate.exe"
    Write-Host "Portable ZIP: $portableArchive"
    Write-Host "Installer: $installer"
} finally {
    $env:DICTATE_BUILD_VERSION = $oldVersion
    $buildLock.Dispose()
}

