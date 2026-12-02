// SPDX-License-Identifier: Apache-2.0
//! What is installed inside this agent, read from the agent itself.
//!
//! Images are only a starting point: the platform, the OS and the deputyOS
//! runtime all update in place, so versions are read from the files they
//! install rather than from a build number. Everything here reads files
//! (plus `node --version`); nothing runs the platform.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::protocol::{
    DeputyosSoftware, OsInfo, PlatformSoftware, SecurityState, SoftwareReport, StarterImage,
    UpdateMode, UpdateRecord, UpdateState,
};

use crate::manifest::{Manifest, VersionSection};

/// The filesystem to read: `/` in an agent, a fixture directory in tests.
#[derive(Debug, Clone)]
pub struct Root(pub PathBuf);

impl Default for Root {
    fn default() -> Self {
        Self(PathBuf::from(
            std::env::var("DEPUTYOS_SOFTWARE_ROOT").unwrap_or_else(|_| "/".into()),
        ))
    }
}

impl Root {
    pub fn path(&self, absolute: &str) -> PathBuf {
        self.0.join(absolute.trim_start_matches('/'))
    }

    fn read(&self, absolute: &str) -> Option<String> {
        std::fs::read_to_string(self.path(absolute)).ok()
    }
}

/// The deputyOS CE tools' version installed in the agent: this binary's.
pub const RUNTIME_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn report(root: &Root, profile: Option<&Manifest>) -> SoftwareReport {
    let mode = root
        .read(crate::protocol::UPDATE_MODE_FILE)
        .map(|m| UpdateMode::parse(&m))
        .unwrap_or_default();
    let record: UpdateRecord = root
        .read(crate::protocol::UPDATE_STATE_FILE)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    SoftwareReport {
        os: os_info(root),
        platform: profile.map(|m| PlatformSoftware {
            id: m.profile.id.clone(),
            name: m.profile.display_name.clone(),
            version: m.version.as_ref().and_then(|v| platform_version(root, v)),
            runtime: m.version.as_ref().and_then(|v| runtime(root, v)),
        }),
        deputyos: DeputyosSoftware {
            runtime_version: Some(RUNTIME_VERSION.to_string()),
        },
        starter_image: starter_image(root),
        updates: UpdateState {
            mode,
            supported: profile.is_some_and(|m| m.update.is_some()),
            record,
        },
        security: security(root),
    }
}

/// `/etc/os-release` and the running kernel.
pub fn os_info(root: &Root) -> OsInfo {
    let release = root.read("/etc/os-release").unwrap_or_default();
    let field = |key: &str| {
        release.lines().find_map(|line| {
            line.strip_prefix(&format!("{key}="))
                .map(|v| v.trim().trim_matches('"').to_string())
                .filter(|v| !v.is_empty())
        })
    };
    OsInfo {
        name: field("PRETTY_NAME").or_else(|| field("NAME")),
        version_id: field("VERSION_ID"),
        kernel: root
            .read("/proc/sys/kernel/osrelease")
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty()),
    }
}

/// The installed platform version, from the file its installer wrote.
pub fn platform_version(root: &Root, source: &VersionSection) -> Option<String> {
    let version = match source {
        VersionSection::Npm { package_json } => {
            let raw = root.read(package_json)?;
            let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
            value.get("version")?.as_str()?.to_string()
        }
        VersionSection::Python { venv, package } => {
            let metadata = dist_info(&root.path(venv), package)?.join("METADATA");
            std::fs::read_to_string(metadata)
                .ok()?
                .lines()
                .find_map(|l| l.strip_prefix("Version:").map(|v| v.trim().to_string()))?
        }
        VersionSection::File { path, .. } => root
            .read(path)?
            .lines()
            .next()?
            .trim()
            .trim_start_matches('v')
            .to_string(),
    };
    plausible_version(&version).then_some(version)
}

/// Version strings travel to the host's CLI; keep them small and printable.
pub fn plausible_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+_~".contains(&b))
}

/// PEP 503 normalisation, as dist-info directory names use it.
fn normalise(name: &str) -> String {
    name.to_ascii_lowercase().replace(['-', '.'], "_")
}

fn dist_info(venv: &Path, package: &str) -> Option<PathBuf> {
    let wanted = normalise(package);
    let lib = venv.join("lib");
    for python in std::fs::read_dir(&lib).ok()?.flatten() {
        let site = python.path().join("site-packages");
        let Ok(entries) = std::fs::read_dir(&site) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(stem) = name.strip_suffix(".dist-info") else {
                continue;
            };
            let project = stem.rsplit_once('-').map_or(stem, |(p, _)| p);
            if normalise(project) == wanted {
                return Some(entry.path());
            }
        }
    }
    None
}

fn runtime(root: &Root, source: &VersionSection) -> Option<String> {
    match source {
        VersionSection::Python { venv, .. } => {
            let config = std::fs::read_to_string(root.path(venv).join("pyvenv.cfg")).ok()?;
            config.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                matches!(key.trim(), "version" | "version_info")
                    .then(|| format!("python {}", value.trim()))
            })
        }
        VersionSection::File { runtime, .. } => runtime.clone(),
        VersionSection::Npm { .. } => {
            if root.0 != Path::new("/") {
                return None; // fixtures have no node
            }
            let output = Command::new("node").arg("--version").output().ok()?;
            let version = String::from_utf8(output.stdout).ok()?;
            let version = version.trim().trim_start_matches('v');
            plausible_version(version).then(|| format!("node {version}"))
        }
    }
}

/// Which starter image this disk began as (`/etc/deputyos/image.json`, or
/// the older `/etc/deputyos/version` build number).
pub fn starter_image(root: &Root) -> Option<StarterImage> {
    if let Some(raw) = root.read(crate::protocol::IMAGE_INFO_FILE) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
            let text = |key: &str| value.get(key).and_then(|v| v.as_str()).map(str::to_string);
            if let Some(id) = text("image_id") {
                return Some(StarterImage {
                    id,
                    built_at: text("built_at"),
                    platform_version: text("platform_version"),
                });
            }
        }
    }
    root.read("/etc/deputyos/version")
        .map(|v| v.trim().to_string())
        .filter(|v| plausible_version(v))
        .map(|id| StarterImage {
            id,
            built_at: None,
            platform_version: None,
        })
}

fn security(root: &Root) -> SecurityState {
    let modified = |path: &str| {
        std::fs::metadata(root.path(path))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    };
    SecurityState {
        last_unattended_run: modified("/var/lib/apt/periodic/unattended-upgrades-stamp")
            .or_else(|| modified("/var/log/unattended-upgrades/unattended-upgrades.log")),
        reboot_required: root.path("/run/reboot-required").exists(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn profile(id: &str) -> Manifest {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image");
        crate::manifest::load(workspace.join(format!("profiles/{id}.toml"))).unwrap()
    }

    #[test]
    fn openclaw_version_comes_from_its_package_json() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "/opt/deputyos/profiles/openclaw/node_modules/openclaw/package.json",
            r#"{"name":"openclaw","version":"2026.11.2"}"#,
        );
        write(
            dir.path(),
            "/etc/os-release",
            "PRETTY_NAME=\"Debian GNU/Linux 12 (bookworm)\"\nVERSION_ID=\"12\"\n",
        );
        write(dir.path(), "/proc/sys/kernel/osrelease", "6.1.0-32-amd64\n");
        write(dir.path(), "/etc/deputyos/version", "2026.09.21-linux4\n");
        write(dir.path(), "/etc/deputyos/auto-update", "check\n");
        write(
            dir.path(),
            "/var/lib/deputyos/updates.json",
            r#"{"last_update_at":1794300000,"from_version":"2026.4.25","to_version":"2026.11.2","last_result":"updated"}"#,
        );
        let report = report(&Root(dir.path().into()), Some(&profile("openclaw")));
        let platform = report.platform.unwrap();
        assert_eq!(platform.version.as_deref(), Some("2026.11.2"));
        assert_eq!(
            report.os.name.as_deref(),
            Some("Debian GNU/Linux 12 (bookworm)")
        );
        assert_eq!(report.os.version_id.as_deref(), Some("12"));
        assert_eq!(report.os.kernel.as_deref(), Some("6.1.0-32-amd64"));
        assert_eq!(
            report.starter_image.unwrap().id,
            "2026.09.21-linux4",
            "older disks keep their build id"
        );
        assert_eq!(report.updates.mode, UpdateMode::Check);
        assert!(report.updates.supported);
        assert_eq!(
            report.updates.record.last_result.as_deref(),
            Some("updated")
        );
        assert_eq!(
            report.deputyos.runtime_version.as_deref(),
            Some(RUNTIME_VERSION)
        );
    }

    #[test]
    fn release_installs_report_the_version_their_installer_wrote() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "/opt/deputyos/profiles/zeroclaw/VERSION",
            "v0.7.1\n",
        );
        let source = VersionSection::File {
            path: "/opt/deputyos/profiles/zeroclaw/VERSION".into(),
            runtime: Some("native binary".into()),
        };
        let root = Root(dir.path().into());
        assert_eq!(platform_version(&root, &source).as_deref(), Some("0.7.1"));
        assert_eq!(runtime(&root, &source).as_deref(), Some("native binary"));
    }

    #[test]
    fn hermes_version_comes_from_python_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let venv = "/opt/deputyos/profiles/hermes/.venv";
        write(
            dir.path(),
            &format!("{venv}/lib/python3.11/site-packages/hermes_agent-0.19.0.dist-info/METADATA"),
            "Metadata-Version: 2.4\nName: hermes-agent\nVersion: 0.19.0\n",
        );
        write(
            dir.path(),
            &format!(
                "{venv}/lib/python3.11/site-packages/hermes_agent_tools-9.9.dist-info/METADATA"
            ),
            "Name: hermes-agent-tools\nVersion: 9.9\n",
        );
        write(
            dir.path(),
            &format!("{venv}/pyvenv.cfg"),
            "home = /usr/bin\nversion = 3.11.2\n",
        );
        write(
            dir.path(),
            "/etc/deputyos/image.json",
            r#"{"image_id":"20261110-ab12cd34","built_at":"2026-11-10T12:00:00Z","platform_version":"0.19.0"}"#,
        );
        let report = report(&Root(dir.path().into()), Some(&profile("hermes")));
        let platform = report.platform.unwrap();
        assert_eq!(platform.version.as_deref(), Some("0.19.0"));
        assert_eq!(platform.runtime.as_deref(), Some("python 3.11.2"));
        let image = report.starter_image.unwrap();
        assert_eq!(image.id, "20261110-ab12cd34");
        assert_eq!(
            report.updates.mode,
            UpdateMode::Off,
            "updated by hand: never on its own"
        );
    }

    #[test]
    fn missing_or_strange_files_report_unknown_not_errors() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "/opt/deputyos/profiles/openclaw/node_modules/openclaw/package.json",
            r#"{"version":"<script>"}"#,
        );
        let report = report(&Root(dir.path().into()), Some(&profile("openclaw")));
        assert_eq!(report.platform.unwrap().version, None);
        assert!(report.starter_image.is_none());
        assert_eq!(report.os, OsInfo::default());
        assert!(!report.security.reboot_required);
    }
}
