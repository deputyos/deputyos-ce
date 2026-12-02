<!-- SPDX-License-Identifier: Apache-2.0 -->
# Third-party software in deputyOS CE images

deputyOS CE's own code (deputyctl, deputywizard, the image role and scripts) is
Apache-2.0. An image also carries the third-party software below, each under
its own licence. Versions are pinned in [`versions.toml`](versions.toml); this
file changes with it.

Licences were checked on 2026-12-02 against upstream metadata (PyPI JSON, the
npm registry, the GitHub licence API and the projects' own licence files at the
pinned tag), read-only.

## Agent platforms (one per image)

| Component | Version | Licence | Source | How it is installed |
|---|---|---|---|---|
| Hermes Agent (`hermes-agent`) | 0.19.0, extras `messaging,mcp` | MIT | [NousResearch/hermes-agent](https://github.com/NousResearch/hermes-agent), PyPI | `pip install` into `/opt/deputyos/profiles/hermes/.venv` at build time |
| OpenClaw (`openclaw`) | 2026.11.13 | MIT | [openclaw/openclaw](https://github.com/openclaw/openclaw), npm | `npm install` into `/opt/deputyos/profiles/openclaw` at build time |
| ZeroClaw | 0.9.0 | MIT OR Apache-2.0 | [zeroclaw-labs/zeroclaw](https://github.com/zeroclaw-labs/zeroclaw) release `zeroclaw-<arch>-unknown-linux-gnu.tar.gz` | release tarball, sha256 pinned, into `/opt/deputyos/profiles/zeroclaw/release` |

## Runtimes and GBrain (memory)

| Component | Version | Licence | Source | Images |
|---|---|---|---|---|
| GBrain | 0.60.593.0 (commit `27f8b9d6287c2ba635532c7d3bc015c50e1d769b`) | MIT | [garrytan/gbrain](https://github.com/garrytan/gbrain) source tarball, sha256 pinned; its npm dependencies from its own `bun.lock` (`--frozen-lockfile`) | all; `/opt/gbrain` |
| Bun | 1.4.4 | MIT; statically links JavaScriptCore/WebKit (LGPL-2.0/2.1) — see Bun's `LICENSE.md` and [oven-sh/webkit](https://github.com/oven-sh/webkit) for the relinkable sources | [oven-sh/bun](https://github.com/oven-sh/bun) release zip, sha256 pinned | all; `/opt/bun/bin/bun` |
| Node.js | 24.23.0 (LTS) | MIT, with bundled components under their own licences (Node's `LICENSE`, kept at `/usr/share/doc/nodejs/LICENSE`) | nodejs.org official tarball, sha256 pinned | OpenClaw images; `/usr/local` |
| Python | 3.11 (Debian 12 package) | PSF-2.0 | Debian | Hermes images |

## Python packages (Hermes images)

`hermes-agent` 0.19.0 pins most of its dependencies exactly in its own
metadata; pip resolves the rest at build time. The main ones, with the
licence PyPI records for the pinned (or, for ranges, current) version:

| Area | Packages and licences |
|---|---|
| Model clients and HTTP | `openai` Apache-2.0; `httpx` BSD-3-Clause; `requests` Apache-2.0; `urllib3` MIT; `certifi` MPL-2.0; `websockets` BSD-3-Clause; `aiohttp` Apache-2.0 AND MIT |
| Web server | `fastapi` MIT; `uvicorn` BSD-3-Clause; `starlette` BSD-3-Clause; `python-multipart` Apache-2.0 |
| Data and config | `pydantic` MIT; `pyyaml` MIT; `ruamel.yaml` MIT; `jinja2` BSD-3-Clause; `Markdown` BSD-3-Clause; `python-dotenv` BSD-3-Clause; `croniter` MIT; `tzdata` Apache-2.0; `packaging` Apache-2.0 OR BSD-2-Clause; `pathspec` MPL-2.0 |
| Terminal and processes | `rich` MIT; `prompt_toolkit` BSD-3-Clause; `fire` Apache-2.0; `psutil` BSD-3-Clause; `ptyprocess` ISC; `tenacity` Apache-2.0; `concurrent-log-handler` Apache-2.0 |
| Security | `cryptography` Apache-2.0 OR BSD-3-Clause; `PyJWT` MIT |
| Images | `Pillow` MIT-CMU |
| Channels (`messaging` extra) | `python-telegram-bot` LGPL-3.0-only; `discord.py` MIT; `slack-bolt` MIT; `slack-sdk` MIT; `qrcode` BSD; `brotlicffi` MIT |
| MCP (`mcp` extra) | `mcp` MIT |

`pip show <package>` inside an image, or
`/opt/deputyos/profiles/hermes/.venv/lib/python3.11/site-packages/*.dist-info/`,
lists the exact set and each package's licence file.

## npm packages (OpenClaw images and GBrain)

- OpenClaw 2026.11.13 declares 76 direct dependencies (for example `undici`,
  `ws`, `express`, `zod`, `openai`, `@anthropic-ai/sdk`, `@google/genai`,
  `playwright-core`, `esbuild`, `@lydell/node-pty`), predominantly MIT, ISC,
  Apache-2.0 and BSD. npm resolves their ranges at build time, so the exact
  tree is recorded in the image:
  `/opt/deputyos/profiles/openclaw/node_modules/.package-lock.json`.
- GBrain's dependencies come from its `bun.lock` (for example
  `@modelcontextprotocol/sdk`, `@electric-sql/pglite`, `express`, `zod`,
  `ai`, `marked`, `web-tree-sitter`), MIT, Apache-2.0 and ISC; each keeps its
  licence file under `/opt/gbrain/node_modules/`.

## Base system

| Component | Version | Licence |
|---|---|---|
| Debian 12 (bookworm) generic cloud image | snapshot 20261130-2678 (amd64, arm64), SHA512 pinned | Debian Free Software Guidelines; per package, see `/usr/share/doc/*/copyright` |

Debian packages the role adds on top of the cloud image (all from the Debian 12
archive): `acl`, `ufw` (GPL-3.0), `fail2ban` (GPL-2.0), `apparmor` /
`apparmor-utils` (GPL-2.0), `zram-tools` (MIT), `jq` (MIT), `curl` (curl),
`avahi-daemon` / `avahi-utils` (LGPL-2.1, QEMU targets), `age` (BSD-3-Clause),
`nftables` (GPL-2.0), `unzip` (Info-ZIP), `qemu-guest-agent` (GPL-2.0, QEMU
targets), `cloud-init` (Apache-2.0 OR GPL-3.0, QEMU targets), and per platform
`python3.11-venv`, `python3.11-dev`, `build-essential`, `libsqlite3-dev`
(Hermes), `xz-utils`, `git` (OpenClaw), `git`, `libnss3` (MPL-2.0),
`libatk1.0-0`, `libcups2`, `libasound2` (LGPL; ZeroClaw).

## Not in the image

Build tools run only in containers on the build machine and are not shipped:
Packer 1.16.3 (BUSL-1.1) with its QEMU 1.1.8 and Ansible 1.1.6 plugins
(MPL-2.0), ansible-core 2.22.1 (GPL-3.0-or-later), QEMU and its UEFI firmware
(GPL-2.0, BSD-2-Clause-Patent), minisign (ISC), the Rust 1.97.1 toolchain
(MIT OR Apache-2.0) and Node.js 22 with npm (MIT; builds the chat page the
wizard embeds — the page's own dependencies are listed by `npm ls` in `web/`). QEMU on the computer that runs the image is installed by
the user, not bundled by CE. No AI model is included in any image.
