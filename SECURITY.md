# Security

## Reporting a vulnerability

Please report security problems privately by email to **security@deputyos.com**, not in public issues.
Include what you found, how to reproduce it, and the version (`deputyos-ce version`). We will acknowledge
your report, keep you updated, and credit you when a fix ships, if you want.

## Security model, in short

- Each agent runs in its own virtual machine (QEMU with KVM on Linux, Apple's Hypervisor framework on macOS,
  WSL2 on Windows). It cannot see your files or your other agents unless you share a folder with it.
- deputyOS CE makes no network connections of its own. It downloads nothing unless you give it an address.
- Images are checked before use: against a minisign signature you trust, or a SHA-256 you provide. Unverified
  images need an explicit `--trust-unverified`.
- The agent's chat page listens only on this computer (127.0.0.1) and needs a one-time sign-in link that
  `deputyos-ce open` creates.

See [docs/host.md](docs/host.md) and [docs/guest.md](docs/guest.md) for details.
