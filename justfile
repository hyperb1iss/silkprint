# silkprint, for people who work on it. `just setup` once, `just check` often,
# `just ci` before a pull request.

set shell := ["bash", "-euo", "pipefail", "-c"]
# "$@" keeps names with spaces in one piece.
set positional-arguments

wasm_bindgen := env("WASM_BINDGEN", "target/tools/bin/wasm-bindgen")

# Show the recipes
default:
    @just --list --unsorted

# ── Every day ─────────────────────────────────────────────────

# Install what the other recipes need, and tell what is missing
setup:
    command -v cargo-deny >/dev/null || cargo install --locked cargo-deny
    command -v pnpm >/dev/null || echo "The website needs pnpm: https://pnpm.io/installation"
    @echo "Ready. Try: just run docs/demo.md"

# Run silkprint, like `just run docs/demo.md`
run *ARGS:
    cargo run -- "$@"

# Run a build with optimizations, minutes sooner than a release build
fast *ARGS:
    cargo run --profile fast -- "$@"

# Install `silkprint` and `sp` from this folder
install:
    cargo install --path . --locked

# ── Checks ────────────────────────────────────────────────────

# Check formatting, lints, and the build that only makes PDFs
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo clippy -p silkprint --no-default-features --lib -- -D warnings

# Format and apply what clippy suggests
fix:
    cargo clippy --workspace --all-targets --all-features --fix --allow-dirty --allow-staged
    cargo fmt --all

# Run the tests, or some of them: `just test tables`
test *ARGS:
    cargo test --workspace --all-features "$@"

# Accept what changed in the snapshots, then show it
snapshots:
    INSTA_UPDATE=always cargo test --all-features
    git diff --stat -- tests/snapshots

# Check licenses and advisories of the dependencies
deny:
    cargo deny check

# Everything that CI runs
ci: check test deny wasm web-check

# ── Website ───────────────────────────────────────────────────

# Build the engine for the browser and put it into web/
wasm:
    #!/usr/bin/env bash
    set -euo pipefail
    # It has to be the exact version of the library.
    version=$(sed -n '/^name = "wasm-bindgen"$/{n;s/version = "\(.*\)"/\1/p;}' Cargo.lock)
    if [[ $({{ wasm_bindgen }} --version 2>/dev/null) != "wasm-bindgen $version" ]]; then
        cargo install --locked --force --root target/tools wasm-bindgen-cli --version "$version"
    fi
    cargo build --release --locked -p silkprint-wasm --target wasm32-unknown-unknown
    out=target/wasm-out
    mkdir -p "$out"
    {{ wasm_bindgen }} --out-dir "$out" --target web \
        target/wasm32-unknown-unknown/release/silkprint_wasm.wasm
    if command -v wasm-opt >/dev/null; then
        # Only what every current browser can run.
        wasm-opt -Oz \
            --enable-sign-ext --enable-mutable-globals --enable-bulk-memory \
            --enable-nontrapping-float-to-int --enable-multivalue --enable-reference-types \
            "$out/silkprint_wasm_bg.wasm" -o "$out/silkprint_wasm_bg.wasm"
    fi
    node silkprint-wasm/tests/smoke.mjs "$out"
    just web-engine "$out"

# Copy a built engine and the fonts into web/
web-engine FROM:
    # The bundler would look for the file next to the script otherwise.
    sed "s|new URL('silkprint_wasm_bg.wasm', import.meta.url)|'/wasm/silkprint_wasm_bg.wasm'|" \
        "{{ FROM }}/silkprint_wasm.js" > web/src/lib/wasm/silkprint_wasm.js
    mkdir -p web/public/wasm web/public/fonts
    cp "{{ FROM }}/silkprint_wasm.d.ts" web/src/lib/wasm/
    cp "{{ FROM }}/silkprint_wasm_bg.wasm" web/public/wasm/
    cp -R fonts/core/. fonts/emoji/noto-emoji web/public/fonts/

# Serve the website on port 7455 (run `just wasm` once before)
web:
    cd web && pnpm install && pnpm dev

# Check the website and open its build in Chrome (CHROME=path for another one)
web-check:
    cd web && pnpm install --frozen-lockfile && pnpm typecheck && pnpm lint
    cd web && GITHUB_PAGES=true pnpm build && pnpm test

# ── Releases ──────────────────────────────────────────────────

# Build the archive for this machine into dist/ and try it
package TARGET=`rustc -vV | sed -n 's/^host: //p'`:
    cargo build --release --locked --bins --target {{ TARGET }}
    packaging/pack.sh {{ TARGET }} {{ TARGET }}
    packaging/smoke.sh target/silkprint-{{ TARGET }}

# Rehearse a release on GitHub: build and test, publish nothing
release-dry-run VERSION:
    gh workflow run release.yml -f version={{ VERSION }} -f dry_run=true

# Release what is on main: tag it, build it, publish it everywhere
[confirm("This publishes to GitHub, crates.io, AUR, and Homebrew. Go?")]
release VERSION:
    grep -qF '## [{{ VERSION }}]' CHANGELOG.md || { echo "CHANGELOG.md says nothing about {{ VERSION }} yet"; exit 1; }
    gh workflow run release.yml -f version={{ VERSION }}
