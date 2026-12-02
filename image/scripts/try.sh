#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# image/scripts/try.sh <target> <profile> — boot a built image for a quick
# look, with QEMU in the builder container (`make try`). Writes go to a
# throwaway snapshot: the built image is left as it was.
#
#   wizard and chat   http://127.0.0.1:${CE_TRY_WIZARD_PORT:-18088}/healthz
#   platform app      127.0.0.1:${CE_TRY_APP_PORT:-18089}
#   ssh               127.0.0.1:${CE_TRY_SSH_PORT:-12222}
#   guest agent       build/try/qga.sock (QMP-style JSON, e.g. guest-ping)
#   serial console    this terminal (Ctrl-a x quits QEMU)
#
# For real use, import the image with `deputyos-ce image import` instead.
set -euo pipefail

target="${1:-${TARGET:-qemu-x86_64}}"
profile="${2:-${PROFILE:-zeroclaw}}"
repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo_root"

case "$target" in
  qemu-x86_64 | qemu-aarch64) ;;
  wsl2) echo "try: a wsl2 image is imported on Windows: deputyos-ce image import build/release" >&2; exit 64 ;;
  *) echo "usage: image/scripts/try.sh <qemu-x86_64|qemu-aarch64> <profile>" >&2; exit 64 ;;
esac
image="build/ce-${target}-${profile}.qcow2"
[[ -f "$image" ]] || { echo "try: $image not found; build it with: make image TARGET=$target PROFILE=$profile" >&2; exit 1; }

engine="${CE_CONTAINER_ENGINE:-}"
if [[ -z "$engine" ]]; then
  if command -v podman >/dev/null 2>&1; then engine=podman; else engine=docker; fi
fi
builder_image="localhost/deputyos-ce-image-builder:1"
if ! "$engine" image inspect "$builder_image" >/dev/null 2>&1; then
  "$engine" build -t "$builder_image" -f image/containers/builder/Containerfile image/containers/builder
fi

wizard_port="${CE_TRY_WIZARD_PORT:-18088}"
app_port="${CE_TRY_APP_PORT:-18089}"
ssh_port="${CE_TRY_SSH_PORT:-12222}"
mkdir -p build/try
rm -f build/try/qga.sock

# The host's network, so QEMU's forwards listen on this computer's loopback
# and the guest sees connections from 10.0.2.2, as with deputyos-ce.
args=(--rm --network host -v "$repo_root:/work" -w /work -e HOME=/tmp)
if [[ "$engine" == podman ]]; then
  args+=(--userns=keep-id --security-opt label=disable --passwd-entry "$(id -un):*:$(id -u):$(id -g)::/tmp:/bin/sh")
else
  args+=(--user "$(id -u):$(id -g)")
fi
accel=tcg
if [[ -r /dev/kvm && -w /dev/kvm && ( "$target" == qemu-x86_64 && "$(uname -m)" == x86_64 || "$target" == qemu-aarch64 && "$(uname -m)" == aarch64 ) ]]; then
  accel=kvm
  args+=(--device /dev/kvm)
  [[ "$engine" == docker ]] && args+=(--group-add "$(stat -c %g /dev/kvm)")
fi
[[ -t 0 ]] && args+=(-it) || args+=(-i)

net="user,id=net0,hostfwd=tcp:127.0.0.1:${wizard_port}-:8088,hostfwd=tcp:127.0.0.1:${app_port}-:8089,hostfwd=tcp:127.0.0.1:${ssh_port}-:22"
common=(-m "${CE_TRY_MEMORY:-4096}" -smp "${CE_TRY_CPUS:-2}" -nographic -snapshot
  -drive "file=/work/${image},format=qcow2,if=virtio"
  -netdev "$net"
  -chardev "socket,path=/work/build/try/qga.sock,server=on,wait=off,id=qga0"
  -device virtio-serial -device "virtserialport,chardev=qga0,name=org.qemu.guest_agent.0")

case "$target" in
  qemu-x86_64)
    exec "$engine" run "${args[@]}" "$builder_image" qemu-system-x86_64 \
      -machine "q35,accel=${accel}" -cpu max -bios /usr/share/ovmf/OVMF.fd \
      -device virtio-net-pci,netdev=net0 "${common[@]}"
    ;;
  qemu-aarch64)
    exec "$engine" run "${args[@]}" "$builder_image" qemu-system-aarch64 \
      -machine "virt,accel=${accel}" -cpu max -bios /usr/share/AAVMF/AAVMF_CODE.fd \
      -device virtio-net-pci,netdev=net0 "${common[@]}"
    ;;
esac
