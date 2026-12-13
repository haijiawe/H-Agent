# The gate order is the CI order: formatting, lints, links, translations, architecture, tests, eval.
# Every recipe assumes only .cargo/config.toml: no exported CC, no PATH edits,
# no environment variables beyond what cargo reads itself.

.PHONY: web web-check build test fmt lint doc links doc-counts protocol protocol-selftest plugin-example quality quality-selftest translations browser-syntax arch eval eval-gate browser-check check bench bench-run bench-record bench-check release

EVAL_BASELINE ?= .agent-evolution/general-baseline.json
EVAL_HISTORY ?= .agent-evolution/eval-history

# npm uses POSIX ';' here; the managed shell runs this recipe through bash/Git-Bash.
web:
	cd web; npm ci; npm run build

web-check:
	cd web; npm run audit:i18n; npm run audit:light; npm run typecheck; npm test; npm run build; npm run budget

build:
	cargo build --release --offline

test:
	cargo test --offline

fmt:
	cargo fmt --check

lint:
	cargo clippy -- -D warnings

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline

links:
	node scripts/check-links.cjs

doc-counts:
	node scripts/check-doc-counts.cjs

protocol:
	node scripts/check-protocol.cjs

protocol-selftest:
	node --test scripts/check-protocol.test.cjs

plugin-example:
	node scripts/check-plugin-example.cjs

quality:
	node scripts/check-quality.cjs

quality-selftest:
	node --test scripts/check-quality.test.cjs

translations:
	node scripts/check-translations.cjs

browser-syntax:
	node --check tests/browser/check.mjs

arch:
	cargo run -q -p archcheck --offline --

eval:
	cargo run -q -p agent-evolution-cli --offline -- eval

# Live regression gate: deliberately outside `check` because it needs a
# configured model and spends tokens. Record the baseline once without `--gate`
# before using this target.
eval-gate:
	cargo run -q -p agent-evolution-cli --offline -- eval --general --live --baseline "$(EVAL_BASELINE)" --history "$(EVAL_HISTORY)" --gate

# A real-browser gate, deliberately outside `check`: it needs a Chromium
# installation and a display-less browser launcher, which CI images do not all
# have. Run it on a workstation after building the debug binary.
browser-check:
	cargo build -p agent-evolution-cli --offline
	node tests/browser/check.mjs
	cargo run -q -p agent-evolution-tool --offline --example browser_check

check: fmt lint doc links doc-counts protocol protocol-selftest plugin-example quality quality-selftest translations browser-syntax arch test eval web-check bench-check

bench:
	cargo bench --offline

bench-run: build
	cargo run --release -q -p agent-evolution-bench --offline --

bench-record: build
	cargo run --release -q -p agent-evolution-bench --offline -- -out scripts/bench/baseline.json -baseline ""

bench-check: build
	cargo run --release -q -p agent-evolution-bench --offline -- -strict

# Cross builds are compile checks only: x86_64-unknown-linux-gnu and
# aarch64-apple-darwin are installed, but no linker for either triple exists on
# this host. Do not turn this into a link step and call it verified.
#
# agent-evolution-cli is excluded because rustls/ring compiles C and needs a target cc;
# this host has none. The other nine crates are pure Rust and can be checked.
release:
	@echo "release: compile-checking installed cross targets only (no linkers on this host)"
	@echo "release: agent-evolution-cli excluded (rustls/ring needs a target C compiler)"
	cargo check --release --offline --target x86_64-unknown-linux-gnu --workspace --exclude agent-evolution-cli
	cargo check --release --offline --target aarch64-apple-darwin --workspace --exclude agent-evolution-cli
