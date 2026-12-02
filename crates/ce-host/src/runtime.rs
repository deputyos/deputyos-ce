// SPDX-License-Identifier: Apache-2.0
//! Looking after agents: create, start, stop, delete, status, and signed-in
//! addresses for their pages.
//!
//! [`InstanceOps`] holds this host's [`Driver`] and the image library; the
//! registry is read from disk on every call (a small file), and changes to
//! it are serialized across processes with a lock file, so two commands
//! never hand out the same ports or delete what the other is starting.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::agent_chat::AgentChat;
use crate::config;
use crate::driver::{current_driver, Driver, DriverCapabilities, VmStatus};
use crate::grant::LaunchGrant;
use crate::image_state::InstalledImage;
use crate::instance::{Instance, InstanceConfig, Registry, ResourceSpec};
use crate::library::{Library, LibraryImage};

/// An agent with what its disk was made from and whether it runs.
#[derive(Debug, Clone, Serialize)]
pub struct InstanceDetails {
    #[serde(flatten)]
    pub instance: Instance,
    pub state: &'static str,
    pub installed_image: Option<InstalledImage>,
    /// Its pages on this computer.
    pub url: String,
}

/// What a new agent is made from and given.
#[derive(Debug, Clone, Default)]
pub struct CreateRequest {
    pub name: String,
    /// `hermes`, `openclaw`, `zeroclaw`.
    pub profile: Option<String>,
    /// A library image (its sha256, the start of it, or its image id).
    pub image: Option<String>,
    pub vcpus: Option<u16>,
    pub memory_mib: Option<u64>,
}

/// Something has to happen first (import an image, start the agent, …).
/// The command line exits with code 5 for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Precondition(pub String);

impl std::fmt::Display for Precondition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Precondition {}

fn precondition<T>(message: impl Into<String>) -> Result<T> {
    Err(anyhow::Error::new(Precondition(message.into())))
}

/// Agent lifecycle on this computer.
pub struct InstanceOps {
    driver: Arc<dyn Driver>,
    library: Library,
}

impl InstanceOps {
    /// This host's driver and the library in the data folder.
    pub fn new() -> Self {
        Self::with(current_driver(), Library::open())
    }

    pub fn with(driver: Box<dyn Driver>, library: Library) -> Self {
        Self {
            driver: Arc::from(driver),
            library,
        }
    }

    /// The image target this computer runs (`qemu-x86_64`, …).
    pub fn target(&self) -> &'static str {
        self.driver.target_for_host()
    }

    pub fn driver(&self) -> &dyn Driver {
        self.driver.as_ref()
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn capabilities(&self) -> DriverCapabilities {
        self.driver.capabilities()
    }

    pub fn list(&self) -> Result<Vec<Instance>> {
        Ok(Registry::load()?.instances)
    }

    /// Every agent, with its state.
    pub fn list_details(&self) -> Result<Vec<InstanceDetails>> {
        self.list()?
            .into_iter()
            .map(|instance| self.details_of(instance))
            .collect()
    }

    /// One agent, with its state.
    pub fn details(&self, selector: &str) -> Result<InstanceDetails> {
        self.details_of(self.instance(selector)?)
    }

    fn details_of(&self, instance: Instance) -> Result<InstanceDetails> {
        let cfg = InstanceConfig::from_instance(&instance);
        let installed_image = InstalledImage::load(&cfg.data_dir)?;
        let state = self
            .driver
            .status_with(&cfg)
            .map(|s| s.as_str())
            .unwrap_or("unknown");
        Ok(InstanceDetails {
            url: cfg.wizard_url(),
            instance,
            state,
            installed_image,
        })
    }

    /// The agent with this name or id.
    pub fn instance(&self, selector: &str) -> Result<Instance> {
        let reg = Registry::load()?;
        Ok(crate::target::find_local(&reg.instances, selector)?.clone())
    }

    /// The library image a new agent would be made from.
    pub fn image_for(&self, profile: Option<&str>, image: Option<&str>) -> Result<LibraryImage> {
        let target = self.target();
        if let Some(selector) = image {
            let found = self.library.select(selector)?;
            if found.target != target {
                bail!(
                    "image {} is for {}, and this computer runs {target} images",
                    &found.sha256[..12],
                    found.target
                );
            }
            if let Some(p) = profile.filter(|p| *p != found.profile) {
                bail!(
                    "image {} is a {} image, not {p}",
                    &found.sha256[..12],
                    found.profile
                );
            }
            return Ok(found);
        }
        if let Some(found) = self.library.newest(target, profile)? {
            return Ok(found);
        }
        let here: Vec<LibraryImage> = self
            .library
            .images()?
            .into_iter()
            .filter(|i| i.target == target)
            .collect();
        match profile {
            None if !here.is_empty() => precondition(format!(
                "Choose the kind of agent with --profile: {}",
                distinct_profiles(&here).join(", ")
            )),
            Some(p) => precondition(format!(
                "There is no {p} image for this computer ({target}) yet. Build one \
                 (scripts/build-image.sh) or get one, then: deputyos-ce image import <folder>"
            )),
            None => precondition(format!(
                "There are no images for this computer ({target}) yet. Build one \
                 (scripts/build-image.sh) or get one, then: deputyos-ce image import <folder>"
            )),
        }
    }

    /// Make a new agent: register it and give it its own copy of the image.
    /// A failed copy leaves nothing behind.
    pub fn create(&self, request: &CreateRequest) -> Result<Instance> {
        let image = self.image_for(request.profile.as_deref(), request.image.as_deref())?;
        self.driver.check_prereq()?;
        let resources = ResourceSpec::sized(
            request.vcpus.unwrap_or(2),
            request
                .memory_mib
                .unwrap_or_else(|| crate::profiles::default_memory_mib(&image.profile)),
        );
        let instance = {
            let _operation = registry_operation_lock()?;
            let mut reg = Registry::load()?;
            let instance = reg.create_instance(
                &request.name,
                self.target(),
                Some(image.profile.clone()),
                Some(image.sha256.clone()),
                resources,
            )?;
            reg.upsert(instance.clone());
            reg.save()?;
            instance
        };
        if let Err(error) = self.install(&instance, &image) {
            let _ = self.forget(&instance);
            return Err(error);
        }
        Ok(instance)
    }

    fn install(&self, instance: &Instance, image: &LibraryImage) -> Result<()> {
        let cfg = InstanceConfig::from_instance(instance);
        self.driver.check_install_with(&cfg)?;
        self.driver
            .install_image_with(&self.library.image_path(image), &cfg)?;
        InstalledImage {
            image_id: image.image_id.clone(),
            profile: image.profile.clone(),
            channel: image.channel.clone(),
            sha256: image.sha256.clone(),
            installed_at: crate::instance::now_unix(),
            trust: Some(image.trust),
            source: Some(image.source.clone()),
        }
        .save(&cfg.data_dir)
    }

    /// Remove a stopped agent's folders, host registration and record.
    fn forget(&self, instance: &Instance) -> Result<()> {
        let cfg = InstanceConfig::from_instance(instance);
        self.driver.remove_with(&cfg)?;
        let instance_dir = cfg.data_dir.parent().map(std::path::Path::to_path_buf);
        for path in [&instance.cache_dir, &cfg.data_dir, &instance.runtime_dir]
            .into_iter()
            .chain(instance_dir.as_ref())
        {
            match std::fs::remove_dir_all(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
            }
        }
        let _operation = registry_operation_lock()?;
        let mut reg = Registry::load()?;
        reg.remove(&instance.id);
        reg.save()
    }

    /// Delete an agent and everything in it. A running agent is stopped
    /// first; one still shutting down is left alone.
    pub fn delete(&self, selector: &str) -> Result<Instance> {
        let instance = self.instance(selector)?;
        let cfg = InstanceConfig::from_instance(&instance);
        self.driver
            .stop_with(&cfg)
            .context("stopping the agent before deleting it")?;
        if !matches!(self.driver.status_with(&cfg)?, VmStatus::Stopped) {
            bail!("the agent is still shutting down; try again once it has stopped");
        }
        self.forget(&instance)?;
        Ok(instance)
    }

    /// Start an agent (running already is fine). Returns its pages' address.
    pub fn start(&self, selector: &str) -> Result<String> {
        let id = self.instance(selector)?.id;
        {
            let _operation = registry_operation_lock()?;
            self.reassign_busy_ports(&id)?;
        }
        let cfg = self.cfg_for(&id)?;
        self.driver.start_with(&cfg).context("starting the agent")?;
        self.set_status(&id, "running");
        Ok(cfg.wizard_url())
    }

    /// Wait until the agent's pages answer (or it stops, or time runs out).
    pub fn wait_ready(&self, selector: &str) -> Result<String> {
        let cfg = self.cfg_for(&self.instance(selector)?.id)?;
        wait_ready(self.driver.as_ref(), &cfg)?;
        Ok(cfg.wizard_url())
    }

    /// Shut an agent down (stopped already is fine).
    pub fn stop(&self, selector: &str) -> Result<()> {
        let id = self.instance(selector)?.id;
        let cfg = self.cfg_for(&id)?;
        self.driver.stop_with(&cfg).context("stopping the agent")?;
        self.set_status(&id, "stopped");
        Ok(())
    }

    pub fn status(&self, selector: &str) -> Result<VmStatus> {
        let cfg = self.cfg_for(&self.instance(selector)?.id)?;
        self.driver.status_with(&cfg)
    }

    /// Whether the agent's pages answer right now.
    pub fn healthy(&self, selector: &str) -> Result<bool> {
        let cfg = self.cfg_for(&self.instance(selector)?.id)?;
        Ok(health_ok(&cfg.wizard_probe_url()))
    }

    /// The agent's network counters, when it can say.
    pub fn net_usage(&self, selector: &str) -> Result<Option<crate::netstat::Counters>> {
        let cfg = self.cfg_for(&self.instance(selector)?.id)?;
        self.driver.guest_net_usage_with(&cfg)
    }

    /// A signed-in address for the agent's pages (setup and chat): waits
    /// for them to answer, then writes a fresh one-time grant into the agent.
    pub fn signed_url(&self, selector: &str) -> Result<String> {
        signed_url_with(self.driver.as_ref(), selector)
    }

    /// A signed-in client for the agent's chat and settings. Each sign-in
    /// writes a fresh grant.
    pub fn chat(&self, selector: &str) -> Result<AgentChat> {
        let instance = self.instance(selector)?;
        let id = instance.id.clone();
        let cfg = InstanceConfig::from_instance(&instance);
        if matches!(self.driver.status_with(&cfg)?, VmStatus::Stopped) {
            return precondition(format!(
                "{} is not running. Start it first: deputyos-ce agent start {}",
                instance.name,
                quote_name(&instance.name)
            ));
        }
        let driver = self.driver.clone();
        Ok(AgentChat::new(Box::new(move || {
            signed_url_with(driver.as_ref(), &id)
        })))
    }

    fn cfg_for(&self, id: &str) -> Result<InstanceConfig> {
        Ok(InstanceConfig::from_instance(&self.instance(id)?))
    }

    /// A stopped agent's ports may have been taken by another program since
    /// it last ran: move it to free ones rather than failing to start.
    fn reassign_busy_ports(&self, id: &str) -> Result<()> {
        let cfg = self.cfg_for(id)?;
        let busy = |port: u16| !crate::instance::port_available(port);
        if !matches!(self.driver.status_with(&cfg)?, VmStatus::Stopped)
            || (!busy(cfg.wizard_port) && !busy(cfg.gateway_port) && !busy(cfg.ssh_port))
        {
            return Ok(());
        }
        let mut registry = Registry::load()?;
        let exclude: Vec<u16> = registry
            .instances
            .iter()
            .flat_map(|i| [i.wizard_port, i.gateway_port, i.ssh_port])
            .collect();
        let instance = registry
            .get_mut(id)
            .ok_or_else(|| anyhow!("no agent {id}"))?;
        let ports = crate::instance::allocate_ports(3, &exclude)
            .ok_or_else(|| anyhow!("no free loopback ports for this agent"))?;
        if busy(instance.wizard_port) {
            instance.wizard_port = ports[0];
        }
        if busy(instance.gateway_port) {
            instance.gateway_port = ports[1];
        }
        if busy(instance.ssh_port) {
            instance.ssh_port = ports[2];
        }
        registry.save()
    }

    /// Remember the last state seen. Best effort.
    fn set_status(&self, id: &str, status: &str) {
        let Ok(_operation) = registry_operation_lock() else {
            return;
        };
        if let Ok(mut reg) = Registry::load() {
            if let Some(inst) = reg.get_mut(id) {
                inst.last_status = Some(status.to_string());
                let _ = reg.save();
            }
        }
    }
}

impl Default for InstanceOps {
    fn default() -> Self {
        Self::new()
    }
}

/// [`InstanceOps::signed_url`], reading the agent's current ports.
fn signed_url_with(driver: &dyn Driver, selector: &str) -> Result<String> {
    let reg = Registry::load()?;
    let instance = crate::target::find_local(&reg.instances, selector)?;
    let cfg = InstanceConfig::from_instance(instance);
    if matches!(driver.status_with(&cfg)?, VmStatus::Stopped) {
        return precondition(format!(
            "{} is not running. Start it first: deputyos-ce agent start {}",
            instance.name,
            quote_name(&instance.name)
        ));
    }
    authenticated_url(driver, &cfg, &format!("{}/", cfg.wizard_url()))
}

fn distinct_profiles(images: &[LibraryImage]) -> Vec<String> {
    let mut profiles: Vec<String> = images.iter().map(|i| i.profile.clone()).collect();
    profiles.sort();
    profiles.dedup();
    profiles
}

/// A name as it would be typed in a shell.
fn quote_name(name: &str) -> String {
    if name.contains(' ') {
        format!("\"{name}\"")
    } else {
        name.to_string()
    }
}

/// Serializes registry changes across processes.
fn registry_operation_lock() -> Result<std::fs::File> {
    let directory = config::data_dir();
    std::fs::create_dir_all(&directory)
        .with_context(|| format!("creating {}", directory.display()))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("instances.lock"))?;
    file.lock().context("locking the agent registry")?;
    Ok(file)
}

fn http() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .redirects(0)
        .build()
}

/// Whether the agent's pages answer `/healthz`.
fn health_ok(base: &str) -> bool {
    http()
        .get(&format!("{}/healthz", base.trim_end_matches('/')))
        .call()
        .is_ok_and(|r| r.status() == 200)
}

/// Wait for the agent's pages to answer.
pub fn wait_ready(driver: &dyn Driver, cfg: &InstanceConfig) -> Result<()> {
    let deadline = Instant::now() + config::boot_timeout();
    loop {
        if matches!(driver.status_with(cfg)?, VmStatus::Stopped) {
            bail!(
                "the agent stopped before its pages answered; see {}",
                cfg.cache_dir.join("qemu.log").display()
            );
        }
        if health_ok(&cfg.wizard_probe_url()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "the agent's pages are not answering yet; it may still be starting. Try again \
                 in a minute (DEPUTYOS_CE_BOOT_TIMEOUT_SECS waits longer)."
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Wait for the agent's pages, write a fresh grant into it, and return
/// `target` signed in.
pub fn authenticated_url(
    driver: &dyn Driver,
    cfg: &InstanceConfig,
    target: &str,
) -> Result<String> {
    wait_ready(driver, cfg)?;
    let deadline = Instant::now() + config::boot_timeout();
    loop {
        let grant = LaunchGrant::mint()?;
        match driver.write_launch_grant_with(cfg, &grant) {
            Ok(()) => return Ok(grant.signed_url(target)),
            // The guest agent can come up a moment after the pages do.
            Err(error) if Instant::now() >= deadline => {
                return Err(error).context("could not sign in to the agent")
            }
            Err(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnvGuard;
    use crate::driver::VmHandle;
    use std::path::Path;
    use std::sync::Mutex;

    /// A driver that "runs" agents in memory and records grants.
    #[derive(Clone, Default)]
    struct FakeDriver {
        running: Arc<Mutex<Vec<std::path::PathBuf>>>,
        grants: Arc<Mutex<Vec<LaunchGrant>>>,
        removed: Arc<Mutex<usize>>,
    }

    impl Driver for FakeDriver {
        fn check_prereq(&self) -> Result<()> {
            Ok(())
        }
        fn target_for_host(&self) -> &'static str {
            "qemu-x86_64"
        }
        fn install_image_with(&self, image: &Path, cfg: &InstanceConfig) -> Result<()> {
            std::fs::create_dir_all(&cfg.data_dir)?;
            std::fs::copy(image, cfg.data_dir.join("disk.qcow2"))?;
            Ok(())
        }
        fn start_with(&self, cfg: &InstanceConfig) -> Result<VmHandle> {
            self.running
                .lock()
                .expect("lock")
                .push(cfg.runtime_dir.clone());
            Ok(VmHandle { id: "1".into() })
        }
        fn stop_with(&self, cfg: &InstanceConfig) -> Result<()> {
            self.running
                .lock()
                .expect("lock")
                .retain(|p| p != &cfg.runtime_dir);
            Ok(())
        }
        fn status_with(&self, cfg: &InstanceConfig) -> Result<VmStatus> {
            Ok(
                if self
                    .running
                    .lock()
                    .expect("lock")
                    .contains(&cfg.runtime_dir)
                {
                    VmStatus::Running {
                        handle: VmHandle { id: "1".into() },
                        urls: vec![],
                    }
                } else {
                    VmStatus::Stopped
                },
            )
        }
        fn remove_with(&self, _cfg: &InstanceConfig) -> Result<()> {
            *self.removed.lock().expect("lock") += 1;
            Ok(())
        }
        fn write_launch_grant_with(&self, _: &InstanceConfig, grant: &LaunchGrant) -> Result<()> {
            // Other commands must not be locked out while signing in.
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(config::data_dir().join("instances.lock"))?;
            lock.try_lock()
                .map_err(|e| anyhow!("registry locked while signing in: {e:?}"))?;
            self.grants.lock().expect("lock").push(grant.clone());
            Ok(())
        }
    }

    struct Env {
        _env: EnvGuard,
        _dir: tempfile::TempDir,
        dir: std::path::PathBuf,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        let env = EnvGuard::set(&[
            (config::DATA_DIR_VAR, Some(path.join("data").as_os_str())),
            (config::RUNTIME_DIR_VAR, Some(path.join("run").as_os_str())),
            (config::BOOT_TIMEOUT_VAR, Some(std::ffi::OsStr::new("0"))),
        ]);
        Env {
            _env: env,
            _dir: dir,
            dir: path,
        }
    }

    fn import(ops: &InstanceOps, dir: &Path, profile: &str, bytes: &[u8]) -> LibraryImage {
        let file = dir.join(format!("ce-qemu-x86_64-{profile}.qcow2"));
        std::fs::write(&file, bytes).expect("image");
        let options = crate::library::ImportOptions {
            trust: crate::library::ImportTrust {
                trust_unverified: true,
                ..Default::default()
            },
            profile: None,
            target: "qemu-x86_64".into(),
        };
        ops.library()
            .import(file.to_str().expect("utf8"), &options, None)
            .expect("import")
            .images
            .remove(0)
            .image
    }

    fn ops(driver: FakeDriver) -> InstanceOps {
        InstanceOps::with(Box::new(driver), Library::open())
    }

    #[test]
    fn create_needs_an_image_and_copies_it_with_its_provenance() {
        let env = env();
        let driver = FakeDriver::default();
        let ops = ops(driver.clone());
        let error = ops
            .create(&CreateRequest {
                name: "notes".into(),
                ..CreateRequest::default()
            })
            .expect_err("no images");
        assert!(error.downcast_ref::<Precondition>().is_some(), "{error:#}");
        assert!(format!("{error:#}").contains("image import"));

        import(&ops, &env.dir, "zeroclaw", b"zero");
        import(&ops, &env.dir, "hermes", b"herm");
        let ambiguous = ops
            .create(&CreateRequest {
                name: "notes".into(),
                ..CreateRequest::default()
            })
            .expect_err("which profile");
        assert!(format!("{ambiguous:#}").contains("hermes, zeroclaw"));

        let created = ops
            .create(&CreateRequest {
                name: "notes".into(),
                profile: Some("zeroclaw".into()),
                ..CreateRequest::default()
            })
            .expect("create");
        assert_eq!(created.resources.memory_max_mib, 2048);
        let details = ops.details("notes").expect("details");
        assert_eq!(details.state, "stopped");
        let installed = details.installed_image.expect("provenance");
        assert_eq!(installed.trust, Some(crate::library::Trust::Unverified));
        assert_eq!(installed.profile, "zeroclaw");
        let disk = InstanceConfig::from_instance(&created)
            .data_dir
            .join("disk.qcow2");
        assert_eq!(std::fs::read(disk).expect("disk"), b"zero");

        assert!(ops
            .create(&CreateRequest {
                name: "Notes".into(),
                profile: Some("hermes".into()),
                ..CreateRequest::default()
            })
            .is_err());
        assert_eq!(ops.list().expect("list").len(), 1);

        // By image, with its own size.
        let hermes = ops
            .library()
            .newest("qemu-x86_64", Some("hermes"))
            .expect("h")
            .expect("h");
        let second = ops
            .create(&CreateRequest {
                name: "research".into(),
                image: Some(hermes.sha256[..10].to_string()),
                vcpus: Some(4),
                memory_mib: Some(6144),
                ..CreateRequest::default()
            })
            .expect("by image");
        assert_eq!(second.profile.as_deref(), Some("hermes"));
        assert_eq!(second.resources.vcpus, 4);
        assert!(ops
            .create(&CreateRequest {
                name: "x".into(),
                image: Some(hermes.sha256.clone()),
                profile: Some("zeroclaw".into()),
                ..CreateRequest::default()
            })
            .is_err());
    }

    #[test]
    fn start_signs_in_without_locking_out_other_commands_and_delete_cleans_up() {
        let env = env();
        let driver = FakeDriver::default();
        let ops = ops(driver.clone());
        import(&ops, &env.dir, "zeroclaw", b"zero");
        let created = ops
            .create(&CreateRequest {
                name: "notes".into(),
                ..CreateRequest::default()
            })
            .expect("create");

        // Not running: signing in says to start it.
        let error = ops.signed_url("notes").expect_err("stopped");
        assert!(error.downcast_ref::<Precondition>().is_some());

        let server = httpmock::MockServer::start();
        let ready = server.mock(|when, then| {
            when.path("/healthz");
            then.status(200).body("ok");
        });
        ops.start("notes").expect("start");
        // Running agents keep their ports; point this one at the stand-in.
        let mut reg = Registry::load().expect("registry");
        reg.instances[0].wizard_port = server.port();
        reg.save().expect("port");
        assert_eq!(
            ops.start("notes").expect("start again"),
            format!("http://localhost:{}", server.port())
        );
        let signed = ops.signed_url(&created.id).expect("signed");
        let grants = driver.grants.lock().expect("lock").clone();
        assert_eq!(grants.len(), 1);
        assert_eq!(
            signed,
            format!(
                "http://localhost:{}/?token={}",
                server.port(),
                grants[0].token
            )
        );
        assert!(ops.healthy("notes").expect("health"));
        ready.assert_hits(2);
        assert_eq!(ops.details("notes").expect("d").state, "running");

        let deleted = ops.delete("notes").expect("delete");
        assert_eq!(deleted.id, created.id);
        assert!(ops.list().expect("list").is_empty());
        assert_eq!(*driver.removed.lock().expect("lock"), 1);
        let instance_dir = env.dir.join("data/instances").join(&created.id);
        assert!(!instance_dir.exists(), "{}", instance_dir.display());
        let missing = ops.delete("notes").expect_err("gone");
        assert!(missing
            .chain()
            .any(|c| c.downcast_ref::<crate::target::TargetError>().is_some()));
    }

    #[test]
    fn pages_that_never_answer_are_reported() {
        let env = env();
        let driver = FakeDriver::default();
        let ops = ops(driver.clone());
        import(&ops, &env.dir, "zeroclaw", b"zero");
        ops.create(&CreateRequest {
            name: "notes".into(),
            ..CreateRequest::default()
        })
        .expect("create");
        ops.start("notes").expect("start");
        let error = ops.wait_ready("notes").expect_err("not answering");
        assert!(format!("{error:#}").contains("not answering"), "{error:#}");
        assert!(driver.grants.lock().expect("lock").is_empty());
    }

    #[test]
    fn busy_ports_are_moved_before_a_start() {
        let env = env();
        let ops = ops(FakeDriver::default());
        import(&ops, &env.dir, "zeroclaw", b"zero");
        let created = ops
            .create(&CreateRequest {
                name: "notes".into(),
                ..CreateRequest::default()
            })
            .expect("create");
        let squatter =
            std::net::TcpListener::bind(("127.0.0.1", created.wizard_port)).expect("take the port");
        ops.start("notes").expect("start");
        let moved = ops.instance("notes").expect("instance");
        assert_ne!(moved.wizard_port, created.wizard_port);
        assert_eq!(moved.gateway_port, created.gateway_port);
        drop(squatter);
    }

    #[test]
    fn instance_ops_target_matches_current_driver() {
        let t = InstanceOps::new().target();
        assert!(
            matches!(t, "qemu-x86_64" | "qemu-aarch64" | "wsl2" | "unsupported"),
            "unexpected target: {t}"
        );
    }
}
