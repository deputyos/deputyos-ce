<!-- SPDX-License-Identifier: Apache-2.0 -->
# Inside the agent

Every deputyOS CE agent is a small Linux machine (a QEMU VM or a WSL2 distro)
running one agent platform — Hermes Agent, OpenClaw or ZeroClaw — plus two
deputyOS CE programs:

| Program | Built from | What it is |
|---|---|---|
| `/usr/local/bin/deputyctl` | `crates/ce-ctl` | The management CLI: the platform's lifecycle, health, AI provider, network policy, drives, local backups, GBrain. |
| `/usr/local/bin/deputywizard` | `crates/ce-wizard` (+ `web/chat`) | The setup page and the chat page, on port 8088. |

Neither talks to a deputyOS service. There is no account, sign-in, tunnel,
remote access, update feed, usage reporting or hosted AI. The only network
traffic they cause is what you ask for: the AI provider you configure, the
platform's own package registry when you run `deputyctl update`, and the
provider check in `deputyctl model test`.

## Services and ports

| Unit | Port (in the agent) | What |
|---|---|---|
| `deputywizard.service` | 8088 (all interfaces) | `deputywizard serve --app-port 8089 --production`, as root. Setup, chat, `/healthz`. |
| (same process) | 8089 | The App proxy: the platform's own web UI (OpenClaw's Control UI, the Hermes dashboard), behind its own one-time sign-in. |
| the platform's unit (`hermes-gateway.service`, `openclaw-gateway.service`, …) | loopback only | The agent itself. |
| `gbrain.service` | 127.0.0.1:7880 | GBrain's MCP server (Hermes and OpenClaw images). |
| `deputyos-network-apply.service` | — | Loads the egress firewall at boot. |
| `deputyos-mounts.service` | — | Mounts the shared folders in the mounts policy. |
| `sshd` | 22 | Key-only. |

The host's `deputyos-ce` CLI forwards `127.0.0.1:<port>` on your computer to
8088, 8089 and (optionally) 22. Under QEMU's user networking your computer is
`10.0.2.2` from inside the agent; under WSL2, `deputyctl wsl-host-link`
(started by `deputyos-wsl-host.service`) relays `10.0.2.2:<port>` to Windows
through `deputyos-ce`.

## Signing in

The wizard runs in token mode. Two ways in:

1. **The host's one-time grant** (what `deputyos-ce open`, `chat` and `ai set`
   use). The host writes `{"token":"<64 hex>","expires_at_unix":<now+120>}`
   to `/run/deputyos/desktop-launch.json` through the QEMU guest agent (or
   `wsl.exe -u root`), then opens `http://localhost:<port>/?token=<hex>`.
   The wizard accepts a grant only while it is unexpired and no more than
   120 s in the future, compares it in constant time, deletes the file and
   sets an `HttpOnly` session cookie (`deputyos-desktop-session`, 1 hour).
   Each grant signs in once.
   - `/run/deputyos` is root only (0700, from `deputywizard.service` and
     `/etc/tmpfiles.d/deputyos.conf`). The QEMU guest agent creates the grant
     readable and writable by everyone (0666), so the folder is what keeps the
     agent's own user (`agent`) from reading or replacing it.
   - The wizard also refuses a grant that someone else could have read or
     planted: a link, a file not owned by the folder's owner, a folder anyone
     can write to, or a file and folder both open to other users. Such a
     grant is deleted and never signs anyone in. An expired grant is deleted
     too.
2. **The launch token** printed by the wizard at start (also in
   `/run/deputyos/wizard.token` and `/run/deputyos/wizard.url`, mode 0600,
   and as a QR code on tty1 by
   `deputyos-qr-on-tty.service`). Single use.

`/healthz` and `/static/style.css` are the only unauthenticated routes.
A path that isn't a route is a plain 404, signed in or not.

## Wizard routes

| Route | Purpose |
|---|---|
| `GET /` | Redirects to `/setup` until set up, then `/chat`. |
| `GET/POST /setup`, `POST /setup/local-ai` | Guided setup: pick an AI provider and paste its key, or use the model set with `ai set`. |
| `GET/PUT/DELETE /api/v1/local-ai`, `POST /api/v1/local-ai/use` | The "AI by address" offer (`{engine, name, base_url, model, key?}`) and connecting the platform to it. |
| `/wizard/{system,profile,provider,channels,egress,ssh,drives,review,done}`, `POST /wizard/review/apply` | The step-by-step wizard (advanced). |
| `GET /chat`, `/chat/assets/*` | The chat app (embedded `chat-dist`, works offline). |
| `/api/chat/info`, `/api/chat/conversations[/:id[/messages]]`, `/api/chat/uploads`, `/api/chat/files/:id` | The chat API (server-sent events while a reply streams; `?wait=false` to poll). |
| `/api/v1/memory[...]`, `/api/v1/persona` | What Hermes remembers (and GBrain's pages), and the agent's personality. |
| `/api/v1/routines[...]` | Routines and watches (Hermes' own cron jobs); results are posted into the chat. |
| `/mounts`, `/mounts/remove`, `/mounts/network-add` | Shared folders and SMB/NFS shares. |
| `GET /healthz` | `ok`, unauthenticated. |

## deputyctl

```
deputyctl init                              run the wizard in the foreground
deputyctl profile list|status|switch|validate
deputyctl up|down|restart|status|logs|shell
deputyctl doctor | repair | limits | version | software
deputyctl model list|set|test               providers.json + /etc/deputyos/secrets.env
deputyctl update --check|--apply            the platform, from its own registry, by hand
deputyctl storage report|clean
deputyctl network status|mode|lock|unlock|render|apply|allow add|allow remove
deputyctl mounts list|add|remove|network-add|apply|health
deputyctl backup now|list|schedule|recovery-key init|export|import
deputyctl restore list|local --snapshot <id>
deputyctl audit emit|list
deputyctl cost [set|reset|ledger] | quiet-hours [set]
deputyctl gbrain setup [--no-start] | status
deputyctl factory-reset
deputyctl wsl-host-link serve|attach        (hidden; WSL2 only)
```

Nothing updates by itself: `deputyctl update --apply` backs up locally,
installs the platform's newest version, and rolls back if it isn't healthy.

## Files

| Path | What |
|---|---|
| `/etc/deputyos/active-profile` | The platform (`hermes`, `openclaw`, `zeroclaw`). |
| `/etc/deputyos/profiles/<id>.toml` | Profile manifests (from `image/profiles/`). |
| `/etc/deputyos/providers.json` | The AI providers offered (bring your own key; `custom` for any OpenAI-compatible address). |
| `/etc/deputyos/secrets.env` | Provider keys, mode 0600. |
| `/etc/deputyos/local-ai.json` | The model set by `deputyos-ce ai set`. |
| `/etc/deputyos/network-policy.json` | Egress mode and allow-list (empty by default). |
| `/etc/deputyos/firewall.d/deputyos.nft` | The rendered firewall (`table inet deputyos`). |
| `/etc/deputyos/mounts-policy.json` | Shared folders. |
| `/etc/deputyos/plugins.json` | GBrain's state and token, mode 0600. |
| `/etc/deputyos/backup-recovery-key` | The key local backups are encrypted to, mode 0600. Export it and keep it safe. |
| `/var/lib/deputyos/wizard-state.json` | Wizard answers (no secrets). |
| `/var/lib/deputyos/backups/` | Local encrypted backups (`<id>.age` + `<id>.json`). |
| `/run/deputyos/` | Root only (0700): the host's one-time grant `desktop-launch.json` (consumed on use), the launch token. |
| `<data dir>/chats/`, `<data dir>/uploads/` | Conversations and attachments (the data dir is the platform's, e.g. `/home/agent/.hermes`). |

## How AI is configured

CE ships no model and no hosted AI. Choose one of:

- **A provider and your key** (`/setup`, or `deputyctl model set`): OpenRouter,
  Anthropic, OpenAI, Google AI Studio, Bedrock, Nous Portal, NVIDIA NIM,
  Ollama Cloud, Z.ai, Kimi, MiniMax, Xiaomi MiMo, Hugging Face, or `custom`.
  The key goes to `/etc/deputyos/secrets.env` and to the platform's own
  configuration; it is sent only to that provider.
- **A model you run** — Ollama, LM Studio, llama.cpp, mullama, vLLM, Jan — on
  your computer or anywhere with an OpenAI-compatible API. From the host:

  ```sh
  deputyos-ce ai set <agent> --base-url http://10.0.2.2:11434/v1 --model llama3.2:3b
  ```

  This stores the offer with `PUT /api/v1/local-ai` and connects the platform
  with `POST /setup/local-ai`. With the egress policy at `airgap`, the agent
  can still reach `10.0.2.2` (it is on the local network), so a model on your
  computer keeps working with the internet blocked.

## Network policy

`open` (default), `whitelist` or `airgap`, enforced by one nftables table
(`inet deputyos`) so ufw's own tables are untouched. `whitelist` allows only
the hosts you add (`deputyctl network allow add api.openai.com`), resolved
and pinned when the policy is applied, plus the local network and mDNS. No
host is ever on the list by default.

## GBrain

[GBrain](https://github.com/garrytan/gbrain) (MIT) is a long-term memory: pages
about people, companies and facts the agent checks before it answers and adds
to as it works. The image installs it at build time — bun 1.4.4 at
`/opt/bun/bin/bun`, GBrain at the pinned commit in `/opt/gbrain`, checked
against the sha256s in `image/versions.toml` — so nothing is downloaded when
the agent runs.

`deputyctl gbrain setup` (run once at first boot by `gbrain-setup.service`,
and again by the wizard after it configures the platform) is idempotent:

1. creates the brain in the platform's data folder (`$GBRAIN_HOME/.gbrain`,
   so local backups include it), keyword-only and keyless (`init --pglite
   --no-embedding`: nothing goes to an embedding provider);
2. creates the token the platform uses and records it in
   `/etc/deputyos/plugins.json`;
3. adds GBrain's "check the brain first" instructions to the platform (Hermes'
   `SOUL.md` once it has content, OpenClaw's workspace `AGENTS.md`), removing
   Hermes' per-turn hook where Hermes can't run it;
4. starts `gbrain.service`: `gbrain serve --http` on 127.0.0.1:7880 as the
   `agent` user, with `IPAddressDeny=any`/`IPAddressAllow=localhost` (nothing
   in the brain can leave the machine through it), writing only the data
   folder.

`deputywizard` then registers it with the platform as the `gbrain` MCP server
(`http://127.0.0.1:7880/mcp` with its bearer token): `mcp_servers.gbrain` in
Hermes' `config.yaml`, `mcp.servers.gbrain` in OpenClaw's `openclaw.json`. It
re-checks whenever `/etc/deputyos/plugins.json` changes, and only touches its
own entries. The memory page (`/api/v1/memory`) lists GBrain's pages next to
Hermes' own memory.

`deputyctl gbrain status` shows whether it is installed, set up and running.
ZeroClaw images don't wire GBrain in: the ZeroClaw adapter has no MCP support
in this release.

## Building

```sh
cargo build --release -p ce-ctl -p ce-wizard          # deputyctl, deputywizard
npm ci --ignore-scripts && npm run build:chat          # web/chat -> crates/ce-wizard/chat-dist
```

`crates/ce-wizard/build.rs` embeds `chat-dist/` (no network; without it,
`/chat` falls back to a plain page). The image build compiles both programs
in a Debian bookworm container for `x86_64-unknown-linux-gnu` and
`aarch64-unknown-linux-gnu`.

Tests: `cargo test -p ce-ctl -p ce-wizard` and `npm test` (vitest, web/chat).
