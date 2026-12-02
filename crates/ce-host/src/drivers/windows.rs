// SPDX-License-Identifier: Apache-2.0
//! Windows driver — WSL2.
//!
//! Uses `wsl.exe` to manage distros. Requires WSL 2 with systemd (Windows 10
//! 21H2+ or Windows 11, WSL from the Microsoft Store). Agents are made from
//! the `wsl2` image (a root file system `.tar.gz`).
//!
//! Each agent is its own distro, `deputyos-ce-<id>` (the agent's id, from
//! [`crate::instance::InstanceConfig::instance_slug`]), registered into a
//! folder of its own, so agents start and stop independently and never
//! share a distro with an installed full deputyOS edition.
//!
//! ### Networking — a namespace per distro
//!
//! Every WSL2 distro on a PC shares one network namespace: one port space
//! and one firewall. So the image runs its services in a private namespace
//! of its own (`wsl/rootfs`, `/usr/local/sbin/deputyos-wsl-net`), where the
//! wizard is on `:8088`, the App proxy on `:8089` and the agent on its usual
//! ports, exactly as in a QEMU guest. Each distro then listens in the shared
//! namespace only on this agent's own `127.0.0.1:<wizard_port>` and
//! `127.0.0.1:<gateway_port>` (the same pair QEMU forwards to 8088/8089),
//! which WSL forwards to Windows `localhost` by itself. [`publish_ports`]
//! sets that pair on every start; it needs no administrator rights.
//!
//! In the other direction the agent sees this computer at `10.0.2.2`, as a
//! QEMU guest does: the distro relays its TCP to that address to a
//! `deputyos-ce wsl-host-link` helper this driver starts with the agent
//! (see [`crate::wsl_host_link`]), which connects it to Windows `localhost`.
//!
//! The sign-in grant is written as root through `wsl.exe -u root`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::driver::{Driver, DriverCapabilities, VmHandle, VmStatus};
use crate::grant::LaunchGrant;
use crate::instance::InstanceConfig;

/// The distro name for a layout without an agent id (never used by agents
/// the registry makes).
const DISTRO_NAME: &str = "deputyos-ce";

pub struct WindowsDriver;

impl WindowsDriver {
    pub fn new() -> Self {
        Self
    }

    fn is_wsl_installed() -> bool {
        wsl()
            .arg("--status")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// Exact names only: `deputyos-ce` must not match `deputyos-ce-<id>`, and the
    /// output is read the same in every Windows language (`--quiet` lists
    /// bare names, no localised headers or states).
    fn distro_exists(name: &str) -> bool {
        wsl_names(&["--list", "--quiet"])
            .iter()
            .any(|listed| listed == name)
    }

    fn distro_running(name: &str) -> bool {
        wsl_names(&["--list", "--running", "--quiet"])
            .iter()
            .any(|listed| listed == name)
    }
}

/// `wsl.exe`, asked to print UTF-8 (it prints UTF-16LE by default).
fn wsl() -> Command {
    let mut command = Command::new("wsl");
    command.env("WSL_UTF8", "1");
    command
}

/// `wsl.exe` output as text: UTF-16LE (older WSL ignores `WSL_UTF8`, and
/// some subcommands always use it) or UTF-8.
pub(crate) fn decode_wsl(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
    let looks_utf16 = bytes.len() >= 2
        && bytes.len().is_multiple_of(2)
        && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 2 >= bytes.len() / 2;
    let text = if looks_utf16 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.replace('\0', "")
}

/// The distro names `wsl --list --quiet` style output lists.
pub(crate) fn listed_names(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().trim_start_matches('*').trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn wsl_names(args: &[&str]) -> Vec<String> {
    wsl()
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| listed_names(&decode_wsl(&out.stdout)))
        .unwrap_or_default()
}

impl Default for WindowsDriver {
    fn default() -> Self {
        Self::new()
    }
}

/// The agent's WSL distro: `deputyos-ce-<id>`.
fn distro_name(cfg: &InstanceConfig) -> String {
    match cfg.instance_slug() {
        Some(slug) => format!("deputyos-ce-{slug}"),
        None => DISTRO_NAME.to_string(),
    }
}

/// Per-instance rootfs location: `<runtime_dir>/wsl-rootfs`. Each instance
/// has its own `runtime_dir` so two imports never share a rootfs dir.
fn rootfs_dir(cfg: &InstanceConfig) -> PathBuf {
    cfg.runtime_dir.join("wsl-rootfs")
}

/// `wsl --import <name> <rootfs> <image> --version 2` — pure arg builder,
/// extracted so the per-instance import path is unit-testable without
/// spawning `wsl`.
fn import_argv(name: &str, rootfs: &Path, image: &Path) -> Vec<String> {
    vec![
        "--import".into(),
        name.to_string(),
        rootfs.display().to_string(),
        image.display().to_string(),
        "--version".into(),
        "2".into(),
    ]
}

/// `wsl -d <name> -- echo deputyOS CE started` — pure arg builder for the boot
/// probe (starting a WSL distro runs systemd via the distro's default user
/// init; we use a trivial `echo` to force the distro VM to spin up).
fn start_argv(name: &str) -> Vec<String> {
    vec![
        "-d".into(),
        name.to_string(),
        "--".into(),
        "echo".into(),
        "deputyOS CE started".into(),
    ]
}

/// `wsl --terminate <name>` — pure arg builder.
fn terminate_argv(name: &str) -> Vec<String> {
    vec!["--terminate".into(), name.to_string()]
}

/// `wsl --unregister <name>` — pure arg builder.
fn unregister_argv(name: &str) -> Vec<String> {
    vec!["--unregister".into(), name.to_string()]
}

/// `wsl -d <name> -u root -- sh -c 'umask 077; cat > <grant file>'` — pure
/// arg builder. The grant's bytes go through stdin, never the command line.
fn grant_argv(name: &str) -> Vec<String> {
    vec![
        "-d".into(),
        name.to_string(),
        "-u".into(),
        "root".into(),
        "--".into(),
        "sh".into(),
        "-c".into(),
        format!(
            "umask 077 && mkdir -p /run/deputyos && cat > {}",
            crate::grant::GUEST_LAUNCH_FILE
        ),
    ]
}

/// The image's network helper (`wsl/rootfs`): gives the distro a network
/// namespace of its own and publishes the agent's ports to Windows.
const WSL_NET: &str = "/usr/local/sbin/deputyos-wsl-net";

/// `wsl -d <name> -u root -- deputyos-wsl-net ports <wizard> <app>` — pure
/// arg builder. The wizard and the App proxy (guest `:8088` and `:8089`)
/// listen on these ports in the namespace WSL forwards to Windows.
fn ports_argv(name: &str, wizard_port: u16, app_port: u16) -> Vec<String> {
    vec![
        "-d".into(),
        name.to_string(),
        "-u".into(),
        "root".into(),
        "--".into(),
        WSL_NET.into(),
        "ports".into(),
        wizard_port.to_string(),
        app_port.to_string(),
    ]
}

/// `wsl -d <name> -u root -- test -x deputyos-wsl-net` — pure arg builder.
fn has_wsl_net_argv(name: &str) -> Vec<String> {
    vec![
        "-d".into(),
        name.to_string(),
        "-u".into(),
        "root".into(),
        "--".into(),
        "test".into(),
        "-x".into(),
        WSL_NET.into(),
    ]
}

/// Publish this instance's wizard and App ports to Windows `localhost`.
/// Idempotent; run on every start and resume. An image without the helper
/// (an older or community one) keeps WSL's own forwarding of whatever it
/// listens on, which only works for one agent per PC. Returns whether the
/// image has its own network (and so the host link too).
fn publish_ports(name: &str, cfg: &InstanceConfig) -> Result<bool> {
    let has_helper = wsl()
        .args(has_wsl_net_argv(name))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !has_helper {
        eprintln!(
            "warning: the image in '{name}' has no {WSL_NET}; it shares the network \
             with every other WSL distro, so run only one such agent at a time."
        );
        return Ok(false);
    }
    let output = wsl()
        .args(ports_argv(name, cfg.wizard_port, cfg.gateway_port))
        .output()
        .with_context(|| format!("publishing the ports of WSL distro '{name}'"))?;
    if !output.status.success() {
        bail!(
            "could not publish ports {} and {} for WSL distro '{name}': {}",
            cfg.wizard_port,
            cfg.gateway_port,
            decode_wsl(&output.stderr).trim()
        );
    }
    Ok(true)
}

/// Publish the ports and give the agent this computer at `10.0.2.2`.
fn connect_instance(name: &str, cfg: &InstanceConfig) -> Result<()> {
    if publish_ports(name, cfg)? {
        start_host_link(name, cfg);
    }
    Ok(())
}

fn host_link_pid_file(cfg: &InstanceConfig) -> PathBuf {
    cfg.runtime_dir.join("wsl-host-link.pid")
}

/// The `deputyos-ce` program: this one, or the one beside it.
fn ce_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if exe
        .file_stem()
        .is_some_and(|stem| stem.to_string_lossy() == HOST_LINK_PROGRAM)
    {
        return Some(exe);
    }
    let sibling = exe.with_file_name(format!(
        "{HOST_LINK_PROGRAM}{}",
        std::env::consts::EXE_SUFFIX
    ));
    sibling.is_file().then_some(sibling)
}

/// The program that serves the host link.
const HOST_LINK_PROGRAM: &str = "deputyos-ce";

/// `deputyos-ce wsl-host-link -- wsl -d <name> -u root -- deputyctl
/// wsl-host-link attach` — pure arg builder (after the binary).
fn host_link_argv(name: &str) -> Vec<String> {
    let mut args = vec!["wsl-host-link".to_string(), "--".to_string()];
    args.extend(crate::wsl_host_link::attach_argv(name));
    args
}

/// Whether `pid` is a running `deputyos-ce` (a saved pid may belong to
/// something else after a reboot).
fn is_host_link_process(pid: u32) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| {
            let listed = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            listed.contains(HOST_LINK_PROGRAM)
        })
}

fn saved_host_link(cfg: &InstanceConfig) -> Option<u32> {
    std::fs::read_to_string(host_link_pid_file(cfg))
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|pid| is_host_link_process(*pid))
}

/// Start this agent's host link unless it is already running. Best-effort:
/// without it the agent runs, but can't reach this computer.
fn start_host_link(name: &str, cfg: &InstanceConfig) {
    if saved_host_link(cfg).is_some() {
        return;
    }
    let Some(exe) = ce_exe() else {
        eprintln!(
            "warning: deputyos-ce not found; agent '{name}' can't reach this \
             computer at 10.0.2.2."
        );
        return;
    };
    let log = std::fs::create_dir_all(&cfg.cache_dir)
        .and_then(|()| std::fs::File::create(cfg.cache_dir.join("wsl-host-link.log")));
    let mut command = Command::new(exe);
    command
        .args(host_link_argv(name))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(match log {
            Ok(file) => std::process::Stdio::from(file),
            Err(_) => std::process::Stdio::null(),
        });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: outlives this process,
        // like a QEMU agent outlives the command that started it.
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    match command.spawn() {
        Ok(child) => {
            let _ = std::fs::create_dir_all(&cfg.runtime_dir);
            if let Err(error) = std::fs::write(host_link_pid_file(cfg), child.id().to_string()) {
                eprintln!("warning: could not record the host link of '{name}': {error}");
            }
        }
        Err(error) => eprintln!(
            "warning: could not start the host link of '{name}' ({error}); it can't \
             reach this computer at 10.0.2.2."
        ),
    }
}

/// Stop this agent's host link (and the `wsl.exe` processes it runs).
fn stop_host_link(cfg: &InstanceConfig) {
    if let Some(pid) = saved_host_link(cfg) {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = std::fs::remove_file(host_link_pid_file(cfg));
}

impl Driver for WindowsDriver {
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            guest_agent: true,
            // One utility VM serves every distro: memory and processors are
            // set for all of them in .wslconfig.
            per_instance_resources: false,
        }
    }

    fn check_prereq(&self) -> Result<()> {
        if !Self::is_wsl_installed() {
            bail!(
                "WSL2 is not installed. Run this in PowerShell (admin):\n  \
                 wsl --install -d Ubuntu\n  \
                 Then restart Windows and run deputyos-ce doctor again."
            );
        }
        // WSL from the Microsoft Store (the one with WSL 2 and systemd)
        // answers `--version`; the old built-in WSL doesn't. Distros are
        // imported as version 2 explicitly, whatever the default is. (Text
        // like "WSL version: 2" is translated, so it isn't parsed.)
        let modern = wsl()
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !modern {
            bail!(
                "This Windows has an old WSL. deputyOS CE needs WSL 2 with systemd. \
                 Update it in PowerShell: wsl --update"
            );
        }
        Ok(())
    }

    fn target_for_host(&self) -> &'static str {
        "wsl2"
    }

    /// Per-instance import: register `deputyos-<id>` into the instance's own
    /// rootfs dir. Idempotent (skips if the named distro already exists).
    fn install_image_with(&self, image_path: &Path, cfg: &InstanceConfig) -> Result<()> {
        if !image_path.is_file() {
            bail!("image not found: {}", image_path.display());
        }
        let name = distro_name(cfg);
        if Self::distro_exists(&name) {
            println!("WSL distro '{name}' already registered — skipping import.");
            return Ok(());
        }
        let rootfs = rootfs_dir(cfg);
        if let Some(parent) = rootfs.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        println!(
            "importing WSL distro '{name}' from {} ...",
            image_path.display()
        );
        let status = wsl().args(import_argv(&name, &rootfs, image_path)).status();
        match status {
            Ok(s) if s.success() => {
                println!("WSL distro '{name}' imported.");
                Ok(())
            }
            Ok(s) => bail!("wsl --import exited with status {}", s.code().unwrap_or(-1)),
            Err(e) => bail!("failed to run wsl --import: {e}"),
        }
    }

    /// Per-instance start: boot `deputyos-<id>`. Idempotent.
    fn start_with(&self, cfg: &InstanceConfig) -> Result<VmHandle> {
        let name = distro_name(cfg);
        if !Self::distro_exists(&name) {
            bail!("WSL distro '{name}' not found — run install for this instance first.");
        }
        if Self::distro_running(&name) {
            println!("WSL distro '{name}' is already running.");
            connect_instance(&name, cfg)?;
            return Ok(VmHandle {
                id: format!("{name}-wsl"),
            });
        }
        println!("starting WSL distro '{name}'...");
        let status = wsl()
            .args(start_argv(&name))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match status {
            Ok(s) if s.success() => {
                connect_instance(&name, cfg)?;
                println!(
                    "WSL distro '{name}' started. Wizard at {}",
                    cfg.wizard_url()
                );
                Ok(VmHandle {
                    id: format!("{name}-wsl"),
                })
            }
            Ok(s) => bail!("wsl start exited with status {}", s.code().unwrap_or(-1)),
            Err(e) => bail!("failed to run wsl: {e}"),
        }
    }

    /// Per-instance stop: `wsl --terminate deputyos-<id>`. Idempotent.
    fn stop_with(&self, cfg: &InstanceConfig) -> Result<()> {
        let name = distro_name(cfg);
        stop_host_link(cfg);
        if !Self::distro_exists(&name) || !Self::distro_running(&name) {
            return Ok(());
        }
        println!("terminating WSL distro '{name}'...");
        let status = wsl().args(terminate_argv(&name)).status();
        match status {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => bail!(
                "wsl --terminate exited with status {}",
                s.code().unwrap_or(-1)
            ),
            Err(e) => bail!("failed to run wsl --terminate: {e}"),
        }
    }

    /// Per-instance status: liveness of `deputyos-<id>`, with the wizard on
    /// the instance's own port (see "Networking" above).
    fn status_with(&self, cfg: &InstanceConfig) -> Result<VmStatus> {
        let name = distro_name(cfg);
        if Self::distro_running(&name) {
            Ok(VmStatus::Running {
                handle: VmHandle {
                    id: format!("{name}-wsl"),
                },
                urls: vec![cfg.wizard_url()],
            })
        } else {
            Ok(VmStatus::Stopped)
        }
    }

    fn remove_with(&self, cfg: &InstanceConfig) -> Result<()> {
        let name = distro_name(cfg);
        stop_host_link(cfg);
        if !Self::distro_exists(&name) {
            return Ok(());
        }
        let output = wsl()
            .args(unregister_argv(&name))
            .output()
            .with_context(|| format!("removing WSL distro '{name}'"))?;
        if !output.status.success() {
            bail!(
                "wsl --unregister {name} failed: {}",
                decode_wsl(&output.stderr).trim()
            );
        }
        Ok(())
    }

    fn write_launch_grant_with(&self, cfg: &InstanceConfig, grant: &LaunchGrant) -> Result<()> {
        use std::io::Write;
        let name = distro_name(cfg);
        if !Self::distro_running(&name) {
            bail!("WSL distro '{name}' is not running");
        }
        let mut child = wsl()
            .args(grant_argv(&name))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .with_context(|| format!("writing the sign-in grant into '{name}'"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&grant.to_json())
                .context("sending the sign-in grant")?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!(
                "could not write the sign-in grant into '{name}': {}",
                decode_wsl(&output.stderr).trim()
            );
        }
        Ok(())
    }

    /// `deputyctl stats net --json` in the distro: it reads the agent's
    /// own namespace link, not the WSL VM's shared interface.
    fn guest_net_usage_with(
        &self,
        cfg: &InstanceConfig,
    ) -> Result<Option<crate::netstat::Counters>> {
        let name = distro_name(cfg);
        if !Self::distro_running(&name) {
            return Ok(None);
        }
        let output = wsl()
            .args(net_usage_argv(&name))
            .output()
            .with_context(|| format!("reading network use in WSL distro '{name}'"))?;
        Ok(output
            .status
            .success()
            .then(|| serde_json::from_slice(&output.stdout).ok())
            .flatten())
    }
}

/// `wsl -d <distro> -- deputyctl stats net --json` (fixed; nothing else).
fn net_usage_argv(name: &str) -> Vec<String> {
    let mut args = vec!["-d".to_string(), name.to_string(), "--".to_string()];
    args.extend(crate::netstat::NET_USAGE_ARGV.iter().map(|a| a.to_string()));
    args
}

#[cfg(test)]
mod wsl_output_tests {
    use super::*;

    #[test]
    fn network_use_is_read_with_one_fixed_command() {
        assert_eq!(
            net_usage_argv("deputyos-notes"),
            [
                "-d",
                "deputyos-notes",
                "--",
                "/usr/local/bin/deputyctl",
                "stats",
                "net",
                "--json"
            ]
        );
    }

    fn utf16(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn wsl_output_reads_in_utf16_and_utf8() {
        let listing = "Ubuntu\r\ndeputyos-abc\r\ndeputyos\r\n";
        assert_eq!(decode_wsl(&utf16(listing)), listing);
        assert_eq!(decode_wsl(listing.as_bytes()), listing);
        assert_eq!(decode_wsl(&utf16("Grüße")), "Grüße");
    }

    #[test]
    fn distro_names_match_exactly() {
        let names = listed_names(&decode_wsl(&utf16("* Ubuntu\r\n  deputyos-abc\r\n\r\n")));
        assert_eq!(names, vec!["Ubuntu", "deputyos-abc"]);
        assert!(!names.iter().any(|n| n == "deputyos"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_for_slug(slug: Option<&str>) -> InstanceConfig {
        let cache_dir = match slug {
            Some(s) => PathBuf::from(format!("/data/instances/{s}/cache")),
            None => PathBuf::from("/data/cache"),
        };
        InstanceConfig {
            data_dir: cache_dir.with_file_name("data"),
            wizard_port: 17088,
            gateway_port: 17080,
            ssh_port: 0,
            cache_dir,
            runtime_dir: PathBuf::from("/data/run"),
            resources: crate::instance::ResourceSpec::default(),
        }
    }

    #[test]
    fn distro_name_uses_instance_slug_when_present() {
        let cfg = cfg_for_slug(Some("abc-123"));
        assert_eq!(distro_name(&cfg), "deputyos-ce-abc-123");
    }

    #[test]
    fn distro_name_falls_back_to_bare_for_single_instance() {
        let cfg = cfg_for_slug(None);
        assert_eq!(distro_name(&cfg), DISTRO_NAME);
    }

    #[test]
    fn rootfs_dir_is_under_runtime_dir() {
        let cfg = cfg_for_slug(Some("abc-123"));
        assert_eq!(rootfs_dir(&cfg), PathBuf::from("/data/run/wsl-rootfs"));
    }

    #[test]
    fn import_argv_shape() {
        let args = import_argv(
            "deputyos-abc-123",
            &PathBuf::from("/data/run/wsl-rootfs"),
            &PathBuf::from("/cache/deputyos-wsl2.tar.gz"),
        );
        assert_eq!(
            args,
            vec![
                "--import",
                "deputyos-abc-123",
                "/data/run/wsl-rootfs",
                "/cache/deputyos-wsl2.tar.gz",
                "--version",
                "2",
            ]
        );
    }

    #[test]
    fn start_argv_targets_named_distro() {
        let args = start_argv("deputyos-abc-123");
        assert_eq!(
            args,
            vec![
                "-d",
                "deputyos-abc-123",
                "--",
                "echo",
                "deputyOS CE started"
            ]
        );
    }

    #[test]
    fn terminate_argv_targets_named_distro() {
        let args = terminate_argv("deputyos-abc-123");
        assert_eq!(args, vec!["--terminate", "deputyos-abc-123"]);
    }

    #[test]
    fn the_grant_goes_through_stdin_to_its_fixed_path_as_root() {
        let args = grant_argv("deputyos-ce-abc");
        assert_eq!(
            &args[..6],
            ["-d", "deputyos-ce-abc", "-u", "root", "--", "sh"]
        );
        assert_eq!(
            args[7],
            "umask 077 && mkdir -p /run/deputyos && cat > /run/deputyos/desktop-launch.json"
        );
        assert_eq!(
            unregister_argv("deputyos-ce-abc"),
            ["--unregister", "deputyos-ce-abc"]
        );
    }

    #[test]
    fn ports_argv_publishes_instance_ports_as_root() {
        assert_eq!(
            ports_argv("deputyos-abc-123", 17088, 17080),
            vec![
                "-d",
                "deputyos-abc-123",
                "-u",
                "root",
                "--",
                "/usr/local/sbin/deputyos-wsl-net",
                "ports",
                "17088",
                "17080",
            ]
        );
    }

    #[test]
    fn host_link_runs_the_attach_command_through_wsl() {
        assert_eq!(
            host_link_argv("deputyos-abc-123"),
            vec![
                "wsl-host-link",
                "--",
                "wsl",
                "-d",
                "deputyos-abc-123",
                "-u",
                "root",
                "--",
                "/usr/local/bin/deputyctl",
                "wsl-host-link",
                "attach",
            ]
        );
    }

    #[test]
    fn host_link_pid_is_scoped_to_instance_runtime_dir() {
        let cfg = cfg_for_slug(Some("abc-123"));
        assert_eq!(
            host_link_pid_file(&cfg),
            PathBuf::from("/data/run/wsl-host-link.pid")
        );
    }

    #[test]
    fn has_wsl_net_argv_checks_the_helper() {
        assert_eq!(
            has_wsl_net_argv("deputyos"),
            vec![
                "-d",
                "deputyos",
                "-u",
                "root",
                "--",
                "test",
                "-x",
                "/usr/local/sbin/deputyos-wsl-net",
            ]
        );
    }
}
