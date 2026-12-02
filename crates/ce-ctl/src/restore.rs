// SPDX-License-Identifier: Apache-2.0
//! `deputyctl restore local --snapshot <id>`: put an encrypted backup from
//! this agent's local backup folder back in place.
//!
//! The bundle is decrypted with the recovery key (or a `<id>.key` placed
//! beside it), unpacked, and each component is restored atomically: stop
//! the platform, move the current copy aside, place the backup, start the
//! platform. On any failure mid-flight the moved-aside copies come back.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};

use crate::backup;
use crate::paths;
use crate::profile;
use crate::systemd;

/// One restorable component: a path inside the extracted bundle and the
/// canonical on-disk destination it should be placed at.
struct Component {
    name: &'static str,
    src: PathBuf,
    dest: PathBuf,
    is_file: bool,
}

/// A component that has been moved aside and replaced, tracked for rollback.
struct Placed {
    dest: PathBuf,
    aside: Option<PathBuf>,
}

impl Placed {
    /// Remove what we placed at `dest` and restore the moved-aside original.
    fn rollback(&self) -> Result<()> {
        let _ = std::fs::remove_dir_all(&self.dest).or_else(|_| std::fs::remove_file(&self.dest));
        if let Some(aside) = &self.aside {
            std::fs::rename(aside, &self.dest).with_context(|| {
                format!(
                    "rolling back {} -> {}",
                    aside.display(),
                    self.dest.display()
                )
            })?;
        }
        Ok(())
    }
}

/// Build the list of components to restore from a modern (BUNDLE.json) bundle.
fn build_component_plan(
    staging: &Path,
    manifest: &crate::manifest::Manifest,
    data_dir: &Path,
) -> Vec<Component> {
    let mut plan = vec![
        Component {
            name: "data",
            src: staging.join("data"),
            dest: data_dir.to_path_buf(),
            is_file: false,
        },
        Component {
            name: "hooks",
            src: staging.join("hooks"),
            dest: paths::hooks_dir(),
            is_file: false,
        },
        Component {
            name: "secrets",
            src: staging.join("secrets.env"),
            dest: paths::secrets_file(),
            is_file: true,
        },
    ];
    if let Some(session_db) = manifest
        .memory
        .as_ref()
        .and_then(|m| m.session_db.as_deref())
    {
        plan.push(Component {
            name: "session.db",
            src: staging.join("session.db"),
            dest: PathBuf::from(session_db),
            is_file: true,
        });
    }
    plan
}

/// `<dest>.pre-restore-<ts>` — a sibling path to move the current dest aside to.
fn aside_path(dest: &Path, ts: &str) -> PathBuf {
    PathBuf::from(format!("{}.pre-restore-{ts}", dest.display()))
}

/// Move `dest` aside (if it exists), then place `src` at `dest` via copy (so it
/// works across filesystems). On placement failure, roll this component back.
/// Returns a `Placed` handle for end-to-end rollback on a later failure.
fn move_aside_and_place(src: &Path, dest: &Path, is_file: bool, ts: &str) -> Result<Placed> {
    let aside = if dest.exists() {
        let a = aside_path(dest, ts);
        std::fs::rename(dest, &a)
            .with_context(|| format!("moving {} aside to {}", dest.display(), a.display()))?;
        Some(a)
    } else {
        None
    };

    let place = if is_file {
        std::fs::copy(src, dest)
            .map(|_| ())
            .map_err(anyhow::Error::from)
    } else {
        std::fs::create_dir_all(dest).ok();
        backup::copy_dir_recursive(src, dest)
    };

    if let Err(e) = place {
        if let Some(aside) = &aside {
            let _ = std::fs::remove_dir_all(dest).or_else(|_| std::fs::remove_file(dest));
            let _ = std::fs::rename(aside, dest);
        }
        return Err(e);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let reference = aside
            .as_deref()
            .or_else(|| dest.parent())
            .and_then(|p| std::fs::metadata(p).ok());
        if let Some(meta) = reference {
            chown_tree(dest, meta.uid(), meta.gid());
        }
    }

    if is_file {
        // secrets.env / session.db are sensitive — restore them mode 0600.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600));
        }
    }

    Ok(Placed {
        dest: dest.to_path_buf(),
        aside,
    })
}

/// Give a restored tree the owner of what it replaced. Best effort: only
/// root can change owners, and then it always can.
#[cfg(unix)]
fn chown_tree(path: &Path, uid: u32, gid: u32) {
    use std::os::unix::fs::MetadataExt;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.uid() != uid || meta.gid() != gid {
            let _ = std::os::unix::fs::lchown(&p, Some(uid), Some(gid));
        }
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&p) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        }
    }
}

/// Decrypt an age-encrypted file using an identity derived from the supplied
/// recovery secret. MANDATORY — there is no unencrypted fallback.
///
/// `agekey::derive_identity` turns it into the age identity that decrypts the
/// bundle device A encrypted to its
/// recipient. The identity is piped to `age -d -i -` (age reads it from stdin,
/// the ciphertext from the `enc` file arg) — no tty, so this runs unattended.
pub(crate) fn decrypt_with_age(enc: &Path, out: &Path, secret: &str) -> Result<()> {
    let identity = crate::agekey::derive_identity(secret)?;
    let mut child = Command::new("age")
        .args(["-d", "-i", "-", "-o"])
        .arg(out)
        .arg(enc)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawning age — install it (e.g. `sudo apt install age`) for restore")?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin.write_all(identity.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    let output = child.wait_with_output().context("waiting for age")?;
    if !output.status.success() {
        bail!(
            "age decryption failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Decrypt `enc_path` with the first secret that works, unpack it and put
/// each component in place atomically (stop unit, set aside, place, start).
fn restore_bundle(
    enc_path: &Path,
    id: &str,
    manifest: &crate::manifest::Manifest,
    data_dir: &Path,
    secrets: &[(&str, String)],
) -> Result<()> {
    // 2. age-decrypt (mandatory). New bundles use the stable recovery secret.
    //    Fall back to the token-derived legacy identity for schema-v2 bundles.
    let tar_path = Path::new("/var/tmp").join(format!("{id}.tar.gz"));
    let mut decrypted = false;
    let mut errors = Vec::new();
    for (label, secret) in secrets {
        match decrypt_with_age(enc_path, &tar_path, secret) {
            Ok(()) => {
                if *label != "recovery key" {
                    eprintln!("restore: decrypted with the {label}");
                }
                decrypted = true;
                break;
            }
            Err(error) => {
                std::fs::remove_file(&tar_path).ok();
                errors.push(format!("{label}: {error:#}"));
            }
        }
    }
    if !decrypted {
        for error in &errors {
            eprintln!("restore: decrypt failed with the {error}");
        }
        eprintln!("  import the matching key with `deputyctl backup recovery-key import <file>`");
        bail!("this backup was made with a different recovery key");
    }

    // 3. Extract the bundle.
    let staging = Path::new("/var/tmp").join(format!("{}.extract", id));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    std::fs::create_dir_all(&staging)?;
    let extract = Command::new("tar")
        .args([
            "-xzf",
            &tar_path.to_string_lossy(),
            "-C",
            &staging.to_string_lossy(),
        ])
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("extracting bundle tar")?;
    std::fs::remove_file(&tar_path).ok();
    if !extract.success() {
        eprintln!("restore: tar extraction failed");
        std::fs::remove_dir_all(&staging).ok();
        bail!("restore failed");
    }

    // 4. Read BUNDLE.json (modern component bundle) or fall back to legacy
    //    data_dir-only restore (pre-Lane-F bundles had no BUNDLE.json).
    let components: Vec<Component> = if staging.join(backup::BUNDLE_MANIFEST_NAME).is_file() {
        let bundle_path = staging.join(backup::BUNDLE_MANIFEST_NAME);
        let bundle: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&bundle_path)
                .with_context(|| format!("reading {}", bundle_path.display()))?,
        )
        .context("parsing BUNDLE.json")?;
        let sv = bundle
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        if sv != backup::BUNDLE_SCHEMA_VERSION {
            eprintln!(
                "restore: WARN bundle schema_version={sv}, expected {}; attempting restore anyway",
                backup::BUNDLE_SCHEMA_VERSION
            );
        }
        if let Some(included) = bundle.get("included").and_then(|v| v.as_array()) {
            let names: Vec<&str> = included.iter().filter_map(|x| x.as_str()).collect();
            eprintln!("restore: bundle includes: {}", names.join(", "));
        }
        build_component_plan(&staging, manifest, data_dir)
    } else {
        eprintln!("restore: no BUNDLE.json — legacy data_dir-only bundle");
        vec![Component {
            name: "data",
            src: staging.clone(),
            dest: data_dir.to_path_buf(),
            is_file: false,
        }]
    };

    // 5. Atomic restore: stop unit, move-aside + place each component, start unit.
    let unit = manifest.service.unit.clone();
    if systemd::available() {
        let _ = systemd::run("stop", &unit);
    }
    let ts = utc_iso_filename_safe();

    let mut placed: Vec<Placed> = Vec::new();
    for comp in &components {
        if !comp.src.exists() {
            continue; // component not in this bundle
        }
        match move_aside_and_place(&comp.src, &comp.dest, comp.is_file, &ts) {
            Ok(p) => {
                eprintln!("restore: restored {} -> {}", comp.name, comp.dest.display());
                placed.push(p);
            }
            Err(e) => {
                eprintln!("restore: placement of {} failed: {e:#}", comp.name);
                eprintln!("restore: rolling back {} component(s)", placed.len());
                for p in placed.iter().rev() {
                    if let Err(e) = p.rollback() {
                        eprintln!("restore: ROLLBACK FAILED for {}: {e}", p.dest.display());
                    }
                }
                if systemd::available() {
                    let _ = systemd::run("start", &unit);
                }
                std::fs::remove_dir_all(&staging).ok();
                bail!(
                    "placing {} failed: {e:#}; everything was put back",
                    comp.name
                );
            }
        }
    }

    if systemd::available() {
        let _ = systemd::run("start", &unit);
    }
    eprintln!(
        "restored: backup {} (pre-restore backups retained as *.pre-restore-{} beside each path)",
        id, ts
    );
    std::fs::remove_dir_all(&staging).ok();
    Ok(())
}

pub struct LocalOpts {
    pub id: String,
    pub yes: bool,
}

/// `deputyctl restore local --snapshot <id>`: restore a bundle from the
/// agent's local backup folder. A `<id>.key` beside it (placed there by the owner
/// when the backup came from another agent) is tried first and then removed.
pub fn run_local(opts: LocalOpts) -> Result<u8> {
    match restore_local_now(opts) {
        Ok(()) => Ok(0),
        Err(error) => {
            eprintln!("restore local: {error:#}");
            Ok(1)
        }
    }
}

/// Restore a local backup now, with its outcome recorded
/// (`last-restore.json`).
pub(crate) fn restore_local_now(opts: LocalOpts) -> Result<()> {
    let dir = Path::new(crate::protocol::LOCAL_BACKUP_DIR);
    let result = restore_local(dir, &opts);
    backup::write_local_status(
        dir,
        "restore",
        Some(opts.id.clone()),
        result.as_ref().err().map(|e| format!("{e:#}")),
    );
    result
}

fn restore_local(dir: &Path, opts: &LocalOpts) -> Result<()> {
    if !crate::protocol::valid_snapshot_id(&opts.id) {
        bail!("invalid snapshot id {:?}", opts.id);
    }
    let enc_path = dir.join(format!("{}.age", opts.id));
    if !enc_path.is_file() {
        bail!("no backup {} in {}", opts.id, dir.display());
    }
    let key_file = dir.join(format!("{}.key", opts.id));
    let mut secrets: Vec<(&str, String)> = Vec::new();
    if let Ok(secret) = std::fs::read_to_string(&key_file) {
        secrets.push(("key from the backup's agent", secret.trim().to_string()));
    }
    if let Ok(secret) = crate::recovery_key::load() {
        secrets.push(("recovery key", secret));
    }
    let (_profile_id, manifest) = profile::load_active().context("loading active profile")?;
    let data_dir = PathBuf::from(&manifest.paths.data_dir);
    if !opts.yes && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        use std::io::Write;
        eprint!(
            "this will replace {} with backup {}; continue? [y/N] ",
            data_dir.display(),
            opts.id
        );
        let _ = std::io::stderr().flush();
        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf)?;
        if !matches!(buf.trim(), "y" | "Y" | "yes" | "Yes") {
            bail!("aborted");
        }
    }
    let result = restore_bundle(&enc_path, &opts.id, &manifest, &data_dir, &secrets);
    std::fs::remove_file(&key_file).ok();
    result
}

fn utc_iso_filename_safe() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `true` if the `age` binary is on PATH (backups need it).
    fn age_present() -> bool {
        std::process::Command::new("age")
            .arg("-h")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    }

    /// Build a minimal `Manifest` whose `data_dir` + `memory.session_db` point
    /// at the given paths (mirrors `backup::tests::min_manifest`, which is
    /// test-only and unreachable from this module).
    fn min_manifest(data_dir: String, session_db: Option<String>) -> crate::manifest::Manifest {
        use crate::manifest::{
            HealthSection, Manifest, MemorySection, PathsSection, ProfileSection, RuntimeSection,
            ServiceSection,
        };
        Manifest {
            profile: ProfileSection {
                id: "openclaw".into(),
                display_name: "OpenClaw".into(),
                upstream_repo: "openclaw/openclaw".into(),
                release_channel: "stable".into(),
                min_ram_mb: 512,
            },
            paths: PathsSection {
                install_root: "/opt/deputyos/profiles/openclaw".into(),
                data_dir,
                binary: "/opt/deputyos/profiles/openclaw/bin/openclaw".into(),
            },
            runtime: RuntimeSection {
                language: "node".into(),
                node_version: None,
                python_version: None,
                package_manager: "npm".into(),
                extra_apt: vec![],
            },
            service: ServiceSection {
                unit: "openclaw-gateway.service".into(),
                entrypoint: "/bin/true".into(),
                ports: vec![8088],
                restart_policy: "always".into(),
            },
            health: HealthSection {
                http_check: "http://localhost:8088/health".into(),
                journal_unit: "openclaw-gateway.service".into(),
                startup_grace_s: 10,
            },
            apparmor: None,
            kernel: None,
            wizard: None,
            channels: None,
            memory: Some(MemorySection {
                session_db,
                backup_strategy: None,
            }),
            upgrade: None,
            mounts: None,
            airgap: None,
            default_egress: None,
            ui: None,
            version: None,
            update: None,
        }
    }

    /// `age` round-trip gate for M8 (unblocked once `age` is installed). This
    /// exercises the *in-sandbox* half of the M8 exit criterion: build a
    /// profile-state bundle on "device A", age-encrypt it (the mandatory
    /// gate), age-decrypt it, extract, and place each component onto "device
    /// B" — then assert device B reproduces device A byte-for-byte. The full
    /// this proves the crypto + bundle + placement seam local restores ride on.
    #[test]
    fn age_round_trip_backup_to_restore_is_byte_identical() {
        if !age_present() {
            eprintln!("test: age not installed; skipping");
            return;
        }
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().expect("tempdir");

        // ---- Device A: the profile state being backed up. ----
        let a_data = root.path().join("a-data");
        std::fs::create_dir_all(a_data.join("sub")).expect("mkdir a-data/sub");
        std::fs::write(a_data.join("file.txt"), b"data-content-A").expect("a data file");
        std::fs::write(a_data.join("sub").join("nested.txt"), b"nested-A").expect("a nested");
        let a_hooks = root.path().join("a-hooks");
        std::fs::create_dir_all(&a_hooks).expect("mkdir a-hooks");
        std::fs::write(a_hooks.join("hook.sh"), b"#!/bin/sh\necho A\n").expect("a hook");
        let a_secrets = root.path().join("a-secrets.env");
        std::fs::write(&a_secrets, b"OPENROUTER_KEY=sk-device-A\n").expect("a secrets");
        let a_session = root.path().join("a-sessions.db");
        std::fs::write(&a_session, b"session-blob-A").expect("a session db");

        // build_profile_bundle reads hooks via paths::hooks_dir() and secrets
        // via paths::secrets_file() — point both at device A's copies.
        std::env::set_var("DEPUTYOS_HOOKS_DIR", &a_hooks);
        std::env::set_var("DEPUTYOS_SECRETS_FILE", &a_secrets);

        let manifest = min_manifest(
            a_data.to_string_lossy().to_string(),
            Some(a_session.to_string_lossy().to_string()),
        );

        // 1. Stage the bundle (what `deputyctl backup now --local` does before tar).
        let staging = root.path().join("stage");
        let included =
            backup::build_profile_bundle(&staging, "openclaw", &manifest, "host-a", "123")
                .expect("build bundle");
        assert!(included.contains(&"data".to_string()));
        assert!(included.contains(&"hooks".to_string()));
        assert!(included.contains(&"secrets".to_string()));
        assert!(included.contains(&"session.db".to_string()));

        // 2. Tar the staged bundle (the backup tars before age-encrypting).
        let tar_a = root.path().join("bundle.tar.gz");
        let tar = std::process::Command::new("tar")
            .args([
                "-czf",
                &tar_a.to_string_lossy(),
                "-C",
                &staging.to_string_lossy(),
                ".",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("tar create");
        assert!(tar.success(), "tar create succeeded");

        // 3. age-encrypt with the backup token as the passphrase (mandatory).
        let enc = root.path().join("bundle.age");
        let passphrase = "the-backup-token-is-the-passphrase";
        backup::encrypt_with_age(&tar_a, &enc, passphrase).expect("age encrypt");
        // The backup removes the unencrypted tar intermediate.
        std::fs::remove_file(&tar_a).ok();

        // 4. age-decrypt (what `deputyctl restore local` does).
        let tar_b = root.path().join("bundle.decrypted.tar.gz");
        decrypt_with_age(&enc, &tar_b, passphrase).expect("age decrypt round-trip");
        assert!(tar_b.is_file(), "decrypted tar exists");

        // 5. A wrong passphrase must fail the gate (no silent accept).
        let bad = root.path().join("bundle.bad.tar.gz");
        assert!(decrypt_with_age(&enc, &bad, "wrong-passphrase").is_err());

        // 6. Extract the decrypted bundle.
        let extract = root.path().join("extract");
        std::fs::create_dir_all(&extract).expect("mkdir extract");
        let x = std::process::Command::new("tar")
            .args([
                "-xzf",
                &tar_b.to_string_lossy(),
                "-C",
                &extract.to_string_lossy(),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("tar extract");
        assert!(x.success(), "tar extract succeeded");

        // The extracted bundle must be byte-identical to what was staged.
        assert_eq!(
            std::fs::read(extract.join("data").join("file.txt")).expect("read"),
            b"data-content-A".to_vec()
        );
        assert_eq!(
            std::fs::read(extract.join("data").join("sub").join("nested.txt")).expect("read"),
            b"nested-A".to_vec()
        );
        assert_eq!(
            std::fs::read(extract.join("hooks").join("hook.sh")).expect("read"),
            b"#!/bin/sh\necho A\n".to_vec()
        );
        assert_eq!(
            std::fs::read(extract.join("secrets.env")).expect("read"),
            b"OPENROUTER_KEY=sk-device-A\n".to_vec()
        );
        assert_eq!(
            std::fs::read(extract.join("session.db")).expect("read"),
            b"session-blob-A".to_vec()
        );
        let bundle_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(extract.join(backup::BUNDLE_MANIFEST_NAME))
                .expect("read BUNDLE.json"),
        )
        .expect("parse BUNDLE.json");
        assert_eq!(bundle_json["schema_version"], backup::BUNDLE_SCHEMA_VERSION);
        assert_eq!(bundle_json["profile_id"], "openclaw");
        assert_eq!(bundle_json["host"], "host-a");

        // ---- Device B: a fresh image with empty canonical paths. ----
        // Re-point the env-overridden canonical paths at device B so the
        // placement step writes there (simulating restore onto a fresh image).
        let b_hooks = root.path().join("b-hooks");
        let b_secrets = root.path().join("b-secrets.env");
        let b_data = root.path().join("b-data");
        let b_session = root.path().join("b-sessions.db");
        std::env::set_var("DEPUTYOS_HOOKS_DIR", &b_hooks);
        std::env::set_var("DEPUTYOS_SECRETS_FILE", &b_secrets);
        // The data-dir + session.db dests come from the manifest / the arg we
        // pass to build_component_plan, so point a *device-B manifest* at them.
        let b_manifest = min_manifest(
            b_data.to_string_lossy().to_string(),
            Some(b_session.to_string_lossy().to_string()),
        );

        // 7. Build the restore plan + place each component (the placement seam
        //    `restore_bundle` uses after extract — minus the systemd stop/start,
        //    which is a no-op without systemd in the sandbox).
        let plan = build_component_plan(&extract, &b_manifest, &b_data);
        let ts = "123";
        let mut placed: Vec<Placed> = Vec::new();
        for comp in &plan {
            if !comp.src.exists() {
                continue;
            }
            placed.push(
                move_aside_and_place(&comp.src, &comp.dest, comp.is_file, ts)
                    .expect("place component"),
            );
        }

        // 8. Device B now reproduces device A byte-for-byte.
        assert_eq!(
            std::fs::read(b_data.join("file.txt")).expect("read"),
            b"data-content-A".to_vec()
        );
        assert_eq!(
            std::fs::read(b_data.join("sub").join("nested.txt")).expect("read"),
            b"nested-A".to_vec()
        );
        assert_eq!(
            std::fs::read(b_hooks.join("hook.sh")).expect("read"),
            b"#!/bin/sh\necho A\n".to_vec()
        );
        assert_eq!(
            std::fs::read(&b_secrets).expect("read"),
            b"OPENROUTER_KEY=sk-device-A\n".to_vec()
        );
        assert_eq!(
            std::fs::read(&b_session).expect("read"),
            b"session-blob-A".to_vec()
        );

        // 9. Rollback reverses placement: remove what we placed, restore the
        //    aside (none here, device B was empty) — dests must be gone again.
        for p in placed.iter().rev() {
            p.rollback().expect("rollback");
        }
        assert!(!b_data.join("file.txt").exists(), "rollback cleared data");
        assert!(!b_secrets.exists(), "rollback cleared secrets");

        std::env::remove_var("DEPUTYOS_HOOKS_DIR");
        std::env::remove_var("DEPUTYOS_SECRETS_FILE");
    }
}
