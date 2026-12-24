#!/usr/bin/env bash
# Draws docs/showcase.md in every built-in theme, into web/public/themes. Run it
# after adding or changing a theme. Needs pdftoppm (poppler), magick, and cwebp.
#
#   web/scripts/theme-pages.sh [path to silkprint]
set -euo pipefail
root=$(realpath "$(dirname "$0")/../..")
silkprint=$(realpath "${1:-$root/target/release/silkprint}")
out=$root/web/public/themes
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
mkdir -p "$out"

page() {
    "$silkprint" "$root/docs/showcase.md" -t "$1" -o "$work/$1.pdf" --no-title-page -q
    pdftoppm -r 110 -l 1 -png -singlefile "$work/$1.pdf" "$work/$1"
    magick "$work/$1.png" -gravity north -crop 906x1130+0+30 +repage -resize 480x "$work/$1-small.png"
    cwebp -quiet -q 80 -m 6 "$work/$1-small.png" -o "$out/$1.webp"
}
export -f page
export silkprint root out work

for theme in "$root"/themes/*/*.toml; do basename "$theme" .toml; done |
    xargs -P 4 -I{} bash -c 'page {}'
