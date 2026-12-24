#!/usr/bin/env bash
# Packs a finished release build for download.
#
#   packaging/pack.sh x86_64-unknown-linux-gnu linux-amd64
#
# makes dist/silkprint-linux-amd64.tar.gz with both programs, completions, the
# manual page, and the licenses. The .deb and .rpm take the same files from
# target/extras; see the metadata in Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."

target=$1
name=silkprint-$2
exe=
[[ $target != *windows* ]] || exe=.exe
programs=target/$target/release

extras=target/extras
rm -rf "$extras"
mkdir -p "$extras"/{completions,man,licenses} dist
silkprint=$programs/silkprint$exe
"$silkprint" completions bash > "$extras/completions/silkprint.bash"
"$silkprint" completions zsh > "$extras/completions/_silkprint"
"$silkprint" completions fish > "$extras/completions/silkprint.fish"
"$silkprint" completions powershell > "$extras/completions/silkprint.ps1"
"$silkprint" man > "$extras/man/silkprint.1"
echo '.so man1/silkprint.1' > "$extras/man/sp.1"
cp fonts/licenses/* "$extras/licenses/"
cp fonts/emoji/LICENSE "$extras/licenses/NotoColorEmoji.txt"

folder=target/$name
rm -rf "$folder"
mkdir -p "$folder"
cp -R "$programs/silkprint$exe" "$programs/sp$exe" "$extras"/* README.md LICENSE "$folder/"
if [[ -n $exe ]]; then
    (cd target && 7z a -bso0 "../dist/$name.zip" "$name")
else
    tar -czf "dist/$name.tar.gz" -C target "$name"
fi
