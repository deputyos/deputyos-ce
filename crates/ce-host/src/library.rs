// SPDX-License-Identifier: Apache-2.0
//! The image library: images that have been imported and checked, kept by
//! their sha256 so any number of agents can be made from one copy.
//!
//! Layout under `config::data_dir()/library`:
//!
//! ```text
//! images/<sha256>.<ext>    the image
//! images/<sha256>.json     what it is and where it came from; written last,
//!                          so its presence marks a complete, checked entry
//! images/<sha256>.lock     held while it is imported or removed
//! ```
//!
//! An image enters only through [`Library::import`], and only after its
//! bytes matched a sha256 the user trusts:
//!
//! - **signed** — a manifest (or the image itself) signed with the key the
//!   user gave (`--pubkey`, `DEPUTYOS_CE_PUBKEY`, the config file), and the
//!   image matching the sha256 that manifest lists;
//! - **sha256** — a bare image matching the `--sha256` the user typed;
//! - **unverified** — the user said `--trust-unverified`. A manifest's own
//!   sha256s are still checked (that catches broken copies), but nothing
//!   says who made it.
//!
//! A local folder is only ever read from disk: an address inside its
//! manifest is ignored in favour of the file beside it. The network is used
//! only when the user imports from an `http(s)://` address.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use ce_release::{
    download_and_verify, fetch_small, is_remote, is_sha256, load_manifest, Artefact, Expect,
    ManifestSource, Progress, TrustedKey, VerificationError,
};
use serde::{Deserialize, Serialize};

use crate::config;

/// How an image was checked when it was imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Signed with the user's key.
    Signed,
    /// Matched a sha256 the user gave.
    Sha256,
    /// Imported with `--trust-unverified`.
    Unverified,
}

impl Trust {
    pub fn as_str(self) -> &'static str {
        match self {
            Trust::Signed => "signed",
            Trust::Sha256 => "sha256",
            Trust::Unverified => "unverified",
        }
    }
}

/// One image in the library.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryImage {
    pub sha256: String,
    /// `qemu-x86_64`, `qemu-aarch64` or `wsl2`.
    pub target: String,
    pub profile: String,
    pub image_id: String,
    #[serde(default)]
    pub built_at: Option<String>,
    pub channel: String,
    pub filename: String,
    pub format: String,
    pub size_bytes: u64,
    pub added_at: u64,
    pub trust: Trust,
    /// Where it was imported from (a path or the address given).
    pub source: String,
}

/// What the user trusts for an import.
#[derive(Debug, Clone, Default)]
pub struct ImportTrust {
    /// The key signed images and manifests are checked with.
    pub pubkey: Option<TrustedKey>,
    /// The sha256 a bare image must have (with a manifest: which image).
    pub sha256: Option<String>,
    /// Import without a signature or a sha256 the user gave.
    pub trust_unverified: bool,
}

/// What to import.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub trust: ImportTrust,
    /// Only this kind of agent (from a manifest), or what a bare image is.
    pub profile: Option<String>,
    /// The target to import for: this computer's, normally. A bare image's
    /// own name or format wins when it says.
    pub target: String,
}

/// More is needed before an image can be trusted: a key, a sha256, or
/// `--trust-unverified`. (The command line exits with a usage error.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustNeeded(pub String);

impl std::fmt::Display for TrustNeeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TrustNeeded {}

fn trust_needed<T>(message: impl Into<String>) -> Result<T> {
    Err(anyhow::Error::new(TrustNeeded(message.into())))
}

/// The result of an import.
#[derive(Debug, Clone, Serialize)]
pub struct ImportReport {
    /// The images now in the library (newly added or already there).
    pub images: Vec<ImportedImage>,
    /// Images in a manifest left out (another target or kind), as
    /// `profile (target)`.
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportedImage {
    #[serde(flatten)]
    pub image: LibraryImage,
    /// `false` when the library already had it.
    pub added: bool,
}

/// The library on disk.
#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
}

impl Library {
    /// The library in the data folder.
    pub fn open() -> Self {
        Self::at(config::data_dir().join("library"))
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn images_dir(&self) -> PathBuf {
        self.root.join("images")
    }

    /// Where an image's bytes are.
    pub fn image_path(&self, image: &LibraryImage) -> PathBuf {
        self.images_dir().join(format!(
            "{}.{}",
            image.sha256,
            artefact_suffix(&image.filename)
        ))
    }

    fn metadata_path(&self, sha256: &str) -> PathBuf {
        self.images_dir().join(format!("{sha256}.json"))
    }

    fn lock(&self, sha256: &str) -> Result<std::fs::File> {
        let dir = self.images_dir();
        std::fs::create_dir_all(&dir).context("creating the image library")?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(format!("{sha256}.lock")))
            .context("opening the image lock")?;
        lock.lock()
            .context("waiting for another import of this image")?;
        Ok(lock)
    }

    /// Every complete entry, newest build first.
    pub fn images(&self) -> Result<Vec<LibraryImage>> {
        let entries = match std::fs::read_dir(self.images_dir()) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).context("reading the image library"),
        };
        let mut images = Vec::new();
        for entry in entries {
            let path = entry.context("reading the image library")?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(image) = serde_json::from_slice::<LibraryImage>(&bytes) else {
                continue;
            };
            if is_sha256(&image.sha256) && self.image_path(&image).is_file() {
                images.push(image);
            }
        }
        images.sort_by(|a, b| newest_first(b, a));
        Ok(images)
    }

    /// The entry with exactly this sha256.
    pub fn find(&self, sha256: &str) -> Option<LibraryImage> {
        if !is_sha256(sha256) {
            return None;
        }
        let image: LibraryImage =
            serde_json::from_slice(&std::fs::read(self.metadata_path(sha256)).ok()?).ok()?;
        (image.sha256 == sha256 && self.image_path(&image).is_file()).then_some(image)
    }

    /// The image someone means by `selector`: its sha256, the start of it
    /// (8 characters or more), or its image id. Two matches is an error.
    pub fn select(&self, selector: &str) -> Result<LibraryImage> {
        let wanted = selector.trim().to_ascii_lowercase();
        let images = self.images()?;
        let matches: Vec<&LibraryImage> = images
            .iter()
            .filter(|i| {
                i.sha256 == wanted
                    || (wanted.len() >= 8 && i.sha256.starts_with(&wanted))
                    || i.image_id.eq_ignore_ascii_case(selector.trim())
            })
            .collect();
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(anyhow::Error::new(crate::target::TargetError::NotFound {
                selector: selector.to_string(),
            }))
            .context("no such image; `deputyos-ce image list` shows them"),
            several => bail!(
                "{} images match {selector:?}; use more of the sha256: {}",
                several.len(),
                several
                    .iter()
                    .map(|i| &i.sha256[..12])
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// The newest image for `target` (and `profile`). Without a profile, only
    /// an unambiguous choice (one kind of agent) is returned.
    pub fn newest(&self, target: &str, profile: Option<&str>) -> Result<Option<LibraryImage>> {
        let candidates: Vec<LibraryImage> = self
            .images()?
            .into_iter()
            .filter(|image| image.target == target)
            .filter(|image| profile.is_none_or(|p| image.profile == p))
            .collect();
        if profile.is_none()
            && candidates
                .iter()
                .any(|image| image.profile != candidates[0].profile)
        {
            return Ok(None);
        }
        Ok(candidates.into_iter().next())
    }

    /// Remove an image (agents made from it keep their own disk).
    pub fn remove(&self, sha256: &str) -> Result<LibraryImage> {
        let image = self
            .find(sha256)
            .ok_or_else(|| anyhow!("no image {sha256} in the library"))?;
        let _lock = self.lock(sha256)?;
        std::fs::remove_file(self.metadata_path(sha256)).context("removing the image record")?;
        std::fs::remove_file(self.image_path(&image)).context("removing the image")?;
        let _ = std::fs::remove_file(self.images_dir().join(format!("{sha256}.lock")));
        Ok(image)
    }

    /// Import from a folder made by an image build (or its `manifest.json`),
    /// a bare image file, or an `http(s)://` address of either.
    pub fn import(
        &self,
        source: &str,
        options: &ImportOptions,
        mut progress: Option<Progress<'_>>,
    ) -> Result<ImportReport> {
        if let Some(sha) = &options.trust.sha256 {
            if !is_sha256(&sha.trim().to_ascii_lowercase()) {
                bail!("--sha256 must be 64 hexadecimal characters, not {sha:?}");
            }
        }
        if is_manifest_source(source) {
            let manifest = load_manifest(source)?;
            self.import_manifest(&manifest, options, progress)
        } else {
            let image = self.import_file(source, options, reborrow(&mut progress))?;
            Ok(ImportReport {
                images: vec![image],
                skipped: Vec::new(),
            })
        }
    }

    fn import_manifest(
        &self,
        src: &ManifestSource,
        options: &ImportOptions,
        mut progress: Option<Progress<'_>>,
    ) -> Result<ImportReport> {
        let trust = options.trust.clone();
        let level = match (src.is_signed(), &trust.pubkey, trust.trust_unverified) {
            (true, Some(key), _) => {
                src.verify_with(key)?;
                Trust::Signed
            }
            (true, None, true) | (false, _, true) => Trust::Unverified,
            (true, None, false) => {
                return trust_needed(format!(
                    "{} is signed. Give the public key it was signed with: --pubkey <file or key> \
                     (or set DEPUTYOS_CE_PUBKEY). To import it without checking who made it, add \
                     --trust-unverified.",
                    src.origin
                ))
            }
            (false, Some(_), false) => {
                return Err(anyhow::Error::new(VerificationError(format!(
                    "signature verification failed: {} has no signature ({}.minisig). To \
                     import it anyway, add --trust-unverified.",
                    src.origin, src.origin
                ))))
            }
            (false, None, false) => {
                return trust_needed(format!(
                    "{} is not signed, so nothing says who made it. Sign it with your own key \
                     (scripts/sign-image.sh) and pass --pubkey, or add --trust-unverified to \
                     import it anyway (its files are still checked against the sha256s it lists).",
                    src.origin
                ))
            }
        };
        let wanted_sha = trust
            .sha256
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        let mut report = ImportReport {
            images: Vec::new(),
            skipped: Vec::new(),
        };
        for artefact in &src.manifest.artefacts {
            let sha = artefact.sha256.to_ascii_lowercase();
            let wanted = artefact.target == options.target
                && options
                    .profile
                    .as_deref()
                    .is_none_or(|p| artefact.profile == p)
                && wanted_sha.as_deref().is_none_or(|w| w == sha);
            if !wanted {
                report
                    .skipped
                    .push(format!("{} ({})", artefact.profile, artefact.target));
                continue;
            }
            let image = self.import_artefact(
                src,
                artefact,
                level,
                trust.pubkey.as_ref(),
                reborrow(&mut progress),
            )?;
            report.images.push(image);
        }
        if report.images.is_empty() {
            bail!(
                "{} has no image for this computer ({}{}); it has: {}",
                src.origin,
                options.target,
                options
                    .profile
                    .as_deref()
                    .map(|p| format!(", {p}"))
                    .unwrap_or_default(),
                report.skipped.join(", ")
            );
        }
        Ok(report)
    }

    fn import_artefact(
        &self,
        src: &ManifestSource,
        artefact: &Artefact,
        level: Trust,
        key: Option<&TrustedKey>,
        progress: Option<Progress<'_>>,
    ) -> Result<ImportedImage> {
        let sha256 = artefact.sha256.to_ascii_lowercase();
        let image = LibraryImage {
            sha256: sha256.clone(),
            target: artefact.target.clone(),
            profile: artefact.profile.clone(),
            image_id: artefact.image_id.clone(),
            built_at: artefact.built_at.clone(),
            channel: src.manifest.channel.clone(),
            filename: artefact.filename.clone(),
            format: artefact.format.clone(),
            size_bytes: artefact.size_bytes,
            added_at: crate::instance::now_unix(),
            trust: level,
            source: src.origin.clone(),
        };
        // The image's own signature is checked too when there is one, though
        // the signed manifest's sha256 already covers it.
        let signature = match (level, key) {
            (Trust::Signed, Some(key)) => self.signature_for(src, artefact)?.map(|s| (s, key)),
            _ => None,
        };
        self.store(
            image,
            &src.artefact_location(artefact),
            Some(&sha256),
            signature.as_ref().map(|(s, k)| (s.as_str(), *k)),
            progress,
        )
    }

    /// The location of `artefact`'s own signature, when it has one that
    /// exists.
    fn signature_for(&self, src: &ManifestSource, artefact: &Artefact) -> Result<Option<String>> {
        let Some(location) = src.artefact_signature_location(artefact) else {
            return Ok(None);
        };
        Ok(fetch_small(&location)?.map(|_| location))
    }

    fn import_file(
        &self,
        source: &str,
        options: &ImportOptions,
        progress: Option<Progress<'_>>,
    ) -> Result<ImportedImage> {
        let (location, filename) = if is_remote(source) {
            let location = source.trim().to_string();
            let filename = file_name_of(&location)?;
            (location, filename)
        } else {
            // Recorded as an absolute path, so provenance stays meaningful.
            let path =
                ce_release::fetch::absolute_path(&ce_release::fetch::local_path(source.trim()));
            let filename = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .ok_or_else(|| anyhow!("{} does not name a file", path.display()))?;
            (path.display().to_string(), filename)
        };
        let expected = options
            .trust
            .sha256
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        let signature_location = format!("{location}.minisig");
        let has_signature = fetch_small(&signature_location)?.is_some();
        let level = match (&options.trust.pubkey, has_signature, &expected) {
            (Some(_), true, _) => Trust::Signed,
            (_, _, Some(_)) => Trust::Sha256,
            _ if options.trust.trust_unverified => Trust::Unverified,
            (Some(key), false, None) => {
                return trust_needed(format!(
                    "{filename} has no signature beside it ({filename}.minisig) to check with {}. \
                     Give its sha256 with --sha256, or add --trust-unverified.",
                    key.origin
                ))
            }
            _ => {
                return trust_needed(format!(
                    "Nothing says {filename} is the image you expect. Give its sha256 with \
                     --sha256 <hex> (from whoever built it), or add --trust-unverified to import \
                     it anyway."
                ))
            }
        };
        let format = format_of(&filename);
        let target = target_of(&filename, &format, &options.target);
        let profile = match options
            .profile
            .clone()
            .or_else(|| crate::profiles::from_file_name(&filename).map(str::to_string))
        {
            Some(p) => p,
            None => bail!(
                "say which kind of agent {filename} is with --profile (hermes, openclaw or zeroclaw)"
            ),
        };
        let image = LibraryImage {
            sha256: String::new(),
            target,
            profile,
            image_id: image_id_from(&filename),
            built_at: None,
            channel: "local".into(),
            filename: filename.clone(),
            format,
            size_bytes: 0,
            added_at: crate::instance::now_unix(),
            trust: level,
            source: location.clone(),
        };
        let key_sig = (level == Trust::Signed).then_some(signature_location);
        self.store(
            image,
            &location,
            expected.as_deref(),
            key_sig.as_deref().zip(options.trust.pubkey.as_ref()),
            progress,
        )
    }

    /// Fetch, check and record one image. `expected` is the sha256 it must
    /// have; `signature` its detached signature and the key to check it with.
    fn store(
        &self,
        mut image: LibraryImage,
        location: &str,
        expected: Option<&str>,
        signature: Option<(&str, &TrustedKey)>,
        progress: Option<Progress<'_>>,
    ) -> Result<ImportedImage> {
        if let Some(sha) = expected {
            if let Some(existing) = self.find(sha) {
                return Ok(ImportedImage {
                    image: existing,
                    added: false,
                });
            }
        }
        let dir = self.images_dir();
        std::fs::create_dir_all(&dir).context("creating the image library")?;
        let size = if is_remote(location) {
            image.size_bytes
        } else {
            std::fs::metadata(ce_release::fetch::local_path(location))
                .with_context(|| format!("{location} not found"))?
                .len()
        };
        crate::storage::ensure_space(&dir, size, "this image")?;
        // Stage inside the library (same disk), then name it by its sha256.
        let staging = tempfile::tempdir_in(&dir).context("staging the image")?;
        let staged = staging.path().join("image");
        let sha256 = download_and_verify(
            location,
            &staged,
            Expect {
                sha256: expected,
                signature,
            },
            progress,
        )?;
        let _lock = self.lock(&sha256)?;
        if let Some(existing) = self.find(&sha256) {
            return Ok(ImportedImage {
                image: existing,
                added: false,
            });
        }
        image.sha256 = sha256.clone();
        image.size_bytes = std::fs::metadata(&staged).map(|m| m.len()).unwrap_or(size);
        std::fs::rename(&staged, self.image_path(&image)).context("adding the image")?;
        write_temp(&dir, &serde_json::to_vec_pretty(&image)?)?
            .persist(self.metadata_path(&sha256))
            .map_err(|e| e.error)
            .context("recording the image")?;
        Ok(ImportedImage { image, added: true })
    }
}

/// A shorter-lived handle on the same progress callback.
fn reborrow<'a>(progress: &'a mut Option<Progress<'_>>) -> Option<Progress<'a>> {
    match progress {
        Some(f) => Some(&mut **f),
        None => None,
    }
}

/// Whether `source` names a manifest (a folder, a `.json` file, or an
/// address ending in `.json` or `/`) rather than an image file.
fn is_manifest_source(source: &str) -> bool {
    let source = source.trim();
    let lower = source.to_ascii_lowercase();
    if lower.ends_with(".json") {
        return true;
    }
    if is_remote(source) {
        return lower.ends_with('/');
    }
    ce_release::fetch::local_path(source).is_dir()
}

/// The last part of a path or address.
fn file_name_of(location: &str) -> Result<String> {
    let trimmed = location.split(['?', '#']).next().unwrap_or(location);
    let name = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty())
        .ok_or_else(|| anyhow!("{location} does not name a file"))?;
    Ok(name.to_string())
}

/// `qcow2`, `tar.gz`, `img`, …
fn format_of(filename: &str) -> String {
    artefact_suffix(filename)
}

/// What an image runs on: named in its file name, else implied by its
/// format (a `.tar.gz` is a WSL2 image), else `fallback`.
fn target_of(filename: &str, format: &str, fallback: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    for target in ["qemu-x86_64", "qemu-aarch64", "wsl2"] {
        if lower.contains(target) {
            return target.to_string();
        }
    }
    if format == "tar.gz" {
        return "wsl2".into();
    }
    fallback.to_string()
}

/// An image id from a file name: its stem, in image-id characters.
fn image_id_from(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".tar.gz")
        .or_else(|| filename.rsplit_once('.').map(|(s, _)| s))
        .unwrap_or(filename);
    let id: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if id.is_empty() {
        "imported".into()
    } else {
        id
    }
}

fn write_temp(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// `.tar.gz` collapses to `tar.gz`; anything without a plain extension is
/// `img`.
fn artefact_suffix(filename: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") {
        return "tar.gz".into();
    }
    Path::new(&lower)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("img")
        .to_string()
}

/// Newest build first: by build time, then image id, then when it was
/// added here.
fn newest_first(a: &LibraryImage, b: &LibraryImage) -> std::cmp::Ordering {
    a.built_at
        .cmp(&b.built_at)
        .then_with(|| a.image_id.cmp(&b.image_id))
        .then(a.added_at.cmp(&b.added_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2_free::sha256_of;

    /// sha256 through ce-release (no extra dependency here).
    mod sha2_free {
        pub fn sha256_of(bytes: &[u8]) -> String {
            let dir = tempfile::tempdir().expect("tempdir");
            let p = dir.path().join("b");
            std::fs::write(&p, bytes).expect("write");
            ce_release::sha256_hex(&p).expect("sha")
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        dist: PathBuf,
        keypair: minisign::KeyPair,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("fixture");
            let root = dir.path().to_path_buf();
            let dist = root.join("release");
            std::fs::create_dir_all(&dist).expect("fixture");
            Self {
                _dir: dir,
                root,
                dist,
                keypair: minisign::KeyPair::generate_unencrypted_keypair().expect("keypair"),
            }
        }

        fn key(&self) -> TrustedKey {
            TrustedKey::from_arg(&self.keypair.pk.to_base64()).expect("key")
        }

        fn library(&self) -> Library {
            Library::at(self.root.join("library"))
        }

        fn sign(&self, path: &Path) {
            let signature = minisign::sign(
                Some(&self.keypair.pk),
                &self.keypair.sk,
                std::fs::File::open(path).expect("signed file"),
                None,
                None,
            )
            .expect("sign");
            let mut sig_path = path.as_os_str().to_owned();
            sig_path.push(".minisig");
            std::fs::write(sig_path, signature.to_string()).expect("signature");
        }

        /// A release folder with `images` (target, profile, bytes), signed
        /// when `signed`.
        fn publish(&self, images: &[(&str, &str, &[u8])], signed: bool) -> String {
            let mut artefacts = Vec::new();
            for (target, profile, bytes) in images {
                let ext = if *target == "wsl2" { "tar.gz" } else { "qcow2" };
                let filename = format!("ce-{target}-{profile}.{ext}");
                let path = self.dist.join(&filename);
                std::fs::write(&path, bytes).expect("image");
                if signed {
                    self.sign(&path);
                }
                artefacts.push(serde_json::json!({
                    "image_id": "20261202-test",
                    "built_at": "2026-12-02T00:00:00Z",
                    "target": target,
                    "profile": profile,
                    "filename": filename,
                    "format": ext,
                    "size_bytes": bytes.len(),
                    "sha256": sha256_of(bytes),
                    "minisig_url": if signed { format!("{filename}.minisig") } else { String::new() },
                    "url": filename,
                }));
            }
            let manifest = serde_json::json!({
                "schema_version": 2,
                "channel": "local",
                "generated_at": "2026-12-02T00:00:00Z",
                "images": artefacts,
            });
            let path = self.dist.join("manifest.json");
            std::fs::write(&path, serde_json::to_vec(&manifest).expect("json")).expect("manifest");
            if signed {
                self.sign(&path);
            }
            self.dist.display().to_string()
        }
    }

    fn options(trust: ImportTrust) -> ImportOptions {
        ImportOptions {
            trust,
            profile: None,
            target: "qemu-x86_64".into(),
        }
    }

    fn with_key(key: TrustedKey) -> ImportOptions {
        options(ImportTrust {
            pubkey: Some(key),
            ..ImportTrust::default()
        })
    }

    fn unverified() -> ImportOptions {
        options(ImportTrust {
            trust_unverified: true,
            ..ImportTrust::default()
        })
    }

    fn is_trust_needed(e: &anyhow::Error) -> bool {
        e.chain().any(|c| c.downcast_ref::<TrustNeeded>().is_some())
    }

    fn is_verification(e: &anyhow::Error) -> bool {
        e.chain()
            .any(|c| c.downcast_ref::<VerificationError>().is_some())
    }

    #[test]
    fn a_signed_folder_imports_with_the_key_and_only_this_computers_images() {
        let fx = Fixture::new();
        let folder = fx.publish(
            &[
                ("qemu-x86_64", "zeroclaw", b"zero image"),
                ("qemu-aarch64", "zeroclaw", b"arm image"),
                ("wsl2", "hermes", b"wsl image"),
            ],
            true,
        );
        let library = fx.library();
        let report = library
            .import(&folder, &with_key(fx.key()), None)
            .expect("import");
        assert_eq!(report.images.len(), 1);
        assert_eq!(report.skipped.len(), 2);
        let image = &report.images[0].image;
        assert!(report.images[0].added);
        assert_eq!(image.trust, Trust::Signed);
        assert_eq!(image.profile, "zeroclaw");
        assert!(image.source.ends_with("manifest.json"));
        assert_eq!(
            std::fs::read(library.image_path(image)).expect("bytes"),
            b"zero image"
        );
        assert_eq!(library.images().expect("list").len(), 1);

        // Again: already here.
        let again = library
            .import(&folder, &with_key(fx.key()), None)
            .expect("again");
        assert!(!again.images[0].added);

        // Another target on request.
        let mut wsl = with_key(fx.key());
        wsl.target = "wsl2".into();
        let report = library.import(&folder, &wsl, None).expect("wsl");
        assert_eq!(report.images[0].image.format, "tar.gz");
        assert!(library
            .image_path(&report.images[0].image)
            .ends_with(format!("{}.tar.gz", report.images[0].image.sha256)));
    }

    #[test]
    fn a_signed_folder_needs_the_key_or_an_explicit_choice() {
        let fx = Fixture::new();
        let folder = fx.publish(&[("qemu-x86_64", "hermes", b"img")], true);
        let library = fx.library();
        let error = library
            .import(&folder, &options(ImportTrust::default()), None)
            .expect_err("no key");
        assert!(is_trust_needed(&error), "{error:#}");
        assert!(format!("{error:#}").contains("--pubkey"));
        let image = library
            .import(&folder, &unverified(), None)
            .expect("unverified");
        assert_eq!(image.images[0].image.trust, Trust::Unverified);
    }

    #[test]
    fn the_wrong_key_or_a_changed_manifest_is_refused() {
        let fx = Fixture::new();
        let folder = fx.publish(&[("qemu-x86_64", "hermes", b"img")], true);
        let library = fx.library();
        let other = Fixture::new();
        let error = library
            .import(&folder, &with_key(other.key()), None)
            .expect_err("wrong key");
        assert!(is_verification(&error), "{error:#}");

        let manifest = fx.dist.join("manifest.json");
        let text = std::fs::read_to_string(&manifest)
            .expect("manifest")
            .replace("20261202-test", "20261203-test");
        std::fs::write(&manifest, text).expect("tamper");
        let error = library
            .import(&folder, &with_key(fx.key()), None)
            .expect_err("tampered");
        assert!(format!("{error:#}").contains("signature verification failed"));
        assert!(library.images().expect("list").is_empty());
    }

    #[test]
    fn a_changed_image_is_refused_and_leaves_nothing_behind() {
        let fx = Fixture::new();
        let folder = fx.publish(&[("qemu-x86_64", "hermes", b"img")], true);
        std::fs::write(fx.dist.join("ce-qemu-x86_64-hermes.qcow2"), b"evil").expect("swap");
        let library = fx.library();
        let error = library
            .import(&folder, &with_key(fx.key()), None)
            .expect_err("tampered image");
        assert!(is_verification(&error), "{error:#}");
        assert!(format!("{error:#}").contains("sha256 mismatch"));
        assert!(library.images().expect("list").is_empty());
        let leftovers: Vec<_> = std::fs::read_dir(library.root().join("images"))
            .expect("dir")
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().ends_with(".lock"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn an_unsigned_folder_needs_trust_unverified_and_a_key_expects_a_signature() {
        let fx = Fixture::new();
        let folder = fx.publish(&[("qemu-x86_64", "openclaw", b"img")], false);
        let library = fx.library();
        let error = library
            .import(&folder, &options(ImportTrust::default()), None)
            .expect_err("unsigned");
        assert!(is_trust_needed(&error), "{error:#}");
        let error = library
            .import(&folder, &with_key(fx.key()), None)
            .expect_err("key but unsigned");
        assert!(is_verification(&error), "{error:#}");
        let report = library.import(&folder, &unverified(), None).expect("ok");
        assert_eq!(report.images[0].image.trust, Trust::Unverified);
        // Its listed sha256 is still checked.
        let fx2 = Fixture::new();
        let folder2 = fx2.publish(&[("qemu-x86_64", "openclaw", b"img2")], false);
        std::fs::write(fx2.dist.join("ce-qemu-x86_64-openclaw.qcow2"), b"broken").expect("swap");
        assert!(is_verification(
            &fx2.library()
                .import(&folder2, &unverified(), None)
                .expect_err("broken copy")
        ));
    }

    #[test]
    fn a_folder_without_an_image_for_this_computer_says_what_it_has() {
        let fx = Fixture::new();
        let folder = fx.publish(&[("qemu-aarch64", "hermes", b"img")], false);
        let error = fx
            .library()
            .import(&folder, &unverified(), None)
            .expect_err("none");
        let text = format!("{error:#}");
        assert!(
            text.contains("no image for this computer") && text.contains("qemu-aarch64"),
            "{text}"
        );
        let mut only = unverified();
        only.profile = Some("zeroclaw".into());
        assert!(fx.library().import(&folder, &only, None).is_err());
    }

    #[test]
    fn a_bare_image_needs_its_sha256_or_an_explicit_choice() {
        let fx = Fixture::new();
        let file = fx.root.join("ce-qemu-x86_64-zeroclaw.qcow2");
        std::fs::write(&file, b"bare image").expect("image");
        let path = file.display().to_string();
        let library = fx.library();

        let error = library
            .import(&path, &options(ImportTrust::default()), None)
            .expect_err("no trust");
        assert!(is_trust_needed(&error), "{error:#}");
        assert!(format!("{error:#}").contains("--sha256"));

        let wrong = options(ImportTrust {
            sha256: Some("0".repeat(64)),
            ..ImportTrust::default()
        });
        let error = library.import(&path, &wrong, None).expect_err("wrong sha");
        assert!(is_verification(&error), "{error:#}");
        assert!(library.images().expect("list").is_empty());

        let bad = options(ImportTrust {
            sha256: Some("xyz".into()),
            ..ImportTrust::default()
        });
        assert!(
            format!("{:#}", library.import(&path, &bad, None).expect_err("bad"))
                .contains("64 hexadecimal")
        );

        let right = options(ImportTrust {
            sha256: Some(sha256_of(b"bare image").to_uppercase()),
            ..ImportTrust::default()
        });
        let report = library
            .import(&format!("file://{path}"), &right, None)
            .expect("right sha");
        let image = &report.images[0].image;
        assert_eq!(image.trust, Trust::Sha256);
        assert_eq!(image.profile, "zeroclaw");
        assert_eq!(image.target, "qemu-x86_64");
        assert_eq!(image.image_id, "ce-qemu-x86_64-zeroclaw");
        assert_eq!(image.size_bytes, 10);
    }

    #[test]
    fn a_bare_image_signed_beside_it_is_signed() {
        let fx = Fixture::new();
        let file = fx.root.join("hermes.tar.gz");
        std::fs::write(&file, b"wsl rootfs").expect("image");
        fx.sign(&file);
        let report = fx
            .library()
            .import(file.to_str().expect("utf8"), &with_key(fx.key()), None)
            .expect("signed");
        let image = &report.images[0].image;
        assert_eq!(image.trust, Trust::Signed);
        assert_eq!(image.target, "wsl2");
        assert_eq!(image.profile, "hermes");

        // The signature must be for these bytes.
        let other = fx.root.join("zeroclaw.tar.gz");
        std::fs::write(&other, b"other").expect("other");
        std::fs::copy(
            fx.root.join("hermes.tar.gz.minisig"),
            fx.root.join("zeroclaw.tar.gz.minisig"),
        )
        .expect("copy sig");
        let error = fx
            .library()
            .import(other.to_str().expect("utf8"), &with_key(fx.key()), None)
            .expect_err("wrong signature");
        assert!(is_verification(&error), "{error:#}");
    }

    #[test]
    fn a_bare_image_of_unknown_kind_needs_a_profile() {
        let fx = Fixture::new();
        let file = fx.root.join("disk.qcow2");
        std::fs::write(&file, b"x").expect("image");
        let error = fx
            .library()
            .import(file.to_str().expect("utf8"), &unverified(), None)
            .expect_err("profile");
        assert!(format!("{error:#}").contains("--profile"));
        let mut opts = unverified();
        opts.profile = Some("hermes".into());
        let report = fx
            .library()
            .import(file.to_str().expect("utf8"), &opts, None)
            .expect("with profile");
        assert_eq!(report.images[0].image.trust, Trust::Unverified);
    }

    #[test]
    fn images_are_found_by_sha_prefix_or_id_and_removed() {
        let fx = Fixture::new();
        let folder = fx.publish(
            &[
                ("qemu-x86_64", "hermes", b"h"),
                ("qemu-x86_64", "zeroclaw", b"z"),
            ],
            false,
        );
        let library = fx.library();
        library
            .import(&folder, &unverified(), None)
            .expect("import");
        let images = library.images().expect("list");
        assert_eq!(images.len(), 2);
        let first = &images[0];
        assert_eq!(library.select(&first.sha256[..10]).expect("prefix"), *first);
        assert!(library.select("20261202-test").is_err(), "two share the id");
        assert!(library.select("ffffffffff").is_err());
        assert!(library.select(&first.sha256[..4]).is_err(), "too short");
        assert_eq!(library.newest("qemu-x86_64", None).expect("newest"), None);
        assert_eq!(
            library
                .newest("qemu-x86_64", Some("zeroclaw"))
                .expect("zeroclaw")
                .map(|i| i.profile),
            Some("zeroclaw".into())
        );
        let removed = library.remove(&first.sha256).expect("remove");
        assert!(!library.image_path(&removed).exists());
        assert_eq!(library.images().expect("list").len(), 1);
        assert!(library.remove(&first.sha256).is_err());
    }

    #[test]
    fn names_and_suffixes() {
        assert_eq!(artefact_suffix("ce-qemu-x86_64-hermes.qcow2"), "qcow2");
        assert_eq!(artefact_suffix("ce-wsl2-hermes.tar.gz"), "tar.gz");
        assert_eq!(artefact_suffix("noext"), "img");
        assert_eq!(artefact_suffix("evil.q/../x"), "img");
        assert_eq!(image_id_from("ce wsl2 (1).tar.gz"), "ce-wsl2--1-");
        assert_eq!(
            target_of("x.qcow2", "qcow2", "qemu-aarch64"),
            "qemu-aarch64"
        );
        assert_eq!(
            target_of("ce-qemu-x86_64-a.qcow2", "qcow2", "wsl2"),
            "qemu-x86_64"
        );
        assert_eq!(
            file_name_of("https://mirror.test/a/b.qcow2?x=1").expect("name"),
            "b.qcow2"
        );
        assert!(is_manifest_source("https://mirror.test/ce/"));
        assert!(is_manifest_source("https://mirror.test/ce/manifest.json"));
        assert!(!is_manifest_source("https://mirror.test/ce/x.qcow2"));
    }
}
