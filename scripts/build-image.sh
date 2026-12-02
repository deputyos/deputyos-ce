#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# scripts/build-image.sh <target> <profile>
#
# Builds a deputyOS CE agent image:
#   target   qemu-x86_64 | qemu-aarch64 | wsl2
#   profile  hermes | openclaw | zeroclaw
#
# Steps (third-party tools run only in containers):
#   1. build the chat page (web/chat, in a Node container) and
#      deputyctl and deputywizard (crates/ce-ctl, crates/ce-wizard) in a
#      Rust bookworm container, so they run on the image's glibc 2.36;
#   2. stage the profile, limits, AI provider list and the pinned downloads
#      from image/versions.toml (each checked against its sha256);
#   3. run Packer + Ansible in the builder container (image/containers/
#      builder), with /dev/kvm when the machine has it;
#   4. write build/ce-<target>-<profile>.qcow2 (or build/ce-wsl2-<profile>.tar.gz)
#      and build/release/manifest.json listing it with its sha256 and size.
# Sign the release folder afterwards with scripts/sign-image.sh.
#
# Environment:
#   CE_CONTAINER_ENGINE   podman (default when present) or docker
#   CE_MIN_FREE_GB        refuse to start below this much free disk (default 8)
#   CE_ACCEL              kvm | tcg (default: kvm when /dev/kvm is usable, for
#                         x86_64 targets on an x86_64 machine)
#   CE_KEEP_CACHE=0       delete Packer's base image cache after the build
#   CE_IMAGE_ID           name for this build (default <YYYYMMDD>-<commit>)
#   CE_DISK_SIZE          virtual disk size (default 8G; 16G for wsl2)
#   CE_GUEST_BIN_DIR      use prebuilt deputyctl and deputywizard from this
#                         folder instead of building them
set -euo pipefail

usage() {
  echo "usage: scripts/build-image.sh <qemu-x86_64|qemu-aarch64|wsl2> <hermes|openclaw|zeroclaw>" >&2
  exit 64
}

target="${1:-${TARGET:-}}"
profile="${2:-${PROFILE:-}}"
case "$target" in qemu-x86_64 | qemu-aarch64 | wsl2) ;; *) usage ;; esac
case "$profile" in hermes | openclaw | zeroclaw) ;; *) usage ;; esac

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"
image_dir="image"
staging="build/staging"
downloads="build/cache/downloads"
release="build/release"

log() { printf '==> %s\n' "$*"; }
die() { printf 'build-image: %s\n' "$*" >&2; exit 1; }

# ---- Preconditions ----------------------------------------------------------

min_free_gb="${CE_MIN_FREE_GB:-8}"
free_gb=$(df -Pk "$repo_root" | awk 'NR == 2 { printf "%d", $4 / 1048576 }')
((free_gb >= min_free_gb)) || die "only ${free_gb} GB free on $(df -P "$repo_root" | awk 'NR==2{print $6}'); need ${min_free_gb} GB (CE_MIN_FREE_GB)"

engine="${CE_CONTAINER_ENGINE:-}"
if [[ -z "$engine" ]]; then
  if command -v podman >/dev/null 2>&1; then engine=podman
  elif command -v docker >/dev/null 2>&1; then engine=docker
  else die "needs podman or docker (Packer, Ansible and the Rust build run in containers)"
  fi
fi
command -v python3 >/dev/null 2>&1 || die "needs python3 (3.11 or newer) to read image/versions.toml"

case "$target" in
  qemu-aarch64) arch=aarch64 ;;
  *) arch=x86_64 ;;
esac
host_arch="$(uname -m)"

# Run a container with the repository at /work, files owned by the caller.
run_in() {
  local image="$1"
  shift
  local args=(--rm -v "$repo_root:/work" -w /work -e HOME=/tmp)
  if [[ "$engine" == podman ]]; then
    args+=(--userns=keep-id --security-opt label=disable --passwd-entry "$(id -un):*:$(id -u):$(id -g)::/tmp:/bin/sh")
  else
    args+=(--user "$(id -u):$(id -g)")
  fi
  "$engine" run "${args[@]}" "${extra_run_args[@]}" "$image" "$@"
}
extra_run_args=()

# ---- Pinned versions ----------------------------------------------------------

mkdir -p "$staging/profiles" "$staging/cloud-init" "$downloads" "$release"
log "reading pinned versions from $image_dir/versions.toml"
python3 -I - "$image_dir/versions.toml" "$staging/versions.yml" "$staging/build.env" <<'PY'
import json, sys, tomllib
with open(sys.argv[1], "rb") as f:
    v = tomllib.load(f)
for section, fields in v.items():
    for key, value in fields.items():
        if isinstance(value, str) and value.strip().lower() == "latest":
            sys.exit(f"versions.toml: [{section}] {key} must be pinned, not 'latest'")
# JSON is YAML: Ansible reads this with --extra-vars @versions.yml.
pins = {k: v[k] for k in ("hermes", "openclaw", "node", "zeroclaw", "gbrain", "bun")}
with open(sys.argv[2], "w") as f:
    json.dump({"deputyos_versions": pins}, f, indent=2)
    f.write("\n")
d, b = v["debian"], v["builder"]
platform_version = {"hermes": pins["hermes"]["version"], "openclaw": pins["openclaw"]["version"],
                    "zeroclaw": pins["zeroclaw"]["version"]}
with open(sys.argv[3], "w") as f:
    for key, value in {
        "DEBIAN_AMD64_URL": d["amd64_url"], "DEBIAN_AMD64_SHA512": d["amd64_sha512"],
        "DEBIAN_ARM64_URL": d["arm64_url"], "DEBIAN_ARM64_SHA512": d["arm64_sha512"],
        "RUST_VERSION": b["rust"], "NODE_BUILD_IMAGE": b["node_image"],
        "NODE_VERSION": pins["node"]["version"], "NODE_X64_SHA256": pins["node"]["x64_sha256"],
        "NODE_ARM64_SHA256": pins["node"]["arm64_sha256"],
        "ZEROCLAW_VERSION": pins["zeroclaw"]["version"],
        "ZEROCLAW_X86_64_SHA256": pins["zeroclaw"]["x86_64_sha256"],
        "ZEROCLAW_AARCH64_SHA256": pins["zeroclaw"]["aarch64_sha256"],
        "GBRAIN_COMMIT": pins["gbrain"]["commit"], "GBRAIN_SHA256": pins["gbrain"]["sha256"],
        "BUN_VERSION": pins["bun"]["version"], "BUN_X64_SHA256": pins["bun"]["x64_sha256"],
        "BUN_AARCH64_SHA256": pins["bun"]["aarch64_sha256"],
        "PLATFORM_VERSION_hermes": platform_version["hermes"],
        "PLATFORM_VERSION_openclaw": platform_version["openclaw"],
        "PLATFORM_VERSION_zeroclaw": platform_version["zeroclaw"],
    }.items():
        if not all(c.isalnum() or c in "._:/-+" for c in value):
            sys.exit(f"versions.toml: unexpected characters in {key}")
        f.write(f"{key}={value}\n")
PY
# shellcheck source=/dev/null
source "$staging/build.env"

# Download a pinned file once into build/cache/downloads and check it.
fetch_pinned() {
  local url="$1" name="$2" sha256="$3"
  local dest="$downloads/$name"
  if [[ -f "$dest" ]] && echo "$sha256  $dest" | sha256sum -c --quiet - 2>/dev/null; then
    echo "    [cached] $name"
    return 0
  fi
  echo "    [fetch] $url"
  curl -fsSL --retry 3 --connect-timeout 20 -o "$dest.partial" "$url"
  echo "$sha256  $dest.partial" | sha256sum -c --quiet - \
    || { rm -f "$dest.partial"; die "$name does not match its pinned sha256"; }
  mv "$dest.partial" "$dest"
}

log "fetching pinned downloads for $target/$profile (checked against image/versions.toml)"
rm -rf "$staging/downloads"
mkdir -p "$staging/downloads"
stage_download() {
  fetch_pinned "$@"
  ln -f "$downloads/$2" "$staging/downloads/$2" 2>/dev/null || cp "$downloads/$2" "$staging/downloads/$2"
}
if [[ $arch == aarch64 ]]; then bun_arch=aarch64 node_arch=arm64 bun_sha=$BUN_AARCH64_SHA256 node_sha=$NODE_ARM64_SHA256 zc_sha=$ZEROCLAW_AARCH64_SHA256
else bun_arch=x64 node_arch=x64 bun_sha=$BUN_X64_SHA256 node_sha=$NODE_X64_SHA256 zc_sha=$ZEROCLAW_X86_64_SHA256
fi
stage_download "https://github.com/oven-sh/bun/releases/download/bun-v${BUN_VERSION}/bun-linux-${bun_arch}.zip" \
  "bun-linux-${bun_arch}.zip" "$bun_sha"
stage_download "https://codeload.github.com/garrytan/gbrain/tar.gz/${GBRAIN_COMMIT}" \
  "gbrain-${GBRAIN_COMMIT}.tar.gz" "$GBRAIN_SHA256"
case "$profile" in
  openclaw)
    stage_download "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${node_arch}.tar.xz" \
      "node-v${NODE_VERSION}-linux-${node_arch}.tar.xz" "$node_sha"
    ;;
  zeroclaw)
    stage_download "https://github.com/zeroclaw-labs/zeroclaw/releases/download/v${ZEROCLAW_VERSION}/zeroclaw-${arch}-unknown-linux-gnu.tar.gz" \
      "zeroclaw-${arch}-unknown-linux-gnu.tar.gz" "$zc_sha"
    ;;
esac

# ---- 1. Chat page and guest programs ----------------------------------------

# The wizard embeds the chat page (web/chat) from crates/ce-wizard/chat-dist,
# which is built here, not committed. Without it /chat falls back to a plain
# page.
if [[ -z "${CE_GUEST_BIN_DIR:-}" ]]; then
  log "building the chat page (web/chat, Node ${NODE_BUILD_IMAGE##*:})"
  mkdir -p build/cache/npm
  run_in "$NODE_BUILD_IMAGE" sh -c \
    'npm_config_cache=/work/build/cache/npm npm ci --ignore-scripts --no-audit --no-fund && npm_config_cache=/work/build/cache/npm npm run build:chat'
  [[ -f crates/ce-wizard/chat-dist/index.html ]] || die "the chat build did not write crates/ce-wizard/chat-dist/index.html"
fi


if [[ -n "${CE_GUEST_BIN_DIR:-}" ]]; then
  # Prebuilt guest programs (for example from CI); they must be ${arch}
  # Linux binaries linked against glibc 2.36 or older.
  log "using prebuilt deputyctl and deputywizard from ${CE_GUEST_BIN_DIR}"
  for bin in deputyctl deputywizard; do
    install -m 0755 "${CE_GUEST_BIN_DIR}/$bin" "$staging/$bin"
  done
else
log "building deputyctl and deputywizard for ${arch} (Rust ${RUST_VERSION}, Debian bookworm)"
guest_image="localhost/deputyos-ce-guest-build:${RUST_VERSION}"
if ! "$engine" image inspect "$guest_image" >/dev/null 2>&1; then
  "$engine" build -t "$guest_image" -f "$image_dir/containers/guest-build/Containerfile" "$image_dir/containers/guest-build"
fi
if [[ "$arch" == "$host_arch" ]]; then
  rust_target="" bin_dir="target/bookworm/release"
else
  rust_target="${arch}-unknown-linux-gnu" bin_dir="target/bookworm/${arch}-unknown-linux-gnu/release"
fi
# Cargo's download cache stays in build/cache/cargo-home between builds.
mkdir -p build/cache/cargo-home
extra_run_args=(-e CARGO_HOME=/work/build/cache/cargo-home -e CARGO_TARGET_DIR=/work/target/bookworm
  -e CARGO_INCREMENTAL=0 -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}")
locked=()
[[ -f Cargo.lock ]] && locked=(--locked)
run_in "$guest_image" cargo build "${locked[@]}" --release -p ce-ctl -p ce-wizard ${rust_target:+--target "$rust_target"}
for bin in deputyctl deputywizard; do
  install -m 0755 "$bin_dir/$bin" "$staging/$bin"
done
extra_run_args=()
fi

# ---- 2. Profile, limits, providers, build identity ----------------------------

log "staging profile ${profile}, limits for ${target} and the AI provider list"
rm -f "$staging/profiles/"*.toml
cp "$image_dir/profiles/${profile}.toml" "$staging/profiles/${profile}.toml"
cp "$image_dir/limits/limits.${target}.json" "$staging/limits.json"
if [[ -f crates/ce-ctl/etc/providers.json ]]; then
  cp crates/ce-ctl/etc/providers.json "$staging/providers.json"
else
  cp "$image_dir/providers.json" "$staging/providers.json"
fi
image_id="${CE_IMAGE_ID:-$(date -u +%Y%m%d)-$(git rev-parse --short=8 HEAD 2>/dev/null || echo local)}"
[[ "$image_id" =~ ^[A-Za-z0-9._-]{1,64}$ ]] || die "invalid image id $image_id"
printf '%s\n' "$image_id" >"$staging/image-id"

# Throwaway SSH key and NoCloud seed for the build session only.
if [[ ! -f "$staging/ssh-key" ]]; then
  ssh-keygen -q -t ed25519 -N "" -f "$staging/ssh-key" -C "deputyos-ce-build"
fi
cat >"$staging/cloud-init/meta-data" <<EOF
instance-id: deputyos-ce-build
local-hostname: deputyos-build
EOF
cat >"$staging/cloud-init/user-data" <<EOF
#cloud-config
users:
  - name: deputyos-build
    sudo: ALL=(ALL) NOPASSWD:ALL
    shell: /bin/bash
    ssh_authorized_keys:
      - $(cat "$staging/ssh-key.pub")
ssh_pwauth: false
package_update: false
EOF

# ---- 3. Packer + Ansible in the builder container -----------------------------

builder_image="localhost/deputyos-ce-image-builder:1"
if ! "$engine" image inspect "$builder_image" >/dev/null 2>&1; then
  log "building the image builder container ($image_dir/containers/builder)"
  "$engine" build -t "$builder_image" -f "$image_dir/containers/builder/Containerfile" "$image_dir/containers/builder"
fi

accel="${CE_ACCEL:-}"
if [[ -z "$accel" ]]; then
  if [[ -r /dev/kvm && -w /dev/kvm && "$arch" == "$host_arch" ]]; then accel=kvm; else accel=tcg; fi
fi
if [[ "$accel" == kvm ]]; then
  extra_run_args+=(--device /dev/kvm)
  if [[ "$engine" == docker ]]; then
    extra_run_args+=(--group-add "$(stat -c %g /dev/kvm)")
  else
    extra_run_args+=(--group-add keep-groups)
  fi
fi
case "$target" in
  qemu-aarch64) base_url=$DEBIAN_ARM64_URL base_sha=$DEBIAN_ARM64_SHA512 ;;
  *) base_url=$DEBIAN_AMD64_URL base_sha=$DEBIAN_AMD64_SHA512 ;;
esac
disk_size="${CE_DISK_SIZE:-}"
[[ -n "$disk_size" ]] || { [[ "$target" == wsl2 ]] && disk_size=16G || disk_size=8G; }

rm -rf "build/packer-${target}"
mkdir -p build/cache/packer
extra_run_args+=(-e PACKER_CACHE_DIR=/work/build/cache/packer -e PACKER_LOG="${PACKER_LOG:-0}")
packer_vars=(
  -var "profile=${profile}"
  -var "staging_dir=/work/${staging}"
  -var "base_image_url=${base_url}"
  -var "base_image_sha512=${base_sha}"
  -var "disk_size=${disk_size}"
  -var "accelerator=${accel}"
)
log "packer: ${target}/${profile} (accelerator ${accel}, disk ${disk_size})"
run_in "$builder_image" packer validate "${packer_vars[@]}" "$image_dir/packer/${target}.pkr.hcl"
run_in "$builder_image" packer build -force -on-error="${CE_PACKER_ON_ERROR:-cleanup}" \
  "${packer_vars[@]}" "$image_dir/packer/${target}.pkr.hcl"
extra_run_args=()

# ---- 4. Artefact and manifest -------------------------------------------------

if [[ "$target" == wsl2 ]]; then
  artefact="build/ce-wsl2-${profile}.tar.gz"
  format="tar.gz"
else
  artefact="build/ce-${target}-${profile}.qcow2"
  format="qcow2"
  mv -f "build/packer-${target}/ce-${target}-${profile}.qcow2" "$artefact"
  rm -rf "build/packer-${target}"
fi
[[ -s "$artefact" ]] || die "Packer finished without $artefact"
rm -f "build/packer-${target}.serial.log"

name="$(basename "$artefact")"
ln -f "$artefact" "$release/$name" 2>/dev/null || cp -f "$artefact" "$release/$name"
rm -f "$release/$name.minisig"
platform_var="PLATFORM_VERSION_${profile}"
log "writing $release/manifest.json"
python3 -I - "$release" "$name" "$image_id" "$target" "$profile" "$format" "${!platform_var}" <<'PY'
import hashlib, json, os, sys
from datetime import datetime, timezone
release, name, image_id, target, profile, fmt, platform_version = sys.argv[1:8]
path = os.path.join(release, name)
h = hashlib.sha256()
with open(path, "rb") as f:
    for chunk in iter(lambda: f.read(1 << 20), b""):
        h.update(chunk)
now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
manifest_path = os.path.join(release, "manifest.json")
try:
    with open(manifest_path) as f:
        manifest = json.load(f)
except FileNotFoundError:
    manifest = {}
images = [a for a in manifest.get("images", [])
          if not (a.get("target") == target and a.get("profile") == profile)
          and os.path.isfile(os.path.join(release, a.get("filename", "")))]
images.append({
    "image_id": image_id,
    "built_at": now,
    "platform_version": platform_version,
    "target": target,
    "profile": profile,
    "filename": name,
    "format": fmt,
    "size_bytes": os.path.getsize(path),
    "sha256": h.hexdigest(),
    "minisig_url": "",
    "url": name,
})
images.sort(key=lambda a: (a["profile"], a["target"]))
manifest = {"schema_version": 2, "channel": "local", "generated_at": now, "images": images}
with open(manifest_path + ".tmp", "w") as f:
    json.dump(manifest, f, indent=2, sort_keys=True)
    f.write("\n")
os.replace(manifest_path + ".tmp", manifest_path)
print(f"    {name}: {os.path.getsize(path)} bytes, sha256 {h.hexdigest()}")
PY
# The manifest changed: any earlier signature no longer covers it.
rm -f "$release/manifest.json.minisig"

if [[ "${CE_KEEP_CACHE:-1}" == 0 ]]; then
  rm -rf build/cache/packer
fi
log "done: $artefact ($(du -h "$artefact" | cut -f1)); release folder: $release/"
echo "    sign it:   scripts/sign-image.sh"
echo "    import it: deputyos-ce image import $release --trust-unverified   (or --pubkey after signing)"
