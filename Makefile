# The gate order is the CI order: formatting, lints, links, translations, architecture, tests, eval.
# Every recipe assumes only .cargo/config.toml: no exported CC, no PATH edits,
# no environment variables beyond what cargo reads itself.

.PHONY: web web-check deps build test fmt lint doc links doc-counts protocol protocol-selftest plugin-example quality quality-selftest translations browser-syntax arch eval eval-gate browser-check check bench bench-run bench-record bench-check release

EVAL_BASELINE ?= .h-agent/general-baseline.json
EVAL_HISTORY ?= .h-agent/eval-history

# npm uses POSIX ';' here; the managed shell runs this recipe through bash/Git-Bash.
web:
	cd web; npm ci; npm run build

web-check:
	cd web; npm run audit:i18n; npm run audit:light; npm run typecheck; npm test; npm run build; npm run budget

# One-time dependency acquisition; needs network (or a configured local mirror).
# Everything below runs offline against the cache this fills.
deps:
	cargo fetch

build:
	cargo build --release --offline

test:
	cargo test --offline -j 1

fmt:
	cargo fmt --check

lint:
	cargo clippy -- -D warnings

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline

links:
	node scripts/checks/check-links.cjs

doc-counts:
	node scripts/checks/check-doc-counts.cjs

protocol:
	node scripts/checks/check-protocol.cjs

protocol-selftest:
	node --test scripts/checks/check-protocol.test.cjs

plugin-example:
	node scripts/checks/check-plugin-example.cjs

quality:
	node scripts/checks/check-quality.cjs

quality-selftest:
	node --test scripts/checks/check-quality.test.cjs

translations:
	node scripts/checks/check-translations.cjs

browser-syntax:
	node --check tests/browser/check.mjs

arch:
	cargo run -q -p archcheck --offline --

eval:
	cargo run -q -p h-agent-cli --offline -- eval

# Live regression gate: deliberately outside `check` because it needs a
# configured model and spends tokens. Record the baseline once without `--gate`
# before using this target.
eval-gate:
	cargo run -q -p h-agent-cli --offline -- eval --general --live --baseline "$(EVAL_BASELINE)" --history "$(EVAL_HISTORY)" --gate

# A real-browser gate, deliberately outside `check`: it needs a Chromium
# installation and a display-less browser launcher, which CI images do not all
# have. Run it on a workstation after building the debug binary.
browser-check:
	cargo build -p h-agent-cli --offline
	node tests/browser/check.mjs
	cargo run -q -p h-agent-tool --offline --example browser_check

check: fmt lint doc links doc-counts protocol protocol-selftest plugin-example quality quality-selftest translations browser-syntax arch test eval web-check bench-check

bench:
	cargo bench --offline

bench-run: build
	cargo run --release -q -p h-agent-bench --offline --

bench-record: build
	cargo run --release -q -p h-agent-bench --offline -- -out scripts/bench/baseline.json -baseline ""

bench-check: build
	cargo run --release -q -p h-agent-bench --offline -- -strict

# Cross builds are compile checks only: x86_64-unknown-linux-gnu and
# aarch64-apple-darwin are installed, but no linker for either triple exists on
# this host. Do not turn this into a link step and call it verified.
#
# h-agent-cli is excluded because rustls/ring compiles C and needs a target cc;
# this host has none. The other nine crates are pure Rust and can be checked.
release:
	@echo "release: compile-checking installed cross targets only (no linkers on this host)"
	@echo "release: h-agent-cli excluded (rustls/ring needs a target C compiler)"
	cargo check --release --offline --target x86_64-unknown-linux-gnu --workspace --exclude h-agent-cli
	cargo check --release --offline --target aarch64-apple-darwin --workspace --exclude h-agent-cli
