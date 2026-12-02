// SPDX-License-Identifier: Apache-2.0
//! "Apply" step — persist wizard answers to canonical config files.
//!
//! Two modes:
//!
//! - **Production** (default on a real bake): write directly to
//!   `/etc/hostname`, `/etc/timezone`, `/etc/deputyos/active-profile`,
//!   `/etc/deputyos/secrets.env`, `/home/agent/.ssh/authorized_keys`, etc.
//!   and shell out to `hostnamectl`, `timedatectl`, `ufw`, `systemctl`.
//!
//! - **Dev** (`DEPUTYWIZARD_DEV=1` or detected non-deputyOS host): mirror the
//!   same file tree under `dev-out/` and print "would do X" for shell
//!   commands. No state outside `dev-out/` is touched. This is the mode
//!   used by the integration tests.
//!
//! In production we still atomic-write (`tmp` + rename) and tighten modes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::Serialize;

use deputyctl::model::Provider;

use crate::state::Answers;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyMode {
    Production,
    Dev,
}

impl ApplyMode {
    /// Detect mode at startup. Honour the `DEPUTYWIZARD_DEV` env var; otherwise
    /// inspect `/etc/os-release` for `ID=deputyos`.
    pub fn detect() -> Self {
        if std::env::var_os("DEPUTYWIZARD_DEV").is_some() {
            return ApplyMode::Dev;
        }
        match std::fs::read_to_string("/etc/os-release") {
            Ok(s) if s.lines().any(|l| l.trim() == "ID=deputyos") => ApplyMode::Production,
            _ => ApplyMode::Dev,
        }
    }
}

/// Where should outputs be written? In dev mode, this is the `dev-out/`
/// directory (or whatever `dev_out_override` says); in production, it's `/`.
pub fn root(mode: ApplyMode, dev_out_override: Option<&Path>) -> PathBuf {
    if mode == ApplyMode::Dev {
        if let Some(p) = dev_out_override {
            return p.to_path_buf();
        }
        if let Ok(p) = std::env::var("DEPUTYWIZARD_DEV_OUT") {
            return PathBuf::from(p);
        }
        return PathBuf::from("dev-out");
    }
    PathBuf::from("/")
}

/// Return the path under `root` that corresponds to a canonical absolute
/// path. In production mode this is just `path` itself; in dev mode it's
/// rooted under `dev-out/`.
fn rooted(root: &Path, abs: &str) -> PathBuf {
    let stripped = abs.strip_prefix('/').unwrap_or(abs);
    root.join(stripped)
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub wrote: Vec<String>,
    pub commands: Vec<String>,
    pub mode: &'static str,
}

/// Plan + execute the apply step. The `provider_secret` is the API key the
/// user typed at step 3 — passed through state alongside the answers, but
/// never persisted to the wizard state file.
pub fn apply(
    mode: ApplyMode,
    dev_out_override: Option<&Path>,
    answers: &Answers,
    provider_secret: Option<(&Provider, &str)>,
    ports_to_open: &[u16],
    profile_unit: Option<&str>,
) -> Result<ApplyReport> {
    let root = root(mode, dev_out_override);
    let mut wrote = Vec::new();
    let mut commands = Vec::new();

    // 1. /etc/hostname
    if let Some(h) = answers.hostname.as_deref() {
        let path = rooted(&root, "/etc/hostname");
        write_atomic(&path, &format!("{h}\n"), 0o644)?;
        wrote.push(path.display().to_string());
        commands.push(format!("hostnamectl set-hostname {h}"));
        if mode == ApplyMode::Production {
            run_cmd("hostnamectl", &["set-hostname", h])?;
        }
    }

    // 2. /etc/timezone
    if let Some(tz) = answers.timezone.as_deref() {
        let path = rooted(&root, "/etc/timezone");
        write_atomic(&path, &format!("{tz}\n"), 0o644)?;
        wrote.push(path.display().to_string());
        commands.push(format!("timedatectl set-timezone {tz}"));
        if mode == ApplyMode::Production {
            run_cmd("timedatectl", &["set-timezone", tz])?;
        }
    }

    // 3. /etc/deputyos/active-profile
    if let Some(profile) = answers.profile.as_deref() {
        let path = rooted(&root, "/etc/deputyos/active-profile");
        write_atomic(&path, &format!("{profile}\n"), 0o644)?;
        wrote.push(path.display().to_string());
    }

    // 4. /etc/deputyos/secrets.env (provider key only — appended).
    if let Some((provider, secret)) = provider_secret {
        let path = rooted(&root, "/etc/deputyos/secrets.env");
        append_secret(&path, &provider.key_env_var, secret)?;
        wrote.push(path.display().to_string());
    }

    // 5. /etc/deputyos/<profile>/channels.d/<channel>.enabled — touch one per
    // channel selected. The actual per-channel config wizard is M3-rest.
    if let Some(profile) = answers.profile.as_deref() {
        for ch in &answers.channels {
            let rel = format!("/etc/deputyos/{profile}/channels.d/{ch}.enabled");
            let path = rooted(&root, &rel);
            write_atomic(&path, "", 0o644)?;
            wrote.push(path.display().to_string());
        }
    }

    // 6. ~/.ssh/authorized_keys for the agent + root accounts (key-only auth).
    if !answers.ssh_keys.is_empty() {
        // Dedupe + normalize.
        let unique: BTreeSet<String> = answers
            .ssh_keys
            .iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        let body = unique.iter().cloned().collect::<Vec<_>>().join("\n") + "\n";
        for user_path in [
            "/home/agent/.ssh/authorized_keys",
            "/root/.ssh/authorized_keys",
        ] {
            let path = rooted(&root, user_path);
            write_atomic(&path, &body, 0o600)?;
            wrote.push(path.display().to_string());
        }
    }

    // 7. ufw allow rules for the profile's exposed ports — best-effort. The
    // per-channel port mapping is profile-specific; M3-rest will refine.
    for port in ports_to_open {
        commands.push(format!("ufw allow {port}/tcp"));
        if mode == ApplyMode::Production {
            run_cmd("ufw", &["allow", &format!("{port}/tcp")])?;
        }
    }

    // 8. systemctl start <profile-unit>
    if let Some(unit) = profile_unit {
        commands.push(format!("systemctl start {unit}"));
        if mode == ApplyMode::Production {
            run_cmd("systemctl", &["start", unit])?;
        }
    }

    // 9. Stable recovery key for local backups (`deputyctl backup now`).
    let recovery_path = rooted(&root, "/etc/deputyos/backup-recovery-key");
    deputyctl::recovery_key::initialize_at(&recovery_path)?;
    wrote.push(recovery_path.display().to_string());

    // 10. Egress policy — apply the wizard's network-mode choice. `open` is
    // the no-op default (an existing policy is left untouched); `whitelist`
    // (which seeds allow_hosts from network-defaults.json) and `airgap` shell
    // out to deputyctl. Skipped entirely when no choice was made.
    if let Some(m) = answers.egress_mode.as_deref() {
        if m != "open" {
            commands.push(format!("deputyctl network mode {m}"));
            commands.push("deputyctl network apply".into());
            if mode == ApplyMode::Production {
                // Best-effort: a missing deputyctl/nft binary surfaces as recorded
                // intent, not a hard wizard failure.
                let _ = run_cmd("deputyctl", &["network", "mode", m]);
                let _ = run_cmd("deputyctl", &["network", "apply"]);
            }
        }
    }

    Ok(ApplyReport {
        wrote,
        commands,
        mode: match mode {
            ApplyMode::Production => "production",
            ApplyMode::Dev => "dev",
        },
    })
}

pub fn write_atomic(path: &Path, body: &str, mode: u32) -> Result<()> {
    write_atomic_bytes(path, body.as_bytes(), mode)
}

/// [`write_atomic`] for bytes: the folder made, `tmp` + rename, `mode` set
/// before the file appears under its name.
pub fn write_atomic_bytes(path: &Path, body: &[u8], mode: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, body).with_context(|| format!("writing {}", tmp.display()))?;
    set_mode(&tmp, mode);
    std::fs::rename(&tmp, path)
        .with_context(|| format!("renaming into place {}", path.display()))?;
    Ok(())
}

/// Append `KEY=VALUE` to a secrets.env, replacing any existing line for the
/// same key. Mode 0600.
fn append_secret(path: &Path, key: &str, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            let t = t.strip_prefix("export ").unwrap_or(t);
            !t.starts_with(&format!("{key}=")) && !l.trim().is_empty()
        })
        .map(String::from)
        .collect();
    // Strip surrounding whitespace from value, but otherwise verbatim. The
    // user's API key is a single token — newlines or spaces in the middle
    // of it would be a paste error, but we don't validate that here.
    let escaped = value.replace(['\n', '\r'], "");
    lines.push(format!("{key}={escaped}"));
    let body = lines.join("\n") + "\n";
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, body)?;
    set_mode(&tmp, 0o600);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(mode);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

#[cfg(unix)]
fn run_cmd(prog: &str, args: &[&str]) -> Result<()> {
    let status = std::process::Command::new(prog).args(args).status()?;
    if !status.success() {
        return Err(anyhow!("{} {:?} exited {:?}", prog, args, status.code()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn run_cmd(_prog: &str, _args: &[&str]) -> Result<()> {
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn provider_fixture() -> Provider {
        Provider {
            id: "openrouter".into(),
            display_name: "OpenRouter".into(),
            kind: "openai-compatible".into(),
            endpoint_default: "https://openrouter.ai/api/v1".into(),
            key_env_var: "OPENROUTER_API_KEY".into(),
            key_format: "sk-or-v1-...".into(),
            default_model: "anthropic/claude-sonnet-4.6".into(),
            supported_models_hint: String::new(),
        }
    }

    #[test]
    fn apply_writes_expected_files_in_dev_mode() {
        let dir = tempfile::tempdir().unwrap();
        let answers = Answers {
            guided_setup: false,
            hostname: Some("deputyos".into()),
            timezone: Some("UTC".into()),
            profile: Some("openclaw".into()),
            provider: Some("openrouter".into()),
            channels: vec!["telegram".into()],
            ssh_keys: vec!["ssh-ed25519 AAAA me@host".into()],
            ..Answers::default()
        };
        let p = provider_fixture();
        let report = apply(
            ApplyMode::Dev,
            Some(dir.path()),
            &answers,
            Some((&p, "test-key-12345")),
            &[8080],
            Some("openclaw-gateway.service"),
        )
        .unwrap();

        let root = dir.path();
        assert_eq!(
            std::fs::read_to_string(root.join("etc/hostname"))
                .unwrap()
                .trim(),
            "deputyos"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("etc/deputyos/active-profile"))
                .unwrap()
                .trim(),
            "openclaw"
        );
        let secrets = std::fs::read_to_string(root.join("etc/deputyos/secrets.env")).unwrap();
        assert!(
            secrets.contains("OPENROUTER_API_KEY=test-key-12345"),
            "secrets.env: {secrets}"
        );
        assert!(root
            .join("etc/deputyos/openclaw/channels.d/telegram.enabled")
            .exists());
        let auth_keys =
            std::fs::read_to_string(root.join("home/agent/.ssh/authorized_keys")).unwrap();
        assert!(auth_keys.contains("ssh-ed25519 AAAA me@host"));
        assert!(report.commands.iter().any(|c| c == "ufw allow 8080/tcp"));
        assert!(report
            .commands
            .iter()
            .any(|c| c == "systemctl start openclaw-gateway.service"));
        // The local backups' recovery key, made on the agent.
        assert!(root.join("etc/deputyos/backup-recovery-key").is_file());
        assert!(!root.join("etc/deputyos/backup.env").exists());
    }

    #[test]
    fn egress_apply_records_commands_in_dev_and_skips_open() {
        // In Dev the apply step never shells out; it records the intent so the
        // report can be inspected. `open` (the no-op default) records nothing.
        let dir = tempfile::tempdir().unwrap();
        let answers_open = Answers {
            hostname: Some("deputyos".into()),
            egress_mode: Some("open".into()),
            ..Answers::default()
        };
        let report_open = apply(
            ApplyMode::Dev,
            Some(dir.path()),
            &answers_open,
            None,
            &[],
            None,
        )
        .unwrap();
        assert!(
            !report_open
                .commands
                .iter()
                .any(|c| c.contains("deputyctl network")),
            "open mode must not record egress commands: {:?}",
            report_open.commands
        );

        let answers_wl = Answers {
            hostname: Some("deputyos".into()),
            egress_mode: Some("whitelist".into()),
            ..Answers::default()
        };
        let report_wl = apply(
            ApplyMode::Dev,
            Some(dir.path()),
            &answers_wl,
            None,
            &[],
            None,
        )
        .unwrap();
        assert!(report_wl
            .commands
            .iter()
            .any(|c| c == "deputyctl network mode whitelist"));
        assert!(report_wl
            .commands
            .iter()
            .any(|c| c == "deputyctl network apply"));
    }

    #[test]
    fn append_secret_replaces_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.env");
        std::fs::write(
            &path,
            "OTHER=keep\nOPENROUTER_API_KEY=oldval\nMORE=stillhere\n",
        )
        .unwrap();
        append_secret(&path, "OPENROUTER_API_KEY", "newval").unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("OTHER=keep"));
        assert!(body.contains("MORE=stillhere"));
        assert!(body.contains("OPENROUTER_API_KEY=newval"));
        assert!(!body.contains("oldval"));
    }
}
