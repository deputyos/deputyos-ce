// SPDX-License-Identifier: Apache-2.0
//! `deputyctl backup now|list|schedule|recovery-key` — encrypted backups in
//! this agent's local backup folder (`/var/lib/deputyos/backups`).
//!
//! `backup now` stages the platform's state (data folder, hooks, secrets,
//! session database), tars it and encrypts it with age to a recipient
//! derived from the agent's recovery key, then checks that it decrypts.
//! Nothing leaves the agent: copy the `.age` files off it yourself (and keep
//! the recovery key, `deputyctl backup recovery-key export`, somewhere safe).
//! `backup schedule` writes a systemd timer + service that re-invoke
//! `deputyctl backup now`.
//!
//! In dev mode (`DEPUTYOS_DEV_OUT=<dir>`) the timer/service files are written
//! under `<dev-out>/systemd/` and `systemctl daemon-reload` is skipped, so a
//! contributor can exercise the wiring without root.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::paths;
use crate::profile;

#[derive(Debug, Clone, Default)]
pub struct ScheduleOpts {
    pub every: Option<String>,
    pub at: Option<String>,
    pub list: bool,
    pub disable: bool,
}

/// Schema version for the profile-state backup bundle (M8 Lane F).
///
/// Bundle layout inside the age-encrypted tar root:
///   `BUNDLE.json` — `{ schema_version, profile_id, host, created_at, included }`
///   `data/`       — contents of the active profile's `data_dir`
///   `hooks/`      — contents of `paths::hooks_dir()` (if present)
///   `secrets.env` — copy of `paths::secrets_file()` (if present) — SENSITIVE
///   `session.db`  — copy of `manifest.memory.session_db` (if outside data_dir)
///
/// `deputyctl restore local` reverses each component into its canonical
/// path. age encryption is mandatory: there is no unencrypted bundle.
pub const BUNDLE_SCHEMA_VERSION: u32 = 3;
pub const BUNDLE_MANIFEST_NAME: &str = "BUNDLE.json";

#[derive(Debug, Clone, Serialize)]
struct BundleManifest {
    schema_version: u32,
    snapshot_id: String,
    profile_id: String,
    device_id: Option<String>,
    host: String,
    created_at: String,
    key_id: String,
    consistency: String,
    included: Vec<String>,
}

struct BundleInputs<'a> {
    snapshot_id: &'a str,
    profile_id: &'a str,
    manifest: &'a crate::manifest::Manifest,
    host: &'a str,
    created_at: &'a str,
    device_id: Option<&'a str>,
    key_id: &'a str,
}

/// Quiesce the workload, stage its state, tar it, age-encrypt it to `out`
/// and check that it decrypts. Returns the components included.
fn build_encrypted_bundle(inputs: &BundleInputs, secret: &str, out: &Path) -> Result<Vec<String>> {
    let snapshot_id = inputs.snapshot_id;
    // 1. Copy the snapshot inputs (the platform keeps running).
    let staging = Path::new("/var/tmp").join(format!("{snapshot_id}.stage"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    let included = build_profile_bundle_with_context(
        &staging,
        inputs.profile_id,
        inputs.manifest,
        inputs.host,
        inputs.created_at,
        snapshot_id,
        inputs.device_id,
        inputs.key_id,
        "uncoordinated",
    );
    let included = match included {
        Ok(included) => included,
        Err(error) => {
            std::fs::remove_dir_all(&staging).ok();
            return Err(error);
        }
    };

    // 2. Tar the staged bundle.
    let tar_path = Path::new("/var/tmp").join(format!("{snapshot_id}.tar.gz"));
    let tar = Command::new("tar")
        .args([
            "-czf",
            &tar_path.to_string_lossy(),
            "-C",
            &staging.to_string_lossy(),
            ".",
        ])
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    std::fs::remove_dir_all(&staging).ok();
    let tar = tar.context("creating tar archive of profile-state bundle")?;
    if !tar.success() {
        std::fs::remove_file(&tar_path).ok();
        bail!("tar failed while packing the backup");
    }

    // 3. age-encrypt (mandatory), then decrypt and inspect it before keeping it.
    let encryption = encrypt_with_age(&tar_path, out, secret);
    std::fs::remove_file(&tar_path).ok(); // remove unencrypted intermediate
    encryption?;
    if let Err(error) = verify_encrypted_bundle(out, secret, snapshot_id) {
        std::fs::remove_file(out).ok();
        return Err(error);
    }
    Ok(included)
}

/// `deputyctl backup now`: an encrypted bundle in the agent's local backup
/// folder, described by `<id>.json`. The recovery key is created on first
/// use.
pub fn run_local_backup() -> Result<u8> {
    match local_backup_now() {
        Ok(backup) => {
            println!("snapshot:   {}", backup.id);
            println!("size:       {} bytes", backup.size_bytes);
            println!("key:        {}", backup.key_id);
            Ok(0)
        }
        Err(error) => {
            eprintln!("backup now: {error:#}");
            Ok(1)
        }
    }
}

/// A local backup now, with its outcome recorded (`last-backup.json`).
pub(crate) fn local_backup_now() -> Result<crate::protocol::LocalBackup> {
    let result = local_backup(Path::new(crate::protocol::LOCAL_BACKUP_DIR));
    write_local_status(
        Path::new(crate::protocol::LOCAL_BACKUP_DIR),
        "backup",
        result.as_ref().ok().map(|b| b.id.clone()),
        result.as_ref().err().map(|e| format!("{e:#}")),
    );
    result
}

fn local_backup(dir: &Path) -> Result<crate::protocol::LocalBackup> {
    crate::recovery_key::initialize().context("creating the backup recovery key")?;
    let secret = crate::recovery_key::load()?;
    let key_id = crate::recovery_key::key_id(&secret);
    let (profile_id, manifest) = profile::load_active().context("loading active profile")?;
    let host = hostname_string();
    let ts = utc_iso_filename_safe();
    let device_id = device_id();
    let snapshot_id = managed_snapshot_id(&host, &profile_id, device_id.as_deref(), &ts);

    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let partial = dir.join(format!("{snapshot_id}.age.partial"));
    let included = build_encrypted_bundle(
        &BundleInputs {
            snapshot_id: &snapshot_id,
            profile_id: &profile_id,
            manifest: &manifest,
            host: &host,
            created_at: &ts,
            device_id: device_id.as_deref(),
            key_id: &key_id,
        },
        &secret,
        &partial,
    );
    let included = match included {
        Ok(included) => included,
        Err(error) => {
            std::fs::remove_file(&partial).ok();
            return Err(error);
        }
    };
    let bundle = dir.join(format!("{snapshot_id}.age"));
    std::fs::rename(&partial, &bundle).context("finishing the backup file")?;
    let backup = crate::protocol::LocalBackup {
        id: snapshot_id.clone(),
        created_at_unix: unix_now(),
        size_bytes: std::fs::metadata(&bundle).map(|m| m.len()).unwrap_or(0),
        profile: profile_id,
        key_id,
        included,
    };
    std::fs::write(
        dir.join(format!("{snapshot_id}.json")),
        serde_json::to_vec_pretty(&backup)?,
    )?;
    Ok(backup)
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// `<dir>/last-<kind>.json`: how the last backup or restore went.
pub(crate) fn write_local_status(
    dir: &Path,
    kind: &str,
    snapshot_id: Option<String>,
    error: Option<String>,
) {
    let status = crate::protocol::LocalRunStatus {
        kind: kind.to_string(),
        success: error.is_none(),
        completed_at_unix: unix_now(),
        snapshot_id,
        error,
    };
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(format!("last-{kind}.json"));
    let temp = path.with_extension("tmp");
    if let Ok(body) = serde_json::to_vec_pretty(&status) {
        if std::fs::write(&temp, body).is_ok() {
            let _ = std::fs::rename(temp, path);
        }
    }
}

/// Backups in the local folder, newest first.
pub fn list_local(dir: &Path) -> Vec<crate::protocol::LocalBackup> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<crate::protocol::LocalBackup> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter(|p| p.with_extension("age").is_file())
        .filter_map(|p| serde_json::from_slice(&std::fs::read(&p).ok()?).ok())
        .collect();
    out.sort_by_key(|b: &crate::protocol::LocalBackup| std::cmp::Reverse(b.created_at_unix));
    out
}

fn verify_encrypted_bundle(encrypted: &Path, secret: &str, snapshot_id: &str) -> Result<()> {
    let verify_tar = Path::new("/var/tmp").join(format!("{snapshot_id}.verify.tar.gz"));
    if let Err(error) = crate::restore::decrypt_with_age(encrypted, &verify_tar, secret) {
        std::fs::remove_file(&verify_tar).ok();
        return Err(error).context("verifying encrypted backup can be decrypted");
    }
    let output = Command::new("tar")
        .args(["-tzf", &verify_tar.to_string_lossy()])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("verifying backup tar archive")?;
    std::fs::remove_file(&verify_tar).ok();
    if !output.status.success() {
        bail!(
            "backup verification failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn managed_snapshot_id(
    host: &str,
    profile_id: &str,
    device_id: Option<&str>,
    timestamp: &str,
) -> String {
    fn label(value: &str, max: usize) -> String {
        value
            .bytes()
            .filter(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            .take(max)
            .map(char::from)
            .collect()
    }
    format!(
        "{}-{}-{}-{}",
        label(host, 14),
        label(profile_id, 12),
        label(device_id.unwrap_or("local"), 8),
        label(timestamp, 24)
    )
}

/// This machine's id (`/etc/machine-id`), so two agents' backups never
/// share a name.
fn device_id() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id")
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// Encrypt `path` to `out_path` with age using a stable recovery secret.
///
/// MANDATORY — there is no unencrypted fallback. `agekey::derive`
/// turns the recovery secret into an age identity + recipient. We encrypt to
/// the recipient (public key) — no tty, no stdin
/// piping, so this runs unattended under the systemd timer. (age's `-p`
/// passphrase mode prompts on `/dev/tty` and cannot run unattended; see
/// `agekey.rs`.) Returns an error if `age` is missing or exits non-zero; the
/// caller surfaces a clean install hint.
pub(crate) fn encrypt_with_age(path: &Path, out_path: &Path, secret: &str) -> Result<()> {
    let (_identity, recipient) = crate::agekey::derive(secret)?;
    let output = Command::new("age")
        .arg("-r")
        .arg(&recipient)
        .arg("-o")
        .arg(out_path)
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("spawning age — install it (e.g. `sudo apt install age`) for backups")?;
    if !output.status.success() {
        bail!(
            "age encryption failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Build the staged profile-state bundle directory. Returns the list of
/// component names actually included (for `BUNDLE.json` + logging).
///
/// Bundle layout inside the age-encrypted tar root:
///   `BUNDLE.json` — `{ schema_version, profile_id, host, created_at, included }`
///   `data/`       — contents of the active profile's `data_dir`
///   `hooks/`      — contents of `paths::hooks_dir()` (if present)
///   `secrets.env` — copy of `paths::secrets_file()` (if present) — SENSITIVE
///   `session.db`  — copy of `manifest.memory.session_db` (if outside data_dir)
#[cfg(test)]
pub(crate) fn build_profile_bundle(
    staging: &Path,
    profile_id: &str,
    manifest: &crate::manifest::Manifest,
    host: &str,
    created_at: &str,
) -> Result<Vec<String>> {
    build_profile_bundle_with_context(
        staging,
        profile_id,
        manifest,
        host,
        created_at,
        &format!("{host}-{created_at}"),
        None,
        "legacy-derived-key",
        "uncoordinated",
    )
}

#[allow(clippy::too_many_arguments)]
fn build_profile_bundle_with_context(
    staging: &Path,
    profile_id: &str,
    manifest: &crate::manifest::Manifest,
    host: &str,
    created_at: &str,
    snapshot_id: &str,
    device_id: Option<&str>,
    key_id: &str,
    consistency: &str,
) -> Result<Vec<String>> {
    std::fs::create_dir_all(staging)
        .with_context(|| format!("creating staging dir {}", staging.display()))?;

    let mut included: Vec<String> = Vec::new();
    let data_dir = Path::new(&manifest.paths.data_dir);

    // data/ — the profile's data partition.
    if data_dir.is_dir() {
        let dst = staging.join("data");
        std::fs::create_dir_all(&dst)?;
        copy_dir_recursive(data_dir, &dst)?;
        included.push("data".into());
    }

    // hooks/ — user-customized hook scripts (live under /etc/deputyos, not data_dir).
    let hooks_dir = paths::hooks_dir();
    if hooks_dir.is_dir() {
        let dst = staging.join("hooks");
        std::fs::create_dir_all(&dst)?;
        copy_dir_recursive(&hooks_dir, &dst)?;
        included.push("hooks".into());
    }

    // secrets.env — provider credentials (SENSITIVE; makes age mandatory).
    let secrets_file = paths::secrets_file();
    if secrets_file.is_file() {
        std::fs::copy(&secrets_file, staging.join("secrets.env"))?;
        included.push("secrets".into());
    }

    // session.db — the channel/memory DB, only if it lives outside data_dir
    // (otherwise it is already captured under data/, and duplicating it would
    // risk a partial overwrite on restore).
    if let Some(session_db) = manifest
        .memory
        .as_ref()
        .and_then(|m| m.session_db.as_deref())
    {
        let session_path = Path::new(session_db);
        if session_path.is_file() && !is_within(data_dir, session_path) {
            std::fs::copy(session_path, staging.join("session.db"))?;
            included.push("session.db".into());
        }
    }

    // BUNDLE.json — manifest of the bundle itself.
    let bundle_manifest = BundleManifest {
        schema_version: BUNDLE_SCHEMA_VERSION,
        snapshot_id: snapshot_id.to_string(),
        profile_id: profile_id.to_string(),
        device_id: device_id.map(str::to_string),
        host: host.to_string(),
        created_at: created_at.to_string(),
        key_id: key_id.to_string(),
        consistency: consistency.to_string(),
        included: included.clone(),
    };
    std::fs::write(
        staging.join(BUNDLE_MANIFEST_NAME),
        serde_json::to_string_pretty(&bundle_manifest)?,
    )?;
    included.push("BUNDLE.json".into());

    Ok(included)
}

/// Recursively copy a directory tree. Symlinks and special files are skipped
/// (the bundle is restored by path, not by inode).
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    for entry in std::fs::read_dir(src).with_context(|| format!("reading {}", src.display()))? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        match entry.file_type()? {
            ft if ft.is_dir() => {
                std::fs::create_dir_all(&target)?;
                copy_dir_recursive(&entry.path(), &target)?;
            }
            ft if ft.is_file() => {
                std::fs::copy(entry.path(), &target)?;
            }
            _ => { /* symlinks / special files: skip */ }
        }
    }
    Ok(())
}

/// True if `child` is `parent` or lives beneath it. Canonicalizes when
/// possible, falls back to a lexical comparison otherwise.
fn is_within(parent: &Path, child: &Path) -> bool {
    if let (Ok(p), Ok(c)) = (parent.canonicalize(), child.canonicalize()) {
        return c.starts_with(&p);
    }
    child.starts_with(parent)
}

/// Run `deputyctl backup schedule`.
pub fn run_schedule(opts: ScheduleOpts) -> Result<u8> {
    if opts.list {
        return list_schedule();
    }
    if opts.disable {
        return disable_schedule();
    }

    // Default: --every 6h.
    let on_calendar = match (&opts.every, &opts.at) {
        (Some(_), Some(_)) => {
            bail!("--every and --at are mutually exclusive");
        }
        (Some(every), None) => parse_every(every)?,
        (None, Some(at)) => parse_at(at)?,
        (None, None) => "*-*-* 00/6:00:00".to_string(),
    };

    let unit_dir = effective_unit_dir();
    std::fs::create_dir_all(&unit_dir)
        .with_context(|| format!("creating {}", unit_dir.display()))?;

    let timer_path = unit_dir.join("deputyos-backup.timer");
    let service_path = unit_dir.join("deputyos-backup.service");

    let deputyctl = current_deputyctl_path();
    let service_body = format!(
        "[Unit]\nDescription=deputyOS CE local backup\n\n[Service]\nType=oneshot\nExecStart={deputyctl} backup now\n"
    );
    let timer_body = format!(
        "[Unit]\nDescription=deputyOS backup timer\n\n[Timer]\nOnCalendar={on_calendar}\nPersistent=true\nUnit=deputyos-backup.service\n\n[Install]\nWantedBy=timers.target\n"
    );
    std::fs::write(&service_path, service_body)
        .with_context(|| format!("writing {}", service_path.display()))?;
    std::fs::write(&timer_path, timer_body)
        .with_context(|| format!("writing {}", timer_path.display()))?;

    eprintln!("backup schedule: wrote {}", timer_path.display());
    eprintln!("backup schedule: wrote {}", service_path.display());

    if paths::dev_out_dir().is_some() {
        eprintln!("backup schedule: dev mode — skipping systemctl daemon-reload + enable");
    } else {
        run_systemctl(&["daemon-reload"]).ok();
        run_systemctl(&["enable", "--now", "deputyos-backup.timer"]).ok();
    }

    println!("scheduled: OnCalendar={on_calendar}");
    Ok(0)
}

fn list_schedule() -> Result<u8> {
    let unit_dir = effective_unit_dir();
    let timer_path = unit_dir.join("deputyos-backup.timer");
    if !timer_path.is_file() {
        println!("backup schedule: not configured");
        return Ok(0);
    }
    let raw = std::fs::read_to_string(&timer_path)
        .with_context(|| format!("reading {}", timer_path.display()))?;
    for line in raw.lines() {
        if let Some(rest) = line.trim().strip_prefix("OnCalendar=") {
            println!("OnCalendar: {rest}");
        }
    }
    Ok(0)
}

fn disable_schedule() -> Result<u8> {
    let unit_dir = effective_unit_dir();
    let timer_path = unit_dir.join("deputyos-backup.timer");
    let service_path = unit_dir.join("deputyos-backup.service");

    if paths::dev_out_dir().is_none() {
        run_systemctl(&["disable", "--now", "deputyos-backup.timer"]).ok();
    }
    for p in [&timer_path, &service_path] {
        if p.is_file() {
            std::fs::remove_file(p).with_context(|| format!("removing {}", p.display()))?;
            eprintln!("backup schedule: removed {}", p.display());
        }
    }
    println!("disabled");
    Ok(0)
}

fn run_systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl").args(args).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(anyhow!("systemctl {:?} exited {s}", args)),
        Err(e) => Err(anyhow!("spawning systemctl: {e}")),
    }
}

fn effective_unit_dir() -> PathBuf {
    if let Some(dev) = paths::dev_out_dir() {
        return dev.join("systemd");
    }
    paths::systemd_unit_dir()
}

fn current_deputyctl_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "/usr/local/bin/deputyctl".to_string())
}

fn parse_every(every: &str) -> Result<String> {
    // Accept simple shapes: `6h`, `30m`, `1d`. Map to OnCalendar.
    let trimmed = every.trim();
    let (num_str, unit) = trimmed.split_at(
        trimmed
            .find(|c: char| c.is_alphabetic())
            .unwrap_or(trimmed.len()),
    );
    let n: u32 = num_str
        .parse()
        .map_err(|_| anyhow!("--every: expected '<n><unit>', got {trimmed}"))?;
    let cal = match unit {
        "h" => format!("*-*-* 00/{n}:00:00"),
        "m" | "min" => format!("*:0/{n}:00"),
        "d" => "*-*-* 03:00:00".to_string(), // daily at 03:00 regardless of n
        other => bail!("--every: unsupported unit '{other}'"),
    };
    Ok(cal)
}

fn parse_at(at: &str) -> Result<String> {
    // "02:00" → "*-*-* 02:00:00"
    let parts: Vec<&str> = at.split(':').collect();
    if parts.len() != 2 {
        bail!("--at: expected HH:MM, got {at}");
    }
    let h: u32 = parts[0].parse().map_err(|_| anyhow!("--at: bad hour"))?;
    let m: u32 = parts[1].parse().map_err(|_| anyhow!("--at: bad minute"))?;
    Ok(format!("*-*-* {h:02}:{m:02}:00"))
}

fn hostname_string() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "deputyos".into())
}

fn utc_iso_filename_safe() -> String {
    // Filename-safe: ISO8601 basic, expanded to days/seconds-since-epoch.
    // We avoid chrono — snapshot ids only need monotonic + filename-safe.
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Format: epoch-seconds with a `T` marker so the prefix sorts naturally.
    // E.g. `1714137600T-utc`.
    format!("{secs}T-utc")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_writes_units_in_dev_mode() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        std::env::set_var("DEPUTYOS_DEV_OUT", dir.path());
        let code = run_schedule(ScheduleOpts {
            every: Some("6h".into()),
            at: None,
            list: false,
            disable: false,
        })
        .expect("run");
        assert_eq!(code, 0);
        let timer = dir.path().join("systemd").join("deputyos-backup.timer");
        let service = dir.path().join("systemd").join("deputyos-backup.service");
        assert!(timer.is_file(), "timer not written");
        assert!(service.is_file(), "service not written");
        let body = std::fs::read_to_string(&timer).expect("read timer");
        assert!(body.contains("OnCalendar="));
        let service = std::fs::read_to_string(&service).expect("read service");
        assert!(service.ends_with(" backup now\n"), "{service}");
        assert!(
            !service.contains("network"),
            "a local backup needs no network"
        );
        std::env::remove_var("DEPUTYOS_DEV_OUT");
    }

    #[test]
    fn schedule_disable_removes_units_in_dev_mode() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        std::env::set_var("DEPUTYOS_DEV_OUT", dir.path());
        run_schedule(ScheduleOpts {
            every: Some("6h".into()),
            at: None,
            list: false,
            disable: false,
        })
        .expect("schedule");
        let code = run_schedule(ScheduleOpts {
            every: None,
            at: None,
            list: false,
            disable: true,
        })
        .expect("disable");
        assert_eq!(code, 0);
        assert!(!dir
            .path()
            .join("systemd")
            .join("deputyos-backup.timer")
            .is_file());
        std::env::remove_var("DEPUTYOS_DEV_OUT");
    }

    #[test]
    fn parse_every_h() {
        let cal = parse_every("6h").expect("parse");
        assert!(cal.contains("00/6"));
    }

    #[test]
    fn parse_at_hhmm() {
        assert_eq!(parse_at("02:00").expect("parse"), "*-*-* 02:00:00");
    }

    #[test]
    fn managed_snapshot_ids_are_bounded_and_device_scoped() {
        let first = managed_snapshot_id(
            "a-hostname-that-is-much-too-long",
            "openclaw",
            Some("11111111-aaaa-bbbb-cccc-dddddddddddd"),
            "1714137600T-utc",
        );
        let second = managed_snapshot_id(
            "a-hostname-that-is-much-too-long",
            "openclaw",
            Some("22222222-aaaa-bbbb-cccc-dddddddddddd"),
            "1714137600T-utc",
        );
        assert!(first.len() <= 64);
        assert_ne!(first, second);
    }

    use crate::manifest::{
        HealthSection, Manifest, MemorySection, PathsSection, ProfileSection, RuntimeSection,
        ServiceSection,
    };

    fn min_manifest(data_dir: String, memory: Option<MemorySection>) -> Manifest {
        Manifest {
            profile: ProfileSection {
                id: "testprof".into(),
                display_name: "Test".into(),
                upstream_repo: "test/repo".into(),
                release_channel: "stable".into(),
                min_ram_mb: 512,
            },
            paths: PathsSection {
                install_root: "/opt/deputyos/profiles/testprof".into(),
                data_dir,
                binary: "/opt/deputyos/profiles/testprof/bin/test".into(),
            },
            runtime: RuntimeSection {
                language: "python".into(),
                node_version: None,
                python_version: None,
                package_manager: "pip".into(),
                extra_apt: vec![],
            },
            service: ServiceSection {
                unit: "deputyos-test.service".into(),
                entrypoint: "/bin/true".into(),
                ports: vec![8088],
                restart_policy: "always".into(),
            },
            health: HealthSection {
                http_check: "http://localhost:8088/health".into(),
                journal_unit: "deputyos-test.service".into(),
                startup_grace_s: 10,
            },
            apparmor: None,
            kernel: None,
            wizard: None,
            channels: None,
            memory,
            upgrade: None,
            mounts: None,
            airgap: None,
            default_egress: None,
            ui: None,
            version: None,
            update: None,
        }
    }

    #[test]
    fn build_profile_bundle_layout() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().expect("tempdir");

        std::fs::create_dir_all(root.path().join("data")).expect("mkdir data");
        std::fs::write(root.path().join("data").join("file.txt"), "data-content")
            .expect("write data file");
        std::fs::create_dir_all(root.path().join("hooks")).expect("mkdir hooks");
        std::fs::write(root.path().join("hooks").join("hook.sh"), "#!/bin/sh\n")
            .expect("write hook");
        std::fs::write(root.path().join("secrets.env"), "OPENROUTER_KEY=sk-test\n")
            .expect("write secrets");

        std::env::set_var("DEPUTYOS_HOOKS_DIR", root.path().join("hooks"));
        std::env::set_var("DEPUTYOS_SECRETS_FILE", root.path().join("secrets.env"));

        let manifest = min_manifest(root.path().join("data").to_string_lossy().to_string(), None);
        let staging = root.path().join("stage");
        let included =
            build_profile_bundle(&staging, "testprof", &manifest, "host", "123").expect("build");

        assert_eq!(
            included,
            vec![
                "data".to_string(),
                "hooks".to_string(),
                "secrets".to_string(),
                "BUNDLE.json".to_string()
            ]
        );
        assert_eq!(
            std::fs::read_to_string(staging.join("data").join("file.txt")).expect("read data"),
            "data-content"
        );
        assert!(staging.join("hooks").join("hook.sh").is_file());
        assert_eq!(
            std::fs::read_to_string(staging.join("secrets.env")).expect("read secrets"),
            "OPENROUTER_KEY=sk-test\n"
        );
        let bundle: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(staging.join(BUNDLE_MANIFEST_NAME)).expect("read BUNDLE.json"),
        )
        .expect("parse BUNDLE.json");
        assert_eq!(bundle["schema_version"], BUNDLE_SCHEMA_VERSION);
        assert_eq!(bundle["profile_id"], "testprof");
        assert_eq!(bundle["host"], "host");

        std::env::remove_var("DEPUTYOS_HOOKS_DIR");
        std::env::remove_var("DEPUTYOS_SECRETS_FILE");
    }

    #[test]
    fn build_profile_bundle_includes_session_db_outside_data_dir() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().expect("tempdir");

        std::fs::create_dir_all(root.path().join("data")).expect("mkdir data");
        std::fs::write(root.path().join("data").join("file.txt"), "x").expect("write data file");
        // A session DB living OUTSIDE data_dir must be bundled separately.
        std::fs::write(root.path().join("sessions.db"), "session-blob").expect("write session db");

        let manifest = min_manifest(
            root.path().join("data").to_string_lossy().to_string(),
            Some(MemorySection {
                session_db: Some(
                    root.path()
                        .join("sessions.db")
                        .to_string_lossy()
                        .to_string(),
                ),
                backup_strategy: None,
            }),
        );
        let staging = root.path().join("stage");
        let included =
            build_profile_bundle(&staging, "testprof", &manifest, "host", "123").expect("build");

        assert!(included.contains(&"session.db".to_string()));
        assert_eq!(
            std::fs::read_to_string(staging.join("session.db")).expect("read session.db"),
            "session-blob"
        );
    }

    #[test]
    fn is_within_canonical_and_lexical() {
        let dir = tempfile::tempdir().expect("tempdir");
        let parent = dir.path();
        let inside = parent.join("x");
        std::fs::create_dir_all(&inside).expect("mkdir inside");
        let outside = std::path::Path::new("/nope-not-real/x");

        assert!(is_within(parent, &inside));
        assert!(!is_within(parent, outside));
        // A path equal to the parent is "within" it.
        assert!(is_within(parent, parent));
    }
}
