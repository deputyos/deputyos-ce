#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Installed only by the Packer playbook and run as the build's last step
# (Packer's shutdown command). Refuses to seal an image that carries a build
# secret or machine identity, then removes the build user and powers off.
set -euo pipefail
[[ "$EUID" == 0 && -f /etc/deputyos/image-kind && -s /etc/deputyos/image.json ]]
getent passwd deputyos-build >/dev/null
# No per-agent secret may be baked: GBrain's token is made on first boot.
[[ ! -e /etc/deputyos/plugins.json ]]
[[ ! -e /var/lib/deputyos/gbrain-setup.done ]]
[[ ! -e /var/lib/deputyos/wizard-state.json ]]
# No machine identity.
rm -f /etc/ssh/ssh_host_*
printf 'deputyos\n' > /etc/hostname
sed -i 's/\bdeputyos-build\b/deputyos/g' /etc/hosts
# OVMF without a variable store keeps the build VM's boot entries in
# NvVars on the EFI partition; on another machine layout they point at the
# wrong device and firmware never reaches the disk's own boot loader.
rm -f /boot/efi/NvVars
if mountpoint -q /etc/machine-id; then
  umount /etc/machine-id
fi
cloud-init clean --logs --seed --machine-id
: > /etc/machine-id
chmod 0644 /etc/machine-id
rm -f /etc/sudoers.d/deputyos-build /etc/sudoers.d/90-cloud-init-users
userdel --force --remove deputyos-build
apt-get clean
rm -rf /var/lib/apt/lists/* /root/.ansible /root/.cache /tmp/* /var/tmp/*
journalctl --rotate >/dev/null 2>&1 || true
journalctl --vacuum-time=1s >/dev/null 2>&1 || true
# Zero free space so the qcow2 compresses well.
fstrim -av >/dev/null 2>&1 || true
sync
systemctl poweroff
