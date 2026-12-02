<!-- SPDX-License-Identifier: Apache-2.0 -->
# Building, signing and importing agent images

A deputyOS CE agent image is a Debian 12 disk with one agent platform
(Hermes Agent, OpenClaw or ZeroClaw), GBrain for long-term memory, and the
two small deputyOS CE programs that run inside it: `deputyctl` (built from
`crates/ce-ctl`) and the setup wizard and chat, `deputywizard` (from
`crates/ce-wizard`). Nothing in an image contacts a deputyOS service: there is
no account, tunnel, update feed or usage reporting. Updates are manual
(`deputyctl update` inside the agent).

| Target | Output | Runs on |
|---|---|---|
| `qemu-x86_64` | `build/ce-qemu-x86_64-<profile>.qcow2` | Linux (KVM), Windows/macOS with QEMU |
| `qemu-aarch64` | `build/ce-qemu-aarch64-<profile>.qcow2` | Apple silicon (HVF), arm64 Linux |
| `wsl2` | `build/ce-wsl2-<profile>.tar.gz` | Windows (WSL2) |

Profiles: `hermes`, `openclaw`, `zeroclaw`. ZeroClaw images are the smallest.

## What you need

- Linux with `podman` (or `docker`), `python3` 3.11 or newer, `git`, `curl`,
  `ssh-keygen` and about 10 GB of free disk. Everything else (Rust, Packer,
  Ansible, QEMU, minisign) runs in containers that the scripts build from
  `image/containers/`.
- `/dev/kvm` for a fast x86_64 build (a few minutes for ZeroClaw). Without it,
  or for `qemu-aarch64` on an x86_64 machine, QEMU emulates the CPU (TCG) and
  a build takes much longer.
- Network access during the build: it downloads the pinned Debian cloud image,
  the platform and GBrain. Each pinned download is checked against the sha256
  (sha512 for Debian) in `image/versions.toml` before it is used.

## Build

```sh
make image TARGET=qemu-x86_64 PROFILE=zeroclaw
# or: scripts/build-image.sh qemu-x86_64 zeroclaw
```

The script:

1. builds the chat page (`web/chat`, `npm ci --ignore-scripts && npm run
   build:chat` in a Node 22 container) into `crates/ce-wizard/chat-dist/`,
   then `deputyctl` and `deputywizard` in a Rust 1.97.1 Debian bookworm
   container, so they run on the image's glibc 2.36 (cross-compiled for
   `qemu-aarch64`); the wizard embeds the chat page;
2. stages the profile (`image/profiles/`), limits (`image/limits/`), the AI
   provider list and the pinned downloads into `build/staging/`;
3. runs Packer and Ansible in the builder container: Packer boots the Debian
   cloud image in QEMU, the `ce` role (`image/ansible/roles/ce/`) provisions
   it over SSH, and the disk is sealed (build user, SSH host keys and machine
   id removed; it refuses to seal if a per-agent secret is present);
4. writes the image and `build/release/manifest.json`, which lists it with
   its sha256 and size (a hard link to the image sits beside the manifest).

Useful settings: `CE_ACCEL=tcg` (no KVM), `CE_DISK_SIZE=12G`,
`CE_KEEP_CACHE=0` (drop the cached Debian image afterwards),
`CE_CONTAINER_ENGINE=docker`, `CE_GUEST_BIN_DIR=<folder>` (use prebuilt
`deputyctl` and `deputywizard`), `CE_PACKER_ON_ERROR=abort` (keep a failed build
VM for debugging). `make image-clean` removes staging, caches and
intermediate files; `build/release/` and the images stay.

### Pinned versions

`image/versions.toml` is the single list of third-party versions: Debian
snapshot, Hermes, OpenClaw and Node.js, ZeroClaw, GBrain and bun, and the
build tools. Nothing may say `latest` (the build refuses it). To bump one,
change it there with the new checksum from upstream and update
`image/THIRD_PARTY.md`.

### What the image contains

- **Security:** ufw (inbound denied except SSH, the wizard from loopback and
  the QEMU host forward, and mDNS), fail2ban, key-only SSH, AppArmor profiles
  for each platform, hardened sysctls, zram.
- **Wizard and chat:** `deputywizard.service` on port 8088 on every boot, in
  token mode. The host signs in with a one-time grant written to
  `/run/deputyos/desktop-launch.json` through the QEMU guest agent (or
  `wsl.exe`). `/healthz` needs no sign-in. The platform's own web UI is behind
  the wizard on 8089.
- **Platform:** its service in `deputyos-workloads.slice`, started on boot.
- **GBrain:** bun 1.4.4 and GBrain at the pinned commit in `/opt/bun` and
  `/opt/gbrain`, an empty keyword-only brain in the platform's data folder,
  and `gbrain.service` (loopback 127.0.0.1:7880, as the agent, no network
  beyond loopback). On the first boot, `gbrain-setup.service` runs
  `deputyctl gbrain setup`, which makes this agent's own token, adds GBrain's
  instructions, offers it to the platform as an MCP server and starts the
  service. No token is baked into the image.
  - Hermes and OpenClaw use GBrain.
  - ZeroClaw 0.9.0 can talk to MCP servers over HTTP, but deputyctl does not
    wire GBrain into ZeroClaw yet, so ZeroClaw images carry GBrain with its
    service off. `deputyctl gbrain status` shows this.
- **Local services:** the egress firewall (`deputyctl network`, re-applied at
  boot from `/etc/deputyos/network-policy.json`), local folder and removable
  drive mounts (off until allowed), local encrypted backups
  (`deputyctl backup now --local`), hooks in `/etc/deputyos/hooks.d`, mDNS
  (`deputyos.local`, QEMU targets).
- **AI:** none is baked in. Point the agent at your own provider key, or at an
  engine on your computer (Ollama, LM Studio, llama.cpp, mullama), which the
  agent reaches as `http://10.0.2.2:<port>/v1`.

Compared with the full deputyOS edition's image role, CE leaves out: the
release key, ClamAV and Magika; the tunnel client, private network, agent
migration and remote wizard; the account owner mode and the API key;
threat-list updates, air-gapped builds, the baked local model, voice, the
nightly update timers and the update feed; the resident management agent;
network shares and folders shared from other computers.

## Try it

```sh
make try TARGET=qemu-x86_64 PROFILE=zeroclaw
```

boots the image in QEMU (in the builder container) on a throwaway snapshot,
with the serial console in your terminal (`Ctrl-a x` quits):

- `curl http://127.0.0.1:18088/healthz` answers once the wizard is up;
- SSH is forwarded to 127.0.0.1:12222 (add a key through the guest agent or
  the wizard first; passwords are off);
- the QEMU guest agent socket is `build/try/qga.sock`.

For real use, import the image into deputyOS CE.

## Sign

Signing is optional and uses **your own** key; CE has no release key.

```sh
make sign                       # or: scripts/sign-image.sh
scripts/sign-image.sh --key ~/keys/my.key --no-password
```

The first run creates `~/.config/deputyos-ce/minisign.key` (password
protected unless `--no-password`) and `minisign.pub` beside it. Each image in
`build/release/` gets `<image>.minisig`, the manifest records it, and
`manifest.json` gets `manifest.json.minisig`. Building again changes the
manifest and removes its old signature: sign after the last build.

## Import

```sh
# signed folder, checked with your public key
deputyos-ce image import build/release --pubkey ~/.config/deputyos-ce/minisign.pub
# or set DEPUTYOS_CE_PUBKEY=~/.config/deputyos-ce/minisign.pub

# unsigned folder: the manifest's sha256 is checked, and you say you trust it
deputyos-ce image import build/release --trust-unverified

# a single image file, with its sha256
deputyos-ce image import build/ce-qemu-x86_64-zeroclaw.qcow2 --sha256 <hex>

deputyos-ce agent create my-agent --profile zeroclaw
deputyos-ce agent start my-agent
deputyos-ce open my-agent
```

A prebuilt image someone else built and signed is imported the same way, with
their public key and a folder or `https://` address you give.

## CI

`.github/workflows/image.yml` builds one target/profile on demand
(`workflow_dispatch`) on an Ubuntu runner with KVM and uploads the image and
`build/release/` as a workflow artefact. It does not sign: there are no
signing secrets in CI.

## What was verified

- `qemu-x86_64` / `zeroclaw` was built on Linux with KVM (about 8 minutes
  from a warm cache; the compressed qcow2 is about 930 MB) and booted with
  `make try`: `/healthz` answered on the forwarded port 9 seconds after
  start; `deputywizard`, `zeroclaw-gateway`, `ssh`, `qemu-guest-agent` and the
  firewall units were active with no failed units; a one-time grant written
  through the guest agent signed in and `/chat` served the full chat app;
  `gbrain.service` started on demand and answered `/health` in
  `deputyos-workloads.slice` (it stays off on ZeroClaw, as above).
- End to end with `deputyos-ce` and that image: signed with a throwaway key
  by `scripts/sign-image.sh` and imported with `--pubkey` (a wrong key and a
  changed sha256 both stopped with exit code 7; `--trust-unverified` imported
  the unsigned folder); `agent create --start` (2 GB) answered in about 15 s;
  `ai set` pointed it at mullama serving LFM2.5-350M on the host
  (`http://10.0.2.2:<port>/v1`, with a key); `chat` from a pipe and the chat
  page in a browser (signed in by `open --print`) both got real answers; and
  again with the agent's egress set to `airgap` (internet blocked, the host
  engine still reached). That run found and fixed ZeroClaw's 30 s gateway
  timeout (too short for a local model reading its long prompt) and a
  readable sign-in grant (`/run/deputyos` is now 0700; the image was not
  rebuilt for these, the change was applied by hand in the running agent).
- Not run end to end: `qemu-aarch64` (cross-compiled guest programs and an
  emulated CPU) and `wsl2` (the distro also relies on
  `deputyctl wsl-host-link` to reach the Windows host as 10.0.2.2), and the
  Hermes and OpenClaw images. They use the same role, pins and scripts.
