#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# scripts/sign-image.sh [--key <secret key>] [--release <folder>] [--no-password]
#
# Signs an image release folder (default build/release/) with YOUR minisign
# key: every image it lists gets a detached <image>.minisig, the manifest
# records it, and manifest.json gets manifest.json.minisig. deputyos-ce then
# checks the folder with your public key:
#
#   deputyos-ce image import build/release --pubkey ~/.config/deputyos-ce/minisign.pub
#
# With no --key, the key is ~/.config/deputyos-ce/minisign.key, created on
# first use (with a password unless --no-password). minisign runs in the
# builder container (image/containers/builder); nothing is sent anywhere.
# This is never a deputyOS release key: CE images are signed by whoever
# builds them.
set -euo pipefail

usage() {
  echo "usage: scripts/sign-image.sh [--key <secret key>] [--release <folder>] [--no-password]" >&2
  exit 64
}

key=""
release="build/release"
no_password=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --key) key="${2:?}"; shift 2 ;;
    --release) release="${2:?}"; shift 2 ;;
    --no-password) no_password=1; shift ;;
    -h | --help) usage ;;
    *) usage ;;
  esac
done

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"
[[ -f "$release/manifest.json" ]] || { echo "sign-image: no $release/manifest.json (run scripts/build-image.sh first)" >&2; exit 1; }

engine="${CE_CONTAINER_ENGINE:-}"
if [[ -z "$engine" ]]; then
  if command -v podman >/dev/null 2>&1; then engine=podman; else engine=docker; fi
fi
builder_image="localhost/deputyos-ce-image-builder:1"
if ! "$engine" image inspect "$builder_image" >/dev/null 2>&1; then
  "$engine" build -t "$builder_image" -f image/containers/builder/Containerfile image/containers/builder
fi

key_dir_default="${XDG_CONFIG_HOME:-$HOME/.config}/deputyos-ce"
if [[ -z "$key" ]]; then
  key="$key_dir_default/minisign.key"
fi
key="$(realpath -m "$key")"
key_dir="$(dirname "$key")"
pub="${key%.key}.pub"
release_abs="$(realpath "$release")"

# minisign in the builder container, with the key folder and release folder
# mounted; interactive when it may ask for the password.
minisign_run() {
  local args=(--rm -v "$key_dir:/keys" -v "$release_abs:/release" -w /release -e HOME=/tmp)
  if [[ "$engine" == podman ]]; then
    args+=(--userns=keep-id --security-opt label=disable --passwd-entry "$(id -un):*:$(id -u):$(id -g)::/tmp:/bin/sh")
  else
    args+=(--user "$(id -u):$(id -g)")
  fi
  if [[ $no_password == 0 && -t 0 ]]; then args+=(-it); else args+=(-i); fi
  "$engine" run "${args[@]}" "$builder_image" minisign "$@"
}

if [[ ! -f "$key" ]]; then
  mkdir -p "$key_dir"
  chmod 700 "$key_dir"
  echo "sign-image: creating your signing key $key (public key: $pub)"
  gen=(-G -p "/keys/$(basename "$pub")" -s "/keys/$(basename "$key")")
  [[ $no_password == 1 ]] && gen+=(-W)
  minisign_run "${gen[@]}"
  chmod 600 "$key"
fi
[[ -f "$pub" ]] || { echo "sign-image: public key $pub is missing beside $key" >&2; exit 1; }

# Sign each listed image, then record the signatures in the manifest.
mapfile -t images < <(python3 -I -c '
import json, sys
for a in json.load(open(sys.argv[1]))["images"]:
    print(a["filename"])
' "$release/manifest.json")
((${#images[@]})) || { echo "sign-image: the manifest lists no images" >&2; exit 1; }

sign_args=(-S -s "/keys/$(basename "$key")")
for name in "${images[@]}"; do
  [[ "$name" =~ ^[A-Za-z0-9._-]+$ && -f "$release/$name" ]] \
    || { echo "sign-image: $release/$name is missing" >&2; exit 1; }
  echo "sign-image: signing $name"
  rm -f "$release/$name.minisig"
  minisign_run "${sign_args[@]}" -m "$name" -t "deputyOS CE image $name"
done

python3 -I - "$release/manifest.json" <<'PY'
import json, sys
path = sys.argv[1]
manifest = json.load(open(path))
for artefact in manifest["images"]:
    artefact["minisig_url"] = artefact["filename"] + ".minisig"
with open(path + ".tmp", "w") as f:
    json.dump(manifest, f, indent=2, sort_keys=True)
    f.write("\n")
import os
os.replace(path + ".tmp", path)
PY

echo "sign-image: signing manifest.json"
rm -f "$release/manifest.json.minisig"
minisign_run "${sign_args[@]}" -m manifest.json -t "deputyOS CE image manifest"

# Check what was just written, as deputyos-ce will.
minisign_run -V -p "/keys/$(basename "$pub")" -m manifest.json >/dev/null
for name in "${images[@]}"; do
  minisign_run -V -p "/keys/$(basename "$pub")" -m "$name" >/dev/null
done
echo "sign-image: done. Public key: $pub"
echo "  deputyos-ce image import $release --pubkey $pub"
