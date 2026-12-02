// SPDX-License-Identifier: Apache-2.0
//! The `Driver` trait: how one kind of host runs an agent.
//!
//! - **Linux**: QEMU with KVM.
//! - **macOS**: QEMU with Hypervisor.framework (HVF).
//! - **Windows**: WSL2.
//!
//! The binary for each platform contains only its own driver (`#[cfg]`), and
//! [`current_driver`] returns it. deputyOS CE never bundles QEMU: the host's
//! own hypervisor is required, and `doctor` says how to install it.

use std::path::Path;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::grant::LaunchGrant;
use crate::instance::InstanceConfig;

/// A started VM (a QEMU PID, or a WSL distro name).
#[derive(Debug, Clone, Serialize)]
pub struct VmHandle {
    pub id: String,
}

/// Whether an agent is running.
#[derive(Debug, Clone, Serialize)]
pub enum VmStatus {
    /// Running; `urls` are its pages on this computer.
    Running {
        handle: VmHandle,
        urls: Vec<String>,
    },
    /// Paused by its hypervisor (deputyOS CE doesn't pause agents itself;
    /// `stop` resumes and stops one paused by hand).
    Paused {
        handle: VmHandle,
    },
    Stopped,
}

impl VmStatus {
    /// `running`, `paused` or `stopped`.
    pub fn as_str(&self) -> &'static str {
        match self {
            VmStatus::Running { .. } => "running",
            VmStatus::Paused { .. } => "paused",
            VmStatus::Stopped => "stopped",
        }
    }
}

/// What a backend can do, for `doctor`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct DriverCapabilities {
    /// A private channel into the agent (sign-in grants, readings).
    pub guest_agent: bool,
    /// Each agent gets its own processors and memory.
    pub per_instance_resources: bool,
}

/// One host's way of running agents. Every call is blocking.
pub trait Driver: Send + Sync {
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities::default()
    }

    /// Whether the hypervisor is installed and usable. On failure: what to
    /// install.
    fn check_prereq(&self) -> Result<()>;

    /// The image target this host runs: `qemu-x86_64`, `qemu-aarch64` or
    /// `wsl2`.
    fn target_for_host(&self) -> &'static str;

    /// Fail when an image can't be installed for this agent now.
    fn check_install_with(&self, cfg: &InstanceConfig) -> Result<()> {
        if !matches!(self.status_with(cfg)?, VmStatus::Stopped) {
            bail!("stop the agent before installing an image");
        }
        Ok(())
    }

    /// Make the agent's disk from a library image. Never replaces an
    /// existing disk.
    fn install_image_with(&self, image_path: &Path, cfg: &InstanceConfig) -> Result<()>;

    /// Start the agent. Running already is fine.
    fn start_with(&self, cfg: &InstanceConfig) -> Result<VmHandle>;

    /// Shut the agent down. Stopped already is fine.
    fn stop_with(&self, cfg: &InstanceConfig) -> Result<()>;

    fn status_with(&self, cfg: &InstanceConfig) -> Result<VmStatus>;

    /// Forget a deleted agent's registration with the host (WSL distros).
    /// Its folders are removed by the caller.
    fn remove_with(&self, _cfg: &InstanceConfig) -> Result<()> {
        Ok(())
    }

    /// Write a one-time sign-in grant into the running agent, as root, at
    /// [`crate::grant::GUEST_LAUNCH_FILE`].
    fn write_launch_grant_with(&self, _cfg: &InstanceConfig, _grant: &LaunchGrant) -> Result<()> {
        bail!(
            "the {} backend has no private channel into the agent",
            self.target_for_host()
        )
    }

    /// The agent's network counters (`deputyctl stats net` inside it, a
    /// fixed command). `None` when it can't say.
    fn guest_net_usage_with(
        &self,
        _cfg: &InstanceConfig,
    ) -> Result<Option<crate::netstat::Counters>> {
        Ok(None)
    }
}

/// For hosts with no driver: every call explains.
pub struct UnsupportedDriver {
    pub os: &'static str,
}

impl Driver for UnsupportedDriver {
    fn check_prereq(&self) -> Result<()> {
        bail!(
            "deputyOS CE can't run agents on {}. It runs them on Linux (QEMU with KVM), \
             macOS (QEMU with Hypervisor.framework) and Windows (WSL2).",
            self.os
        );
    }
    fn target_for_host(&self) -> &'static str {
        "unsupported"
    }
    fn install_image_with(&self, _image_path: &Path, _cfg: &InstanceConfig) -> Result<()> {
        self.check_prereq()
    }
    fn start_with(&self, _cfg: &InstanceConfig) -> Result<VmHandle> {
        self.check_prereq()?;
        bail!("unsupported host")
    }
    fn stop_with(&self, _cfg: &InstanceConfig) -> Result<()> {
        self.check_prereq()
    }
    fn status_with(&self, _cfg: &InstanceConfig) -> Result<VmStatus> {
        Ok(VmStatus::Stopped)
    }
}

/// This host's driver, chosen when the program is built.
pub fn current_driver() -> Box<dyn Driver> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        Box::new(crate::drivers::qemu::QemuDriver::new())
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(crate::drivers::windows::WindowsDriver::new())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Box::new(UnsupportedDriver {
            os: std::env::consts::OS,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_driver_errors_helpfully() {
        let d = UnsupportedDriver { os: "haiku" };
        let msg = format!("{:#}", d.check_prereq().expect_err("should error"));
        assert!(msg.contains("haiku") && msg.contains("WSL2"), "got: {msg}");
        assert_eq!(d.target_for_host(), "unsupported");
        let cfg = crate::instance::InstanceConfig {
            data_dir: "d".into(),
            wizard_port: 1,
            gateway_port: 2,
            ssh_port: 0,
            cache_dir: "c".into(),
            runtime_dir: "r".into(),
            resources: crate::instance::ResourceSpec::default(),
        };
        assert!(d
            .write_launch_grant_with(&cfg, &LaunchGrant::mint().expect("grant"))
            .is_err());
        assert_eq!(d.status_with(&cfg).expect("status").as_str(), "stopped");
    }

    #[test]
    fn current_driver_names_a_known_target() {
        let t = current_driver().target_for_host();
        assert!(
            matches!(t, "qemu-x86_64" | "qemu-aarch64" | "wsl2" | "unsupported"),
            "unexpected target: {t}"
        );
    }
}
