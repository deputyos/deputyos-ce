// SPDX-License-Identifier: Apache-2.0
//! sha256 and minisign checks.
//!
//! Signatures are checked in process with `minisign-verify`, streaming the
//! file, so an image of several gigabytes needs neither an external tool nor
//! the memory to hold it. The key is always one the user chose (`--pubkey`,
//! `DEPUTYOS_CE_PUBKEY`, or the config file); deputyOS CE has no built-in key.

use std::fmt;
use std::io::Read;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

/// A file did not match its sha256 or its signature. Carried at the root of
/// an error chain so callers can tell it from other failures (the CLI exits
/// with code 7 for it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationError(pub String);

impl fmt::Display for VerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VerificationError {}

fn failed(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(VerificationError(message.into()))
}

/// Largest file checked against an old-style (not prehashed) signature.
const LEGACY_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// A minisign public key the user trusts for images.
#[derive(Clone)]
pub struct TrustedKey {
    key: minisign_verify::PublicKey,
    /// Where it came from (a file path, or "the key given"), for messages.
    pub origin: String,
}

impl fmt::Debug for TrustedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedKey")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl TrustedKey {
    /// A key from what the user typed: the path of a minisign `.pub` file,
    /// or the key itself (the base64 line starting `RW…`).
    pub fn from_arg(value: &str) -> Result<Self> {
        let value = value.trim();
        if value.is_empty() {
            bail!("the public key is empty");
        }
        let path = Path::new(value);
        if path.is_file() {
            return Self::from_file(path);
        }
        let key = minisign_verify::PublicKey::from_base64(value)
            .or_else(|_| minisign_verify::PublicKey::decode(value))
            .map_err(|e| {
                anyhow!("{value:?} is neither a public key file nor a minisign public key ({e})")
            })?;
        Ok(Self {
            key,
            origin: "the key given".into(),
        })
    }

    /// A key from a minisign `.pub` file.
    pub fn from_file(path: &Path) -> Result<Self> {
        let key = minisign_verify::PublicKey::from_file(path)
            .map_err(|e| anyhow!("{} is not a minisign public key: {e}", path.display()))?;
        Ok(Self {
            key,
            origin: path.display().to_string(),
        })
    }

    /// Check `file` against the detached signature at `sig_path`.
    pub fn verify_file(&self, file: &Path, sig_path: &Path) -> Result<()> {
        if !sig_path.is_file() {
            return Err(failed(format!(
                "signature verification failed: no signature at {}",
                sig_path.display()
            )));
        }
        let signature = minisign_verify::Signature::from_file(sig_path).map_err(|e| {
            failed(format!(
                "signature verification failed: {} is not a minisign signature: {e}",
                sig_path.display()
            ))
        })?;
        let mut verifier = match self.key.verify_stream(&signature) {
            Ok(verifier) => verifier,
            // Older minisign signs the file itself rather than its hash;
            // that needs the whole file in memory, so only for small ones
            // (a manifest).
            Err(minisign_verify::Error::UnsupportedLegacyMode) => {
                let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(u64::MAX);
                if size > LEGACY_MAX_BYTES {
                    return Err(failed(format!(
                        "signature verification failed: {} has an old-style signature; sign \
                         it again with a current minisign",
                        file.display()
                    )));
                }
                let bytes =
                    std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
                return self.key.verify(&bytes, &signature, true).map_err(|e| {
                    failed(format!(
                        "signature verification failed for {}: {e}",
                        file.display()
                    ))
                });
            }
            Err(e) => return Err(failed(format!("signature verification failed: {e}"))),
        };
        let mut input =
            std::fs::File::open(file).with_context(|| format!("opening {}", file.display()))?;
        let mut buffer = vec![0_u8; 256 * 1024];
        loop {
            let count = input.read(&mut buffer).context("reading signed file")?;
            if count == 0 {
                break;
            }
            verifier.update(&buffer[..count]);
        }
        verifier.finalize().map_err(|e| {
            failed(format!(
                "signature verification failed for {}: {e}",
                file.display()
            ))
        })
    }
}

/// [`TrustedKey::verify_file`] with the key read from `pubkey_path`.
pub fn verify_signature(file: &Path, sig_path: &Path, pubkey_path: &Path) -> Result<()> {
    if !pubkey_path.is_file() {
        bail!("public key not found at {}", pubkey_path.display());
    }
    if !file.is_file() {
        bail!("{} not found", file.display());
    }
    TrustedKey::from_file(pubkey_path)?.verify_file(file, sig_path)
}

/// Lowercase hex sha256 of a file.
pub fn sha256_hex(path: &Path) -> Result<String> {
    if !path.is_file() {
        bail!("{} not found", path.display());
    }
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    loop {
        let count = file.read(&mut buffer).context("hashing file")?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Fail with a [`VerificationError`] unless `path` hashes to `expected`.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let expected = expected.trim().to_ascii_lowercase();
    let actual = sha256_hex(path)?;
    if actual != expected {
        return Err(failed(format!(
            "sha256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        )));
    }
    Ok(())
}

/// A sha256 mismatch found by a caller that hashed while copying.
pub fn sha256_mismatch(what: &str, expected: &str, actual: &str) -> anyhow::Error {
    failed(format!(
        "sha256 mismatch for {what}: expected {expected}, got {actual}"
    ))
}

/// 64 lowercase hex characters.
pub fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn keypair(dir: &Path) -> (minisign::KeyPair, std::path::PathBuf) {
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let pubkey = dir.join("key.pub");
        std::fs::write(&pubkey, keypair.pk.to_box().expect("pk").to_string()).expect("pk");
        (keypair, pubkey)
    }

    pub(crate) fn sign(keypair: &minisign::KeyPair, path: &Path) -> std::path::PathBuf {
        let signature = minisign::sign(
            Some(&keypair.pk),
            &keypair.sk,
            std::fs::File::open(path).expect("signed file"),
            None,
            None,
        )
        .expect("sign");
        let mut sig_path = path.as_os_str().to_owned();
        sig_path.push(".minisig");
        std::fs::write(&sig_path, signature.to_string()).expect("signature");
        sig_path.into()
    }

    #[test]
    fn signatures_verify_and_tampering_is_caught() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (keypair, pubkey) = keypair(dir.path());
        let file = dir.path().join("manifest.json");
        std::fs::write(&file, b"hello manifest\n").expect("write");
        let sig = sign(&keypair, &file);
        verify_signature(&file, &sig, &pubkey).expect("verify ok");

        // The key also works given as its base64 text.
        let text = keypair.pk.to_base64();
        TrustedKey::from_arg(&text)
            .expect("key text")
            .verify_file(&file, &sig)
            .expect("verify with key text");

        std::fs::write(&file, b"hello manifest\nX").expect("tamper");
        let err = verify_signature(&file, &sig, &pubkey).expect_err("tampered");
        assert!(format!("{err:#}").contains("signature verification failed"));
        assert!(err.downcast_ref::<VerificationError>().is_some());

        // Another key does not verify it.
        let other = tempfile::tempdir().expect("tempdir");
        let (_, other_pub) = super::tests::keypair(other.path());
        std::fs::write(&file, b"hello manifest\n").expect("restore");
        assert!(verify_signature(&file, &sig, &other_pub).is_err());
    }

    #[test]
    fn bad_keys_are_explained() {
        let err = TrustedKey::from_arg("not a key").expect_err("bad key");
        assert!(format!("{err:#}").contains("neither a public key file"));
        assert!(TrustedKey::from_arg("  ").is_err());
    }

    #[test]
    fn sha256_known_vector_and_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("abc.bin");
        std::fs::write(&p, b"abc").expect("write");
        let hex = sha256_hex(&p).expect("hash");
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        verify_sha256(&p, &hex).expect("self-consistent");
        verify_sha256(&p, &hex.to_uppercase()).expect("case-insensitive");
        let err = verify_sha256(&p, "00").expect_err("mismatch");
        assert!(format!("{err:#}").contains("sha256 mismatch"));
        assert!(err.downcast_ref::<VerificationError>().is_some());
        assert!(format!(
            "{:#}",
            sha256_hex(&dir.path().join("nope")).expect_err("missing")
        )
        .contains("not found"));
    }

    #[test]
    fn sha256_shape() {
        assert!(is_sha256(&"a".repeat(64)));
        assert!(!is_sha256(&"A".repeat(64)));
        assert!(!is_sha256("abc"));
    }
}
