// SPDX-License-Identifier: Apache-2.0
//! The agents on this computer: a small registry (`instances.json` in the
//! data folder) and the per-agent settings a driver needs to run one.
//!
//! Each agent has its own id, loopback ports and folders, so several can run
//! at once without sharing a disk, a PID file or a port.

use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config;

/// How much of this computer an agent may use. The guest boots with
/// `memory_max_mib`; QEMU's balloon lets it give memory back down to
/// `memory_min_mib`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResourceSpec {
    pub vcpus: u16,
    pub memory_min_mib: u64,
    pub memory_max_mib: u64,
    pub auto_balloon: bool,
}

impl Default for ResourceSpec {
    fn default() -> Self {
        Self {
            vcpus: 2,
            memory_min_mib: 1024,
            memory_max_mib: 4096,
            auto_balloon: true,
        }
    }
}

impl ResourceSpec {
    /// `vcpus` processors and up to `memory_mib` of memory.
    pub fn sized(vcpus: u16, memory_mib: u64) -> Self {
        Self {
            vcpus,
            memory_min_mib: 1024.min(memory_mib),
            memory_max_mib: memory_mib,
            auto_balloon: true,
        }
    }

    pub fn validate(self) -> Result<Self> {
        if self.vcpus == 0 {
            anyhow::bail!("an agent needs at least 1 processor");
        }
        if self.memory_min_mib < 256 {
            anyhow::bail!("an agent needs at least 256 MiB of memory");
        }
        if self.memory_max_mib < self.memory_min_mib {
            anyhow::bail!("maximum memory must be at least the minimum memory");
        }
        Ok(self)
    }
}

/// One agent. Stored in [`Registry`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instance {
    /// uuid v4.
    pub id: String,
    /// The name people use; unique on this computer.
    pub name: String,
    /// The image target it runs (`qemu-x86_64`, `qemu-aarch64`, `wsl2`).
    pub target: String,
    /// `hermes`, `openclaw`, `zeroclaw`, …
    pub profile: Option<String>,
    /// The library image its disk was made from.
    #[serde(default)]
    pub image_sha256: Option<String>,
    /// This computer's port for the agent's own pages (guest :8088).
    pub wizard_port: u16,
    /// This computer's port for the platform's own web UI, through the
    /// agent's signed-in App proxy (guest :8089).
    pub gateway_port: u16,
    /// This computer's port for the agent's SSH server (guest :22).
    #[serde(default)]
    pub ssh_port: u16,
    /// Logs and other disposable files.
    pub cache_dir: PathBuf,
    /// PID file and control sockets.
    pub runtime_dir: PathBuf,
    /// Unix seconds.
    pub created_at: u64,
    /// `running` / `stopped`, as last seen.
    pub last_status: Option<String>,
    #[serde(default)]
    pub resources: ResourceSpec,
}

/// The registry file: one `instances` array. No file means no agents yet.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Registry {
    pub instances: Vec<Instance>,
}

impl Registry {
    fn path() -> PathBuf {
        config::data_dir().join("instances.json")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
        }
    }

    /// Save atomically (temporary file + rename).
    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(self).context("serializing the registry")?;
        std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .with_context(|| format!("renaming {} -> {}", tmp.display(), path.display()))?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Instance> {
        self.instances.iter_mut().find(|i| i.id == id)
    }

    /// Insert, or replace the instance with the same id.
    pub fn upsert(&mut self, inst: Instance) {
        if let Some(existing) = self.instances.iter_mut().find(|i| i.id == inst.id) {
            *existing = inst;
        } else {
            self.instances.push(inst);
        }
    }

    /// Remove by id; whether one was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.instances.len();
        self.instances.retain(|i| i.id != id);
        self.instances.len() != before
    }

    /// Whether another agent already has `name`.
    pub fn name_taken(&self, name: &str, except_id: Option<&str>) -> bool {
        self.instances
            .iter()
            .any(|i| i.name.eq_ignore_ascii_case(name) && Some(i.id.as_str()) != except_id)
    }

    /// A new agent record with free ports and its own folders. Not inserted:
    /// the caller upserts it once it is ready.
    pub fn create_instance(
        &self,
        name: &str,
        target: &str,
        profile: Option<String>,
        image_sha256: Option<String>,
        resources: ResourceSpec,
    ) -> Result<Instance> {
        validate_name(name)?;
        if self.name_taken(name, None) {
            anyhow::bail!("there is already an agent named {name:?}");
        }
        let exclude: Vec<u16> = self
            .instances
            .iter()
            .flat_map(|i| [i.wizard_port, i.gateway_port, i.ssh_port])
            .collect();
        let ports = allocate_ports(3, &exclude)
            .ok_or_else(|| anyhow::anyhow!("no free loopback ports for {name:?}"))?;
        let id = new_id();
        let base = config::data_dir().join("instances").join(&id);
        let runtime_dir = config::runtime_dir().join("instances").join(&id);
        Ok(Instance {
            id,
            name: name.to_string(),
            target: target.to_string(),
            profile,
            image_sha256,
            wizard_port: ports[0],
            gateway_port: ports[1],
            ssh_port: ports[2],
            cache_dir: base.join("cache"),
            runtime_dir,
            created_at: now_unix(),
            last_status: None,
            resources: resources.validate()?,
        })
    }
}

/// Names are what people type: letters, digits, spaces, `-`, `_` and `.`,
/// up to 64 characters, not starting with `-` (it would read as an option).
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.trim().is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'));
    if !ok {
        anyhow::bail!(
            "{name:?} can't be an agent's name: use letters, digits, spaces, '-', '_' or '.' \
             (up to 64, not starting with '-')"
        );
    }
    Ok(())
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// What a driver needs to run one agent.
#[derive(Debug, Clone)]
pub struct InstanceConfig {
    /// The agent's disk and other durable state.
    pub data_dir: PathBuf,
    pub wizard_port: u16,
    pub gateway_port: u16,
    /// `0` = no SSH forward.
    pub ssh_port: u16,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub resources: ResourceSpec,
}

impl InstanceConfig {
    pub fn from_instance(i: &Instance) -> Self {
        Self {
            data_dir: i.cache_dir.with_file_name("data"),
            wizard_port: i.wizard_port,
            gateway_port: i.gateway_port,
            ssh_port: i.ssh_port,
            cache_dir: i.cache_dir.clone(),
            runtime_dir: i.runtime_dir.clone(),
            resources: i.resources,
        }
    }

    /// The agent's own pages on this computer.
    pub fn wizard_url(&self) -> String {
        format!("http://localhost:{}", self.wizard_port)
    }

    /// The same pages for this program's own requests. The forwards listen
    /// on IPv4 loopback; `localhost` can resolve to `::1` first, which
    /// Windows takes about two seconds to refuse.
    pub fn wizard_probe_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.wizard_port)
    }

    /// The agent's id, read back from its folder layout
    /// (`<data>/instances/<id>/cache`). Names its WSL distro and systemd
    /// scope. `None` for any other layout.
    pub fn instance_slug(&self) -> Option<String> {
        let id_dir = self.cache_dir.parent()?;
        let grandparent = id_dir.parent()?;
        if grandparent.file_name().and_then(|s| s.to_str()) != Some("instances") {
            return None;
        }
        let id = id_dir.file_name()?.to_str()?;
        (!id.is_empty()).then(|| id.to_string())
    }
}

/// The PID file in an agent's runtime folder.
pub const PID_FILENAME: &str = "qemu.pid";

/// `count` free loopback ports, none of them in `exclude`. (Another program
/// could take one before QEMU binds it; `start` moves an agent whose ports
/// are busy.)
pub fn allocate_ports(count: usize, exclude: &[u16]) -> Option<Vec<u16>> {
    let mut taken = exclude.to_vec();
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        let port = bind_ephemeral(&taken)?;
        taken.push(port);
        ports.push(port);
    }
    Some(ports)
}

/// Whether a loopback port is free to forward right now.
pub fn port_available(port: u16) -> bool {
    port != 0 && TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn bind_ephemeral(exclude: &[u16]) -> Option<u16> {
    for _ in 0..64 {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        drop(listener);
        if !exclude.contains(&port) {
            return Some(port);
        }
    }
    None
}

/// Unix seconds now.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnvGuard;

    fn inst(id: &str, name: &str) -> Instance {
        Instance {
            id: id.into(),
            name: name.into(),
            target: "qemu-x86_64".into(),
            profile: Some("zeroclaw".into()),
            image_sha256: None,
            wizard_port: 1,
            gateway_port: 2,
            ssh_port: 3,
            cache_dir: PathBuf::new(),
            runtime_dir: PathBuf::new(),
            created_at: 0,
            last_status: None,
            resources: ResourceSpec::default(),
        }
    }

    #[test]
    fn registry_round_trips_through_json() {
        let reg = Registry {
            instances: vec![inst("aaaa-1", "agent-1")],
        };
        let json = serde_json::to_string(&reg).expect("ser");
        let back: Registry = serde_json::from_str(&json).expect("de");
        assert_eq!(back.instances.len(), 1);
        assert_eq!(back.instances[0].name, "agent-1");
        assert_eq!(back.instances[0].wizard_port, 1);
    }

    #[test]
    fn upsert_replaces_by_id_and_appends_new() {
        let mut reg = Registry::default();
        reg.upsert(inst("id-1", "a"));
        reg.upsert(inst("id-1", "a-renamed"));
        assert_eq!(reg.instances.len(), 1);
        assert_eq!(reg.instances[0].name, "a-renamed");
        reg.upsert(inst("id-2", "b"));
        assert_eq!(reg.instances.len(), 2);
        assert!(reg.get("id-2").is_some());
        reg.get_mut("id-2").expect("b").name = "c".into();
        assert_eq!(reg.get("id-2").expect("c").name, "c");
    }

    #[test]
    fn remove_returns_true_only_when_present() {
        let mut reg = Registry::default();
        reg.upsert(inst("id-1", "a"));
        assert!(reg.remove("id-1"));
        assert!(!reg.remove("id-1"));
        assert!(reg.instances.is_empty());
    }

    #[test]
    fn names_are_unique_ignoring_case_and_sensible() {
        let mut reg = Registry::default();
        reg.upsert(inst("id-1", "Notes"));
        assert!(reg.name_taken("notes", None));
        assert!(!reg.name_taken("notes", Some("id-1")), "own id is allowed");
        assert!(!reg.name_taken("other", None));
        assert!(validate_name("my agent-1.0").is_ok());
        for bad in ["", "  ", "-rm", "a/b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn save_then_load_round_trips_and_missing_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[(config::DATA_DIR_VAR, Some(dir.path().as_os_str()))]);
        assert!(Registry::load().expect("empty").instances.is_empty());
        let mut reg = Registry::default();
        reg.upsert(inst("id-1", "a"));
        reg.save().expect("save");
        assert!(dir.path().join("instances.json").is_file());
        assert_eq!(Registry::load().expect("load").instances[0].id, "id-1");
    }

    #[test]
    fn new_agents_get_their_own_ports_and_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[
            (
                config::DATA_DIR_VAR,
                Some(dir.path().join("data").as_os_str()),
            ),
            (
                config::RUNTIME_DIR_VAR,
                Some(dir.path().join("run").as_os_str()),
            ),
        ]);
        let mut reg = Registry::default();
        let a = reg
            .create_instance("a", "qemu-x86_64", None, None, ResourceSpec::default())
            .expect("a");
        reg.upsert(a.clone());
        let b = reg
            .create_instance("b", "qemu-x86_64", None, None, ResourceSpec::default())
            .expect("b");
        let ports = [a.wizard_port, a.gateway_port, a.ssh_port];
        for p in [b.wizard_port, b.gateway_port, b.ssh_port] {
            assert!(!ports.contains(&p));
        }
        assert_ne!(a.cache_dir, b.cache_dir);
        assert!(a.runtime_dir.starts_with(dir.path().join("run")));
        let cfg = InstanceConfig::from_instance(&a);
        assert_eq!(cfg.instance_slug().as_deref(), Some(a.id.as_str()));
        assert_eq!(
            cfg.data_dir,
            dir.path().join("data/instances").join(&a.id).join("data")
        );
        assert!(reg
            .create_instance("A", "qemu-x86_64", None, None, ResourceSpec::default())
            .is_err());
        let zero = ResourceSpec {
            vcpus: 0,
            ..ResourceSpec::default()
        };
        assert!(reg
            .create_instance("z", "qemu-x86_64", None, None, zero)
            .is_err());
    }

    #[test]
    fn wizard_url_is_the_agents_own_port() {
        let cfg = InstanceConfig::from_instance(&Instance {
            wizard_port: 7088,
            ..inst("id", "a")
        });
        assert_eq!(cfg.wizard_url(), "http://localhost:7088");
        assert_eq!(cfg.wizard_probe_url(), "http://127.0.0.1:7088");
    }

    #[test]
    fn instance_slug_needs_the_instances_layout() {
        let mut cfg = InstanceConfig::from_instance(&inst("id", "a"));
        cfg.cache_dir = PathBuf::from("/data/instances/abc-123/cache");
        assert_eq!(cfg.instance_slug().as_deref(), Some("abc-123"));
        cfg.cache_dir = PathBuf::from("/data/cache");
        assert_eq!(cfg.instance_slug(), None);
        cfg.cache_dir = PathBuf::from("/data/instances/cache");
        assert_eq!(cfg.instance_slug(), None);
    }

    #[test]
    fn resources_are_sized_and_checked() {
        let small = ResourceSpec::sized(1, 512);
        assert_eq!(small.memory_min_mib, 512);
        assert!(small.validate().is_ok());
        assert!(ResourceSpec::sized(2, 128).validate().is_err());
        assert_eq!(ResourceSpec::sized(4, 8192).memory_min_mib, 1024);
    }

    #[test]
    fn allocated_ports_are_distinct_and_free() {
        let ports = allocate_ports(3, &[]).expect("ports");
        assert_eq!(ports.len(), 3);
        assert!(ports[0] != ports[1] && ports[1] != ports[2] && ports[0] != ports[2]);
        assert!(ports.iter().all(|p| port_available(*p)));
        let again = allocate_ports(2, &ports).expect("more");
        assert!(again.iter().all(|p| !ports.contains(p)));
        assert!(!port_available(0));
    }
}
