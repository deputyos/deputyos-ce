// SPDX-License-Identifier: Apache-2.0
//! In-place platform updates.
//!
//! An agent's disk is never replaced: the platform (OpenClaw, Hermes, Khoj)
//! updates itself with its own package manager, as the `agent` user. Each
//! update is: check the registry → back up the platform's data → stop →
//! install the exact newest version → start → wait until healthy. If the
//! platform does not come back healthy, the previous version is reinstalled.
//! The outcome is recorded in `/var/lib/deputyos/updates.json`, which
//! `deputyctl software` reports.

use std::path::PathBuf;
use std::time::Duration;

use crate::protocol::UpdateRecord;
use anyhow::{anyhow, bail, Context, Result};

use crate::manifest::{Manifest, UpdateSection};
use crate::software::{self, Root};

/// Everything an update does to the system, so tests can stand in for it.
pub trait Host {
    /// The newest published version of `package`.
    fn latest(&self, registry: &str, package: &str) -> Result<String>;
    /// Run a command as the `agent` user.
    fn run_as_agent(&self, argv: &[String]) -> Result<()>;
    fn systemctl(&self, action: &str, unit: &str) -> Result<()>;
    /// Whether `url` answers 200 a few times in a row within `within`.
    fn healthy(&self, url: &str, within: Duration) -> bool;
    /// Best-effort data backup before changing anything.
    fn backup(&self);
    /// Tell the agent's `update-applied` hooks about a completed update.
    fn updated(&self, payload: &serde_json::Value);
    fn now(&self) -> u64;
}

/// Shortest wait for a platform to report healthy after an install.
const HEALTH_WAIT_SECS: u64 = 600;

pub struct Updater<'a, H: Host> {
    pub host: H,
    pub profile: &'a Manifest,
    pub root: Root,
}

impl<H: Host> Updater<'_, H> {
    fn section(&self) -> Result<&UpdateSection> {
        self.profile.update.as_ref().ok_or_else(|| {
            anyhow!(
                "{} does not declare how it updates in place",
                self.profile.profile.display_name
            )
        })
    }

    pub fn installed(&self) -> Option<String> {
        self.profile
            .version
            .as_ref()
            .and_then(|v| software::platform_version(&self.root, v))
    }

    fn state_path(&self) -> PathBuf {
        self.root.path(crate::protocol::UPDATE_STATE_FILE)
    }

    pub fn record(&self) -> UpdateRecord {
        std::fs::read_to_string(self.state_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save(&self, record: &UpdateRecord) -> Result<()> {
        let path = self.state_path();
        let directory = path.parent().context("update state directory")?;
        std::fs::create_dir_all(directory)?;
        let staged = path.with_extension("json.tmp");
        std::fs::write(&staged, serde_json::to_vec_pretty(record)?)?;
        std::fs::rename(&staged, &path)?;
        Ok(())
    }

    /// Ask the registry for the newest version and remember it.
    pub fn check(&self) -> Result<UpdateRecord> {
        let section = self.section()?;
        let latest = self.host.latest(&section.registry, &section.package)?;
        if !software::plausible_version(&latest) {
            bail!("the registry returned an unusable version");
        }
        let mut record = self.record();
        record.last_check_at = Some(self.host.now());
        record.available_version = match self.installed() {
            Some(installed) if !is_newer(&latest, &installed) => None,
            _ => Some(latest),
        };
        self.save(&record)?;
        Ok(record)
    }

    /// Update to the newest version, rolling back if it isn't healthy.
    pub fn apply(&self) -> Result<UpdateRecord> {
        let section = self.section()?.clone();
        let before = self.installed();
        let mut record = self.check()?;
        let Some(target) = record.available_version.clone() else {
            record.last_result = Some("current".into());
            record.message = Some("Already up to date.".into());
            self.save(&record)?;
            return Ok(record);
        };
        self.host.backup();
        let units = self.units(&section);
        let outcome = self.install(&section, &units, &target);
        record.last_update_at = Some(self.host.now());
        record.from_version = before.clone();
        match outcome {
            Ok(()) => {
                record.to_version = self.installed().or(Some(target));
                record.available_version = None;
                record.last_result = Some("updated".into());
                record.message = None;
                self.host.updated(&serde_json::json!({
                    "kind": "update-applied",
                    "platform": self.profile.profile.id,
                    "from_version": record.from_version,
                    "to_version": record.to_version,
                    "updated_at": record.last_update_at,
                }));
            }
            Err(error) => {
                let reason = format!("{error:#}");
                // Restored means the previous version is back on disk and
                // running; it may still be starting on a busy machine.
                let restored = match &before {
                    Some(previous) => {
                        matches!(self.install(&section, &units, previous), Ok(()))
                            || self.installed().as_deref() == Some(previous.as_str())
                    }
                    None => false,
                };
                record.to_version = self.installed();
                record.last_result = Some(if restored { "rolled_back" } else { "failed" }.into());
                record.message = Some(if restored {
                    format!(
                        "Version {target} did not start correctly ({reason}); kept {}.",
                        before.unwrap_or_default()
                    )
                } else {
                    format!("Updating to {target} failed: {reason}")
                });
            }
        }
        self.save(&record)?;
        Ok(record)
    }

    fn units(&self, section: &UpdateSection) -> Vec<String> {
        std::iter::once(self.profile.service.unit.clone())
            .chain(section.also_restart.iter().cloned())
            .collect()
    }

    fn install(&self, section: &UpdateSection, units: &[String], version: &str) -> Result<()> {
        let argv: Vec<String> = section
            .command
            .iter()
            .map(|a| a.replace("{version}", version))
            .collect();
        for unit in units {
            self.host.systemctl("stop", unit)?;
        }
        let installed = self.host.run_as_agent(&argv);
        // Start again whatever happened, so a failed install leaves the
        // platform running on what is on disk.
        for unit in units {
            self.host.systemctl("start", unit)?;
        }
        installed.with_context(|| format!("installing {version}"))?;
        // The first start after an install can take minutes on a small,
        // busy agent (it is an overnight job): wait generously rather than
        // roll back a working update.
        let wait = u64::from(self.profile.health.startup_grace_s)
            .saturating_mul(10)
            .max(HEALTH_WAIT_SECS);
        if !self
            .host
            .healthy(&self.profile.health.http_check, Duration::from_secs(wait))
        {
            bail!("it did not report healthy within {} minutes", wait / 60);
        }
        Ok(())
    }
}

/// Numeric comparison of dotted versions (`2026.11.2` > `2026.4.25`);
/// non-numeric suffixes compare as text after the numbers.
pub fn is_newer(candidate: &str, installed: &str) -> bool {
    fn parts(v: &str) -> (Vec<u64>, String) {
        let (numbers, rest) = v
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or((v, ""), |i| v.split_at(i));
        (
            numbers
                .split('.')
                .filter(|p| !p.is_empty())
                .map(|p| p.parse().unwrap_or(0))
                .collect(),
            rest.to_string(),
        )
    }
    let (a, a_rest) = parts(candidate);
    let (b, b_rest) = parts(installed);
    match a.cmp(&b) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        // 1.0.0 is newer than 1.0.0rc1; otherwise compare the suffix text.
        std::cmp::Ordering::Equal => {
            (a_rest.is_empty() && !b_rest.is_empty()) || (!b_rest.is_empty() && a_rest > b_rest)
        }
    }
}

/// The real system: registries over HTTPS, `runuser`, `systemctl`.
pub struct SystemHost;

fn registry_base(var: &str, default: &str) -> String {
    std::env::var(var)
        .ok()
        .filter(|v| v.starts_with("https://") || v.starts_with("http://"))
        .unwrap_or_else(|| default.to_string())
}

impl Host for SystemHost {
    fn latest(&self, registry: &str, package: &str) -> Result<String> {
        if !package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@/".contains(&b))
        {
            bail!("invalid package name");
        }
        let url = match registry {
            "npm" => format!(
                "{}/{package}/latest",
                registry_base("DEPUTYOS_NPM_REGISTRY", "https://registry.npmjs.org")
            ),
            "pypi" => format!(
                "{}/pypi/{package}/json",
                registry_base("DEPUTYOS_PYPI_INDEX", "https://pypi.org")
            ),
            "github" if package.split('/').count() == 2 => format!(
                "{}/repos/{package}/releases/latest",
                registry_base("DEPUTYOS_GITHUB_API", "https://api.github.com")
            ),
            other => bail!("unknown registry {other}"),
        };
        let http = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .build();
        // A read is safe to repeat: ride out a flaky resolver or connection.
        let mut attempt = 0;
        let body: serde_json::Value = loop {
            attempt += 1;
            match http.get(&url).call() {
                Ok(response) => break response.into_json()?,
                Err(ureq::Error::Transport(error)) if attempt < 4 => {
                    eprintln!("update: {url}: {error}; retrying");
                    std::thread::sleep(Duration::from_secs(3 * attempt));
                }
                Err(error) => return Err(error.into()),
            }
        };
        if registry == "github" {
            // Release tags are `v1.2.3` or `1.2.3`.
            return body
                .get("tag_name")
                .and_then(|v| v.as_str())
                .map(|tag| tag.trim_start_matches('v').to_string())
                .ok_or_else(|| anyhow!("GitHub did not return a release for {package}"));
        }
        let value = if registry == "pypi" {
            body.get("info").cloned().unwrap_or_default()
        } else {
            body
        };
        value
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("{registry} did not return a version for {package}"))
    }

    fn run_as_agent(&self, argv: &[String]) -> Result<()> {
        let status = std::process::Command::new("runuser")
            .args([
                "-u",
                "agent",
                "--",
                "env",
                "HOME=/home/agent",
                "PATH=/usr/local/bin:/usr/bin:/bin",
            ])
            .args(argv)
            .status()
            .context("running the platform installer")?;
        if !status.success() {
            bail!("the installer exited with {status}");
        }
        Ok(())
    }

    fn systemctl(&self, action: &str, unit: &str) -> Result<()> {
        let status = std::process::Command::new("systemctl")
            .args([action, unit])
            .status()
            .with_context(|| format!("systemctl {action} {unit}"))?;
        if !status.success() {
            bail!("systemctl {action} {unit} failed");
        }
        Ok(())
    }

    fn healthy(&self, url: &str, within: Duration) -> bool {
        let http = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(3))
            .build();
        let deadline = std::time::Instant::now() + within;
        let mut streak = 0;
        while std::time::Instant::now() < deadline {
            if http.get(url).call().is_ok_and(|r| r.status() == 200) {
                streak += 1;
                if streak >= 3 {
                    return true;
                }
            } else {
                streak = 0;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        false
    }

    fn backup(&self) {
        pre_update_backup();
    }

    fn updated(&self, payload: &serde_json::Value) {
        if let Err(error) = crate::hooks::fire_hook(crate::hooks::HookKind::UpdateApplied, payload)
        {
            eprintln!("update: update-applied hooks: {error:#}");
        }
    }

    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default()
    }
}

/// Best effort: a local backup before the update; never block an update.
fn pre_update_backup() {
    if std::env::var("DEPUTYOS_SKIP_PRE_UPDATE_BACKUP").as_deref() == Ok("1") {
        return;
    }
    match crate::backup::run_local_backup() {
        Ok(0) => eprintln!("update: local backup complete"),
        Ok(code) => eprintln!("update: warning: local backup exited {code}; continuing"),
        Err(error) => eprintln!("update: warning: local backup failed: {error:#}; continuing"),
    }
}

/// `deputyctl update --check|--apply` (by hand only).
pub fn run(apply: bool, json: bool) -> Result<u8> {
    let _lock = lock()?;
    let (_, profile) = crate::profile::load_active()?;
    let updater = Updater {
        host: SystemHost,
        profile: &profile,
        root: Root::default(),
    };
    let record = if apply {
        updater.apply()?
    } else {
        updater.check()?
    };
    print_record(&profile, &updater.installed(), &record, json)?;
    Ok(match record.last_result.as_deref() {
        Some("failed") | Some("rolled_back") if apply => 1,
        _ => 0,
    })
}

fn lock() -> Result<std::fs::File> {
    let path = std::env::var("DEPUTYOS_UPDATE_LOCK")
        .unwrap_or_else(|_| "/run/deputyos/platform-update.lock".into());
    if let Some(parent) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {path}"))?;
    file.try_lock()
        .map_err(|_| anyhow!("another update is already running"))?;
    Ok(file)
}

fn print_record(
    profile: &Manifest,
    installed: &Option<String>,
    record: &UpdateRecord,
    json: bool,
) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "platform": profile.profile.id,
                "installed_version": installed,
                "record": record,
            }))?
        );
        return Ok(());
    }
    let name = &profile.profile.display_name;
    println!(
        "{name} {}",
        installed.as_deref().unwrap_or("(version unknown)")
    );
    match (&record.available_version, record.last_result.as_deref()) {
        (Some(available), _) => println!("update available: {available}"),
        (None, Some("updated")) => println!("updated"),
        _ => println!("up to date"),
    }
    if let Some(message) = &record.message {
        println!("{message}");
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;

    const PACKAGE_JSON: &str = "/opt/deputyos/profiles/openclaw/node_modules/openclaw/package.json";

    struct FakeHost {
        root: PathBuf,
        latest: String,
        /// Versions whose install fails.
        broken_install: Vec<String>,
        /// Versions that install but never become healthy.
        unhealthy: Vec<String>,
        log: RefCell<Vec<String>>,
    }

    impl FakeHost {
        fn installed(&self) -> String {
            let raw = std::fs::read_to_string(self.root.join(PACKAGE_JSON.trim_start_matches('/')))
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()["version"]
                .as_str()
                .unwrap()
                .to_string()
        }
    }

    impl Host for &FakeHost {
        fn latest(&self, registry: &str, package: &str) -> Result<String> {
            assert_eq!((registry, package), ("npm", "openclaw"));
            Ok(self.latest.clone())
        }
        fn run_as_agent(&self, argv: &[String]) -> Result<()> {
            let spec = argv.last().unwrap().clone();
            let version = spec.trim_start_matches("openclaw@").to_string();
            self.log.borrow_mut().push(format!("install {version}"));
            if self.broken_install.contains(&version) {
                bail!("npm ERR!");
            }
            write(
                &self.root,
                PACKAGE_JSON,
                &format!(r#"{{"version":"{version}"}}"#),
            );
            Ok(())
        }
        fn systemctl(&self, action: &str, unit: &str) -> Result<()> {
            self.log.borrow_mut().push(format!("{action} {unit}"));
            Ok(())
        }
        fn healthy(&self, _: &str, _: Duration) -> bool {
            !self.unhealthy.contains(&self.installed())
        }
        fn backup(&self) {
            self.log.borrow_mut().push("backup".into());
        }
        fn updated(&self, payload: &serde_json::Value) {
            self.log.borrow_mut().push(format!(
                "hook {}",
                payload["to_version"].as_str().unwrap_or("")
            ));
        }
        fn now(&self) -> u64 {
            1_794_300_000
        }
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn openclaw() -> Manifest {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image");
        crate::manifest::load(workspace.join("profiles/openclaw.toml")).unwrap()
    }

    fn host(dir: &Path, latest: &str) -> FakeHost {
        write(dir, PACKAGE_JSON, r#"{"version":"2026.4.25"}"#);
        FakeHost {
            root: dir.into(),
            latest: latest.into(),
            broken_install: Vec::new(),
            unhealthy: Vec::new(),
            log: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn a_newer_version_is_backed_up_installed_and_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let fake = host(dir.path(), "2026.11.2");
        let profile = openclaw();
        let updater = Updater {
            host: &fake,
            profile: &profile,
            root: Root(dir.path().into()),
        };
        let record = updater.apply().unwrap();
        assert_eq!(record.last_result.as_deref(), Some("updated"));
        assert_eq!(record.from_version.as_deref(), Some("2026.4.25"));
        assert_eq!(record.to_version.as_deref(), Some("2026.11.2"));
        assert_eq!(record.available_version, None);
        assert_eq!(
            *fake.log.borrow(),
            [
                "backup",
                "stop openclaw-gateway.service",
                "install 2026.11.2",
                "start openclaw-gateway.service",
                "hook 2026.11.2"
            ]
        );
        assert_eq!(
            updater.record(),
            record,
            "the record is saved for the software report"
        );
    }

    #[test]
    fn an_unhealthy_update_rolls_back_to_the_previous_version() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = host(dir.path(), "2026.11.2");
        fake.unhealthy.push("2026.11.2".into());
        let profile = openclaw();
        let updater = Updater {
            host: &fake,
            profile: &profile,
            root: Root(dir.path().into()),
        };
        let record = updater.apply().unwrap();
        assert_eq!(record.last_result.as_deref(), Some("rolled_back"));
        assert_eq!(fake.installed(), "2026.4.25");
        assert!(record.message.unwrap().contains("did not start correctly"));
    }

    #[test]
    fn a_rollback_that_is_still_starting_counts_as_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = host(dir.path(), "2026.11.2");
        fake.unhealthy
            .extend(["2026.11.2".to_string(), "2026.4.25".to_string()]);
        let profile = openclaw();
        let updater = Updater {
            host: &fake,
            profile: &profile,
            root: Root(dir.path().into()),
        };
        let record = updater.apply().unwrap();
        assert_eq!(record.last_result.as_deref(), Some("rolled_back"));
        assert_eq!(record.to_version.as_deref(), Some("2026.4.25"));
    }

    #[test]
    fn a_failed_install_restarts_the_platform_and_restores_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = host(dir.path(), "2026.11.2");
        fake.broken_install.push("2026.11.2".into());
        let profile = openclaw();
        let updater = Updater {
            host: &fake,
            profile: &profile,
            root: Root(dir.path().into()),
        };
        let record = updater.apply().unwrap();
        assert_eq!(record.last_result.as_deref(), Some("rolled_back"));
        let log = fake.log.borrow();
        assert_eq!(
            log.iter().filter(|l| l.starts_with("start")).count(),
            2,
            "{log:?}"
        );
    }

    #[test]
    fn up_to_date_and_older_registry_versions_change_nothing() {
        for latest in ["2026.4.25", "2026.3.1"] {
            let dir = tempfile::tempdir().unwrap();
            let fake = host(dir.path(), latest);
            let profile = openclaw();
            let updater = Updater {
                host: &fake,
                profile: &profile,
                root: Root(dir.path().into()),
            };
            let record = updater.apply().unwrap();
            assert_eq!(record.last_result.as_deref(), Some("current"));
            assert!(fake.log.borrow().is_empty());
        }
    }

    #[test]
    fn check_reports_the_available_version_without_installing() {
        let dir = tempfile::tempdir().unwrap();
        let fake = host(dir.path(), "2026.11.2");
        let profile = openclaw();
        let updater = Updater {
            host: &fake,
            profile: &profile,
            root: Root(dir.path().into()),
        };
        let record = updater.check().unwrap();
        assert_eq!(record.available_version.as_deref(), Some("2026.11.2"));
        assert_eq!(record.last_check_at, Some(1_794_300_000));
        assert!(fake.log.borrow().is_empty());
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer("2026.11.2", "2026.4.25"));
        assert!(!is_newer("2026.4.25", "2026.11.2"));
        assert!(!is_newer("0.19.0", "0.19.0"));
        assert!(is_newer("0.20.0", "0.19.9"));
        assert!(is_newer("1.0.0", "1.0.0rc1"));
        assert!(!is_newer("1.0.0rc1", "1.0.0"));
    }
}
