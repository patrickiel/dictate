$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $projectRoot 'scripts\build.ps1')
$testRoot = Join-Path $projectRoot ('target\build-check-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $testRoot -Force | Out-Null
$state = Join-Path $testRoot 'version'
if ((Get-NextBuildVersion $state '0.1.0') -ne '0.1.1') { throw 'Wrong initial version.' }
if ((Get-NextBuildVersion $state '0.1.0') -ne '0.1.2') { throw 'Repeated builds must increment.' }
if ((Get-NextBuildVersion $state '0.2.0') -ne '0.2.1') { throw 'New package minor version must be respected.' }
Set-Content -LiteralPath $state -Value '0.2.65535'
$rejected = $false
try { Get-NextBuildVersion $state '0.2.0' } catch { $rejected = $_.Exception.Message -like '*exhausted*' }
if (-not $rejected) { throw 'Invalid Windows resource versions must be rejected.' }
Write-Host 'PASS: successive versions, package-version changes, overflow rejection.'

# Test termination order without touching actual running applications.
$script:Stops = [Collections.Generic.List[int]]::new()
$script:Waits = [Collections.Generic.List[int]]::new()
$script:FakeApp = [pscustomobject]@{Id=2147483646}
$script:FakeEngine = [pscustomobject]@{Id=2147483645}
foreach ($process in @($script:FakeApp, $script:FakeEngine)) {
    $process | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { $script:Waits.Add($this.Id); return $false }
}
function Get-Process {
    param([string]$Name)
    if ($Name -eq 'dictate') { return $script:FakeApp }
    if ($Name -eq 'dictate-engine') { return $script:FakeEngine }
    throw "Unexpected process name: $Name"
}
function Stop-Process { param([int]$Id, [switch]$Force) $script:Stops.Add($Id) }
Stop-DictateProcesses
if (($script:Stops -join ',') -ne '2147483646,2147483645') { throw 'Must stop the app before engines.' }
if (($script:Waits -join ',') -ne '2147483646,2147483645') { throw 'Must wait for stopped processes before replacing executables.' }
Write-Host 'PASS: running app/engine termination order and exit waits.'

$script = Get-Content -LiteralPath (Join-Path $projectRoot 'scripts\installer.iss') -Raw
if ($script -match 'Source:.*(models|\.dll|config|dist\\\*)') { throw 'Installer must exclude downloaded resources and settings.' }
Write-Host 'PASS: explicit app-only payload.'

# Create and inspect a real ZIP with private settings and cached resources nearby.
$portableDist = Join-Path $testRoot 'portable dist'
New-Item -ItemType Directory -Path (Join-Path $portableDist 'models') -Force | Out-Null
foreach ($name in @('dictate.exe', 'dictate-engine.exe', 'MODEL-NOTICE.txt', 'version.txt')) {
    Set-Content -LiteralPath (Join-Path $portableDist $name) -Value "test $name"
}
Set-Content -LiteralPath (Join-Path $portableDist 'config.json') -Value 'private settings'
Set-Content -LiteralPath (Join-Path $portableDist 'runtime.dll') -Value 'cached runtime'
Set-Content -LiteralPath (Join-Path $portableDist 'models\model.bin') -Value 'cached model'
$portableArchive = Join-Path $testRoot 'portable releases\Dictate test Portable.zip'
New-PortableArchive $portableDist $portableArchive
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($portableArchive)
try {
    $expected = @('dictate-engine.exe', 'dictate.exe', 'MODEL-NOTICE.txt', 'version.txt') | Sort-Object
    $actual = @($archive.Entries | ForEach-Object { $_.FullName }) | Sort-Object
    if (($actual -join ',') -ne ($expected -join ',')) { throw 'Portable ZIP must contain only app files at its root.' }
    foreach ($entry in $archive.Entries) {
        $source = Join-Path $portableDist $entry.FullName
        $reader = [IO.StreamReader]::new($entry.Open())
        try {
            if ($reader.ReadToEnd() -cne (Get-Content -LiteralPath $source -Raw)) { throw "Incorrect portable ZIP contents: $($entry.FullName)" }
        } finally { $reader.Dispose() }
    }
} finally { $archive.Dispose() }
if ((Get-Content -LiteralPath (Join-Path $portableDist 'config.json') -Raw).Trim() -ne 'private settings') { throw 'Packaging must preserve local settings.' }
Write-Host 'PASS: real portable ZIP contents and exclusion of private settings and cached resources.'
