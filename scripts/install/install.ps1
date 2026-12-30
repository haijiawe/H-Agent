#!/usr/bin/env pwsh
# Install `h-agent.exe` into a directory on your PATH from a local file or an
# http(s) release artifact.
#
#   pwsh scripts/install/install.ps1                      # copy target/release/h-agent.exe
#   pwsh scripts/install/install.ps1 -Source bin\h-agent.exe
#   pwsh scripts/install/install.ps1 -Url https://example/h-agent-windows-amd64.exe -Sha256 <hex>
#   pwsh scripts/install/install.ps1 -Version latest      # resolve tag + SHA256SUMS from GitHub
#   pwsh scripts/install/install.ps1 -Version v1.2.3
#   pwsh scripts/install/install.ps1 -Version latest -Proxy http://127.0.0.1:7890
#   pwsh scripts/install/install.ps1 -AddToPath           # also edit the user PATH
#
# -Url requires -Sha256 (64 hex characters) and verifies the download before
# touching the install prefix. -Version resolves the tag (or "latest" via the
# releases API), fetches SHA256SUMS for the Windows asset and verifies it.
# -Source, -Url and -Version are mutually exclusive. -Proxy sets an explicit
# http(s) proxy for all release API/checksum/asset requests; without it the
# system proxy settings apply.
#
# Exits 0 when the installed copy answers `--version`, 1 otherwise. Every step
# is idempotent: running it twice replaces the binary and touches PATH once.

[CmdletBinding()]
param(
    [string]$Source = "",
    [string]$Url = "",
    [string]$Version = "",
    [string]$Sha256 = "",
    [string]$Prefix = "",
    [string]$Proxy = "",
    [switch]$AddToPath,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

if ($Proxy -and $Proxy -notmatch '^(?i)https?://') {
    throw "-Proxy must be an http:// or https:// URL"
}
$webArgs = @{ UseBasicParsing = $true }
if ($Proxy) {
    $webArgs.Proxy = $Proxy
}

if ($Source -and $Url) {
    throw "pass either -Source or -Url, not both"
}
if ($Version -and ($Source -or $Url)) {
    throw "pass either -Source, -Url or -Version, not more than one"
}
if ($Version) {
    $versionArg = $Version.Trim()
    $apiBase = if ($env:H_AGENT_INSTALL_API_BASE) { $env:H_AGENT_INSTALL_API_BASE.TrimEnd("/") } else { "https://api.github.com/repos/haijiawe/H-Agent" }
    $releaseBase = if ($env:H_AGENT_INSTALL_RELEASE_BASE) { $env:H_AGENT_INSTALL_RELEASE_BASE.TrimEnd("/") } else { "https://github.com/haijiawe/H-Agent/releases" }
    $headers = @{ "User-Agent" = "h-agent-install" }
    if ($versionArg -eq "latest") {
        $latestUrl = "$apiBase/releases/latest"
        try {
            $latest = Invoke-RestMethod -Uri $latestUrl -Headers $headers @webArgs
        } catch {
            throw "could not resolve latest release from ${latestUrl}: $($_.Exception.Message)"
        }
        $versionArg = [string]$latest.tag_name
    }
    if ($versionArg -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]*$') {
        throw "release tag '$versionArg' is not a valid tag name"
    }
    $asset = "h-agent-windows-amd64.exe"
    $checksumUrl = "$releaseBase/download/$versionArg/SHA256SUMS"
    try {
        $checksumText = (Invoke-WebRequest -Uri $checksumUrl -Headers $headers @webArgs).Content
        if ($checksumText -is [byte[]]) {
            $checksumText = [System.Text.Encoding]::UTF8.GetString($checksumText)
        }
    } catch {
        throw "could not fetch ${checksumUrl}: $($_.Exception.Message)"
    }
    $resolvedHash = ""
    foreach ($row in ($checksumText -split "`r?`n")) {
        if ($row.Trim() -match '^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$' -and $Matches[2] -eq $asset) {
            $resolvedHash = $Matches[1].ToLowerInvariant()
            break
        }
    }
    if (-not $resolvedHash) {
        throw "no SHA-256 entry for $asset in $checksumUrl"
    }
    $Url = "$releaseBase/download/$versionArg/$asset"
    $Sha256 = $resolvedHash
    Write-Host "release: $versionArg"
}
$downloadPath = ""
$downloaded = $false
if ($Url) {
    if ($Url -notmatch '^(?i)https?://') {
        throw "-Url must be an http:// or https:// URL"
    }
    if (-not $Sha256) {
        throw "-Url requires -Sha256 <64 hex characters> so the download can be verified"
    }
    $expected = $Sha256.Trim().ToLowerInvariant()
    if ($expected -notmatch '^[0-9a-f]{64}$') {
        throw "-Sha256 must be 64 hex characters"
    }
    $downloadPath = Join-Path ([System.IO.Path]::GetTempPath()) ("h-agent-install-" + [guid]::NewGuid().ToString("N") + ".exe")
    try {
        Invoke-WebRequest -Uri $Url -OutFile $downloadPath @webArgs
        $actual = (Get-FileHash -LiteralPath $downloadPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) {
            throw "SHA-256 mismatch for $Url (expected $expected, got $actual)"
        }
    } catch {
        if (Test-Path -LiteralPath $downloadPath) {
            Remove-Item -LiteralPath $downloadPath -Force
        }
        throw
    }
    $Source = $downloadPath
    $downloaded = $true
}

function Resolve-HAgentSource {
    param([string]$explicit)
    $candidates = @()
    if ($explicit) {
        $candidates += $explicit
    } else {
        $candidates += (Join-Path $PSScriptRoot "..\target\release\h-agent.exe")
        $candidates += (Join-Path $PSScriptRoot "..\bin\h-agent.exe")
    }
    foreach ($candidate in $candidates) {
        $full = [System.IO.Path]::GetFullPath($candidate)
        if (Test-Path -LiteralPath $full -PathType Leaf) {
            return $full
        }
    }
    throw "no h-agent.exe found; build one with 'cargo build --release' or pass -Source"
}

function Get-HAgentVersion {
    param([string]$binary)
    $output = & $binary --version 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "$binary --version exited $LASTEXITCODE"
    }
    $line = ($output | Select-Object -First 1).ToString()
    if (-not $line.StartsWith("h-agent ")) {
        throw "$binary does not look like h-agent: '$line'"
    }
    return $line
}

try {
$sourceFull = Resolve-HAgentSource -explicit $Source
$sourceVersion = Get-HAgentVersion -binary $sourceFull
Write-Host "source:  $sourceFull"
Write-Host "version: $sourceVersion"

if (-not $Prefix) {
    $Prefix = Join-Path $env:LOCALAPPDATA "h-agent\bin"
}
$prefixFull = [System.IO.Path]::GetFullPath($Prefix)
if (-not (Test-Path -LiteralPath $prefixFull -PathType Container)) {
    New-Item -ItemType Directory -Force -Path $prefixFull | Out-Null
}
$target = Join-Path $prefixFull "h-agent.exe"

# Replacing a running binary fails on Windows; say so instead of throwing an
# opaque access-denied from Copy-Item.
if ((Test-Path -LiteralPath $target) -and -not $Force) {
    try {
        $stream = [System.IO.File]::Open($target, "Open", "ReadWrite", "None")
        $stream.Dispose()
    } catch {
        throw "$target is in use (a running H-Agent?). Close it or pass -Force after stopping it."
    }
}

Copy-Item -LiteralPath $sourceFull -Destination $target -Force
$installedVersion = Get-HAgentVersion -binary $target
if ($installedVersion -ne $sourceVersion) {
    throw "installed copy reports '$installedVersion', expected '$sourceVersion'"
}
Write-Host "installed: $target"

$userPath = [System.Environment]::GetEnvironmentVariable("Path", "User")
$userEntries = @()
if ($userPath) { $userEntries = $userPath -split ";" | Where-Object { $_ } }
$inUserPath = $userEntries -contains $prefixFull
$inProcessPath = ($env:Path -split ";") -contains $prefixFull

if ($AddToPath -and -not $inUserPath) {
    $newPath = (@($userEntries) + $prefixFull) -join ";"
    [System.Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    Write-Host "path:      added $prefixFull to the user PATH (new shells only)"
} elseif ($inUserPath) {
    Write-Host "path:      $prefixFull is already on the user PATH"
} elseif (-not $inProcessPath) {
    Write-Host "path:      not on PATH; run again with -AddToPath, or add:"
    Write-Host "           $prefixFull"
}

Write-Host ""
Write-Host "next: h-agent doctor"
} finally {
    if ($downloaded -and (Test-Path -LiteralPath $downloadPath)) {
        Remove-Item -LiteralPath $downloadPath -Force
    }
}