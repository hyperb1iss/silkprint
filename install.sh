#!/bin/sh
# Installs the latest silkprint for the current user.
#
#   curl -fsSL https://raw.githubusercontent.com/hyperb1iss/silkprint/main/install.sh | sh
#
# INSTALL_DIR picks the folder, VERSION another release (v0.1.0, say).
set -eu

REPO=hyperb1iss/silkprint

if [ -t 1 ]; then
    CYAN=$(printf '\033[38;2;128;255;234m') GREEN=$(printf '\033[38;2;80;250;123m')
    YELLOW=$(printf '\033[38;2;241;250;140m') RED=$(printf '\033[38;2;255;99;99m')
    RESET=$(printf '\033[0m')
else
    CYAN='' GREEN='' YELLOW='' RED='' RESET=''
fi
info() { echo "${CYAN}::${RESET} $1"; }
ok() { echo "${GREEN}::${RESET} $1"; }
warn() { echo "${YELLOW}::${RESET} $1"; }
fail() {
    echo "${RED}::${RESET} $1" >&2
    exit 1
}

checksum() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi | cut -d ' ' -f 1
}

# All of it is in a function, so that half a download never runs.
main() {
    case $(uname -s) in
        Linux) os=linux ;;
        Darwin) os=macos ;;
        *) fail "There is no build for $(uname -s). Try: cargo install --locked --git https://github.com/hyperb1iss/silkprint" ;;
    esac
    case $(uname -m) in
        x86_64 | amd64) arch=amd64 ;;
        aarch64 | arm64) arch=arm64 ;;
        *) fail "There is no build for $(uname -m). Try: cargo install --locked --git https://github.com/hyperb1iss/silkprint" ;;
    esac
    if [ "$os" = linux ] && ldd --version 2>&1 | grep -qi musl; then
        fail "There is no build for musl yet. Try: cargo install --locked --git https://github.com/hyperb1iss/silkprint"
    fi

    name=silkprint-$os-$arch
    if [ -n "${VERSION:-}" ]; then
        from=https://github.com/$REPO/releases/download/$VERSION
    else
        from=https://github.com/$REPO/releases/latest/download
    fi

    folder=$(mktemp -d)
    trap 'rm -rf "$folder"' EXIT
    info "Downloading $name.tar.gz"
    curl -fsSL -o "$folder/silkprint.tar.gz" "$from/$name.tar.gz" ||
        fail "The download failed. All files are at https://github.com/$REPO/releases"
    curl -fsSL -o "$folder/SHA256SUMS" "$from/SHA256SUMS" ||
        fail "The checksums could not be downloaded."
    expected=$(awk -v file="$name.tar.gz" '$2 == file { print $1 }' "$folder/SHA256SUMS")
    [ -n "$expected" ] && [ "$(checksum "$folder/silkprint.tar.gz")" = "$expected" ] ||
        fail "The download is damaged: its checksum is wrong."
    tar -xzf "$folder/silkprint.tar.gz" -C "$folder"

    to=${INSTALL_DIR:-$HOME/.local/bin}
    mkdir -p "$to"
    install -m 755 "$folder/$name/silkprint" "$folder/$name/sp" "$to/"
    version=$("$to/silkprint" --version 2>&1) || fail "It is in $to, but doesn't start: $version"
    ok "Installed $version in $to"

    case ":$PATH:" in
        *":$to:"*) info "Try: sp README.md" ;;
        *) warn "$to is not in your PATH. Add this to your shell's profile: export PATH=\"$to:\$PATH\"" ;;
    esac
}

main
