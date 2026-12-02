// SPDX-License-Identifier: Apache-2.0
//! Where deputyOS CE keeps things on this computer, and the settings it
//! reads.
//!
//! Folders are named so CE never shares anything with an installed copy of
//! the full deputyOS edition:
//!
//! | | Linux | macOS | Windows |
//! |---|---|---|---|
//! | data | `~/.local/share/deputyos-ce` | `~/Library/Application Support/deputyOS-CE` | `%LOCALAPPDATA%\deputyOS-CE\data` |
//! | run (sockets, pids) | `$XDG_RUNTIME_DIR/deputyos-ce` | `/tmp/deputyos-ce-<uid>` | `<data>\run` |
//! | config file | `~/.config/deputyos-ce/config.toml` | `~/Library/Application Support/deputyOS-CE/config.toml` | `%APPDATA%\deputyOS-CE\config.toml` |
//!
//! Each can be moved with an environment variable: `DEPUTYOS_CE_DATA_DIR`,
//! `DEPUTYOS_CE_RUNTIME_DIR`, `DEPUTYOS_CE_CONFIG`.
//!
//! There is no built-in signing key and no built-in address. The key images
//! are checked with comes from `--pubkey`, `DEPUTYOS_CE_PUBKEY`, or
//! `pubkey = "…"` in the config file (a path to a minisign `.pub` file, or
//! the key itself).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ce_release::TrustedKey;
use serde::Deserialize;

/// The folder name: lower case where file names are case-sensitive.
pub const FOLDER: &str = if cfg!(target_os = "linux") {
    "deputyos-ce"
} else {
    "deputyOS-CE"
};

pub const DATA_DIR_VAR: &str = "DEPUTYOS_CE_DATA_DIR";
pub const RUNTIME_DIR_VAR: &str = "DEPUTYOS_CE_RUNTIME_DIR";
pub const CONFIG_VAR: &str = "DEPUTYOS_CE_CONFIG";
pub const PUBKEY_VAR: &str = "DEPUTYOS_CE_PUBKEY";
pub const BOOT_TIMEOUT_VAR: &str = "DEPUTYOS_CE_BOOT_TIMEOUT_SECS";

/// Persistent state: agents' disks, the image library, the registry.
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os(DATA_DIR_VAR) {
        return PathBuf::from(p);
    }
    default_data_dir()
}

fn default_data_dir() -> PathBuf {
    match dirs::data_local_dir() {
        Some(base) if cfg!(windows) => base.join(FOLDER).join("data"),
        Some(base) => base.join(FOLDER),
        None => PathBuf::from(format!("./{FOLDER}-data")),
    }
}

/// PID files and the VMs' control sockets.
///
/// macOS limits Unix socket paths to 104 bytes, and a socket under
/// `~/Library/Application Support/…/instances/<id>/` is longer, so it uses
/// a private folder in `/tmp` there.
pub fn runtime_dir() -> PathBuf {
    if let Some(p) = std::env::var_os(RUNTIME_DIR_VAR) {
        return PathBuf::from(p);
    }
    if let Some(base) = dirs::runtime_dir() {
        return base.join(FOLDER);
    }
    #[cfg(target_os = "macos")]
    if let Some(dir) = private_tmp_dir("deputyos-ce") {
        return dir;
    }
    data_dir().join("run")
}

/// `/tmp/<prefix>-<uid>`, created 0700 and owned by this user (or `None`
/// if someone else made it first: then the data folder is used).
#[cfg(target_os = "macos")]
fn private_tmp_dir(prefix: &str) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let uid = std::fs::metadata(dirs::home_dir()?).ok()?.uid();
    let dir = PathBuf::from(format!("/tmp/{prefix}-{uid}"));
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&dir);
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    (meta.is_dir() && meta.uid() == uid && meta.permissions().mode() & 0o077 == 0).then_some(dir)
}

/// The optional config file.
pub fn config_file() -> PathBuf {
    if let Some(p) = std::env::var_os(CONFIG_VAR) {
        return PathBuf::from(p);
    }
    dirs::config_dir()
        .map(|d| d.join(FOLDER).join("config.toml"))
        .unwrap_or_else(|| data_dir().join("config.toml"))
}

/// What the config file may say.
#[derive(Debug, Default, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The minisign public key images are checked with: a path (relative to
    /// the config file's folder) or the key itself.
    #[serde(default)]
    pub pubkey: Option<String>,
}

impl Config {
    /// The config file, or the defaults when there is none.
    pub fn load() -> Result<Self> {
        Self::load_from(&config_file())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("reading {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
}

/// Where the trusted key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Flag,
    Environment,
    ConfigFile,
}

/// The key to check images with: `explicit` (`--pubkey`), else
/// `DEPUTYOS_CE_PUBKEY`, else the config file. `None` when none is set.
pub fn trusted_key(explicit: Option<&str>) -> Result<Option<(TrustedKey, KeySource)>> {
    if let Some(value) = explicit.filter(|v| !v.trim().is_empty()) {
        return Ok(Some((TrustedKey::from_arg(value)?, KeySource::Flag)));
    }
    if let Some(value) = std::env::var(PUBKEY_VAR)
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return TrustedKey::from_arg(&value)
            .with_context(|| format!("{PUBKEY_VAR} is not a usable key"))
            .map(|k| Some((k, KeySource::Environment)));
    }
    let file = config_file();
    let Some(value) = Config::load_from(&file)?.pubkey else {
        return Ok(None);
    };
    // A relative path is relative to the config file's folder.
    let relative = file.parent().map(|dir| dir.join(&value));
    let value = match relative {
        Some(path) if !Path::new(&value).is_absolute() && path.is_file() => {
            path.display().to_string()
        }
        _ => value,
    };
    TrustedKey::from_arg(&value)
        .with_context(|| format!("the pubkey in {} is not a usable key", file.display()))
        .map(|k| Some((k, KeySource::ConfigFile)))
}

/// How long to wait for an agent's pages to answer after it starts.
pub fn boot_timeout() -> std::time::Duration {
    let secs = std::env::var(BOOT_TIMEOUT_VAR)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(300)
        .min(1800);
    std::time::Duration::from_secs(secs)
}

/// Unit tests change process-wide `DEPUTYOS_CE_*` variables from several
/// modules; they all take this one lock.
#[cfg(test)]
pub(crate) fn test_env_lock() -> &'static std::sync::Mutex<()> {
    use std::sync::{Mutex, OnceLock};
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Set environment variables for the length of a test, then put them back.
#[cfg(test)]
pub(crate) struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl EnvGuard {
    pub(crate) fn set(vars: &[(&'static str, Option<&std::ffi::OsStr>)]) -> Self {
        let lock = test_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let saved = vars
            .iter()
            .map(|(name, value)| {
                let old = std::env::var_os(name);
                match value {
                    Some(v) => std::env::set_var(name, v),
                    None => std::env::remove_var(name),
                }
                (*name, old)
            })
            .collect();
        Self { saved, _lock: lock }
    }
}

#[cfg(test)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, value) in &self.saved {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_never_collide_with_the_full_edition() {
        let _env = EnvGuard::set(&[(DATA_DIR_VAR, None), (RUNTIME_DIR_VAR, None)]);
        for dir in [data_dir(), runtime_dir()] {
            let text = dir.to_string_lossy().to_lowercase();
            assert!(text.contains("deputyos-ce"), "{text}");
            assert!(!text.contains("deputyos-desktop"), "{text}");
        }
    }

    #[test]
    fn folders_follow_the_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[
            (DATA_DIR_VAR, Some(dir.path().join("d").as_os_str())),
            (RUNTIME_DIR_VAR, Some(dir.path().join("r").as_os_str())),
        ]);
        assert_eq!(data_dir(), dir.path().join("d"));
        assert_eq!(runtime_dir(), dir.path().join("r"));
    }

    #[test]
    fn the_key_comes_from_the_flag_then_the_environment_then_the_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let pubkey = dir.path().join("mine.pub");
        std::fs::write(&pubkey, keypair.pk.to_box().expect("pk").to_string()).expect("pk");
        let config = dir.path().join("config.toml");
        let missing = dir.path().join("none.toml");

        let _env = EnvGuard::set(&[(PUBKEY_VAR, None), (CONFIG_VAR, Some(missing.as_os_str()))]);
        assert!(trusted_key(None).expect("none").is_none());

        std::fs::write(&config, "pubkey = \"mine.pub\"\n").expect("config");
        std::env::set_var(CONFIG_VAR, &config);
        assert_eq!(
            trusted_key(None).expect("config").map(|k| k.1),
            Some(KeySource::ConfigFile)
        );
        std::env::set_var(PUBKEY_VAR, keypair.pk.to_base64());
        assert_eq!(
            trusted_key(None).expect("env").map(|k| k.1),
            Some(KeySource::Environment)
        );
        let flag = trusted_key(Some(pubkey.to_str().expect("utf8")))
            .expect("flag")
            .expect("some");
        assert_eq!(flag.1, KeySource::Flag);

        std::env::set_var(PUBKEY_VAR, "nonsense");
        assert!(trusted_key(None).is_err());
        std::env::remove_var(PUBKEY_VAR);
        std::fs::write(&config, "other = 1\n").expect("config");
        assert!(trusted_key(None).is_err(), "unknown settings are refused");
    }
}
