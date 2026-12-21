# deputyOS CE

[![CI](https://github.com/deputyos/deputyos-ce/actions/workflows/ci.yml/badge.svg)](https://github.com/deputyos/deputyos-ce/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/deputyos/deputyos-ce)](LICENSE)

**Run an AI agent in its own virtual machine on your computer. Nothing else.**

deputyOS CE (Community Edition) is the open-source core of [deputyOS](https://www.deputyos.com/). It takes an
agent image, runs it as a sealed virtual machine on your own computer, and lets you talk to the agent from your
browser or your terminal. It has no accounts, no remote access and no services of its own: it never connects
anywhere unless you give it an address.

- **Three agents:** [Hermes Agent](https://github.com/NousResearch/hermes-agent),
  [OpenClaw](https://github.com/openclaw/openclaw) and [ZeroClaw](https://github.com/zeroclaw-labs/zeroclaw),
  with [GBrain](https://gbrain.io/) built into every image as the agent's long-term memory (wired into
  Hermes and OpenClaw).
- **Contained:** each agent is its own virtual machine (QEMU with KVM on Linux, Apple's Hypervisor framework on
  macOS, WSL2 on Windows). It sees nothing of your computer that you don't share with it.
- **Any AI:** your own provider's key, or an AI engine running on your computer (Ollama, LM Studio,
  llama.cpp, [mullama](https://github.com/local-llm-net/mullama)), so everything can stay on your machine.
- **Verified images:** images are checked against a signature you trust or a checksum you give.
- **Apache-2.0.**

## Quick start

```sh
# 1. Check this computer (and install QEMU on Linux with --install)
deputyos-ce doctor

# 2. Build an agent image (Linux with KVM and Podman or Docker; PROFILE=hermes or openclaw
#    for the others), sign it with your own key, and import it
make image TARGET=qemu-x86_64 PROFILE=zeroclaw
scripts/sign-image.sh        # creates ~/.config/deputyos-ce/minisign.key the first time
deputyos-ce image import build/release --pubkey ~/.config/deputyos-ce/minisign.pub
#    (or, unsigned: deputyos-ce image import build/release --trust-unverified)

# 3. Create and start an agent
deputyos-ce agent create helper --profile zeroclaw --start

# 4. Point it at an AI: here, an engine on this computer (seen from the agent as 10.0.2.2)
deputyos-ce ai set helper --base-url http://10.0.2.2:11434/v1 --model qwen3:8b

# 5. Talk to it
deputyos-ce open helper      # the chat page in your browser
deputyos-ce chat helper      # or right here in the terminal
echo "What can you do?" | deputyos-ce chat helper    # one question from a script
```

A model on your own computer keeps working with the agent's internet blocked:
choose **Airgap** in the agent's network step (`/wizard/egress` on its page), or
run `deputyctl network mode airgap && deputyctl network apply` inside it. A small
model on a CPU can take a minute to start a reply: the agent sends it long
instructions.

Using an online provider instead: `deputyos-ce ai set helper --base-url https://api.example.com/v1 --model NAME --key-stdin`
and paste the key.

## Commands

| Command | What it does |
|---|---|
| `image import <folder\|manifest.json\|file\|url>` | Add an image. A signed folder is checked with `--pubkey` (or `DEPUTYOS_CE_PUBKEY`); a bare file needs `--sha256`; otherwise `--trust-unverified`. |
| `image list`, `image remove` | Images on this computer |
| `agent create <name> --profile hermes\|openclaw\|zeroclaw` | A new agent (`--memory`, `--cpus`, `--image`, `--start`) |
| `agent start\|stop\|status\|delete <name>`, `agent list` | Run and manage agents |
| `open <name>` | The agent's chat page in your browser, signed in |
| `chat [<name>]` | Chat in the terminal, with streamed replies (`/new`, `/attach`, `/exit`) |
| `ai set <name> --base-url URL --model M` | Which AI the agent uses (`--key-stdin` for a key) |
| `doctor [--install]` | Check virtualisation, QEMU and disk space |
| `completion <shell>`, `version` | |

Every command prints a readable table by default and JSON with `--json` (or `DEPUTYOS_CE_OUTPUT=json`).
Exit codes: 0 ok, 1 error, 2 usage, 4 not found, 5 not ready, 6 network, 7 verification failed, 130 interrupted.

## How it fits together

```
your computer                                   the agent's virtual machine
┌───────────────────────────┐                   ┌──────────────────────────────────────┐
│ deputyos-ce               │   QEMU / WSL2     │ deputywizard  :8088  setup + chat    │
│  image library (verified) │ ───────────────▶  │ deputyctl            agent controls  │
│  agents, ports            │  127.0.0.1 only   │ Hermes / OpenClaw / ZeroClaw         │
│  browser / terminal chat  │ ◀───────────────  │ GBrain        :7880  memory (MCP)    │
└───────────────────────────┘                   └──────────────────────────────────────┘
        ▲  optional: an AI engine on this computer, reached by the agent as 10.0.2.2
```

- [docs/host.md](docs/host.md): drivers, image import and trust, the one-time sign-in link, where data lives
- [docs/guest.md](docs/guest.md): what runs inside the agent, AI settings, the firewall, GBrain
- [docs/images.md](docs/images.md): building, signing and importing images

## Building from source

```sh
cargo build --release -p deputyos-ce     # the command, for Linux, macOS or Windows
npm ci --ignore-scripts && npm run build:chat
```

Requirements to run agents: Linux with KVM and QEMU, macOS on Apple silicon with QEMU (`brew install qemu`),
or Windows 10/11 with WSL2.

## What CE is not

CE is deliberately small. The full deputyOS app adds one-click local AI, more agents, phone and web access,
backups, sharing and optional cloud machines; see [deputyos.com](https://www.deputyos.com/). CE does not include
or contact any of those services.

## Contributing, security, licence

- [CONTRIBUTING.md](CONTRIBUTING.md): local-only and small by design; `scripts/check-clean.sh` enforces it.
- [SECURITY.md](SECURITY.md): report vulnerabilities to security@deputyos.com.
- Licensed under [Apache-2.0](LICENSE). The agent images install third-party software under its own
  licences: see [image/THIRD_PARTY.md](image/THIRD_PARTY.md). "deputyOS" is a trademark: see
  [TRADEMARKS.md](TRADEMARKS.md).
