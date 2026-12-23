#!/usr/bin/env bash
# Draws docs/showcase.md in every theme: docs/img/themes/<family>.webp, and all
# of them together in docs/img/themes.webp. Needs pdftoppm (poppler), magick,
# and cwebp.
#
#   docs/gallery.sh [path to silkprint]
set -euo pipefail
silkprint=$(realpath "${1:-$(dirname "$0")/../target/release/silkprint}")
cd "$(dirname "$0")"
font=$(realpath ../fonts/core/inter/Inter-Regular.ttf)
out=$(realpath -m img/themes)
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
mkdir -p "$out"

page() {
    local theme=$1
    "$silkprint" showcase.md -t "$theme" -o "$work/$theme.pdf" --no-title-page -q
    pdftoppm -r 110 -l 1 -png -singlefile "$work/$theme.pdf" "$work/$theme"
    # The top of the page with round corners, and the name under it.
    magick "$work/$theme.png" -gravity north -crop 906x1130+0+30 +repage -resize 460x \
        \( +clone -alpha extract -fill black -colorize 100 -fill white \
        -draw 'roundrectangle 0,0 %[fx:w-1],%[fx:h-1] 12,12' \) \
        -alpha off -compose copy_opacity -composite \
        -background none -compose over -gravity south -splice 0x54 \
        -font "$font" -pointsize 24 -fill '#8a8a9e' -annotate +0+12 "$theme" \
        "$work/$theme-card.png"
}
export -f page
export silkprint font work

for family in ../themes/*/; do
    themes=("$family"*.toml)
    themes=("${themes[@]##*/}")
    themes=("${themes[@]%.toml}")
    printf '%s\n' "${themes[@]}" | xargs -P 4 -I{} bash -c 'page {}'
    family=$(basename "$family")
    # Five to a row in every family, so that all pages have the same size.
    while ((${#themes[@]} % 5)); do themes+=(none); done
    magick -size 460x20 xc:none "$work/none-card.png"
    cards=("${themes[@]/#/$work/}")
    magick montage "${cards[@]/%/-card.png}" -background none -gravity north \
        -geometry +12+8 -tile 5x "$work/$family.png"
    cwebp -quiet -q 84 -m 6 "$work/$family.png" -o "$out/$family.webp"
done

# All of them, without names: light and dark pages in turn.
cards=()
mapfile -t light < <(grep -lE '^variant *= *"light"' ../themes/*/*.toml)
mapfile -t dark < <(grep -lE '^variant *= *"dark"' ../themes/*/*.toml)
for ((i = 0; i < ${#light[@]} || i < ${#dark[@]}; i++)); do
    for theme in "${light[i]:-}" "${dark[i]:-}"; do
        [[ $theme ]] && cards+=("$work/$(basename "$theme" .toml)-card.png")
    done
done
magick montage "${cards[@]}" -gravity north -crop 460x574+0+0 +repage -resize 240x \
    -background none -geometry +7+7 -tile 8x "$work/all.png"
cwebp -quiet -q 84 -m 6 "$work/all.png" -o "$out.webp"
