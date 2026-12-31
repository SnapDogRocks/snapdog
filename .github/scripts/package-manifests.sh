#!/usr/bin/env bash
# Writes the Homebrew formulas and the PKGBUILDs of one release.
#
#   package-manifests.sh --tag <vX.Y.Z> --archives <directory> --output <new directory>
#
# The checksums are measured from the release archives, so a manifest cannot name
# a file this release does not ship. The PKGBUILDs come from aur/<package>/PKGBUILD.
# .SRCINFO is not written here; only makepkg can do that.
set -euo pipefail

fail() { printf '::error::PKG001 %s\n' "$*" >&2; exit 1; }

tag=''; archives=''; output=''
while (($#)); do
  [[ $# -ge 2 && -n "$2" ]] || fail "$1 requires a value"
  case "$1" in
    --tag)      tag=$2 ;;
    --archives) archives=$2 ;;
    --output)   output=$2 ;;
    *) fail "unknown argument: $1" ;;
  esac
  shift 2
done
[[ "$tag" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)(-[0-9A-Za-z.-]+)?$ ]] || fail "'$tag' is not a release tag"
version=${tag#v}
# Arch allows no hyphen in pkgver, so a test release keeps only its core there.
pkgver=${BASH_REMATCH[1]}
[[ -d "$archives" ]] || fail 'the archive directory is missing'
[[ -n "$output" && ! -e "$output" ]] || fail 'output must be a new path'
root=$(unset CDPATH; cd -- "$(dirname -- "$0")/../.." && pwd -P)
repository=https://github.com/SnapDogRocks/snapdog

measure() {
  local file="$archives/snapdog-$tag-$1.tar.gz"
  [[ -f "$file" ]] || fail "$file is missing"
  openssl dgst -sha256 -r "$file" | cut -d' ' -f1
}
mac_x64=$(measure x86_64-apple-darwin)
mac_arm=$(measure aarch64-apple-darwin)
linux_x64=$(measure x86_64-unknown-linux-gnu)
linux_arm=$(measure aarch64-unknown-linux-gnu)

mkdir -p "$output"

# No `version` line: `brew audit --strict` rejects one that repeats the URL.
formula() {
  local name=$1 class=$2 description=$3
  cat > "$output/$name.rb" <<EOF
class $class < Formula
  desc "$description"
  homepage "$repository"
  license "GPL-3.0-only"

  on_macos do
    if Hardware::CPU.intel?
      url "$repository/releases/download/$tag/snapdog-$tag-x86_64-apple-darwin.tar.gz"
      sha256 "$mac_x64"
    else
      url "$repository/releases/download/$tag/snapdog-$tag-aarch64-apple-darwin.tar.gz"
      sha256 "$mac_arm"
    end
  end

  def install
    bin.install "$name"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/$name --version")
  end
end
EOF
}
formula snapdog Snapdog 'Multi-zone audio controller with AirPlay, Snapcast, MQTT, and KNX'
formula snapdog-client SnapdogClient 'SnapDog multiroom audio client'

for name in snapdog snapdog-client; do
  sed -e "s/@VERSION@/$version/g" -e "s/@PKGVER@/$pkgver/g" \
    -e "s/@SHA256_X86_64@/$linux_x64/g" -e "s/@SHA256_AARCH64@/$linux_arm/g" \
    "$root/aur/$name/PKGBUILD" > "$output/$name.PKGBUILD"
  if grep -n '@[A-Z0-9_]*@' "$output/$name.PKGBUILD"; then
    fail "$name.PKGBUILD keeps a placeholder"
  fi
done
