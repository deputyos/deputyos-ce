// SPDX-License-Identifier: Apache-2.0
//! Image manifests for deputyOS CE, and the checks that make an image
//! trustworthy before it is used.
//!
//! - [`manifest`]: the manifest an image build writes (`manifest.json`, the
//!   same schema the full deputyOS edition's image catalog uses, version 2),
//!   and picking an image from it.
//! - [`verify`]: sha256 of files, and detached minisign signatures checked
//!   against a public key the user chose.
//! - [`fetch`]: reading a manifest or image from a path, a `file://`
//!   address, or an `http(s)://` address. Nothing here has a default
//!   address: the network is used only for an address the caller passes.
//! - [`download`]: fetch + sha256 + optional signature, staged so a failed
//!   check never leaves an unverified file behind.

pub mod download;
pub use download::{download_and_verify, Expect};
pub mod fetch;
pub mod manifest;
pub mod verify;

pub use fetch::{fetch_small, fetch_to, fetch_to_with_progress, is_remote, Progress};
pub use manifest::{
    artefacts_in, is_valid_image_id, load_manifest, parse_manifest, pick_in, resolve_url, Artefact,
    Manifest, ManifestSource,
};
pub use verify::{
    hex, is_sha256, sha256_hex, sha256_mismatch, verify_sha256, verify_signature, TrustedKey,
    VerificationError,
};
