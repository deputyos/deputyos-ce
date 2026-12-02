<!-- SPDX-License-Identifier: Apache-2.0 -->
# The host side: `deputyos-ce` on your computer

This page explains what the `deputyos-ce` command does on your computer: how it runs agents, how it checks images, how it signs you in to an agent's page, and where it keeps its files.

The code is in three crates:

| Crate | What it is |
|---|---|
| `crates/ce-release` | The image manifest, sha256 and minisign checks, and reading files from a path, a `file://` address or an `http(s)://` address. |
| `crates/ce-host` | The image library, the agent registry, the QEMU and WSL2 drivers, the sign-in grant, and the client for an agent's own pages. |
| `crates/deputyos-ce` | The `deputyos-ce` command line. |

deputyOS CE never contacts a deputyOS service. It has no account, no built-in address and no built-in signing key. It uses the network only when you give `image import` an `http(s)://` address.

## Commands

```
deputyos-ce image import <folder|manifest.json|file|url> [--pubkey KEY] [--sha256 HEX] [--trust-unverified] [--profile P] [--target T]
deputyos-ce image list
deputyos-ce image remove <image> [--yes]
deputyos-ce agent create <name> [--profile hermes|openclaw|zeroclaw] [--image IMAGE] [--memory 4G] [--cpus N] [--start]
deputyos-ce agent start <agent> [--no-wait] [--open]
deputyos-ce agent stop <agent>
deputyos-ce agent delete <agent> [--yes]
deputyos-ce agent list
deputyos-ce agent status <agent>
deputyos-ce open <agent> [--print]
deputyos-ce chat [<agent>] [--conversation ID]
deputyos-ce ai set <agent> --base-url URL --model M [--key-stdin] [--engine E] [--name N]
deputyos-ce doctor [--install]
deputyos-ce completion <bash|zsh|fish|powershell|elvish>
deputyos-ce version
```

### Output

By default, commands print tables and plain sentences. For scripts, add `--json` or set `DEPUTYOS_CE_OUTPUT=json`:

- results go to standard output;
- errors go to standard error as `{"error":{"code":…,"message":…}}`;
- notes and progress always go to standard error.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | It worked. |
| 1 | Something went wrong. |
| 2 | The command needs something else: a usage mistake, or a missing `--sha256`, `--pubkey` or `--trust-unverified`. |
| 4 | No such agent or image, or more than one matches. |
| 5 | Something has to happen first: start the agent, import an image, or install QEMU. `doctor` also uses this code when it finds a problem. |
| 6 | An address could not be reached. |
| 7 | An image or manifest did not match its sha256 or its signature. |
| 130 | Interrupted (Ctrl-C in `chat`). |

## Drivers

Each platform's build contains only its own driver.

### Linux: QEMU with KVM

- `qemu-system-x86_64` or `qemu-system-aarch64` is found in this order:
  1. `DEPUTYOS_CE_QEMU_DIR/bin`;
  2. a `qemu/bin` folder next to the `deputyos-ce` program;
  3. your `PATH`.
- KVM is used when `/dev/kvm` is writable. Without it, QEMU falls back to TCG, which is very slow.
- Arm guests boot the `virt` machine with edk2/AAVMF UEFI firmware.
- `doctor --install` installs QEMU, its disk tools and the SSH client with your distribution's package manager (apt, dnf, pacman or zypper). It also adds you to the `kvm` group. It runs a fixed script through `sudo` in a terminal, or `pkexec` otherwise.
- deputyOS CE never bundles QEMU.

### macOS: QEMU with Hypervisor.framework (HVF)

- This is the same driver as on Linux. The accelerator is `hvf` and processes are checked with `ps`.
- Install QEMU yourself, for example with `brew install qemu`.

How each agent runs, on Linux and macOS:

- Each agent is a QEMU process with its own:
  - disk: `<data>/instances/<id>/data/disk.qcow2`, a copy of the library image;
  - QMP socket and guest-agent socket, in its runtime folder.
- On Linux, when a per-user systemd manager is available, the process runs in a `deputyos-ce-agent-<id>` user scope. Set `DEPUTYOS_CE_NO_SCOPES=1` to turn this off.
- `stop` asks the guest to power down through QMP (ACPI). After 20 seconds, it terminates QEMU instead.
- The agent's runtime folder (its QMP and guest-agent sockets) is made 0700, and `qemu.log` 0600: the guest agent can run commands in the agent as root, and the console can show the agent's sign-in address.
- A PID only counts as the agent's QEMU if that process's command line has this agent's own QMP socket on it, so a reused PID can never be signalled by mistake.

### Windows: WSL2

- Each agent is its own distro, named `deputyos-ce-<id>`.
  - It is imported from the `wsl2` image (a root file system `.tar.gz`) into the agent's runtime folder.
  - `agent delete` unregisters it.
- The image runs its services in a network namespace of its own. On every start, `deputyos-ce` publishes the agent's two loopback ports through the image's helper, `/usr/local/sbin/deputyos-wsl-net ports`.
- The agent reaches this computer at `10.0.2.2`, as a QEMU guest does:
  - `deputyos-ce` starts a hidden `deputyos-ce wsl-host-link` relay with the agent;
  - the relay keeps `wsl.exe -d <distro> -u root -- deputyctl wsl-host-link attach` processes waiting;
  - it joins each connection to `127.0.0.1:<port>` on Windows.
- WSL has one utility VM for all distros, so memory and processors are set in `.wslconfig`, not per agent.

> **Note:** The Windows and macOS code compiles in principle. The WSL2 driver's command builders are unit-tested on every platform. It has not been run on Windows or macOS here.

## Ports

Every agent gets three free loopback ports when it is created. They are all on `127.0.0.1` and never on another interface:

| Port on this computer | In the agent | What |
|---|---|---|
| `wizard_port` | 8088 | The agent's own pages: setup, chat, `/healthz`, and its APIs. |
| `gateway_port` | 8089 | The platform's own web UI, through the agent's signed-in App proxy. |
| `ssh_port` | 22 | SSH. CE has no command yet to put a key in the agent. |

If another program has taken one of a stopped agent's ports, `agent start` moves the agent to free ports.

## Images: import and trust

An image enters the library only through `image import`, and only after its bytes match a sha256 you trust. The library is in `<data>/library/images/`:

- `<sha256>.<ext>` is the image itself.
- `<sha256>.json` records what the image is and where it came from. It is written last, so its presence marks a complete, checked entry.
- One copy serves any number of agents.

### What you can import

- **A folder made by an image build** (`build/release/`, see [images.md](images.md)), or its `manifest.json`.
  - The manifest uses the image catalog schema, version 2: `images[]` with `image_id`, `target`, `profile`, `filename`, `format`, `size_bytes`, `sha256`, `url` and `minisig_url`.
  - Only images for this computer's target are imported. To import images for another target, pass `--target qemu-aarch64` (or `qemu-x86_64`, or `wsl2`).
  - `--profile` imports only that kind of agent.
- **A single image file**: a `.qcow2`, or a `.tar.gz` for WSL2.
  - The target and the kind of agent are read from the file name, like `ce-qemu-x86_64-zeroclaw.qcow2`, or from `--profile` and `--target`.
- **An `http(s)://` address** of either of the above. This is the only time anything is downloaded.

### How images are checked

| What you give | Checked by | Recorded as |
|---|---|---|
| A signed folder and `--pubkey` | `manifest.json.minisig` must verify with your key, every image must match the sha256 the manifest lists, and each image's own `.minisig` is verified too when there is one. | `signed` |
| A single file and `--sha256 HEX` | The file must hash to that sha256. | `sha256` |
| A single file with `<file>.minisig` beside it, and `--pubkey` | The signature must verify with your key. | `signed` |
| `--trust-unverified` | Nothing says who made the image. A folder's own sha256s are still checked, which catches broken copies. | `unverified` |

What happens when something is missing or doesn't match:

- If a folder is signed but you give no key, or nothing at all can be checked, the command stops with exit code 2 and says which flag to add.
- If a signature or sha256 doesn't match, it stops with exit code 7 and nothing is added.
- When a key is set but the folder isn't signed, it stops with exit code 7 unless you add `--trust-unverified`.

Rules that apply to every import:

- A folder on this computer is only read from disk. If its manifest lists an `http(s)://` address for an image, that address is ignored, and the file of that name next to the manifest is used instead.
- The bytes are hashed while they are copied, into a staging folder inside the library on the same disk. They are moved into place only after every check passes. An import never fills the disk past 2 GB free.

### The key

The key can be:

- the path of a minisign `.pub` file;
- or the key itself (the `RW…` line).

It is read from these places, in order:

1. `--pubkey`;
2. `DEPUTYOS_CE_PUBKEY`;
3. `pubkey = "…"` in the config file. A relative path there is relative to the config file's folder.

Make your own key and sign your images with `scripts/sign-image.sh`. deputyOS CE has no key of its own.

### Provenance

Each agent's data folder keeps `installed-image.json`. It records which image the disk began as: its sha256, image id, kind, how it was checked and where it came from. `agent status` shows this record.

## Signing in to an agent's page

The full deputyOS edition gets a one-time sign-in from a private service inside the agent. CE does this itself:

1. `deputyos-ce` waits until `http://localhost:<wizard_port>/healthz` answers.
2. It makes a random 32-byte token and writes `{"token":"<64 hex>","expires_at_unix":<now+100>}` into the agent, as root, at `/run/deputyos/desktop-launch.json`:
   - with QEMU, through the guest agent: `guest-file-open`, then `guest-file-write`, then `guest-file-close`. The path is fixed in code, and no command runs in the guest. The guest agent creates the file readable by everyone, so the image keeps `/run/deputyos` root only (0700), and the agent's setup service refuses a grant another user could have read;
   - with WSL2, through `wsl.exe -d <distro> -u root -- sh -c 'umask 077 && mkdir -p /run/deputyos && cat > /run/deputyos/desktop-launch.json'`. The token goes in on stdin, never on the command line.
3. It opens `http://localhost:<wizard_port>/?token=<token>`, or prints it with `open --print`. The agent's setup service accepts the token once, deletes the file and sets a session cookie.

The grant lasts 100 seconds, within the 120 the agent allows, so an agent whose clock is a little behind still accepts it. A used or expired token is worth nothing.

`chat` and `ai set` sign in the same way, then use the session cookie:

- **`chat`** uses `/api/chat/*`. Replies stream as the agent writes them. If the stream breaks, the reply is read back from the conversation instead of the message being sent again.
- **`ai set`** first sends `PUT /api/v1/local-ai` with `{engine, name, base_url, model, key?}`, then `POST /api/v1/local-ai/use`. Older pages use `POST /setup/local-ai` instead. The key is read from standard input, never from the command line. An AI engine on this computer is `http://10.0.2.2:<port>/v1` from inside the agent.

## Where things are

| | Linux | macOS | Windows |
|---|---|---|---|
| Data (library, agents, registry) | `~/.local/share/deputyos-ce` | `~/Library/Application Support/deputyOS-CE` | `%LOCALAPPDATA%\deputyOS-CE\data` |
| Runtime (PID files, QMP and guest-agent sockets) | `$XDG_RUNTIME_DIR/deputyos-ce` | `/tmp/deputyos-ce-<uid>` (socket paths must be short) | `<data>\run` |
| Config file (optional) | `~/.config/deputyos-ce/config.toml` | `~/Library/Application Support/deputyOS-CE/config.toml` | `%APPDATA%\deputyOS-CE\config.toml` |

These folder names never collide with an installed copy of the full deputyOS edition.

Inside the data folder:

```
instances.json                    the agents: name, id, kind, ports, resources
instances.lock                    serializes changes across commands
library/images/<sha256>.*         imported images
instances/<id>/data/disk.qcow2    an agent's disk (QEMU)
instances/<id>/data/installed-image.json
instances/<id>/cache/qemu.log     the agent's console and QEMU's messages
```

### Environment variables

| Variable | What it does |
|---|---|
| `DEPUTYOS_CE_DATA_DIR`, `DEPUTYOS_CE_RUNTIME_DIR`, `DEPUTYOS_CE_CONFIG` | Move the folders and the config file. |
| `DEPUTYOS_CE_PUBKEY` | The image key. |
| `DEPUTYOS_CE_OUTPUT=json` | JSON output. |
| `DEPUTYOS_CE_BOOT_TIMEOUT_SECS` | How long `agent start` and `open` wait for the agent's pages. The default is 300. |
| `DEPUTYOS_CE_QEMU_DIR` | A QEMU of your choice. |
| `DEPUTYOS_CE_DISK_CACHE=direct` | Bypass the host page cache for agent disks. |
| `DEPUTYOS_CE_NO_SCOPES` | No systemd user scopes. |
| `DEPUTYOS_CE_NO_BROWSER=1` | Print addresses instead of opening a browser. |

## Testing

- `cargo test -p ce-release -p ce-host -p deputyos-ce` covers:
  - the unit tests: manifests, signatures, the library, the registry, QEMU arguments and port forwards, the guest-agent grant write against a stand-in guest agent, the WSL2 command builders, the chat client, and local AI;
  - `crates/deputyos-ce/tests/cli.rs`, which runs the program itself.
- The no-network test runs `doctor`, `image import` and `agent list`, in one of two ways:
  - under `unshare -rn` (a network namespace with no route) where user namespaces are allowed;
  - otherwise under `strace`, failing on any `connect()` that leaves loopback.
