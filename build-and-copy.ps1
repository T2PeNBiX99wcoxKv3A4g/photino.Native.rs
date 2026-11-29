#!/usr/bin/env pwsh
<#
.SYNOPSIS
Downloads the released native libraries and copies them into the configured projects.

.DESCRIPTION
The GitHub release is the source: the release workflow builds Photino.Native.dll (Windows), .so
(Linux) and .dylib (macOS) for every tag, so a checkout needs neither a Rust toolchain nor a local
build. The files are fetched first and copied afterwards, which keeps every target on one release.

The targets come from a JSON config file, so this script contains no project paths or names.

Create build-and-copy.config.json (git-ignored) from build-and-copy.config.example.json:

    {
      "libsDirectory": "Libs",
      "targets": [
        { "name": "MyApp", "path": "../MyApp/MyApp" }
      ]
    }

Every target gets every platform's library, under the name Photino.NET loads:

    <target>/<libsDirectory>/Photino.Native.dll    (Windows)
    <target>/<libsDirectory>/Photino.Native.so     (Linux)
    <target>/<libsDirectory>/Photino.Native.dylib  (macOS)

.PARAMETER Config
Config file. Defaults to build-and-copy.config.json next to this script.

.PARAMETER Tag
Release to take the libraries from. Defaults to the latest release.

.PARAMETER Repository
owner/repo that publishes the release. Defaults to the origin remote of this checkout.

.PARAMETER CacheDirectory
Where the downloaded files are kept between runs. Defaults to .cache/release/<tag>.

.PARAMETER SkipDownload
Copy what is already in the cache directory instead of downloading it again.

.PARAMETER Build
Build the host platform's library from this checkout instead of downloading it, for changes that
are not released yet. The other two platforms still come from the release.

.PARAMETER Debug
Build the debug profile instead of release. Only meaningful with -Build.

.PARAMETER WhatIf
Show what would be fetched and copied without writing anything.

.EXAMPLE
pwsh ./build-and-copy.ps1

.EXAMPLE
pwsh ./build-and-copy.ps1 -Tag v0.1.1

.EXAMPLE
pwsh ./build-and-copy.ps1 -Build

.EXAMPLE
pwsh ./build-and-copy.ps1 -SkipDownload -WhatIf
#>
param(
    [string]$Config = (Join-Path $PSScriptRoot 'build-and-copy.config.json'),
    [string]$Tag = 'latest',
    [string]$Repository = '',
    [string]$CacheDirectory = '',
    [switch]$SkipDownload,
    [switch]$Build,
    [switch]$Debug,
    [switch]$WhatIf
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Config)) {
    throw "Config not found: $Config. Copy build-and-copy.config.example.json to build-and-copy.config.json and edit it."
}

if (-not $Repository) {
    $origin = $null
    try { $origin = git -C $PSScriptRoot remote get-url origin 2>$null } catch { }

    if ($origin -match 'github\.com[:/]+(?<owner>[^/]+)/(?<repo>[^/]+?)(?:\.git)?/?$') {
        $Repository = "$($Matches.owner)/$($Matches.repo)"
    }
    else {
        throw 'Could not work out the repository from the origin remote. Pass -Repository owner/repo.'
    }
}

if (-not $CacheDirectory) {
    $CacheDirectory = Join-Path $PSScriptRoot ".cache/release/$Tag"
}

$settings = Get-Content $Config -Raw | ConvertFrom-Json
$libsDefault = if ($settings.libsDirectory) { $settings.libsDirectory } else { 'Libs' }

$onWindows = [Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [Runtime.InteropServices.OSPlatform]::Windows)
$onMacOS = [Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [Runtime.InteropServices.OSPlatform]::OSX)

$hostPlatform = if ($onWindows) { 'Windows' } elseif ($onMacOS) { 'macOS' } else { 'Linux' }

# One entry per platform: the file cargo builds, and the name the release and Photino.NET use.
$platforms = @(
    [pscustomobject]@{ Name = 'Windows'; Built = 'photino_native.dll';      Deployed = 'Photino.Native.dll' }
    [pscustomobject]@{ Name = 'Linux';   Built = 'libphotino_native.so';    Deployed = 'Photino.Native.so' }
    [pscustomobject]@{ Name = 'macOS';   Built = 'libphotino_native.dylib'; Deployed = 'Photino.Native.dylib' }
)

# The targets are resolved first, so a broken config fails before anything is fetched.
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

if ($Build) {
    $profile = if ($Debug) { 'debug' } else { 'release' }
    $cargoArguments = if ($Debug) { @('build') } else { @('build', '--release') }

    Write-Host "Building the native layer ($profile)..." -ForegroundColor Cyan
    Push-Location $PSScriptRoot
    try { cargo @cargoArguments } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}

if (-not (Test-Path $CacheDirectory) -and -not $WhatIf) {
    New-Item -ItemType Directory -Force -Path $CacheDirectory | Out-Null
}

$releaseBase = if ($Tag -eq 'latest') {
    "https://github.com/$Repository/releases/latest/download"
}
else {
    "https://github.com/$Repository/releases/download/$Tag"
}

# Phase one: get every platform's file. A local build wins for the host, the release supplies the
# rest, and -SkipDownload reuses whatever the cache already holds.
$sources = @{}
$missing = @()

foreach ($platform in $platforms) {
    if ($Build -and $platform.Name -eq $hostPlatform) {
        $built = Join-Path $PSScriptRoot "target/$profile/$($platform.Built)"

        if (-not (Test-Path $built)) { throw "Library not found: $built" }

        $sources[$platform.Name] = $built
        continue
    }

    $cached = Join-Path $CacheDirectory $platform.Deployed

    if (-not $SkipDownload -and -not (Test-Path $cached)) {
        if ($WhatIf) {
            Write-Host "Would fetch $($platform.Deployed) from $Repository ($Tag)" -ForegroundColor DarkGray
            continue
        }

        Write-Host "Fetching $($platform.Deployed) from $Repository ($Tag)..." -ForegroundColor Cyan

        try {
            Invoke-WebRequest -Uri "$releaseBase/$($platform.Deployed)" -OutFile $cached -UseBasicParsing
        }
        catch {
            Remove-Item -LiteralPath $cached -Force -ErrorAction SilentlyContinue
            Write-Warning "No $($platform.Name) library in that release: $releaseBase/$($platform.Deployed)"
            $missing += $platform.Name
            continue
        }
    }

    if (-not (Test-Path $cached)) {
        Write-Warning "No $($platform.Name) library in $CacheDirectory"
        $missing += $platform.Name
        continue
    }

    $sources[$platform.Name] = $cached
}

# Phase two: give every target the same files.
foreach ($platform in $platforms) {
    if (-not $sources.ContainsKey($platform.Name)) { continue }

    $source = $sources[$platform.Name]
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
