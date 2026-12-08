# Builds the Windows release artifact into OUT_DIR:
#   mrvs-<version>-windows-x86_64.zip  mrvs.exe, mrvs-gui.exe and the BtbN GPL FFmpeg DLLs
#
# Usage: pwsh packaging/package-windows.ps1 OUT_DIR
# Needs: FFMPEG_DIR (an extracted BtbN win64 gpl-shared build, which the build links against),
# FFMPEG_RELEASE and FFMPEG_BUILD (its release tag and build name), all set by
# .github/actions/install-ffmpeg; cargo, cargo-about, python. The build goes to target\dist (its
# own RUSTFLAGS would otherwise rebuild target\release).
#Requires -Version 7.4
param([Parameter(Mandatory)][string]$OutDir)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
foreach ($var in 'FFMPEG_DIR', 'FFMPEG_RELEASE', 'FFMPEG_BUILD') {
    if (-not (Test-Path "env:$var")) { throw "set $var (see .github/actions/install-ffmpeg)" }
}

$root = Resolve-Path (Join-Path $PSScriptRoot '..')
Set-Location $root
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = Resolve-Path $OutDir
$target = Join-Path $root 'target\dist'
$work = Join-Path $target 'stage'
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory $work | Out-Null

$version = ((cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json).packages |
    Where-Object name -EQ 'mrvs-cli').version
Write-Host "MRVS $version"

# A static C runtime, so a clean Windows needs no Visual C++ redistributable. FFmpeg's DLLs bring
# their own (UCRT) and free what they allocate themselves.
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked --target-dir $target -p mrvs-cli -p mrvs-gui
Remove-Item env:RUSTFLAGS

$name = "mrvs-$version-windows-x86_64"
$tree = Join-Path $work $name
New-Item -ItemType Directory $tree | Out-Null
Copy-Item (Join-Path $target 'release\mrvs.exe'), (Join-Path $target 'release\mrvs-gui.exe') $tree
Copy-Item (Join-Path $env:FFMPEG_DIR 'bin\*.dll') $tree
Copy-Item LICENSE, README.md $tree
Copy-Item (Join-Path $env:FFMPEG_DIR 'LICENSE.txt') (Join-Path $tree 'FFMPEG-LICENSE.txt')
cargo about generate --workspace --locked -c about.toml packaging/about.hbs `
    -o (Join-Path $tree 'THIRD-PARTY-LICENSES.html')
python -I packaging/ffmpeg_notice.py --ffmpeg-dir $env:FFMPEG_DIR --release $env:FFMPEG_RELEASE `
    --build $env:FFMPEG_BUILD (Join-Path $tree 'FFMPEG.md')
Copy-Item -Recurse examples (Join-Path $tree 'examples')

$zip = Join-Path $OutDir "$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $tree -DestinationPath $zip
Get-Item $zip
