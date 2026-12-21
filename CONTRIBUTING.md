# Contributing to deputyOS CE

Thank you for helping. A few things keep this project what it is:

- **Local only.** deputyOS CE never talks to a service of its own: no accounts, no usage reporting, no remote
  access, nothing fetched without the user asking. Changes that add a connection will not be accepted.
  `scripts/check-clean.sh` runs in CI to enforce this.
- **Small.** It runs an agent image and the agent in it. Features beyond that belong in agents, or in your
  own fork.
- **Licence.** Contributions are accepted under Apache-2.0 (see LICENSE). Add an
  `SPDX-License-Identifier: Apache-2.0` header to new source files.

## Building and testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
bash scripts/check-clean.sh
npm ci && npm run build:chat   # the chat page served inside the agent
```

Building agent images needs Linux with KVM and Podman or Docker: see [docs/images.md](docs/images.md).

## Pull requests

Keep them focused, explain the why, and include tests. For anything large, open an issue first.

## Releasing

1. Move the `[Unreleased]` entries in [CHANGELOG.md](CHANGELOG.md) into a new `## [X.Y.Z] - YYYY-MM-DD` section, and bump the crate versions in `crates/*/Cargo.toml` to match.
2. Tag the release commit `vX.Y.Z` and push the tag (`git tag vX.Y.Z && git push origin vX.Y.Z`).
3. The release workflow publishes a GitHub Release with that changelog section as its notes. It fails if the section is missing.
