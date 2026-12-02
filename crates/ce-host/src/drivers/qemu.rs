// SPDX-License-Identifier: Apache-2.0
//! The QEMU driver, for Linux (KVM) and macOS (Apple's Hypervisor.framework,
//! HVF).
//!
//! Spawns qemu directly with hardware acceleration and `hostfwd` rules that
//! map the agent's :8088 (its own pages), :8089 (the platform's web UI,
//! through the agent's signed-in App proxy) and :22 onto this computer's
//! loopback only. QEMU is the one the user installed: `DEPUTYOS_CE_QEMU_DIR`,
//! then `qemu/bin` beside this program, then PATH, with an install hint when
//! it's missing. Arm guests boot the `virt` machine with UEFI firmware
//! (edk2/AAVMF).
//!
//! What differs between the hosts is kept in [`HostOs`]-parameterised
//! functions (accelerator, machine, firmware, process checks), so it can be
//! tested on either.
//!
//! ## Lifecycle
//!
//! - `start` writes the qemu PID to `<runtime>/qemu.pid`.
//! - `status` verifies that the PID belongs to this instance's QEMU process
//!   before querying its QMP socket. Stale PID files are removed.
//! - `stop` requests ACPI shutdown through QMP, waits for exit, and uses
//!   SIGTERM only when graceful shutdown times out. It reports an error if
//!   the process remains alive.
//! - The writable guest disk lives in the agent's data folder, copied from
//!   the image library; removing the image later leaves the agent alone.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

use crate::driver::{Driver, DriverCapabilities, VmHandle, VmStatus};
use crate::drivers::qemu_control::QmpClient;
use crate::grant::LaunchGrant;
use crate::instance::{InstanceConfig, ResourceSpec, PID_FILENAME};

const QMP_FILENAME: &str = "qmp.sock";
const QGA_FILENAME: &str = "qga.sock";

/// File where the qemu PID is staged for `status` / `stop` to find, for the
/// given instance config. Each instance has its own `runtime_dir` so the
/// constant filename never collides between two VMs.
fn pid_file_for(cfg: &InstanceConfig) -> PathBuf {
    cfg.runtime_dir.join(PID_FILENAME)
}

fn qmp_socket_for(cfg: &InstanceConfig) -> PathBuf {
    cfg.runtime_dir.join(QMP_FILENAME)
}

fn qga_socket_for(cfg: &InstanceConfig) -> PathBuf {
    cfg.runtime_dir.join(QGA_FILENAME)
}

/// The QEMU driver. Stateless — every call resolves runtime state from the
/// PID file on disk.
pub struct QemuDriver;

/// The host OS, for what QEMU does differently on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Linux,
    MacOs,
}

impl HostOs {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            HostOs::MacOs
        } else {
            HostOs::Linux
        }
    }

    /// The hardware accelerator's QEMU name.
    pub fn accelerator(self) -> &'static str {
        match self {
            HostOs::Linux => "kvm",
            HostOs::MacOs => "hvf",
        }
    }

    fn install_hint(self, binary: &str) -> String {
        match self {
            HostOs::Linux => format!(
                "{binary} not found on PATH. \
                 Install with: sudo apt install qemu-system-x86 cpu-checker  (Debian/Ubuntu) \
                 — or: sudo dnf install qemu-system-x86  (Fedora) \
                 — or: sudo pacman -S qemu-full  (Arch)"
            ),
            HostOs::MacOs => format!(
                "{binary} not found. Install QEMU: brew install qemu (or set \
                 DEPUTYOS_CE_QEMU_DIR to a QEMU folder)"
            ),
        }
    }
}

/// Whether this host can run VMs with hardware acceleration.
pub fn hardware_acceleration(host: HostOs) -> bool {
    match host {
        HostOs::Linux => std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok(),
        // `kern.hv_support` is 1 where Hypervisor.framework can run guests.
        HostOs::MacOs => Command::new("sysctl")
            .args(["-n", "kern.hv_support"])
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "1"),
    }
}

/// Where a QEMU of the user's choice lives: `DEPUTYOS_CE_QEMU_DIR`, or next
/// to this program (`qemu/bin` beside it).
fn bundled_qemu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("DEPUTYOS_CE_QEMU_DIR") {
        dirs.push(PathBuf::from(dir).join("bin"));
    }
    // Run through a symlink, macOS reports the link's path: look beside the
    // file it points to as well.
    let exe = std::env::current_exe().ok();
    let resolved = exe.as_ref().and_then(|exe| exe.canonicalize().ok());
    let mut exe_dirs: Vec<PathBuf> = Vec::new();
    for exe_dir in exe
        .into_iter()
        .chain(resolved)
        .filter_map(|exe| exe.parent().map(Path::to_path_buf))
    {
        if !exe_dirs.contains(&exe_dir) {
            exe_dirs.push(exe_dir);
        }
    }
    for exe_dir in exe_dirs {
        dirs.push(exe_dir.join("qemu").join("bin"));
    }
    dirs
}

/// UEFI firmware for Arm guests: next to the QEMU in use first (bundled or
/// Homebrew `share/qemu`), then the distribution packages.
pub fn aarch64_firmware(qemu: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(prefix) = qemu.parent().and_then(Path::parent) {
        candidates.push(prefix.join("share/qemu/edk2-aarch64-code.fd"));
    }
    for path in [
        "/opt/homebrew/share/qemu/edk2-aarch64-code.fd",
        "/usr/local/share/qemu/edk2-aarch64-code.fd",
        "/usr/share/qemu/edk2-aarch64-code.fd",
        "/usr/share/AAVMF/AAVMF_CODE.fd",
        "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd",
    ] {
        candidates.push(PathBuf::from(path));
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// The machine for the guest architecture: Arm guests need the `virt`
/// machine and UEFI firmware; x86 guests use QEMU's default PC.
fn machine_args(arch: &str, firmware: Option<&Path>) -> Result<Vec<String>> {
    if arch != "aarch64" {
        return Ok(Vec::new());
    }
    let firmware = firmware.ok_or_else(|| {
        anyhow!("no UEFI firmware for Arm guests (edk2-aarch64-code.fd); install QEMU's EFI firmware package (qemu-efi-aarch64 on Debian/Ubuntu)")
    })?;
    let path = firmware
        .to_str()
        .ok_or_else(|| anyhow!("non-utf8 firmware path"))?;
    Ok(vec![
        "-machine".into(),
        "virt,highmem=on".into(),
        "-bios".into(),
        path.into(),
    ])
}

impl QemuDriver {
    pub fn new() -> Self {
        Self
    }

    /// Choose `qemu-system-x86_64` or `qemu-system-aarch64` based on host
    /// CPU. Hard-coded on `std::env::consts::ARCH` — same logic as
    /// `target_for_host`.
    fn qemu_binary() -> &'static str {
        match std::env::consts::ARCH {
            "x86_64" => "qemu-system-x86_64",
            "aarch64" => "qemu-system-aarch64",
            // Fall through — we'll error in `check_prereq` with the host arch.
            _ => "qemu-system-x86_64",
        }
    }

    /// The qemu binary: bundled with the app first, then on PATH. Returns
    /// Err (with an install hint) if there is none (the prereq check uses
    /// this).
    pub fn resolve_qemu() -> Result<PathBuf> {
        let binary = Self::qemu_binary();
        bundled_qemu_dirs()
            .into_iter()
            .map(|dir| dir.join(binary))
            .find(|candidate| candidate.is_file())
            .or_else(|| which_on_path(binary))
            .ok_or_else(|| anyhow!(HostOs::current().install_hint(binary)))
    }
}

impl Default for QemuDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl Driver for QemuDriver {
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            guest_agent: true,
            per_instance_resources: true,
        }
    }

    fn check_prereq(&self) -> Result<()> {
        // 1. qemu-system-* on PATH.
        let _ = Self::resolve_qemu()?;
        // 2. Hardware acceleration — soft warn (qemu falls back to TCG) but
        //    don't fail. Without it a VM is dramatically slower but works.
        let host = HostOs::current();
        if !hardware_acceleration(host) {
            eprintln!(
                "warn: no hardware virtualization ({}); VMs will use TCG (slow). {}",
                host.accelerator(),
                match host {
                    HostOs::Linux =>
                        "If your CPU supports it, enable it in firmware, install kvm and reboot.",
                    HostOs::MacOs => "This Mac can't run virtual machines natively.",
                }
            );
        }
        Ok(())
    }

    fn target_for_host(&self) -> &'static str {
        match std::env::consts::ARCH {
            "x86_64" => "qemu-x86_64",
            "aarch64" => "qemu-aarch64",
            // Unsupported arch — manifest layer will emit a clear error.
            _ => "qemu-x86_64",
        }
    }

    fn check_install_with(&self, cfg: &InstanceConfig) -> Result<()> {
        if cfg.data_dir.join("disk.qcow2").exists() {
            bail!("this agent already has a disk; create another agent to use a different image");
        }
        if !matches!(self.status_with(cfg)?, VmStatus::Stopped) {
            bail!("stop the instance before installing an image");
        }
        Ok(())
    }

    fn install_image_with(&self, image_path: &Path, cfg: &InstanceConfig) -> Result<()> {
        if !matches!(self.status_with(cfg)?, VmStatus::Stopped) {
            bail!("stop the instance before installing an image");
        }
        install_disk(image_path, cfg)
    }

    fn start_with(&self, cfg: &InstanceConfig) -> Result<VmHandle> {
        cfg.resources.validate()?;
        // Idempotent — if a VM is already running, return the existing handle.
        match self.status_with(cfg)? {
            VmStatus::Running { handle, .. } => return Ok(handle),
            // Paused by hand (QMP `stop`): carry on.
            VmStatus::Paused { handle } => {
                QmpClient::connect(&qmp_socket_for(cfg))?
                    .resume()
                    .context("resuming the agent")?;
                return Ok(handle);
            }
            VmStatus::Stopped => {}
        }

        let qemu = Self::resolve_qemu()?;

        let image = cfg.data_dir.join("disk.qcow2");
        if !image.is_file() {
            bail!(
                "this agent has no disk at {}; delete it and create it again",
                image.display()
            );
        }

        let pid_path = pid_file_for(cfg);
        if let Some(parent) = pid_path.parent() {
            create_private_dir(parent)
                .with_context(|| format!("creating runtime dir {}", parent.display()))?;
        }
        let qmp_socket = qmp_socket_for(cfg);
        let qga_socket = qga_socket_for(cfg);
        // QEMU refuses to bind over stale Unix sockets left by a hard crash.
        // A socket that still accepts connections belongs to a live QEMU
        // (for example one whose pid file this process cannot see, such as
        // from inside a container); deleting it would orphan that VM.
        for socket in [&qmp_socket, &qga_socket] {
            if std::os::unix::net::UnixStream::connect(socket).is_ok() {
                bail!(
                    "this agent is already running ({} is live); stop it before starting it again",
                    socket.display()
                );
            }
        }
        for socket in [&qmp_socket, &qga_socket] {
            match std::fs::remove_file(socket) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("removing stale {}", socket.display()))
                }
            }
        }

        let tuning = LaunchTuning::probe(&qemu, image.parent().unwrap_or(&cfg.data_dir));
        // Each agent runs in its own systemd user scope (its own CPU and
        // memory accounting, and out of the terminal's process group).
        let scope = agent_scope(cfg).filter(|_| user_scopes_available());
        let mut cmd = match &scope {
            Some(unit) => {
                let mut cmd = Command::new("systemd-run");
                cmd.args(["--user", "--scope", "--quiet", "--collect"])
                    .arg(format!("--unit={unit}"))
                    .args(["-p", "CPUWeight=100", "--"])
                    .arg(&qemu);
                cmd
            }
            None => Command::new(&qemu),
        };
        cmd.args(qemu_argv(
            &image,
            HostPorts {
                wizard: cfg.wizard_port,
                app: cfg.gateway_port,
                ssh: cfg.ssh_port,
            },
            cfg.resources,
            &qmp_socket,
            &qga_socket,
            tuning,
        )?);
        // The guest's serial console (kernel and boot output) and QEMU's own
        // warnings go to `qemu.log` in the agent's cache folder. stdin stays
        // null, so the VM outlives this command.
        let log_path = cfg.cache_dir.join("qemu.log");
        if let Some(parent) = log_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        // Only this user: the console can show the wizard's launch address.
        let mut log_options = std::fs::OpenOptions::new();
        log_options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut log_options, 0o600);
        let log_file = log_options
            .open(&log_path)
            .with_context(|| format!("opening qemu log {}", log_path.display()))?;
        #[cfg(unix)]
        log_file
            .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .with_context(|| format!("protecting qemu log {}", log_path.display()))?;
        let log_file_err = log_file
            .try_clone()
            .with_context(|| format!("cloning qemu log {}", log_path.display()))?;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_file_err));
        // A VM must survive the launching terminal or CLI job ending.
        // Keep it out of that job's process group (including SIGHUP/SIGTERM).
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);

        eprintln!(
            "==> starting {} (console log: {})",
            qemu.display(),
            log_path.display()
        );
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning {}", qemu.display()))?;
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(150));
        if let Some(status) = child.try_wait().context("checking QEMU startup")? {
            let detail = std::fs::read_to_string(&log_path).unwrap_or_default();
            bail!("QEMU exited during startup ({status}): {}", detail.trim());
        }
        // Write PID to the runtime file. The Child isn't kept: QEMU runs on
        // after this command exits.
        std::fs::write(&pid_path, pid.to_string())
            .with_context(|| format!("writing pid file {}", pid_path.display()))?;
        // Reap the child if this process lives on. Dropping Child does not
        // terminate QEMU when this command exits.
        std::thread::spawn(move || {
            let _ = child.wait();
        });

        Ok(VmHandle {
            id: pid.to_string(),
        })
    }

    fn stop_with(&self, cfg: &InstanceConfig) -> Result<()> {
        let pid_path = pid_file_for(cfg);
        let raw = match std::fs::read_to_string(&pid_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(anyhow!("reading pid file {}: {e}", pid_path.display())),
        };
        let pid: u32 = raw
            .trim()
            .parse()
            .with_context(|| format!("parsing pid file {}", pid_path.display()))?;

        if !owned_process_alive(cfg, pid) {
            let _ = std::fs::remove_file(&pid_path);
            return Ok(());
        }
        // Give the guest an ACPI shutdown first. If the management channel is
        // unavailable or the guest does not stop, terminate QEMU and observe
        // its exit before reporting stopped or permitting disk deletion.
        if let Ok(mut qmp) = QmpClient::connect(&qmp_socket_for(cfg)) {
            if matches!(qmp.status().as_deref(), Ok("paused")) {
                qmp.resume()?;
            }
            if qmp.execute("system_powerdown", None).is_ok()
                && wait_for_exit(cfg, pid, std::time::Duration::from_secs(20))
            {
                let _ = std::fs::remove_file(&pid_path);
                return Ok(());
            }
        }
        if owned_process_alive(cfg, pid) {
            let result = Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .output()
                .context("terminating QEMU after graceful shutdown")?;
            if !result.status.success() && owned_process_alive(cfg, pid) {
                bail!(
                    "cannot stop QEMU: {}",
                    String::from_utf8_lossy(&result.stderr).trim()
                );
            }
        }
        if !wait_for_exit(cfg, pid, std::time::Duration::from_secs(5)) {
            bail!("QEMU has not exited; instance files have been retained");
        }
        // Only remove the PID after confirming that QEMU exited.
        let _ = std::fs::remove_file(&pid_path);
        Ok(())
    }

    fn status_with(&self, cfg: &InstanceConfig) -> Result<VmStatus> {
        let pid_path = pid_file_for(cfg);
        let raw = match std::fs::read_to_string(&pid_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(VmStatus::Stopped),
            Err(e) => return Err(anyhow!("reading pid file: {e}")),
        };
        let pid: u32 = match raw.trim().parse() {
            Ok(p) => p,
            Err(_) => {
                // Stale/corrupt — treat as stopped.
                let _ = std::fs::remove_file(&pid_path);
                return Ok(VmStatus::Stopped);
            }
        };
        let alive = owned_process_alive(cfg, pid);
        if alive {
            if let Ok(mut qmp) = QmpClient::connect(&qmp_socket_for(cfg)) {
                if matches!(qmp.status().as_deref(), Ok("paused")) {
                    return Ok(VmStatus::Paused {
                        handle: VmHandle {
                            id: pid.to_string(),
                        },
                    });
                }
            }
            Ok(VmStatus::Running {
                handle: VmHandle {
                    id: pid.to_string(),
                },
                urls: vec![cfg.wizard_url()],
            })
        } else {
            // Stale PID file — clean up and report stopped.
            let _ = std::fs::remove_file(&pid_path);
            Ok(VmStatus::Stopped)
        }
    }

    fn write_launch_grant_with(&self, cfg: &InstanceConfig, grant: &LaunchGrant) -> Result<()> {
        super::qemu_control::write_launch_grant(&qga_socket_for(cfg), grant)
    }

    fn guest_net_usage_with(
        &self,
        cfg: &InstanceConfig,
    ) -> Result<Option<crate::netstat::Counters>> {
        super::qemu_control::guest_net_usage(&qga_socket_for(cfg))
    }
}

/// The agent's runtime folder holds its QMP and guest-agent sockets, and the
/// guest agent runs commands in the agent as root: only this user may enter
/// it, whatever the umask or the folder above it.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// Copy an image into durable storage without ever replacing an existing
/// guest. A stopped legacy disk can also be migrated with this operation.
fn install_disk(source: &Path, cfg: &InstanceConfig) -> Result<()> {
    if !source.is_file() {
        bail!("image not found at {}", source.display());
    }
    std::fs::create_dir_all(&cfg.data_dir).context("creating guest data directory")?;
    let destination = cfg.data_dir.join("disk.qcow2");
    if destination.exists() {
        bail!("this instance already has a disk; create another instance to install a different image");
    }
    let size = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    crate::storage::ensure_space(&cfg.data_dir, size, "this agent's disk")?;
    eprintln!("==> copying the image to this agent's disk");
    let mut staged = tempfile::NamedTempFile::new_in(&cfg.data_dir)?;
    let mut input = std::fs::File::open(source).context("opening source image")?;
    std::io::copy(&mut input, &mut staged).context("copying guest disk")?;
    staged
        .as_file()
        .sync_all()
        .context("persisting guest disk")?;
    staged
        .persist_noclobber(&destination)
        .map_err(|e| e.error)
        .context("installing disk without replacing existing data")?;
    Ok(())
}

// A stale/reused PID must never authorize a signal to an unrelated process.
fn owned_process_alive(cfg: &InstanceConfig, pid: u32) -> bool {
    if pid < 2 {
        return false;
    }
    let socket_arg = format!("unix:{},server=on,wait=off", qmp_socket_for(cfg).display());
    process_has_arg(HostOs::current(), pid, &socket_arg)
}

/// Whether `pid` is a live (not zombie) process with `arg` on its command
/// line.
fn process_has_arg(host: HostOs, pid: u32, arg: &str) -> bool {
    match host {
        HostOs::Linux => {
            let Ok(command) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            if !command
                .split(|byte| *byte == 0)
                .any(|a| a == arg.as_bytes())
            {
                return false;
            }
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            !stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z'))
        }
        // No /proc: ps reports the state and the full command line. The
        // socket path has no spaces of its own (the runtime dir is ours).
        HostOs::MacOs => {
            let Ok(out) = Command::new("ps")
                .args(["-o", "stat=,command=", "-p", &pid.to_string()])
                .output()
            else {
                return false;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let line = text.trim();
            !line.is_empty() && !line.starts_with('Z') && line.split_whitespace().any(|a| a == arg)
        }
    }
}

fn wait_for_exit(cfg: &InstanceConfig, pid: u32, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while owned_process_alive(cfg, pid) {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    true
}

/// Resolve `name` against `$PATH`. Returns `None` if not found.
pub fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for p in std::env::split_paths(&path) {
        let candidate = p.join(name);
        if candidate.is_file() {
            // is_file is sufficient — even if not exec-bit, qemu spawn
            // will fail loudly with EACCES rather than silently skip.
            return Some(candidate);
        }
    }
    None
}

/// Host loopback ports forwarded into one agent; `ssh` 0 = no SSH forward.
#[derive(Debug, Clone, Copy)]
struct HostPorts {
    wizard: u16,
    app: u16,
    ssh: u16,
}

fn netdev_forwards(HostPorts { wizard, app, ssh }: HostPorts) -> String {
    let mut forwards = format!(
        "user,id=net0,hostfwd=tcp:127.0.0.1:{wizard}-:8088,hostfwd=tcp:127.0.0.1:{app}-:{GUEST_APP_PORT}"
    );
    if ssh != 0 {
        forwards.push_str(&format!(",hostfwd=tcp:127.0.0.1:{ssh}-:22"));
    }
    forwards
}

/// The agent's App proxy (its setup service's `--app-port`).
pub const GUEST_APP_PORT: u16 = 8089;

/// How this host lets a VM run fastest, probed before each launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTuning {
    /// Hardware virtualization: pass the host CPU (AVX2 and friends) through.
    pub hw_accel: bool,
    /// Which accelerator that is (`kvm`, `hvf`).
    pub accelerator: &'static str,
    /// UEFI firmware for Arm guests.
    pub firmware: Option<PathBuf>,
    /// Bypass the host page cache with native async I/O. Opt-in
    /// (`DEPUTYOS_CE_DISK_CACHE=direct`): measured on qcow2 agents, the
    /// host cache writes new data 3–20× faster because qcow2 allocates
    /// clusters on first write, at the cost of some double caching that
    /// free-page reporting offsets.
    pub direct_io: bool,
    /// QEMU can return memory the guest frees (`free-page-reporting`).
    pub free_page_reporting: bool,
}

impl LaunchTuning {
    pub fn probe(qemu: &Path, disk_dir: &Path) -> Self {
        let host = HostOs::current();
        let free_page_reporting = balloon_reports_free_pages(qemu);
        Self {
            hw_accel: hardware_acceleration(host),
            accelerator: host.accelerator(),
            firmware: (std::env::consts::ARCH == "aarch64")
                .then(|| aarch64_firmware(qemu))
                .flatten(),
            direct_io: std::env::var("DEPUTYOS_CE_DISK_CACHE").as_deref() == Ok("direct")
                && supports_direct_io(disk_dir),
            free_page_reporting,
        }
    }
}

/// Whether this QEMU supports `free-page-reporting`. Asked once per binary
/// and bounded, so a wedged binary cannot hold up a start.
fn balloon_reports_free_pages(qemu: &Path) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, bool>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(known) = cache.lock().ok().and_then(|c| c.get(qemu).copied()) {
        return known;
    }
    let supported = (|| {
        let mut child = Command::new(qemu)
            .args(["-device", "virtio-balloon-pci,help"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while child.try_wait().ok()?.is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut text = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
        Some(text.contains("free-page-reporting"))
    })()
    .unwrap_or(false);
    if let Ok(mut c) = cache.lock() {
        c.insert(qemu.to_path_buf(), supported);
    }
    supported
}

/// The systemd scope an agent's VM runs in.
fn agent_scope(cfg: &InstanceConfig) -> Option<String> {
    cfg.instance_slug()
        .map(|slug| format!("deputyos-ce-agent-{slug}"))
}

/// A per-user systemd manager we can place VMs under (absent in containers,
/// CI and some minimal desktops; then VMs start as plain processes).
fn user_scopes_available() -> bool {
    if std::env::var_os("DEPUTYOS_CE_NO_SCOPES").is_some() || which_on_path("systemd-run").is_none()
    {
        return false;
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .is_some_and(|dir| dir.join("systemd/private").exists())
}

/// tmpfs and some network filesystems refuse O_DIRECT; macOS has no
/// O_DIRECT at all.
#[cfg(not(target_os = "linux"))]
fn supports_direct_io(_dir: &Path) -> bool {
    false
}

/// tmpfs and some network filesystems refuse O_DIRECT.
#[cfg(target_os = "linux")]
fn supports_direct_io(dir: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    let probe = dir.join(".deputyos-ce-direct-io-probe");
    let ok = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_DIRECT)
        .open(&probe)
        .is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// QEMU option values escape commas by doubling them.
fn qemu_escape(value: &str) -> String {
    value.replace(',', ",,")
}

fn qemu_argv(
    image: &Path,
    ports: HostPorts,
    resources: ResourceSpec,
    qmp_socket: &Path,
    qga_socket: &Path,
    tuning: LaunchTuning,
) -> Result<Vec<String>> {
    // KVM or HVF when the host has it, else TCG (slow but functional).
    let accel = if tuning.hw_accel {
        tuning.accelerator
    } else {
        "tcg"
    };
    let image_str = image
        .to_str()
        .ok_or_else(|| anyhow!("non-utf8 image path"))?;
    let qmp_str = qmp_socket
        .to_str()
        .ok_or_else(|| anyhow!("non-utf8 QMP socket path"))?;
    let qga_str = qga_socket
        .to_str()
        .ok_or_else(|| anyhow!("non-utf8 QGA socket path"))?;
    let virtio_serial = if std::env::consts::ARCH == "aarch64" {
        "virtio-serial-device"
    } else {
        "virtio-serial-pci"
    };
    let vcpus = resources.vcpus.max(1);
    // The guest sees the real CPU (AVX2, AES…) under KVM; `max` emulates the
    // most capable model TCG can.
    let cpu = if tuning.hw_accel { "host" } else { "max" };
    // Disk: bypass the host page cache when the filesystem allows it (the
    // guest caches already), and pass discards through so space freed in the
    // agent (fstrim) shrinks the disk file.
    let cache = if tuning.direct_io {
        "cache.direct=on,aio=native"
    } else {
        "cache.direct=off,aio=threads"
    };
    let balloon = if tuning.free_page_reporting {
        "virtio-balloon-pci,id=balloon0,free-page-reporting=on,deflate-on-oom=on"
    } else {
        "virtio-balloon-pci,id=balloon0,deflate-on-oom=on"
    };
    let mut argv = machine_args(std::env::consts::ARCH, tuning.firmware.as_deref())?;
    argv.extend::<Vec<String>>(vec![
        "-accel".into(),
        accel.into(),
        "-cpu".into(),
        cpu.into(),
        "-smp".into(),
        format!("cpus={vcpus},sockets=1,cores={vcpus},threads=1"),
        "-m".into(),
        resources.memory_max_mib.to_string(),
        "-nographic".into(),
        "-serial".into(),
        "stdio".into(),
        "-monitor".into(),
        "none".into(),
        "-qmp".into(),
        format!("unix:{qmp_str},server=on,wait=off"),
        "-chardev".into(),
        format!("socket,path={qga_str},server=on,wait=off,id=qga0"),
        "-device".into(),
        virtio_serial.into(),
        "-device".into(),
        "virtserialport,chardev=qga0,name=org.qemu.guest_agent.0".into(),
        "-device".into(),
        balloon.into(),
        "-object".into(),
        "iothread,id=io0".into(),
        "-blockdev".into(),
        format!(
            "driver=file,node-name=disk0-file,filename={},{cache},discard=unmap",
            qemu_escape(image_str)
        ),
        "-blockdev".into(),
        "driver=qcow2,node-name=disk0,file=disk0-file,discard=unmap,detect-zeroes=unmap".into(),
        // Forwards, all on this computer's loopback: the agent's own pages
        // on :8088, the signed-in App proxy for the platform's web UI on
        // :8089, and SSH on :22. The host ports are the agent's own.
        "-netdev".into(),
        netdev_forwards(ports),
        "-device".into(),
        "virtio-net-pci,netdev=net0".into(),
        // After the NIC, so the disk keeps its device order.
        "-device".into(),
        format!("virtio-blk-pci,drive=disk0,iothread=io0,num-queues={vcpus}"),
    ]);
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Arm hosts (Apple silicon, Arm Linux) boot Arm guests, which need
    /// UEFI firmware; x86 hosts ignore it.
    const FIRMWARE: &str = "/q/share/qemu/edk2-aarch64-code.fd";

    fn tuned() -> LaunchTuning {
        LaunchTuning {
            hw_accel: true,
            accelerator: HostOs::current().accelerator(),
            firmware: Some(PathBuf::from(FIRMWARE)),
            direct_io: true,
            free_page_reporting: true,
        }
    }

    fn ports(wizard: u16, app: u16, ssh: u16) -> HostPorts {
        HostPorts { wizard, app, ssh }
    }

    #[test]
    fn macs_use_hvf_and_arm_guests_boot_the_virt_machine_with_uefi() {
        assert_eq!(HostOs::Linux.accelerator(), "kvm");
        assert_eq!(HostOs::MacOs.accelerator(), "hvf");
        assert!(machine_args("x86_64", None).expect("x86").is_empty());
        assert!(machine_args("aarch64", None).is_err(), "Arm needs firmware");
        let arm = machine_args(
            "aarch64",
            Some(Path::new("/q/share/qemu/edk2-aarch64-code.fd")),
        )
        .expect("arm")
        .join(" ");
        assert_eq!(
            arm,
            "-machine virt,highmem=on -bios /q/share/qemu/edk2-aarch64-code.fd"
        );
        assert!(HostOs::MacOs
            .install_hint("qemu-system-aarch64")
            .contains("brew install qemu"));
        assert!(HostOs::Linux
            .install_hint("qemu-system-x86_64")
            .contains("apt install"));
    }

    #[test]
    fn firmware_is_found_next_to_the_qemu_in_use() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("bin");
        let share = dir.path().join("share/qemu");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::create_dir_all(&share).expect("share");
        std::fs::write(share.join("edk2-aarch64-code.fd"), b"fw").expect("firmware");
        assert_eq!(
            aarch64_firmware(&bin.join("qemu-system-aarch64")),
            Some(share.join("edk2-aarch64-code.fd"))
        );
    }

    #[test]
    fn a_process_is_ours_only_with_our_socket_argument() {
        let me = std::process::id();
        assert!(!process_has_arg(
            HostOs::current(),
            me,
            "unix:/nowhere/qmp.sock,server=on,wait=off"
        ));
        assert!(!process_has_arg(HostOs::current(), u32::MAX - 1, "x"));
    }

    #[test]
    fn launches_are_tuned_to_the_host_and_degrade_gracefully() {
        let argv = |tuning| {
            qemu_argv(
                Path::new("/data/disk,1.qcow2"),
                ports(1, 2, 3),
                ResourceSpec {
                    vcpus: 4,
                    ..ResourceSpec::default()
                },
                Path::new("/run/qmp.sock"),
                Path::new("/run/qga.sock"),
                tuning,
            )
            .expect("argv")
            .join(" ")
        };
        let fast = argv(tuned());
        assert!(
            fast.contains(&format!(
                "-accel {} -cpu host",
                HostOs::current().accelerator()
            )),
            "{fast}"
        );
        if std::env::consts::ARCH == "aarch64" {
            assert!(
                fast.starts_with(&format!("-machine virt,highmem=on -bios {FIRMWARE} ")),
                "{fast}"
            );
            assert!(fast.contains("-device virtio-serial-device"), "{fast}");
        } else {
            assert!(!fast.contains("-machine"), "{fast}");
            assert!(fast.contains("-device virtio-serial-pci"), "{fast}");
        }
        assert!(
            fast.contains("-smp cpus=4,sockets=1,cores=4,threads=1"),
            "{fast}"
        );
        assert!(
            fast.contains("filename=/data/disk,,1.qcow2,cache.direct=on,aio=native,discard=unmap"),
            "{fast}"
        );
        assert!(fast.contains("detect-zeroes=unmap"), "{fast}");
        assert!(
            fast.contains("virtio-blk-pci,drive=disk0,iothread=io0,num-queues=4"),
            "{fast}"
        );
        assert!(fast.contains("free-page-reporting=on"), "{fast}");
        assert!(
            fast.find("virtio-net-pci").expect("nic") < fast.find("virtio-blk-pci").expect("disk"),
            "the disk stays after the NIC"
        );
        let slow = argv(LaunchTuning {
            hw_accel: false,
            direct_io: false,
            free_page_reporting: false,
            ..tuned()
        });
        assert!(
            slow.contains("-accel tcg") && slow.contains("-cpu max"),
            "{slow}"
        );
        assert!(slow.contains("cache.direct=off,aio=threads"), "{slow}");
        assert!(!slow.contains("free-page-reporting"), "{slow}");
    }

    #[test]
    fn the_guest_disk_is_never_replaced() {
        let dir = tempfile::tempdir().expect("test fixture");
        let cfg = InstanceConfig {
            data_dir: dir.path().join("data"),
            cache_dir: dir.path().join("cache"),
            runtime_dir: dir.path().join("run"),
            wizard_port: 7088,
            gateway_port: 7080,
            ssh_port: 0,
            resources: ResourceSpec::default(),
        };
        let source = dir.path().join("image.qcow2");
        std::fs::write(&source, b"original").expect("test fixture");
        install_disk(&source, &cfg).expect("test fixture");
        let disk = cfg.data_dir.join("disk.qcow2");
        std::fs::write(&disk, b"user work").expect("test fixture");
        assert!(install_disk(&source, &cfg).is_err());
        std::fs::remove_file(&source).expect("the library image goes");
        assert_eq!(std::fs::read(&disk).expect("test fixture"), b"user work");
        assert!(QemuDriver.check_install_with(&cfg).is_err());
        let missing = install_disk(Path::new("/nonexistent/ce.qcow2"), &cfg).expect_err("missing");
        assert!(format!("{missing:#}").contains("not found"));
    }

    #[test]
    fn target_for_host_known_arch() {
        let t = QemuDriver::new().target_for_host();
        assert!(matches!(t, "qemu-x86_64" | "qemu-aarch64"), "got: {t}");
    }

    #[test]
    fn which_on_path_finds_sh_and_misses_garbage() {
        assert!(which_on_path("sh").is_some(), "sh should be on PATH");
        assert!(which_on_path("definitely-not-a-real-binary-xyzzy").is_none());
    }

    #[test]
    fn forwards_go_to_the_agents_own_loopback_ports_only() {
        let argv = qemu_argv(
            Path::new("/data/disk.qcow2"),
            ports(7088, 7089, 7022),
            ResourceSpec::default(),
            Path::new("/run/deputyos-ce/qmp.sock"),
            Path::new("/run/deputyos-ce/qga.sock"),
            tuned(),
        )
        .expect("argv ok");
        assert!(
            argv.iter()
                .any(|a| a == "user,id=net0,hostfwd=tcp:127.0.0.1:7088-:8088,hostfwd=tcp:127.0.0.1:7089-:8089,hostfwd=tcp:127.0.0.1:7022-:22"),
            "netdev forwards the agent's pages, the App proxy and SSH: {argv:?}"
        );
        assert_eq!(
            netdev_forwards(ports(1, 2, 0)),
            "user,id=net0,hostfwd=tcp:127.0.0.1:1-:8088,hostfwd=tcp:127.0.0.1:2-:8089"
        );
        assert!(
            !argv.iter().any(|a| a.contains("format=raw")),
            "no extra drives"
        );
    }

    #[test]
    fn qemu_argv_applies_resources_balloon_qmp_and_guest_agent() {
        let resources = ResourceSpec {
            vcpus: 4,
            memory_min_mib: 768,
            memory_max_mib: 6144,
            auto_balloon: true,
        };
        let argv = qemu_argv(
            Path::new("/data/disk.qcow2"),
            ports(8088, 8089, 0),
            resources,
            Path::new("/run/instance/qmp.sock"),
            Path::new("/run/instance/qga.sock"),
            tuned(),
        )
        .expect("argv");
        assert!(argv
            .windows(2)
            .any(|pair| pair == ["-smp", "cpus=4,sockets=1,cores=4,threads=1"]));
        assert!(argv.windows(2).any(|pair| pair == ["-m", "6144"]));
        assert!(argv
            .iter()
            .any(|arg| arg == "unix:/run/instance/qmp.sock,server=on,wait=off"));
        assert!(argv
            .iter()
            .any(|arg| arg == "socket,path=/run/instance/qga.sock,server=on,wait=off,id=qga0"));
        assert!(argv
            .iter()
            .any(|arg| arg.starts_with("virtio-balloon-pci,id=balloon0")));
        assert!(argv
            .iter()
            .any(|arg| arg == "virtserialport,chardev=qga0,name=org.qemu.guest_agent.0"));
    }

    #[cfg(unix)]
    #[test]
    fn the_runtime_folder_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let run = dir.path().join("run").join("agent");
        std::fs::create_dir_all(&run).expect("run");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o775)).expect("chmod");
        create_private_dir(&run).expect("private");
        let mode = std::fs::metadata(&run).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn an_agent_with_no_pid_file_is_stopped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = InstanceConfig {
            data_dir: dir.path().join("data"),
            cache_dir: dir.path().join("cache"),
            runtime_dir: dir.path().join("run"),
            wizard_port: 1,
            gateway_port: 2,
            ssh_port: 0,
            resources: ResourceSpec::default(),
        };
        assert!(matches!(
            QemuDriver.status_with(&cfg).expect("status"),
            VmStatus::Stopped
        ));
        // A stale PID (not our QEMU) is cleaned up and still stopped.
        std::fs::create_dir_all(&cfg.runtime_dir).expect("run");
        std::fs::write(pid_file_for(&cfg), std::process::id().to_string()).expect("pid");
        assert!(matches!(
            QemuDriver.status_with(&cfg).expect("status"),
            VmStatus::Stopped
        ));
        assert!(!pid_file_for(&cfg).exists());
        QemuDriver
            .stop_with(&cfg)
            .expect("stopping a stopped agent is fine");
    }
}
