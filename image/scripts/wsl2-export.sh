#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# image/scripts/wsl2-export.sh — streams the WSL root filesystem that
# image/scripts/wsl2-rootfs.sh prepared inside the build VM to a .tar.gz on this
# host, then checks it is a distro `wsl --import` can use. Called by
# image/packer/wsl2.pkr.hcl (shell-local) with the VM's SSH address.
#
#   WSL2_SSH_HOST WSL2_SSH_PORT WSL2_SSH_USER WSL2_SSH_KEY WSL2_OUTPUT
set -euo pipefail

: "${WSL2_SSH_HOST:?}" "${WSL2_SSH_PORT:?}" "${WSL2_SSH_USER:?}" "${WSL2_SSH_KEY:?}" "${WSL2_OUTPUT:?}"

output="$WSL2_OUTPUT"
partial="${output}.partial"
mkdir -p "$(dirname "$output")"
rm -f "$partial"
trap 'rm -f "$partial"' EXIT

compress=(gzip -6 -n)
if command -v pigz >/dev/null 2>&1; then
  compress=(pigz -6 -n)
fi

echo "==> wsl2: streaming the root filesystem to ${output}"
# Entries without a leading ./ and with numeric owners, as Microsoft's
# guide for building WSL distros does.
ssh -i "$WSL2_SSH_KEY" -p "$WSL2_SSH_PORT" \
  -o IdentitiesOnly=yes -o IdentityAgent=none \
  -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR \
  -o ServerAliveInterval=30 \
  "${WSL2_SSH_USER}@${WSL2_SSH_HOST}" \
  "cd /wsl-rootfs && find . -mindepth 1 -maxdepth 1 -printf '%P\\0' \
     | sudo tar --numeric-owner --null -T - -cf -" \
  | "${compress[@]}" >"$partial"

echo "==> wsl2: checking the tarball"
check="$(mktemp -d)"
trap 'rm -f "$partial"; rm -rf "$check"' EXIT
tar -tzf "$partial" >"$check/listing"
fail() { echo "wsl2: $*" >&2; exit 1; }
for path in etc/wsl.conf etc/os-release etc/passwd etc/machine-id etc/deputyos/host \
  etc/deputyos/image.json usr/local/bin/deputyctl usr/bin/bash \
  usr/local/sbin/deputyos-wsl-net etc/systemd/system/sysinit.target.wants/deputyos-wsl-netns.service \
  etc/systemd/system/service.d/50-deputyos-wsl-netns.conf \
  etc/systemd/system/multi-user.target.wants/deputyos-wsl-host.service; do
  grep -qxF "$path" "$check/listing" || fail "missing $path"
done
if grep -qE '^(boot/vmlinuz|etc/ssh/ssh_host_)' "$check/listing"; then
  fail "kernel or SSH host keys left in the image"
fi
mkdir "$check/files"
tar -xzf "$partial" -C "$check/files" etc/wsl.conf etc/passwd etc/machine-id etc/deputyos/host
grep -qx 'systemd=true' "$check/files/etc/wsl.conf" || fail "wsl.conf does not enable systemd"
grep -q '^agent:' "$check/files/etc/passwd" || fail "no agent user"
if grep -q "^${WSL2_SSH_USER}:" "$check/files/etc/passwd"; then
  fail "the build user is still in the image"
fi
[[ ! -s "$check/files/etc/machine-id" ]] || fail "machine-id is set"
grep -qx wsl2 "$check/files/etc/deputyos/host" || fail "not baked for wsl2"

entries="$(wc -l <"$check/listing")"
mv -f "$partial" "$output"
rm -rf "$check"
trap - EXIT
echo "==> wsl2: done -> ${output} ($(du -h "$output" | cut -f1), ${entries} entries)"
