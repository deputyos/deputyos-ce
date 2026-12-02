// SPDX-License-Identifier: Apache-2.0
//! Installing what this computer needs to run agents on Linux: QEMU, its
//! disk tools and the SSH client, and KVM access for this account
//! (`deputyos-ce doctor --install`).
//!
//! It runs a fixed script as root through `sudo` (in a terminal) or polkit's
//! `pkexec` (otherwise), so the system asks for the password itself and
//! nothing the user typed reaches a shell. deputyOS CE never bundles QEMU.

use std::process::Command;

use anyhow::{bail, Context, Result};

/// A package manager and the packages that provide QEMU, its disk tools and
/// the SSH client on this architecture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub manager: &'static str,
    pub install: Vec<&'static str>,
}

/// Choose the install command from `/etc/os-release` fields.
pub fn plan_for(id: &str, id_like: &str, arch: &str) -> Option<Plan> {
    let family = |name: &str| id == name || id_like.split_whitespace().any(|l| l == name);
    let arm = arch == "aarch64";
    if family("debian") || family("ubuntu") {
        let qemu = if arm {
            "qemu-system-arm"
        } else {
            "qemu-system-x86"
        };
        return Some(Plan {
            manager: "apt-get",
            install: vec![
                "apt-get",
                "install",
                "-y",
                "--no-install-recommends",
                qemu,
                "qemu-utils",
                "openssh-client",
            ],
        });
    }
    if family("fedora") || family("rhel") || family("centos") {
        let qemu = if arm {
            "qemu-system-aarch64"
        } else {
            "qemu-system-x86"
        };
        return Some(Plan {
            manager: "dnf",
            install: vec!["dnf", "install", "-y", qemu, "qemu-img", "openssh-clients"],
        });
    }
    if family("arch") {
        return Some(Plan {
            manager: "pacman",
            install: vec![
                "pacman",
                "-S",
                "--needed",
                "--noconfirm",
                "qemu-base",
                "openssh",
            ],
        });
    }
    if family("suse") || family("opensuse") {
        let qemu = if arm { "qemu-arm" } else { "qemu-x86" };
        return Some(Plan {
            manager: "zypper",
            install: vec![
                "zypper",
                "--non-interactive",
                "install",
                qemu,
                "qemu-tools",
                "openssh-clients",
            ],
        });
    }
    None
}

fn os_release() -> (String, String) {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .map(|v| v.trim_matches('"').to_ascii_lowercase())
            .unwrap_or_default()
    };
    (field("ID"), field("ID_LIKE"))
}

fn current_user() -> Result<String> {
    let output = Command::new("id")
        .arg("-un")
        .output()
        .context("running id")?;
    let name = String::from_utf8(output.stdout)?.trim().to_string();
    if name.is_empty()
        || name == "root"
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        bail!("cannot determine which account to give KVM access");
    }
    Ok(name)
}

/// Install the requirements and give this account KVM access. Returns a
/// note for the user when they must sign out and back in.
pub fn install_requirements() -> Result<Option<String>> {
    use std::io::IsTerminal;
    if !cfg!(target_os = "linux") {
        bail!("Installing requirements is automatic on Linux only. On macOS install QEMU (for example `brew install qemu`); on Windows run `wsl --install` in an administrator PowerShell.");
    }
    let (id, id_like) = os_release();
    let Some(plan) = plan_for(&id, &id_like, std::env::consts::ARCH) else {
        bail!("deputyOS CE can't install packages on this Linux distribution automatically. Install QEMU and OpenSSH with your package manager, then run `deputyos-ce doctor` again.");
    };
    let user = current_user()?;
    let kvm_ok = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok();
    // `$1` is the account name and `$2…` the install command: arguments,
    // never interpolated into the script text.
    let mut script = String::from("set -e\nuser=\"$1\"; shift\n");
    if plan.manager == "apt-get" {
        script.push_str("apt-get update -q\n");
    }
    script.push_str("\"$@\"\n");
    if !kvm_ok {
        script.push_str("if getent group kvm >/dev/null; then usermod -aG kvm \"$user\"; fi\n");
    }
    // In a terminal, sudo asks for the password there; otherwise polkit
    // shows the desktop's own prompt.
    let elevate = if std::io::stdin().is_terminal() {
        "sudo"
    } else {
        "pkexec"
    };
    let status = Command::new(elevate)
        .args(["/bin/sh", "-c", &script, "deputyos-ce-setup", &user])
        .args(&plan.install)
        .status();
    match status {
        Ok(status) if status.success() => Ok((!kvm_ok).then(|| {
            "Installed. Sign out and back in once so this account can use hardware virtualization."
                .to_string()
        })),
        // 126: the password prompt was dismissed.
        Ok(status) if elevate == "pkexec" && status.code() == Some(126) => {
            bail!("Installation was cancelled.")
        }
        Ok(status) => bail!(
            "Installation did not finish ({status}). You can run it yourself: sudo {}",
            plan.install.join(" ")
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => bail!(
            "{elevate} is not available here. Run this yourself as root: {}",
            plan.install.join(" ")
        ),
        Err(error) => Err(error).context("starting the installer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_family_gets_its_own_packages() {
        let ubuntu = plan_for("ubuntu", "debian", "x86_64").expect("ubuntu");
        assert_eq!(ubuntu.manager, "apt-get");
        assert!(ubuntu.install.contains(&"qemu-system-x86"));
        assert!(ubuntu.install.contains(&"openssh-client"));
        let mint = plan_for("linuxmint", "ubuntu debian", "x86_64").expect("mint");
        assert_eq!(mint.manager, "apt-get");
        assert!(plan_for("debian", "", "aarch64")
            .expect("debian arm")
            .install
            .contains(&"qemu-system-arm"));
        assert_eq!(
            plan_for("fedora", "", "x86_64").expect("fedora").manager,
            "dnf"
        );
        assert_eq!(
            plan_for("rocky", "rhel centos fedora", "x86_64")
                .expect("rocky")
                .manager,
            "dnf"
        );
        assert_eq!(
            plan_for("endeavouros", "arch", "x86_64")
                .expect("arch")
                .manager,
            "pacman"
        );
        assert_eq!(
            plan_for("opensuse-tumbleweed", "opensuse suse", "x86_64")
                .expect("suse")
                .manager,
            "zypper"
        );
        assert!(plan_for("nixos", "", "x86_64").is_none());
    }
}
