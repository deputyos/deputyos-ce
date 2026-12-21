# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `deputyos-ce`: run an AI agent (Hermes Agent, OpenClaw or ZeroClaw, with GBrain memory) as a sealed virtual machine on your own computer, using QEMU with KVM on Linux, Apple's Hypervisor framework on macOS and WSL2 on Windows.
- Talk to the agent from a local chat page (127.0.0.1 only, with a one-time sign-in link) or from the terminal.
- Image verification against a trusted minisign signature or a given SHA-256; unverified images need `--trust-unverified`.
- Agent image builds for `qemu-x86_64`, `qemu-aarch64` and `wsl2`, with a manual `image` workflow.
- Each agent gets a private runtime folder and console log.

### Fixed

- Agents' pages are reached on 127.0.0.1 rather than `localhost`.
- Windows: local images and `file://` addresses use plain paths.

### Security

- Dependency advisories fixed; `cargo deny` runs in CI on the pinned toolchain.
- The one-time sign-in grant is kept away from the agent's own user.

[Unreleased]: https://github.com/deputyos/deputyos-ce/commits/main
