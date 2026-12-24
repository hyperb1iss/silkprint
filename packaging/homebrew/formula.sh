#!/usr/bin/env bash
# Prints the Homebrew formula for a release, given its version and SHA256SUMS.
#
#   packaging/homebrew/formula.sh 0.1.0 SHA256SUMS > Formula/silkprint.rb
set -euo pipefail

version=$1
sums=$2

download() {
    local file=silkprint-$1.tar.gz sum
    sum=$(awk -v file="$file" '$2 == file { print $1 }' "$sums")
    [[ $sum =~ ^[0-9a-f]{64}$ ]] || { echo "no checksum for $file" >&2; exit 1; }
    echo "      url \"https://github.com/hyperb1iss/silkprint/releases/download/v$version/$file\""
    echo "      sha256 \"$sum\""
}

macos_arm64=$(download macos-arm64)
macos_amd64=$(download macos-amd64)
linux_arm64=$(download linux-arm64)
linux_amd64=$(download linux-amd64)

cat <<FORMULA
class Silkprint < Formula
  desc "Terminal reader for Markdown, PDFs, and books that also makes typeset PDFs"
  homepage "https://github.com/hyperb1iss/silkprint"
  version "$version"
  license all_of: ["Apache-2.0", "OFL-1.1"]

  on_macos do
    on_arm do
$macos_arm64
    end
    on_intel do
$macos_amd64
    end
  end

  on_linux do
    on_arm do
$linux_arm64
    end
    on_intel do
$linux_amd64
    end
  end

  def install
    bin.install "silkprint", "sp"
    man1.install "man/silkprint.1", "man/sp.1"
    pkgshare.install "licenses"
    zsh_completion.install "completions/_silkprint"
    bash_completion.install "completions/silkprint.bash" => "silkprint"
    bash_completion.install_symlink "silkprint" => "sp"
    fish_completion.install "completions/silkprint.fish"
    fish_completion.install_symlink "silkprint.fish" => "sp.fish"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/sp --version")
    (testpath/"test.md").write "# Hello"
    assert_match "Hello", shell_output("#{bin}/sp test.md")
    system bin/"silkprint", "test.md", "-o", "test.pdf"
    assert_path_exists testpath/"test.pdf"
  end
end
FORMULA
