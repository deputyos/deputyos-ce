// SPDX-License-Identifier: Apache-2.0
//! Checking that this computer can run agents, and saying what to do about
//! anything that's missing. Reads only this computer; never the network.

use serde::Serialize;

use crate::config;
use crate::driver::Driver;

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ok,
    Note,
    Problem,
}

#[derive(Debug, Serialize, Clone)]
pub struct Check {
    pub name: &'static str,
    pub state: State,
    pub detail: String,
    /// What to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

fn check(name: &'static str, state: State, detail: impl Into<String>, fix: Option<&str>) -> Check {
    Check {
        name,
        state,
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

fn runs(program: &str, arg: &str) -> bool {
    std::process::Command::new(program)
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

/// Every check, in the order to show them.
pub fn checks(driver: &dyn Driver) -> Vec<Check> {
    let mut checks = Vec::new();
    let target = driver.target_for_host();
    checks.push(match driver.check_prereq() {
        Ok(()) => check(
            "Running agents",
            State::Ok,
            format!("ready ({target} images)"),
            None,
        ),
        Err(error) => check(
            "Running agents",
            State::Problem,
            format!("{error:#}"),
            Some(if cfg!(target_os = "linux") {
                "deputyos-ce doctor --install"
            } else {
                "install it as described, then run deputyos-ce doctor again"
            }),
        ),
    });
    checks.extend(platform_checks());

    // Space for images and agents.
    let data = config::data_dir();
    let _ = std::fs::create_dir_all(&data);
    let space = crate::host::disk_space(&data);
    let writable = tempfile::NamedTempFile::new_in(&data).is_ok();
    checks.push(match (writable, space.free_bytes) {
        (false, _) => check(
            "Data folder",
            State::Problem,
            format!("can't write to {}", data.display()),
            Some("check the folder's permissions, or set DEPUTYOS_CE_DATA_DIR"),
        ),
        (true, Some(free)) if free < crate::storage::LOW_SPACE_BYTES => check(
            "Data folder",
            State::Problem,
            format!(
                "only {} free in {}; an agent needs a few GB",
                crate::storage::human(free),
                data.display()
            ),
            Some("free up space, or set DEPUTYOS_CE_DATA_DIR to a bigger disk"),
        ),
        (true, free) => check(
            "Data folder",
            State::Ok,
            format!(
                "{} ({} free)",
                data.display(),
                free.map(crate::storage::human)
                    .unwrap_or_else(|| "?".into())
            ),
            None,
        ),
    });

    if let Some(mib) = crate::host::memory_total_mib() {
        checks.push(if mib < 4096 {
            check(
                "Memory",
                State::Note,
                format!("{} GB; small agents (zeroclaw) fit best", mib / 1024),
                None,
            )
        } else {
            check(
                "Memory",
                State::Ok,
                format!(
                    "{:.1} GB, {} processors",
                    mib as f64 / 1024.0,
                    crate::host::cpus()
                ),
                None,
            )
        });
    }

    let images = crate::library::Library::open()
        .images()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.target == target)
        .count();
    checks.push(if images == 0 {
        check(
            "Images",
            State::Note,
            format!("none for {target} yet"),
            Some("build one (scripts/build-image.sh), then deputyos-ce image import <folder>"),
        )
    } else {
        check("Images", State::Ok, format!("{images} for {target}"), None)
    });

    checks.push(match config::trusted_key(None) {
        Ok(Some((key, _))) => check(
            "Image key",
            State::Ok,
            format!("signed images are checked with {}", key.origin),
            None,
        ),
        Ok(None) => check(
            "Image key",
            State::Note,
            "none set; signed images need --pubkey (or DEPUTYOS_CE_PUBKEY)",
            None,
        ),
        Err(error) => check(
            "Image key",
            State::Problem,
            format!("{error:#}"),
            Some("fix DEPUTYOS_CE_PUBKEY or the pubkey in the config file"),
        ),
    });

    checks.push(if runs("ssh", "-V") {
        check("SSH client", State::Ok, "found", None)
    } else {
        check(
            "SSH client",
            State::Note,
            "not found (only needed to open a terminal in an agent)",
            None,
        )
    });
    checks
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn platform_checks() -> Vec<Check> {
    use crate::drivers::qemu::{hardware_acceleration, HostOs, QemuDriver};
    let host = HostOs::current();
    let mut checks = Vec::new();
    if let Ok(qemu) = QemuDriver::resolve_qemu() {
        checks.push(check("QEMU", State::Ok, qemu.display().to_string(), None));
    }
    let accel = host.accelerator();
    checks.push(if hardware_acceleration(host) {
        check(
            "Acceleration",
            State::Ok,
            format!("{} available", accel.to_uppercase()),
            None,
        )
    } else {
        check(
            "Acceleration",
            State::Problem,
            match host {
                HostOs::Linux => {
                    "/dev/kvm is missing or not writable; agents would run very slowly".to_string()
                }
                HostOs::MacOs => "this Mac can't run virtual machines natively (HVF)".to_string(),
            },
            Some(match host {
                HostOs::Linux => {
                    "turn on virtualization in the firmware, then deputyos-ce doctor --install \
                     (adds you to the kvm group)"
                }
                HostOs::MacOs => "agents need a Mac with Hypervisor.framework",
            }),
        )
    });
    if std::env::consts::ARCH == "aarch64" {
        let firmware = QemuDriver::resolve_qemu()
            .ok()
            .and_then(|q| crate::drivers::qemu::aarch64_firmware(&q));
        checks.push(match firmware {
            Some(path) => check("UEFI firmware", State::Ok, path.display().to_string(), None),
            None => check(
                "UEFI firmware",
                State::Problem,
                "no edk2-aarch64-code.fd for Arm guests",
                Some("install qemu-efi-aarch64 (Debian/Ubuntu) or edk2-aarch64 (Fedora)"),
            ),
        });
    }
    if crate::drivers::qemu::which_on_path("qemu-img").is_none() {
        checks.push(check(
            "qemu-img",
            State::Note,
            "not found (not needed to run agents)",
            None,
        ));
    }
    checks
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform_checks() -> Vec<Check> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_name_this_computers_target_and_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = crate::config::EnvGuard::set(&[
            (config::DATA_DIR_VAR, Some(dir.path().as_os_str())),
            (config::PUBKEY_VAR, None),
            (
                config::CONFIG_VAR,
                Some(dir.path().join("none.toml").as_os_str()),
            ),
        ]);
        let driver = crate::driver::UnsupportedDriver { os: "test" };
        let checks = checks(&driver);
        assert_eq!(checks[0].name, "Running agents");
        assert_eq!(checks[0].state, State::Problem);
        let folder = checks
            .iter()
            .find(|c| c.name == "Data folder")
            .expect("folder");
        assert!(folder.detail.contains(&dir.path().display().to_string()));
        let key = checks.iter().find(|c| c.name == "Image key").expect("key");
        assert_eq!(key.state, State::Note);
        let images = checks.iter().find(|c| c.name == "Images").expect("images");
        assert_eq!(images.state, State::Note);
    }
}
