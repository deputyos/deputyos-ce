// SPDX-License-Identifier: Apache-2.0
//! Fetch an image and check it before anything can use it.
//!
//! The bytes are staged next to `dest` and only moved into place once the
//! sha256 (always) and the signature (when one is asked for) check out, so a
//! failed or interrupted download never leaves an unchecked image where a
//! good one is expected. The sha256 is checked first: a broken download is
//! the common case and its message is the clearest.

use std::path::Path;

use anyhow::{Context, Result};

use crate::fetch::{fetch_small, fetch_to_with_progress, Progress};
use crate::verify::{sha256_mismatch, TrustedKey, VerificationError};

/// What to check the fetched bytes against.
pub struct Expect<'a> {
    /// The sha256 they must have. `None` accepts whatever arrives (the
    /// caller then records it as unverified).
    pub sha256: Option<&'a str>,
    /// A detached signature (its location) and the key to check it with.
    pub signature: Option<(&'a str, &'a TrustedKey)>,
}

/// Fetch `location` into `dest` and check it. Returns the sha256 of the
/// bytes now at `dest`.
pub fn download_and_verify(
    location: &str,
    dest: &Path,
    expect: Expect<'_>,
    progress: Option<Progress<'_>>,
) -> Result<String> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let staging = tempfile::tempdir_in(parent).context("staging the download")?;
    let image = staging.path().join("image");
    let actual = fetch_to_with_progress(location, &image, progress)
        .with_context(|| format!("reading {location}"))?;

    if let Some(expected) = expect.sha256 {
        let expected = expected.trim().to_ascii_lowercase();
        if actual != expected {
            return Err(sha256_mismatch(location, &expected, &actual));
        }
    }

    if let Some((sig_location, key)) = expect.signature {
        let sig_bytes = fetch_small(sig_location)
            .with_context(|| format!("reading the signature {sig_location}"))?
            .ok_or_else(|| {
                anyhow::Error::new(VerificationError(format!(
                    "signature verification failed: no signature at {sig_location}"
                )))
            })?;
        let sig = staging.path().join("image.minisig");
        std::fs::write(&sig, sig_bytes).context("staging the signature")?;
        key.verify_file(&image, &sig)?;
    }

    std::fs::rename(&image, dest).context("putting the checked image in place")?;
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_sha256_leaves_the_old_file_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        std::fs::write(&src, b"hello world").expect("write");
        let dest = dir.path().join("dest.bin");
        std::fs::write(&dest, "existing").expect("existing");
        let err = download_and_verify(
            src.to_str().expect("utf8"),
            &dest,
            Expect {
                sha256: Some(&"0".repeat(64)),
                signature: None,
            },
            None,
        )
        .expect_err("mismatch");
        assert!(format!("{err:#}").contains("sha256 mismatch"), "{err:#}");
        assert!(err.downcast_ref::<VerificationError>().is_some());
        assert_eq!(std::fs::read_to_string(&dest).expect("dest"), "existing");
    }

    #[test]
    fn signed_images_are_checked_and_moved_into_place() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let pubkey = dir.path().join("k.pub");
        std::fs::write(&pubkey, keypair.pk.to_box().expect("pk").to_string()).expect("pk");
        let key = TrustedKey::from_file(&pubkey).expect("key");
        let src = dir.path().join("img.qcow2");
        std::fs::write(&src, b"image bytes").expect("write");
        let sig = minisign::sign(
            Some(&keypair.pk),
            &keypair.sk,
            std::fs::File::open(&src).expect("open"),
            None,
            None,
        )
        .expect("sign");
        let sig_path = dir.path().join("img.qcow2.minisig");
        std::fs::write(&sig_path, sig.to_string()).expect("sig");
        let sha = crate::sha256_hex(&src).expect("sha");

        let dest = dir.path().join("out/img.qcow2");
        let got = download_and_verify(
            src.to_str().expect("utf8"),
            &dest,
            Expect {
                sha256: Some(&sha),
                signature: Some((sig_path.to_str().expect("utf8"), &key)),
            },
            None,
        )
        .expect("verified");
        assert_eq!(got, sha);
        assert_eq!(std::fs::read(&dest).expect("dest"), b"image bytes");

        // A signature for other bytes is refused.
        std::fs::write(&src, b"other bytes").expect("swap");
        let err = download_and_verify(
            src.to_str().expect("utf8"),
            &dir.path().join("out/second.qcow2"),
            Expect {
                sha256: None,
                signature: Some((sig_path.to_str().expect("utf8"), &key)),
            },
            None,
        )
        .expect_err("bad signature");
        assert!(format!("{err:#}").contains("signature verification failed"));
        assert!(!dir.path().join("out/second.qcow2").exists());
    }
}
