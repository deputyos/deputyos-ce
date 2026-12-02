// SPDX-License-Identifier: Apache-2.0
//! Shared shapes and paths of the in-agent tools (`deputyctl`, `deputywizard`)
//! and the host's `deputyos-ce` CLI: update state, software and storage
//! reports, local backups, the one-time sign-in grant from the host.

use serde::{Deserialize, Serialize};

/// Where in-agent update state lives.
pub const UPDATE_STATE_FILE: &str = "/var/lib/deputyos/updates.json";
pub const UPDATE_MODE_FILE: &str = "/etc/deputyos/auto-update";
pub const IMAGE_INFO_FILE: &str = "/etc/deputyos/image.json";

/// The one-time sign-in grant the host writes into the agent (through the
/// QEMU guest agent or `wsl.exe`): `{"token":"<hex>","expires_at_unix":N}`.
/// The wizard consumes it once.
pub const DESKTOP_LAUNCH_FILE: &str = "/run/deputyos/desktop-launch.json";
pub const DESKTOP_LAUNCH_TTL_SECS: u64 = 120;

/// Where the agent keeps local backups.
pub const LOCAL_BACKUP_DIR: &str = "/var/lib/deputyos/backups";

/// Snapshot ids are file names in the backup folder.
pub fn valid_snapshot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Platform updates inside an agent (`/etc/deputyos/auto-update`). The
/// community edition never updates on its own: the platform is updated by
/// hand (`deputyctl update --check|--apply`), so the mode reads `off` unless
/// an image chose otherwise for its own tooling.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    Apply,
    Check,
    #[default]
    Off,
}

impl UpdateMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Check => "check",
            Self::Off => "off",
        }
    }

    /// Read the mode file; anything unknown reads as `off`.
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "apply" => Self::Apply,
            "check" => Self::Check,
            _ => Self::Off,
        }
    }
}

/// Written by the in-agent updater to `/var/lib/deputyos/updates.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateRecord {
    #[serde(default)]
    pub last_check_at: Option<u64>,
    #[serde(default)]
    pub available_version: Option<String>,
    #[serde(default)]
    pub last_update_at: Option<u64>,
    #[serde(default)]
    pub from_version: Option<String>,
    #[serde(default)]
    pub to_version: Option<String>,
    /// `updated`, `current`, `rolled_back` or `failed`.
    #[serde(default)]
    pub last_result: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// What is installed inside one agent, read from the agent. This is the
/// version truth: images are only a starting point, and everything here
/// updates in place.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoftwareReport {
    pub os: OsInfo,
    #[serde(default)]
    pub platform: Option<PlatformSoftware>,
    pub deputyos: DeputyosSoftware,
    /// Which starter image the disk began as. Provenance only.
    #[serde(default)]
    pub starter_image: Option<StarterImage>,
    pub updates: UpdateState,
    #[serde(default)]
    pub security: SecurityState,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OsInfo {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub kernel: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformSoftware {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    /// Language runtime, e.g. `node 24.16.0` or `python 3.11.2`.
    #[serde(default)]
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeputyosSoftware {
    /// The deputyOS CE tools installed in the agent (deputyctl, deputywizard).
    #[serde(default)]
    pub runtime_version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StarterImage {
    pub id: String,
    #[serde(default)]
    pub built_at: Option<String>,
    #[serde(default)]
    pub platform_version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateState {
    pub mode: UpdateMode,
    #[serde(default)]
    pub supported: bool,
    #[serde(flatten)]
    pub record: UpdateRecord,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityState {
    /// Unix time unattended-upgrades last ran.
    #[serde(default)]
    pub last_unattended_run: Option<u64>,
    #[serde(default)]
    pub reboot_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageReport {
    pub filesystems: Vec<FilesystemReport>,
    /// What the space is used for. Empty from agents that predate it.
    #[serde(default)]
    pub breakdown: Vec<StorageUsage>,
}

/// One category of disk use inside an agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageUsage {
    /// Stable key: `data`, `software`, `caches`, `logs`, `backups`, `temporary`, `system`.
    pub key: String,
    pub label: String,
    pub bytes: u64,
    /// `Cleanup` can free it without losing anything the agent can't fetch again.
    pub cleanable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CleanupReport {
    pub freed_bytes: u64,
    pub trimmed: bool,
    pub steps: Vec<CleanupStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CleanupStep {
    pub label: String,
    pub freed_bytes: u64,
}

/// An encrypted backup in the guest's local backup folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalBackup {
    pub id: String,
    pub created_at_unix: u64,
    pub size_bytes: u64,
    pub profile: String,
    /// Identifies the recovery key that decrypts it.
    pub key_id: String,
    #[serde(default)]
    pub included: Vec<String>,
}

/// Result of the last local backup or restore run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalRunStatus {
    /// `backup` or `restore`.
    pub kind: String,
    pub success: bool,
    pub completed_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FilesystemReport {
    pub mount: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub used_percent: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_ids_are_plain_file_names() {
        assert!(valid_snapshot_id("hermes-20261202T101010Z"));
        assert!(!valid_snapshot_id(""));
        assert!(!valid_snapshot_id(".hidden"));
        assert!(!valid_snapshot_id("../etc"));
        assert!(!valid_snapshot_id(&"a".repeat(97)));
    }

    #[test]
    fn unknown_update_modes_read_as_off() {
        assert_eq!(UpdateMode::parse("apply"), UpdateMode::Apply);
        assert_eq!(UpdateMode::parse(" check\n"), UpdateMode::Check);
        assert_eq!(UpdateMode::parse("whatever"), UpdateMode::Off);
        assert_eq!(UpdateMode::default(), UpdateMode::Off);
    }
}
