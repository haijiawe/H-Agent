# check.ps1 — the same gate as `make check`, for hosts without GNU make.
#
# Why this file exists: this box has MSVC's nmake.exe but no GNU make, so
# `make check` cannot run here — and a gate that only exists in CI is a gate
# nobody runs while working. The order is deliberately identical to the
# Makefile's, so a green run here means the same thing a green CI run means.
#
# Usage:  pwsh -File check.ps1
#         pwsh -File check.ps1 -SkipLint      (during a rename refactor)
#         pwsh -File check.ps1 -Browser       (also run the real-browser gate)
#         pwsh -File check.ps1 -EvalGate      (also run the live eval regression gate)
#
# -Browser is opt-in because it needs Edge/Chrome. A missing browser is a
# failure, not a skip; see tests/browser/README.md.
#
# -EvalGate is opt-in because it needs a configured model and spends tokens.
# It deliberately is not part of `make check`; use it before a risky commit.

param(
    [switch]$SkipLint,
    [switch]$Browser,
    [switch]$EvalGate,
    [string]$EvalBaseline = '.agent-evolution/general-baseline.json',
    [string]$EvalHistory = '.agent-evolution/eval-history'
)

$ErrorActionPreference = 'Stop'
$failed = @()

# The target directory must sit on an all-ASCII path when this checkout does
# not: cl.exe encodes its command line in the ANSI code page, and a /Fo path
# under D:\魔改版Agent框架\... cannot be represented there (error D8050; the
# long version of the story is in .cargo/config.toml). The setting cannot live
# in the repository config because Linux treats "D:/..." as one path segment
# containing ':', so it is derived here from the checkout instead. An explicit
# CARGO_TARGET_DIR from the caller always wins.
if (-not $env:CARGO_TARGET_DIR) {
    $nonAscii = $false
    foreach ($ch in $PSScriptRoot.ToCharArray()) {
        if ([int]$ch -gt 127) { $nonAscii = $true; break }
    }
    if ($nonAscii) {
        $env:CARGO_TARGET_DIR = Join-Path $env:SystemDrive 'agent-evolution-target\agent-evolution'
        Write-Host "CARGO_TARGET_DIR=$env:CARGO_TARGET_DIR (the checkout path is not ASCII)" -ForegroundColor DarkGray
    }
}

function Step {
    param([string]$Name, [scriptblock]$Body)
    Write-Host ""
    Write-Host "== $Name " -NoNewline
    Write-Host ("=" * [Math]::Max(0, 60 - $Name.Length)) -ForegroundColor DarkGray
    $sw = [Diagnostics.Stopwatch]::StartNew()
    & $Body
    $code = $LASTEXITCODE
    $sw.Stop()
    if ($code -ne 0) {
        Write-Host "   FAILED ($($code)) after $([Math]::Round($sw.Elapsed.TotalSeconds,1))s" -ForegroundColor Red
        $script:failed += $Name
    } else {
        Write-Host "   ok ($([Math]::Round($sw.Elapsed.TotalSeconds,1))s)" -ForegroundColor Green
    }
}

# The browser gate is run once per installed Chromium. They are separate Steps
# so one browser's failure cannot be hidden by the other's screenshot, and a
# host missing either browser fails instead of silently grading only the one it
# happened to find.
function Find-Browser {
    param([string]$Vendor, [string]$Exe)
    foreach ($base in @($env:ProgramFiles, ${env:ProgramFiles(x86)}, $env:LOCALAPPDATA)) {
        if (-not $base) { continue }
        $candidate = Join-Path $base (Join-Path $Vendor (Join-Path 'Application' $Exe))
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    return $null
}

Step 'fmt'  { cargo fmt --all -- --check }
if (-not $SkipLint) {
    Step 'lint' { cargo clippy --workspace --all-targets --offline -- -D warnings }
}
Step 'doc' {
    $old = $env:RUSTDOCFLAGS
    try {
        $env:RUSTDOCFLAGS = '-D warnings'
        cargo doc --workspace --no-deps --offline
    } finally {
        $env:RUSTDOCFLAGS = $old
    }
}
Step 'links' { node scripts/check-links.cjs }
Step 'doc-counts' { node scripts/check-doc-counts.cjs }
Step 'protocol' { node scripts/check-protocol.cjs }
Step 'protocol-selftest' { node --test scripts/check-protocol.test.cjs }
Step 'plugin-example' { node scripts/check-plugin-example.cjs }
Step 'quality' { node scripts/check-quality.cjs }
Step 'quality-selftest' { node --test scripts/check-quality.test.cjs }
Step 'translations' { node scripts/check-translations.cjs }
Step 'browser-syntax' { node --check tests/browser/check.mjs }
Step 'arch' { cargo run -q -p archcheck --offline -- }
Step 'test' { cargo test --workspace --offline }
Step 'eval' { cargo run -q -p agent-evolution-cli --offline -- eval }
Step 'web-typecheck' { Push-Location web; try { npm run typecheck } finally { Pop-Location } }
Step 'web-test' { Push-Location web; try { npm test } finally { Pop-Location } }
Step 'web-build' { Push-Location web; try { npm run build } finally { Pop-Location } }
Step 'web-budget' { Push-Location web; try { npm run budget } finally { Pop-Location } }
if ($EvalGate) {
    Step 'eval-gate' {
        if (-not (Test-Path -LiteralPath $EvalBaseline)) {
            Write-Host "   baseline not found: $EvalBaseline" -ForegroundColor Red
            Write-Host "   record one first: agent-evolution eval --general --live --baseline $EvalBaseline" -ForegroundColor Red
            $global:LASTEXITCODE = 1
            return
        }
        cargo run -q -p agent-evolution-cli --offline -- eval --general --live --baseline $EvalBaseline --history $EvalHistory --gate
    }
}
if ($Browser) {
    $edge = Find-Browser 'Microsoft\Edge' 'msedge.exe'
    $chrome = Find-Browser 'Google\Chrome' 'chrome.exe'
    Step 'browser-edge' {
        cargo build -q -p agent-evolution-cli --offline
        if ($LASTEXITCODE -ne 0) { return }
        if (-not $edge) {
            Write-Host "   Edge not found; the browser gate requires it on this host" -ForegroundColor Red
            $global:LASTEXITCODE = 1
            return
        }
        node tests/browser/check.mjs --browser $edge
    }
    Step 'browser-chrome' {
        if (-not $chrome) {
            Write-Host "   Chrome not found; the browser gate requires it on this host" -ForegroundColor Red
            $global:LASTEXITCODE = 1
            return
        }
        # Chrome writes to its own directory so an Edge failure and a Chrome
        # failure leave two distinguishable sets of screenshots.
        $shots = Join-Path $env:TEMP 'agent-evolution-chrome-gate'
        node tests/browser/check.mjs --browser $chrome --screenshot-dir $shots
    }
    Step 'browser-tool' {
        cargo run -q -p agent-evolution-tool --offline --example browser_check
    }
}

Write-Host ""
if ($failed.Count -gt 0) {
    Write-Host "check: FAILED in $($failed -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "check: ok" -ForegroundColor Green
exit 0
