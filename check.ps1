# check.ps1 — the same gate as `make check`, for hosts without GNU make.
#
# Why this file exists: this box has MSVC's nmake.exe but no GNU make, so
# `make check` cannot run here — and a gate that only exists in CI is a gate
# nobody runs while working. The order mirrors the Makefile's; the
# environment-sensitive release benchmark is opt-in via -Bench so a loaded or
# injected workstation can still run the deterministic gate.
#
# Usage:  pwsh -File check.ps1
#         pwsh -File check.ps1 -SkipLint      (during a rename refactor)
#         pwsh -File check.ps1 -Browser       (also run the real-browser gate)
#         pwsh -File check.ps1 -EvalGate      (also run the live eval regression gate)
#         pwsh -File check.ps1 -Bench         (also run the release benchmark gate)
#
# -Browser is opt-in because it needs Edge/Chrome. A missing browser is a
# failure, not a skip; see tests/browser/README.md.
#
# -Bench is opt-in because strict performance baselines measure host noise; in
# the injected sandbox runtime `version_startup` measures DLL injection rather
# than product startup. Run it on an idle, uninstrumented machine.
#
# -EvalGate is opt-in because it needs a configured model and spends tokens.
# It deliberately is not part of `make check`; use it before a risky commit.

param(
    [switch]$SkipLint,
    [switch]$Browser,
    [switch]$EvalGate,
    [switch]$Bench,
    [string]$EvalBaseline = '.h-agent/general-baseline.json',
    [string]$EvalHistory = '.h-agent/eval-history'
)

$ErrorActionPreference = 'Stop'
$failed = @()

# The target directory must sit on an all-ASCII path when this checkout does
# not: cl.exe encodes its command line in the ANSI code page, and a /Fo path
# under a non-ASCII checkout path cannot be represented there (error D8050; the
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
        # Builds live on E: (data/builds), not the system drive, so a clean
        # checkout does not fill C:.
        $env:CARGO_TARGET_DIR = 'E:\h-agent-target\h-agent'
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
Step 'links' { node scripts/checks/check-links.cjs }
Step 'doc-counts' { node scripts/checks/check-doc-counts.cjs }
Step 'protocol' { node scripts/checks/check-protocol.cjs }
Step 'protocol-selftest' { node --test scripts/checks/check-protocol.test.cjs }
Step 'plugin-example' { node scripts/checks/check-plugin-example.cjs }
Step 'quality' { node scripts/checks/check-quality.cjs }
Step 'quality-selftest' { node --test scripts/checks/check-quality.test.cjs }
Step 'translations' { node scripts/checks/check-translations.cjs }
Step 'browser-syntax' { node --check tests/browser/check.mjs }
Step 'arch' { cargo run -q -p archcheck --offline -- }
Step 'test' { cargo test --workspace --offline -j 1 }
Step 'eval' { cargo run -q -p h-agent-cli --offline -- eval }
Step 'web-audit-i18n' { Push-Location web; try { npm run audit:i18n } finally { Pop-Location } }
Step 'web-audit-light' { Push-Location web; try { npm run audit:light } finally { Pop-Location } }
Step 'web-typecheck' { Push-Location web; try { npm run typecheck } finally { Pop-Location } }
Step 'web-test' { Push-Location web; try { npm test } finally { Pop-Location } }
Step 'web-build' { Push-Location web; try { npm run build } finally { Pop-Location } }
Step 'web-budget' { Push-Location web; try { npm run budget } finally { Pop-Location } }
if ($Bench) {
    Step 'bench-check' {
        cargo build --release --offline
        if ($LASTEXITCODE -ne 0) { return }
        cargo run --release -q -p h-agent-bench --offline -- -strict
    }
}
if ($EvalGate) {
    Step 'eval-gate' {
        if (-not (Test-Path -LiteralPath $EvalBaseline)) {
            Write-Host "   baseline not found: $EvalBaseline" -ForegroundColor Red
            Write-Host "   record one first: h-agent eval --general --live --baseline $EvalBaseline" -ForegroundColor Red
            $global:LASTEXITCODE = 1
            return
        }
        cargo run -q -p h-agent-cli --offline -- eval --general --live --baseline $EvalBaseline --history $EvalHistory --gate
    }
}
if ($Browser) {
    $edge = Find-Browser 'Microsoft\Edge' 'msedge.exe'
    $chrome = Find-Browser 'Google\Chrome' 'chrome.exe'
    Step 'browser-edge' {
        cargo build -q -p h-agent-cli --offline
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
        $shots = Join-Path $env:TEMP 'h-agent-chrome-gate'
        node tests/browser/check.mjs --browser $chrome --screenshot-dir $shots
    }
    Step 'browser-tool' {
        cargo run -q -p h-agent-tool --offline --example browser_check
    }
}

Write-Host ""
if ($failed.Count -gt 0) {
    Write-Host "check: FAILED in $($failed -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "check: ok" -ForegroundColor Green
exit 0
