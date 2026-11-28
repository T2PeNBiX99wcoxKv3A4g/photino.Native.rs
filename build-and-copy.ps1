#!/usr/bin/env pwsh
<#
.SYNOPSIS
Builds the Rust native layer and copies the libraries into the configured projects.

.DESCRIPTION
The targets come from a JSON config file, so this script contains no project paths or names.

Create build-and-copy.config.json (git-ignored) from build-and-copy.config.example.json:

    {
      "libsDirectory": "Libs",
      "targets": [
        { "name": "MyApp", "path": "../MyApp/MyApp" }
      ]
    }

Every target gets every platform's library that can be found here, under the name Photino.NET
loads:

    <target>/<libsDirectory>/Photino.Native.dll    (Windows)
    <target>/<libsDirectory>/Photino.Native.so     (Linux)
    <target>/<libsDirectory>/Photino.Native.dylib  (macOS)

A platform's library comes from the build just made here when it is this host, otherwise from a
cross build under target/<triple>/, and otherwise from the copy another target already carries.
That last source is what lets a library built on its own platform (or downloaded from CI) reach the
other checkouts: drop it into one target once and this script distributes it.

.PARAMETER Config
Config file. Defaults to build-and-copy.config.json next to this script.

.PARAMETER Debug
Build the debug profile instead of release.

.PARAMETER SkipBuild
Copy what is already under target/ instead of running cargo again.

.EXAMPLE
pwsh ./build-and-copy.ps1

.EXAMPLE
pwsh ./build-and-copy.ps1 -Debug -Config ./my-targets.json

.EXAMPLE
pwsh ./build-and-copy.ps1 -SkipBuild -WhatIf
#>
param(
    [string]$Config = (Join-Path $PSScriptRoot 'build-and-copy.config.json'),
    [switch]$Debug,
    [switch]$SkipBuild,
    [switch]$WhatIf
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

$hostPlatform = if ($onWindows) { 'Windows' } elseif ($onMacOS) { 'macOS' } else { 'Linux' }

# One entry per platform, with the name cargo gives the file and the name Photino.NET loads.
$platforms = @(
    [pscustomobject]@{ Name = 'Windows'; Built = 'photino_native.dll';      Deployed = 'Photino.Native.dll' }
    [pscustomobject]@{ Name = 'Linux';   Built = 'libphotino_native.so';    Deployed = 'Photino.Native.so' }
    [pscustomobject]@{ Name = 'macOS';   Built = 'libphotino_native.dylib'; Deployed = 'Photino.Native.dylib' }
)

$buildProfile = if ($Debug) { 'debug' } else { 'release' }
$cargoArguments = if ($Debug) { @('build') } else { @('build', '--release') }

if (-not $SkipBuild) {
    Write-Host "Building the native layer ($buildProfile)..." -ForegroundColor Cyan
    Push-Location $PSScriptRoot
    try { cargo @cargoArguments } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}

# The targets are resolved first: the libraries another target already carries are one of the
# places a platform's file can come from.
$targets = foreach ($target in $settings.targets) {
    $libs = if ($target.libsDirectory) { $target.libsDirectory } else { $libsDefault }

    # A target path in the config is relative to this repository, not to wherever the script was
    # started from, so running it from another folder does not silently find nothing.
    $app = [IO.Path]::GetFullPath($target.path, $PSScriptRoot)

    if (-not (Test-Path $app)) {
        Write-Warning "Skipping $($target.name): $app does not exist"
        continue
    }

    [pscustomobject]@{ Name = $target.name; Directory = (Join-Path $app $libs) }
}

$missing = @()

foreach ($platform in $platforms) {
    $source = $null

    # What was just built always wins for this host: it is the only source guaranteed to match the
    # working tree, and a copy made a minute ago must not shadow it.
    if ($platform.Name -eq $hostPlatform) {
        $hostLibrary = Join-Path $PSScriptRoot "target/$buildProfile/$($platform.Built)"
        if (-not (Test-Path $hostLibrary)) { throw "Library not found: $hostLibrary" }
        $source = $hostLibrary
    }
    else {
        $candidates = [System.Collections.Generic.List[string]]::new()

        # A cross build for another platform, such as a Linux .so made on a Windows host.
        $targetRoot = Join-Path $PSScriptRoot 'target'
        if (Test-Path $targetRoot) {
            foreach ($triple in Get-ChildItem -Path $targetRoot -Directory) {
                $cross = Join-Path $triple.FullName "$buildProfile/$($platform.Built)"
                if (Test-Path $cross) { $candidates.Add($cross) }
            }
        }

        # A copy another target already carries, which is how a library built on its own platform, or
        # downloaded from CI, is shared with the rest.
        foreach ($target in $targets) {
            $existing = Join-Path $target.Directory $platform.Deployed
            if (Test-Path $existing) { $candidates.Add($existing) }
        }

        if ($candidates.Count -eq 0) {
            Write-Warning "No $($platform.Name) library to copy: build it on that platform, or put $($platform.Deployed) in one target's $libsDefault folder."
            $missing += $platform.Name
            continue
        }

        # The newest file is the most recently built or placed one; identical copies tie harmlessly.
        $source = $candidates |
            Sort-Object { (Get-Item -LiteralPath $_).LastWriteTimeUtc } -Descending |
            Select-Object -First 1
    }

    $sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash

    foreach ($target in $targets) {
        New-Item -ItemType Directory -Force -Path $target.Directory | Out-Null
        $destination = Join-Path $target.Directory $platform.Deployed

        $currentHash = if (Test-Path -LiteralPath $destination) {
            (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
        } else { '' }

        if ($currentHash -eq $sourceHash) {
            Write-Host "Up to date: $destination" -ForegroundColor DarkGray
            continue
        }

        if ($WhatIf) {
            Write-Host "Would copy $($platform.Name) to $destination (from $source)" -ForegroundColor DarkGray
            continue
        }

        Copy-Item -LiteralPath $source -Destination $destination -Force
        Write-Host "Copied $($platform.Name) to $destination" -ForegroundColor Green
    }
}

if ($missing.Count -gt 0) {
    Write-Host "Missing platforms: $($missing -join ', ')" -ForegroundColor Yellow
}

Write-Host 'Done.' -ForegroundColor Green
