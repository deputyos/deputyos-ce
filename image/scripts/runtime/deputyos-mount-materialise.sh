#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# deputyos-mount-materialise.sh — apply mount policy at boot
#
# Reads /etc/deputyos/mounts-policy.json and creates the bind mounts
# (host_fs entries) it lists. deputyOS CE mounts local folders only.
# Called by deputyos-mounts.service at boot and on policy changes.

set -euo pipefail

POLICY="${DEPUTYOS_MOUNTS_POLICY:-/etc/deputyos/mounts-policy.json}"
STATE="${DEPUTYOS_MOUNTS_STATE:-/run/deputyos/mount-state.json}"
GUEST_ROOT="/mnt/deputyos"

do_unmount=0
if [[ "${1:-}" == "--unmount" ]]; then
  do_unmount=1
fi

if [[ ! -f "$POLICY" ]]; then
  echo "mount-materialise: no policy at $POLICY — nothing to do"
  exit 0
fi

# JSON field from the policy (jq is baked into the image).
_jq() {
  jq -r "$1 // empty" "$POLICY"
}

# ---- Unmount mode ----
if [[ $do_unmount -eq 1 ]]; then
  echo "mount-materialise: unmounting all deputyOS mounts"
  findmnt -rn -o TARGET,FSTYPE | awk -v root="${GUEST_ROOT}/" \
    'index($1, root) == 1 && $2 !~ /^fuse/ {print $1}' | sort -r | while read -r mp; do
    echo "  umount: $mp"
    umount -l "$mp" 2>/dev/null || true
    rmdir "$mp" 2>/dev/null || true
  done
  exit 0
fi

echo "mount-materialise: applying policy from $POLICY"

mkdir -p "$GUEST_ROOT"
mkdir -p "$(dirname "$STATE")"

declare -a state_entries=()

# ---- Host-FS bind mounts ----
host_count=$(_jq '.host_fs | length' 2>/dev/null || echo 0)
for ((i=0; i<host_count; i++)); do
  id=$(_jq ".host_fs[$i].id")
  host_path=$(_jq ".host_fs[$i].host_path")
  guest_path=$(_jq ".host_fs[$i].guest_path")
  mode=$(_jq ".host_fs[$i].mode")

  [[ -z "$id" || -z "$host_path" || -z "$guest_path" ]] && continue

  mkdir -p "$guest_path" 2>/dev/null || true

  if mountpoint -q "$guest_path" 2>/dev/null; then
    echo "  [skip] $id: already mounted at $guest_path"
  else
    mode_opts="ro"
    [[ "$mode" == "rw" ]] && mode_opts="rw"
    if mount --bind "$host_path" "$guest_path" -o "$mode_opts" 2>/dev/null; then
      echo "  [ok] $id: $host_path → $guest_path ($mode_opts)"
    else
      echo "  [warn] $id: bind mount failed for $host_path → $guest_path" >&2
    fi
  fi
  state_entries+=("{\"id\":\"$id\",\"guest_path\":\"$guest_path\",\"status\":\"mounted\",\"kind\":\"host-fs\"}")
done

# ---- Write state ----
echo "[" > "$STATE"
first=1
for entry in "${state_entries[@]}"; do
  [[ $first -eq 1 ]] && first=0 || echo "," >> "$STATE"
  echo -n "  $entry" >> "$STATE"
done
echo "" >> "$STATE"
echo "]" >> "$STATE"

echo "mount-materialise: done — $(echo "${state_entries[@]}" | wc -w) mount(s)"
