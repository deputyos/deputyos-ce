#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Install a ZeroClaw release into /opt/deputyos/profiles/zeroclaw.
#
#   install-release.sh <version>                download it from the project's
#                                               GitHub releases (a manual
#                                               `deputyctl update`), checked
#                                               against the release's SHA256SUMS
#   install-release.sh <version> <tarball> <sha256>
#                                               install a tarball already on
#                                               this machine (the image build)
#
# The previous release stays in place until the new one has been verified
# and runs; the swap is a rename. Runs as the `agent` user.
set -eu
dir=/opt/deputyos/profiles/zeroclaw
version=${1:?usage: install-release.sh <version> [<tarball> <sha256>]}
version=${version#v}
case "$version" in
  *[!0-9A-Za-z.-]* | "" | latest) echo "install-release.sh: give an exact version" >&2; exit 64 ;;
esac
case "$(uname -m)" in
  x86_64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac
asset="zeroclaw-${arch}-unknown-linux-gnu.tar.gz"

tmp=$(mktemp -d "$dir/.install.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
if [ $# -ge 3 ]; then
  cp "$2" "$tmp/$asset"
  expected=$3
else
  url="${DEPUTYOS_ZEROCLAW_RELEASES:-https://github.com/zeroclaw-labs/zeroclaw/releases}/download/v${version}"
  curl -fsSL --retry 4 --retry-delay 3 -o "$tmp/$asset" "$url/$asset"
  curl -fsSL --retry 4 --retry-delay 3 -o "$tmp/SHA256SUMS" "$url/SHA256SUMS"
  expected=$(awk -v a="$asset" '$2 == a || $2 == "*" a { print $1 }' "$tmp/SHA256SUMS")
fi
[ -n "$expected" ] || { echo "no checksum for $asset" >&2; exit 1; }
echo "$expected  $tmp/$asset" | sha256sum -c --quiet -

mkdir "$tmp/release"
tar -xzf "$tmp/$asset" -C "$tmp/release" --no-same-owner
[ -x "$tmp/release/zeroclaw" ] || { echo "the release has no zeroclaw binary" >&2; exit 1; }
installed=$("$tmp/release/zeroclaw" --version | awk '{ print $2 }')
[ "${installed#v}" = "$version" ] || { echo "expected zeroclaw $version, got '$installed'" >&2; exit 1; }

rm -rf "$dir/release.previous"
[ -d "$dir/release" ] && mv "$dir/release" "$dir/release.previous"
mv "$tmp/release" "$dir/release"
ln -sfn release/zeroclaw "$dir/zeroclaw"
printf '%s\n' "$version" > "$dir/VERSION.tmp"
mv "$dir/VERSION.tmp" "$dir/VERSION"
rm -rf "$dir/release.previous"
echo "zeroclaw $version installed"
