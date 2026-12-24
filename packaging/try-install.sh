#!/bin/sh
# Runs install.sh with the archives in dist/ in place of a release.
#
#   packaging/try-install.sh
set -eu
cd "$(dirname "$0")/.."
dist=$PWD/dist
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT

mkdir "$folder/bin"
(cd "$dist" && if command -v sha256sum >/dev/null; then sha256sum -- *; else shasum -a 256 -- *; fi) \
    > "$folder/SHA256SUMS"
# install.sh calls it as `curl -fsSL -o FILE ADDRESS`.
cat > "$folder/bin/curl" <<EOF
#!/bin/sh
case \$4 in
    */SHA256SUMS) cp "$folder/SHA256SUMS" "\$3" ;;
    *) cp "$dist/\${4##*/}" "\$3" ;;
esac
EOF
chmod +x "$folder/bin/curl"

install() { PATH="$folder/bin:$PATH" INSTALL_DIR="$folder/to" sh install.sh; }

install
packaging/smoke.sh "$folder/to"

rm -r "$folder/to"
sed 's/^./x/' "$folder/SHA256SUMS" > "$folder/wrong"
mv "$folder/wrong" "$folder/SHA256SUMS"
if install || [ -e "$folder/to/silkprint" ]; then
    echo "a damaged download was installed" >&2
    exit 1
fi
