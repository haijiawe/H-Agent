#!/usr/bin/env pwsh
# Install a built `h-agent.exe` into a directory on your PATH.
#
# This copies a binary you already have; it does not download anything. Run it
# after `cargo build --release` (or point -Source at a release artifact).
#
#   pwsh scripts/install/install.ps1                      # copy target/release/h-agent.exe
#   pwsh scripts/install/install.ps1 -Source bin\h-agent.exe
#   pwsh scripts/install/install.ps1 -AddToPath           # also edit the user PATH
#
# Exits 0 when the installed copy answers `--version`, 1 otherwise. Every step
# is idempotent: running it twice replaces the binary and touches PATH once.

[CmdletBinding()]
param(
    [string]$Source = "",
    [string]$Prefix = "",
    [switch]$AddToPath,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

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