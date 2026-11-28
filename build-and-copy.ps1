#!/usr/bin/env pwsh
<#
.SYNOPSIS
Builds the Rust native layer and copies the library into the configured projects.

.DESCRIPTION
The targets come from a JSON config file, so this script contains no project paths or names.

Create build-and-copy.config.json (git-ignored) from build-and-copy.config.example.json:

    {
      "libsDirectory": "Libs",
      "targets": [
        { "name": "MyApp", "path": "../MyApp/MyApp" }
      ]
    }

Each target gets the library for this operating system, under the name Photino.NET loads:

    <target>/<libsDirectory>/Photino.Native.dll    (Windows)
    <target>/<libsDirectory>/Photino.Native.so     (Linux)
    <target>/<libsDirectory>/Photino.Native.dylib  (macOS)

.PARAMETER Config
Config file. Defaults to build-and-copy.config.json next to this script.

.PARAMETER Debug
Build the debug profile instead of release.

.EXAMPLE
pwsh ./build-and-copy.ps1

.EXAMPLE
pwsh ./build-and-copy.ps1 -Debug -Config ./my-targets.json
#>
param(
    [string]$Config = (Join-Path $PSScriptRoot 'build-and-copy.config.json'),
    [switch]$Debug
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Config)) {
    throw "Config not found: $Config. Copy build-and-copy.config.example.json to build-and-copy.config.json and edit it."
}

$settings = Get-Content $Config -Raw | ConvertFrom-Json
$libsDefault = if ($settings.libsDirectory) { $settings.libsDirectory } else { 'Libs' }

$onWindows = [Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [Runtime.InteropServices.OSPlatform]::Windows)
$onMacOS = [Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [Runtime.InteropServices.OSPlatform]::OSX)

$built = if ($onWindows) { 'photino_native.dll' }
         elseif ($onMacOS) { 'libphotino_native.dylib' }
         else { 'libphotino_native.so' }

$deployed = if ($onWindows) { 'Photino.Native.dll' }
            elseif ($onMacOS) { 'Photino.Native.dylib' }
            else { 'Photino.Native.so' }

$buildProfile = if ($Debug) { 'debug' } else { 'release' }
$cargoArguments = if ($Debug) { @('build') } else { @('build', '--release') }

Write-Host "Building the native layer ($buildProfile)..." -ForegroundColor Cyan
Push-Location $PSScriptRoot
try { cargo @cargoArguments } finally { Pop-Location }
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$library = Join-Path $PSScriptRoot "target/$buildProfile/$built"
if (-not (Test-Path $library)) { throw "Library not found: $library" }

$sourceHash = (Get-FileHash $library -Algorithm SHA256).Hash

foreach ($target in $settings.targets) {
    $libs = if ($target.libsDirectory) { $target.libsDirectory } else { $libsDefault }

    # A target path in the config is relative to this repository, not to wherever the script was
    # started from, so running it from another folder does not silently find nothing.
    $app = [IO.Path]::GetFullPath($target.path, $PSScriptRoot)
    $directory = Join-Path $app $libs

    if (-not (Test-Path $app)) {
        Write-Warning "Skipping $($target.name): $app does not exist"
        continue
    }

    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    $destination = Join-Path $directory $deployed

    $currentHash = if (Test-Path $destination) { (Get-FileHash $destination -Algorithm SHA256).Hash } else { '' }
    if ($currentHash -eq $sourceHash) {
        Write-Host "Up to date: $destination" -ForegroundColor DarkGray
        continue
    }

    Copy-Item $library $destination -Force
    Write-Host "Copied to $destination" -ForegroundColor Green
}

Write-Host 'Done.' -ForegroundColor Green
