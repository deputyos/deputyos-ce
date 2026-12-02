#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# image/scripts/wsl2-rootfs.sh — runs as root inside the wsl2 build VM, after the
# role (image/packer/wsl2.pkr.hcl). Copies the provisioned root filesystem to
# /wsl-rootfs and turns the copy into a WSL distro:
#   - no kernel, bootloader, cloud-init or guest agent (Windows owns those);
#   - no disk mounts (WSL mounts the root itself);
#   - no build user, SSH host keys or machine id (each import gets its own);
#   - /etc/wsl.conf: systemd on, `agent` as the default user;
#   - image/wsl/rootfs: services run in a network namespace of their own, since
#     every WSL distro on a PC shares one (usr/local/sbin/deputyos-wsl-net).
# The running VM is left alone and thrown away afterwards; the copy is what
# image/scripts/wsl2-export.sh streams out.
#
#   sudo bash wsl2-rootfs.sh <build-user> <wsl/rootfs upload>
set -euo pipefail

usage="usage: wsl2-rootfs.sh <build-user> <overlay-dir>"
build_user="${1:?$usage}"
overlay="${2:?$usage}"
root=/wsl-rootfs

[[ "$EUID" == 0 ]] || { echo "wsl2-rootfs: run as root" >&2; exit 1; }
# The role ran for this target and recorded the starter image.
[[ -f /etc/deputyos/image-kind && -s /etc/deputyos/image.json ]] \
  || { echo "wsl2-rootfs: the role did not finish (no image record)" >&2; exit 1; }
[[ "$(cat /etc/deputyos/host 2>/dev/null)" == wsl2 ]] \
  || { echo "wsl2-rootfs: not a wsl2 bake (/etc/deputyos/host)" >&2; exit 1; }
getent passwd agent >/dev/null || { echo "wsl2-rootfs: the agent user is missing" >&2; exit 1; }
[[ -f "$overlay/usr/local/sbin/deputyos-wsl-net" ]] \
  || { echo "wsl2-rootfs: $overlay is not the wsl/rootfs overlay" >&2; exit 1; }
# Never ship a per-agent secret from the build (GBrain's token is made on
# first boot).
for secret in /etc/deputyos/plugins.json /var/lib/deputyos/gbrain-setup.done; do
  [[ ! -e "$secret" ]] || { echo "wsl2-rootfs: $secret exists" >&2; exit 1; }
done

echo "==> wsl2-rootfs: stopping services so the copy is consistent"
keep='^(ssh|sshd|dbus|systemd-.*|user@.*|getty@.*|serial-getty@.*|qemu-guest-agent|cron|polkit|rsyslog)\.service$'
systemctl list-units --type=service --state=running --no-legend --plain \
  | awk '{print $1}' | { grep -Ev "$keep" || true; } \
  | while read -r unit; do systemctl stop "$unit" || true; done
sync

echo "==> wsl2-rootfs: copying the root filesystem"
rm -rf "$root"
mkdir -p "$root"
# --one-file-system leaves out /proc, /sys, /dev, /run, /boot/efi and tmpfs.
tar --one-file-system --numeric-owner -C / \
  --exclude=./wsl-rootfs \
  --exclude="./home/${build_user}" \
  --exclude=./root/.ansible \
  --exclude=./root/.cache \
  --exclude='./tmp/*' \
  --exclude='./var/tmp/*' \
  --exclude='./var/cache/apt/archives/*.deb' \
  --exclude='./var/lib/apt/lists/*' \
  --exclude=./var/lib/cloud \
  --exclude='./var/log/journal/*' \
  --exclude=./swapfile \
  -cf - . | tar --numeric-owner -C "$root" -xpf -
mkdir -p "$root/tmp" "$root/var/tmp" "$root/proc" "$root/sys" "$root/dev" "$root/run"
chmod 1777 "$root/tmp" "$root/var/tmp"

mounts=()
cleanup() {
  local i
  for ((i = ${#mounts[@]} - 1; i >= 0; i--)); do umount -l "${mounts[$i]}" 2>/dev/null || true; done
}
trap cleanup EXIT
for fs in proc sys dev; do
  mount --rbind "/$fs" "$root/$fs"
  mount --make-rslave "$root/$fs"
  mounts+=("$root/$fs")
done

echo "==> wsl2-rootfs: removing what WSL provides itself"
# Installed packages matching these names; Windows supplies the kernel and
# boot, and the distro does not run in a cloud.
mapfile -t purge < <(
  # shellcheck disable=SC2016 # dpkg-query's own format
  chroot "$root" dpkg-query -W -f='${db:Status-Abbrev} ${Package}\n' \
    | awk '$1 ~ /^.i/ {print $2}' \
    | grep -E '^(linux-image-.*|grub-.*|grub2-common|shim-.*|mokutil|efibootmgr|os-prober|initramfs-tools.*|cloud-init|cloud-guest-utils|cloud-initramfs-growroot|qemu-guest-agent)$' \
    || true
)
if ((${#purge[@]})); then
  # Removing the kernel the VM booted is refused outside a chroot only.
  chroot "$root" env DEBIAN_FRONTEND=noninteractive \
    apt-get purge -y -o Dpkg::Use-Pty=0 "${purge[@]}"
fi
rm -rf "${root:?}/boot/"* "$root/var/lib/cloud" "$root/etc/cloud" "$root/etc/grub.d" "$root/etc/default/grub.d"

echo "==> wsl2-rootfs: configuring for WSL"
# WSL mounts the root and the Windows drives; the cloud image's entries for
# its disk and EFI partition would fail every boot.
printf '# WSL mounts the root filesystem; see /etc/wsl.conf for drive mounts.\n' >"$root/etc/fstab"

# WSL sets up eth0 itself: drop the interface config cloud-init wrote and the
# wait-for-network units that would hold up every start.
rm -f "$root"/etc/network/interfaces.d/*cloud-init* \
  "$root"/etc/netplan/*cloud-init* \
  "$root"/etc/systemd/network/*cloud-init*
if [[ -f "$root/etc/network/interfaces" ]]; then
  cat >"$root/etc/network/interfaces" <<'EOF'
# WSL configures eth0; only loopback here.
source /etc/network/interfaces.d/*
auto lo
iface lo inet loopback
EOF
fi
for unit in systemd-networkd-wait-online.service ifupdown-wait-online.service \
  networking.service serial-getty@ttyS0.service; do
  chroot "$root" systemctl mask "$unit" >/dev/null 2>&1 || true
done

# WSL writes resolv.conf and hosts on start.
rm -f "$root/etc/resolv.conf"
printf 'deputyos\n' >"$root/etc/hostname"
cat >"$root/etc/hosts" <<'EOF'
127.0.0.1 localhost
127.0.1.1 deputyos
::1 localhost ip6-localhost ip6-loopback
EOF

# Each import gets its own identity.
: >"$root/etc/machine-id"
chmod 0644 "$root/etc/machine-id"
[[ -L "$root/var/lib/dbus/machine-id" ]] || rm -f "$root/var/lib/dbus/machine-id"
rm -f "$root"/etc/ssh/ssh_host_* "$root/var/lib/systemd/random-seed"
if [[ -f "$root/lib/systemd/system/ssh.service" ]]; then
  # Off on WSL2 (variant-wsl2.yml). If someone turns it on: Debian's cloud
  # images generate host keys through cloud-init, which is gone, so generate
  # them before sshd's own config check.
  mkdir -p "$root/etc/systemd/system/ssh.service.d"
  cat >"$root/etc/systemd/system/ssh.service.d/10-host-keys.conf" <<'EOF'
[Service]
ExecStartPre=
ExecStartPre=/usr/bin/ssh-keygen -A
ExecStartPre=/usr/sbin/sshd -t
EOF
fi

# The agent's own network namespace (wsl/rootfs). WSL configures eth0 and
# DNS itself, and networkd or resolved in the namespace every distro shares
# would contend with the other distros for its interfaces and port 53.
# File by file with explicit modes, so the upload's own directory modes
# never land on /etc or /usr.
(cd "$overlay" && find . -type f -printf '%P\n') | while read -r file; do
  mode=0644
  [[ "$file" != usr/local/sbin/* ]] || mode=0755
  install -D -o root -g root -m "$mode" "$overlay/$file" "$root/$file"
done
chroot "$root" systemctl enable deputyos-wsl-netns.service deputyos-wsl-host.service >/dev/null 2>&1
for unit in systemd-networkd.service systemd-networkd.socket systemd-resolved.service; do
  chroot "$root" systemctl disable "$unit" >/dev/null 2>&1 || true
  chroot "$root" systemctl mask "$unit" >/dev/null 2>&1 || true
done

# The build user is not part of the distro.
if chroot "$root" getent passwd "$build_user" >/dev/null; then
  userdel --root "$root" --force "$build_user"
fi
rm -rf "${root:?}/home/${build_user:?}" \
  "$root/etc/sudoers.d/${build_user}" \
  "$root/etc/sudoers.d/90-cloud-init-users"

cat >"$root/etc/wsl.conf" <<'EOF'
# /etc/wsl.conf — deputyOS CE WSL2 defaults (written by image/scripts/wsl2-rootfs.sh).

[boot]
# deputyOS runs its services under systemd.
systemd=true

[user]
# The unprivileged user the role provisions.
default=agent

[interop]
# Keep Windows programs off the agent's PATH.
appendWindowsPath=false

[network]
# A stable name, rather than the Windows machine's.
hostname=deputyos
EOF

echo "==> wsl2-rootfs: cleaning up"
rm -rf "$root"/var/log/journal/* "$root"/var/lib/dhcp/* "$root"/var/cache/apt/*.bin \
  "$root"/root/.bash_history "$root"/root/.ansible "$root"/root/.cache
find "$root/var/log" -type f \( -name '*.gz' -o -name '*.[0-9]' -o -name '*.old' \) -delete
find "$root/var/log" -type f -exec truncate -s 0 {} +

cleanup
mounts=()
trap - EXIT
echo "==> wsl2-rootfs: ready at $root ($(du -sh --apparent-size "$root" | cut -f1))"
