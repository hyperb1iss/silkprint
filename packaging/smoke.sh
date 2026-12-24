#!/bin/sh
# Uses an installed silkprint the way people do. Runs in bare containers too, so
# it needs nothing but a shell.
#
#   packaging/smoke.sh [folder with the programs]
set -eu
cd "$(dirname "$0")/.."
[ $# -eq 0 ] || PATH="$1:$PATH"
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT

expect() {
    case $(cat "$folder/out") in
        *"$1"*) ;;
        *) echo "expected \"$1\" in:" && cat "$folder/out" && exit 1 ;;
    esac
}

silkprint --version
sp --version > "$folder/out"
expect "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"

sp docs/demo.md > "$folder/out"
expect "$(sed -n 's/^## //p' docs/demo.md | tail -n 1)"

# Diagrams, formulas, emoji: every font in the program, and back again as text.
silkprint docs/showcase.md -o "$folder/showcase.pdf"
sp "$folder/showcase.pdf" > "$folder/out"
expect "$(sed -n 's/^## //p' docs/showcase.md | head -n 1)"
echo "works"
