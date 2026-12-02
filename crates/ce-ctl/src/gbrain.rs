// SPDX-License-Identifier: Apache-2.0
//! GBrain (github.com/garrytan/gbrain, MIT): a long-term memory for Hermes
//! Agent and OpenClaw — Markdown pages, people, companies and facts the
//! agent searches before answering and adds to as it works.
//!
//! The image build installs it (bun at `/opt/bun/bin/bun`, GBrain's source
//! and dependencies at `/opt/gbrain`, both pinned and checked); nothing is
//! downloaded here. `deputyctl gbrain setup` turns it on for this agent:
//! it creates the brain (keyword-only and keyless: `init --pglite
//! --no-embedding`, so nothing is sent to an embedding provider) in the
//! platform's data folder (`$GBRAIN_HOME/.gbrain`, so local backups include
//! it), makes the token the platform uses, adds GBrain's "check the brain
//! first" instructions and starts `gbrain.service` on loopback.
//! `deputywizard` then offers it to the platform as the `gbrain` MCP server
//! ([`mcp_servers`]).
//!
//! The local database admits one process at a time, so one service
//! (`gbrain serve --http` on loopback, with a token) serves the platform,
//! and setup runs while it is stopped for a moment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};

pub const ID: &str = "gbrain";
/// GBrain's stable release of 6 November 2026 (the commit the image pins).
pub const VERSION: &str = "0.60.593.0";
pub const BUN_VERSION: &str = "1.4.4";
pub const PORT: u16 = 7880;
/// The MCP server name the platform knows it by, and its path on [`PORT`].
pub const MCP_NAME: &str = "gbrain";
pub const MCP_PATH: &str = "/mcp";
/// The service the image installs (and [`setup`] writes if it is missing).
pub const UNIT: &str = "gbrain.service";
/// The platforms (profile ids) it is wired into.
pub const PLATFORMS: &[&str] = &["hermes", "openclaw"];

/// Where the image puts bun and GBrain (relative to the filesystem root).
const BUN: &str = "opt/bun/bin/bun";
const CLI: &str = "opt/gbrain/src/cli.ts";
/// Root-only (it holds the token for the service).
const STATE_FILE: &str = "etc/deputyos/plugins.json";

/// GBrain never upgrades itself, installs no scheduled jobs, and Bun keeps
/// no cache outside the brain.
const ENV: &[(&str, &str)] = &[
    ("GBRAIN_SELF_UPGRADE_MODE", "off"),
    ("GBRAIN_NO_AUTOPILOT_INSTALL", "1"),
    ("GBRAIN_NO_REEMBED", "1"),
    ("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0"),
    ("DO_NOT_TRACK", "1"),
];

// ---------------------------------------------------------------------------
// State (`/etc/deputyos/plugins.json`, `{"gbrain": {...}}`)
// ---------------------------------------------------------------------------

/// GBrain's state on this agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginState {
    pub enabled: bool,
    /// Set up at this version (empty when never set up).
    #[serde(default)]
    pub version: String,
    /// Bearer token for its service, created on this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The last failure, for the owner to see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub type State = BTreeMap<String, PluginState>;

pub fn state_path(root: &Path) -> PathBuf {
    root.join(STATE_FILE)
}

pub fn read_state(root: &Path) -> State {
    std::fs::read(state_path(root))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn write_state(root: &Path, state: &State) -> Result<()> {
    let path = state_path(root);
    let dir = path.parent().context("state path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(".plugins.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

/// Update GBrain's state.
pub fn update_state(root: &Path, f: impl FnOnce(&mut PluginState)) -> Result<()> {
    let mut state = read_state(root);
    f(state.entry(ID.to_string()).or_default());
    write_state(root, &state)
}

/// An MCP server offered to the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub url: String,
    pub token: Option<String>,
}

/// GBrain's MCP server, when it is set up and `profile` can use it.
pub fn mcp_servers(root: &Path, profile: &str) -> Vec<McpServer> {
    if !PLATFORMS.contains(&profile) {
        return Vec::new();
    }
    let state = read_state(root);
    state
        .get(ID)
        .filter(|s| s.enabled && !s.version.is_empty())
        .map(|s| McpServer {
            name: MCP_NAME.to_string(),
            url: format!("http://127.0.0.1:{PORT}{MCP_PATH}"),
            token: s.token.clone(),
        })
        .into_iter()
        .collect()
}

/// MCP server names deputyOS manages in a platform's configuration (adds
/// while on, removes when off); every other entry is left alone.
pub fn mcp_names() -> Vec<&'static str> {
    vec![MCP_NAME]
}

// ---------------------------------------------------------------------------
// The agent it is set up in
// ---------------------------------------------------------------------------

pub struct Context {
    pub root: PathBuf,
    /// The platform (profile id), e.g. `hermes`.
    pub profile: String,
    /// The platform's data folder (backed up); `GBRAIN_HOME`.
    pub data_dir: PathBuf,
}

impl Context {
    /// This agent, from its active profile.
    pub fn active() -> Result<Self> {
        let (profile, manifest) = crate::profile::load_active()?;
        Ok(Self {
            root: PathBuf::from("/"),
            profile,
            data_dir: PathBuf::from(&manifest.paths.data_dir),
        })
    }

    fn bun(&self) -> PathBuf {
        self.root.join(BUN)
    }

    fn cli(&self) -> PathBuf {
        self.root.join(CLI)
    }

    /// Whether the image installed bun and GBrain.
    pub fn installed(&self) -> bool {
        self.bun().is_file() && self.cli().is_file()
    }

    fn unit_path(&self) -> PathBuf {
        self.root.join("etc/systemd/system").join(UNIT)
    }

    /// `gbrain <args>` as the agent, with this agent's brain.
    fn gbrain(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Result<String> {
        let bun = self.bun().to_string_lossy().into_owned();
        let cli = self.cli().to_string_lossy().into_owned();
        let mut argv = vec![bun.as_str(), cli.as_str()];
        argv.extend_from_slice(args);
        let home = self.data_dir.to_string_lossy().into_owned();
        let mut env = vec![("GBRAIN_HOME", home.as_str())];
        env.extend_from_slice(ENV);
        env.extend_from_slice(extra_env);
        run_as_agent(&argv, &env, Some(&self.data_dir))
    }
}

/// The service: loopback only, as the agent, writing only the brain.
pub fn service_unit(cx: &Context) -> String {
    let data = cx.data_dir.display();
    let env: String = ENV
        .iter()
        .map(|(k, v)| format!("Environment={k}={v}\n"))
        .collect();
    let bun = Path::new("/").join(BUN);
    let cli = Path::new("/").join(CLI);
    format!(
        "# Written by deputyctl gbrain setup.\n\
[Unit]\n\
Description=GBrain memory for this agent\n\
After=network.target\n\
\n\
[Service]\n\
Type=simple\n\
User=agent\n\
Group=agent\n\
Slice=deputyos-workloads.slice\n\
WorkingDirectory={data}\n\
Environment=HOME=/home/agent\n\
Environment=GBRAIN_HOME={data}\n\
{env}\
ExecStart={bun} {cli} serve --http --bind 127.0.0.1 --port {PORT} --surface starter --advertise verbs --suppress-bootstrap-token\n\
Restart=on-failure\n\
RestartSec=5\n\
# GBrain exits 143 when stopped: a clean stop, not a failure.\n\
SuccessExitStatus=143\n\
# Keyword search needs no network: only loopback, so nothing in the brain\n\
# can leave this machine through it.\n\
IPAddressDeny=any\n\
IPAddressAllow=localhost\n\
NoNewPrivileges=yes\n\
PrivateTmp=yes\n\
PrivateDevices=yes\n\
ProtectSystem=strict\n\
ProtectHome=read-only\n\
ReadWritePaths={data}\n\
ProtectKernelTunables=yes\n\
ProtectKernelModules=yes\n\
ProtectControlGroups=yes\n\
RestrictSUIDSGID=yes\n\
RestrictNamespaces=yes\n\
LockPersonality=yes\n\
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX\n\
MemoryMax=1G\n\
\n\
[Install]\n\
WantedBy=multi-user.target\n",
        bun = bun.display(),
        cli = cli.display(),
    )
}

/// The token from `gbrain auth create` output.
pub fn parse_token(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|word| {
        let hex = word.strip_prefix("gbrain_")?;
        (hex.len() >= 32 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| word.to_string())
    })
}

// ---------------------------------------------------------------------------
// setup / status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct SetupOpts {
    /// Start the service and wait for it (off inside an image build, where
    /// systemd isn't running: the unit is only enabled).
    pub start: bool,
}

/// What [`setup`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "result")]
pub enum Outcome {
    Ready {
        profile: String,
    },
    /// The platform has no MCP support wired here (ZeroClaw).
    Unsupported {
        profile: String,
    },
}

/// Turn GBrain on for this agent (idempotent): create the brain and its
/// token, add the brain-first instructions, write/enable the service and
/// (with `start`) start it.
pub fn setup(cx: &Context, opts: SetupOpts) -> Result<Outcome> {
    if !PLATFORMS.contains(&cx.profile.as_str()) {
        return Ok(Outcome::Unsupported {
            profile: cx.profile.clone(),
        });
    }
    if !cx.installed() {
        bail!(
            "GBrain isn't installed in this image (expected {} and {})",
            cx.bun().display(),
            cx.cli().display()
        );
    }
    let state = read_state(&cx.root).remove(ID).unwrap_or_default();
    if opts.start {
        stop(cx)?;
    }
    let result = prepare(cx, &state);
    if let Err(error) = &result {
        let _ = update_state(&cx.root, |s| s.error = Some(format!("{error:#}")));
    }
    let token = result?;
    update_state(&cx.root, |s| {
        s.enabled = true;
        s.version = VERSION.into();
        s.token = Some(token);
        s.error = None;
    })?;

    if !cx.unit_path().exists() {
        let path = cx.unit_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, service_unit(cx))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    if opts.start {
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", UNIT])?;
        systemctl(&["restart", UNIT])?;
        wait_listening(
            &format!("http://127.0.0.1:{PORT}/health"),
            Duration::from_secs(90),
        )?;
    } else {
        enable_offline(cx)?;
    }
    Ok(Outcome::Ready {
        profile: cx.profile.clone(),
    })
}

/// The brain, its settings, the token and the instructions. Returns the token.
fn prepare(cx: &Context, state: &PluginState) -> Result<String> {
    if !cx.data_dir.join(".gbrain/config.json").exists() {
        cx.gbrain(&["init", "--pglite", "--no-embedding"], &[])
            .context("creating the brain")?;
    }
    cx.gbrain(&["config", "set", "self_upgrade.mode", "off"], &[])?;
    let token = match state.token.clone() {
        Some(token) => token,
        None => {
            let name = format!("deputyos-{}", rand::random::<u32>());
            let output = cx.gbrain(&["auth", "create", &name], &[])?;
            parse_token(&output).context("GBrain didn't create a token")?
        }
    };
    if let Err(error) = instructions(cx) {
        // The memory still works without them; the platform just isn't told
        // to check it first.
        tracing::warn!(error = %format!("{error:#}"), "adding GBrain's instructions failed");
    }
    Ok(token)
}

/// `systemctl enable` without a running systemd: the `multi-user.target`
/// wants-link the unit's `[Install]` section asks for.
fn enable_offline(cx: &Context) -> Result<()> {
    let wants = cx.root.join("etc/systemd/system/multi-user.target.wants");
    std::fs::create_dir_all(&wants).with_context(|| format!("creating {}", wants.display()))?;
    let link = wants.join(UNIT);
    if link.symlink_metadata().is_err() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(Path::new("/etc/systemd/system").join(UNIT), &link)
            .with_context(|| format!("linking {}", link.display()))?;
    }
    Ok(())
}

fn stop(cx: &Context) -> Result<()> {
    if cx.unit_path().exists() {
        systemctl(&["stop", UNIT])?;
    }
    Ok(())
}

/// What `deputyctl gbrain status` reports.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub installed: bool,
    pub version: &'static str,
    pub profile: Option<String>,
    /// Wired into this agent's platform.
    pub supported: bool,
    pub enabled: bool,
    pub token: bool,
    pub unit: &'static str,
    pub running: bool,
    pub mcp_url: String,
    pub error: Option<String>,
}

pub fn status(cx: Option<&Context>, root: &Path) -> Status {
    let state = read_state(root).remove(ID).unwrap_or_default();
    let installed = root.join(BUN).is_file() && root.join(CLI).is_file();
    Status {
        installed,
        version: VERSION,
        profile: cx.map(|c| c.profile.clone()),
        supported: cx.is_some_and(|c| PLATFORMS.contains(&c.profile.as_str())),
        enabled: state.enabled,
        token: state.token.is_some(),
        unit: UNIT,
        running: state.enabled && unit_active(UNIT),
        mcp_url: format!("http://127.0.0.1:{PORT}{MCP_PATH}"),
        error: state.error,
    }
}

fn unit_active(unit: &str) -> bool {
    std::process::Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .is_ok_and(|s| s.success())
}

/// GBrain's own "check the brain first" block for the platform (Hermes:
/// SOUL.md and a per-turn reminder; OpenClaw: the workspace AGENTS.md).
fn instructions(cx: &Context) -> Result<()> {
    let data = cx.data_dir.to_string_lossy().into_owned();
    let args = match cx.profile.as_str() {
        "hermes" => {
            // GBrain never creates SOUL.md, and Hermes uses its default
            // identity only while the file is empty.
            if std::fs::metadata(cx.data_dir.join("SOUL.md")).map_or(true, |m| m.len() == 0) {
                tracing::warn!(
                    "Hermes has no SOUL.md yet; run `deputyctl gbrain setup` again once it has"
                );
                return Ok(());
            }
            vec!["setup", "hermes", "--instructions-only"]
        }
        "openclaw" => vec!["setup", "openclaw", "--instructions-only", "--no-hooks"],
        other => bail!("GBrain doesn't support {other}"),
    };
    let config = format!("{data}/openclaw.json");
    let env = [
        ("HERMES_HOME", data.as_str()),
        ("OPENCLAW_CONFIG_PATH", config.as_str()),
    ];
    match cx.gbrain(&args, &env) {
        Ok(_) => Ok(()),
        // Hermes can't run GBrain's per-turn reminder here (agents whose
        // confinement predates it). Keep the brain-first block, without
        // the reminder: set up again without Hermes' own check, then take
        // the reminder out.
        Err(error) if format!("{error:#}").contains("turn_hook_not_loaded") => {
            tracing::warn!(
                "Hermes can't run GBrain's per-turn reminder; using its instructions alone"
            );
            let mut env = env.to_vec();
            env.push(("PATH", "/usr/bin:/bin"));
            cx.gbrain(&args, &env)?;
            let path = cx.data_dir.join("config.yaml");
            let raw = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(cleaned) = drop_hermes_hook(&raw) {
                std::fs::write(&path, cleaned)
                    .with_context(|| format!("writing {}", path.display()))?;
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// GBrain's per-turn reminder (`hooks.pre_llm_call`) taken out of
/// config.yaml, or `None` when it isn't there. GBrain marks it with
/// comments, but `hermes config set` rewrites the file without them, after
/// which GBrain can no longer find it: deputywizard removes it when GBrain
/// is off. Other hooks stay.
pub fn drop_hermes_hook(raw: &str) -> Option<String> {
    const MARK: &str = "GBrain: before answering";
    if !raw.contains(MARK) {
        return None;
    }
    let indent = |line: &str| line.len() - line.trim_start().len();
    let lines: Vec<&str> = raw.lines().collect();
    let mut keep = vec![true; lines.len()];
    let (mut in_hooks, mut list_key) = (false, None::<usize>);
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            if trimmed.contains("gbrain:turn-rule") {
                keep[i] = false;
            }
            i += 1;
            continue;
        }
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if indent(line) == 0 {
            in_hooks = line.trim_end() == "hooks:";
            list_key = None;
            i += 1;
            continue;
        }
        if in_hooks && !trimmed.starts_with("- ") && trimmed.ends_with(':') {
            list_key = (trimmed.trim_end_matches(':') == "pre_llm_call").then_some(indent(line));
            i += 1;
            continue;
        }
        if let (true, Some(key)) = (trimmed.starts_with("- "), list_key) {
            if indent(line) >= key {
                // One list item: its dash line and everything indented past it.
                let item = indent(line);
                let mut end = i + 1;
                while end < lines.len()
                    && (lines[end].trim().is_empty()
                        || (indent(lines[end]) > item && !lines[end].trim_start().starts_with('#')))
                {
                    end += 1;
                }
                if lines[i..end].iter().any(|l| l.contains(MARK)) {
                    keep[i..end].iter_mut().for_each(|k| *k = false);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    // A key left with nothing under it would read as null: drop it.
    let mut out: Vec<&str> = lines
        .iter()
        .zip(&keep)
        .filter_map(|(l, k)| k.then_some(*l))
        .collect();
    for key in ["pre_llm_call:", "hooks:"] {
        let mut j = 0;
        while j < out.len() {
            if out[j].trim() == key {
                let level = indent(out[j]);
                let has_child = out[j + 1..]
                    .iter()
                    .find(|l| !l.trim().is_empty())
                    .is_some_and(|l| {
                        indent(l) > level
                            || (key == "pre_llm_call:"
                                && indent(l) == level
                                && l.trim_start().starts_with("- "))
                    });
                if !has_child {
                    out.remove(j);
                    continue;
                }
            }
            j += 1;
        }
    }
    let mut text = out.join("\n");
    if raw.ends_with('\n') {
        text.push('\n');
    }
    Some(text)
}

// ---------------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------------

/// Run `argv` (with `env`) as the agent user in `dir`; output is returned,
/// and a failure carries the end of it.
fn run_as_agent(argv: &[&str], env: &[(&str, &str)], dir: Option<&Path>) -> Result<String> {
    let mut command = std::process::Command::new("runuser");
    command.args(["-u", "agent", "--", "env"]);
    command.args([
        "HOME=/home/agent",
        "PATH=/usr/local/bin:/usr/bin:/bin",
        "LANG=C.UTF-8",
    ]);
    for (key, value) in env {
        command.arg(format!("{key}={value}"));
    }
    command.args(argv);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = command
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("running {}", argv.join(" ")))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        bail!(
            "gbrain {} failed: {}",
            argv.get(2).copied().unwrap_or(""),
            failure_tail(&text)
        );
    }
    Ok(text)
}

/// The program's own error lines when it prints them, else the end.
fn failure_tail(text: &str) -> String {
    let errors: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("Error") || l.starts_with("error:") || l.starts_with("Fix:"))
        .collect();
    if errors.is_empty() {
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(6)..].join("\n")
    } else {
        errors.join("\n")
    }
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = std::process::Command::new("systemctl")
        .args(args)
        .status()
        .context("running systemctl")?;
    if !status.success() {
        bail!("systemctl {} failed ({status})", args.join(" "));
    }
    Ok(())
}

/// Wait until `url` answers at all (any HTTP status). Loopback only.
fn wait_listening(url: &str, timeout: Duration) -> Result<()> {
    let deadline = std::time::Instant::now() + timeout;
    let http = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(3))
        .build();
    loop {
        match http.get(url).call() {
            Ok(_) | Err(ureq::Error::Status(..)) => return Ok(()),
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(500))
            }
            Err(error) => bail!("GBrain's service didn't start: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx(root: &Path, profile: &str) -> Context {
        Context {
            root: root.to_path_buf(),
            profile: profile.into(),
            data_dir: PathBuf::from(format!("/home/agent/.{profile}")),
        }
    }

    #[test]
    fn the_token_is_read_from_gbrains_output() {
        let out = "  gbrain_b72ebe0c9dc9b9e02ef5524622d758611e83b749ef609e25a66df3b0180772e5\n\nSave this token — it will not be shown again.\nRevoke with: gbrain auth revoke \"x\"";
        assert_eq!(
            parse_token(out).as_deref(),
            Some("gbrain_b72ebe0c9dc9b9e02ef5524622d758611e83b749ef609e25a66df3b0180772e5")
        );
        assert_eq!(parse_token("gbrain_auth revoke"), None);
    }

    #[test]
    fn the_service_is_loopback_only_and_writes_only_the_brain() {
        let unit = service_unit(&cx(Path::new("/"), "hermes"));
        assert!(unit.contains("--bind 127.0.0.1 --port 7880"));
        assert!(unit.contains("IPAddressDeny=any\nIPAddressAllow=localhost\n"));
        assert!(unit.contains("ReadWritePaths=/home/agent/.hermes\n"));
        assert!(unit.contains("Environment=GBRAIN_HOME=/home/agent/.hermes\n"));
        assert!(unit.contains("Environment=GBRAIN_SELF_UPGRADE_MODE=off\n"));
        assert!(unit.contains("User=agent\n"));
        assert!(unit.contains("ExecStart=/opt/bun/bin/bun /opt/gbrain/src/cli.ts serve"));
    }

    #[test]
    fn only_a_set_up_brain_is_offered_and_only_to_its_platforms() {
        let dir = tempfile::tempdir().expect("test");
        let root = dir.path();
        assert!(mcp_servers(root, "hermes").is_empty());
        update_state(root, |s| {
            s.enabled = true;
            s.version = VERSION.into();
            s.token = Some("gbrain_t".into());
        })
        .expect("test");
        assert_eq!(
            mcp_servers(root, "openclaw"),
            vec![McpServer {
                name: "gbrain".into(),
                url: "http://127.0.0.1:7880/mcp".into(),
                token: Some("gbrain_t".into()),
            }]
        );
        assert!(mcp_servers(root, "zeroclaw").is_empty());
        update_state(root, |s| s.enabled = false).expect("test");
        assert!(mcp_servers(root, "hermes").is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(state_path(root))
                .expect("test")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the token is root-only");
        }
    }

    #[test]
    fn setup_needs_the_image_to_have_installed_gbrain() {
        let dir = tempfile::tempdir().expect("test");
        let error = setup(&cx(dir.path(), "hermes"), SetupOpts { start: false })
            .expect_err("not installed");
        assert!(
            format!("{error:#}").contains("isn't installed"),
            "{error:#}"
        );
        // Nothing was turned on.
        assert!(read_state(dir.path()).is_empty());
    }

    #[test]
    fn zeroclaw_is_left_alone() {
        let dir = tempfile::tempdir().expect("test");
        assert_eq!(
            setup(&cx(dir.path(), "zeroclaw"), SetupOpts { start: false }).expect("ok"),
            Outcome::Unsupported {
                profile: "zeroclaw".into()
            }
        );
        assert!(read_state(dir.path()).is_empty());
    }

    #[test]
    fn status_reads_the_install_and_the_state() {
        let dir = tempfile::tempdir().expect("test");
        let root = dir.path();
        let before = status(Some(&cx(root, "hermes")), root);
        assert!(!before.installed && !before.enabled && before.supported);
        for file in [BUN, CLI] {
            std::fs::create_dir_all(root.join(file).parent().expect("parent")).expect("test");
            std::fs::write(root.join(file), "").expect("test");
        }
        update_state(root, |s| {
            s.enabled = true;
            s.version = VERSION.into();
            s.token = Some("gbrain_t".into());
        })
        .expect("test");
        let after = status(Some(&cx(root, "zeroclaw")), root);
        assert!(after.installed && after.enabled && after.token && !after.supported);
        assert_eq!(after.mcp_url, "http://127.0.0.1:7880/mcp");
    }

    #[test]
    fn offline_enable_links_the_unit_into_multi_user() {
        let dir = tempfile::tempdir().expect("test");
        let c = cx(dir.path(), "hermes");
        enable_offline(&c).expect("link");
        enable_offline(&c).expect("idempotent");
        let link = dir
            .path()
            .join("etc/systemd/system/multi-user.target.wants/gbrain.service");
        assert_eq!(
            std::fs::read_link(link).expect("link"),
            Path::new("/etc/systemd/system/gbrain.service")
        );
    }
}

#[cfg(test)]
mod hermes_hook_tests {
    use super::drop_hermes_hook;

    #[test]
    fn the_reminder_goes_once_hermes_has_dropped_gbrains_markers() {
        // As `hermes config set` writes it (PyYAML, no comments).
        let raw = r#"model:
  default: x
hooks:
  pre_llm_call:
  - command: '/bin/echo ''{"context":"GBrain: before answering this turn, check GBrain
      first (`search` or `query` on the `gbrain` MCP server)."}'''
    timeout: 10
mcp_servers:
  gbrain:
    url: http://127.0.0.1:7880/mcp
"#;
        assert_eq!(
            drop_hermes_hook(raw).expect("test"),
            "model:\n  default: x\nmcp_servers:\n  gbrain:\n    url: http://127.0.0.1:7880/mcp\n"
        );
    }

    #[test]
    fn other_hooks_stay_and_gbrains_own_layout_is_handled() {
        let raw = r#"model:
  default: x
# gbrain:turn-rule:begin
hooks:
  pre_llm_call:
    - command: "/bin/echo '{\"context\":\"GBrain: before answering this turn\"}'"
      timeout: 10
    - command: /usr/local/bin/mine
# gbrain:turn-rule:end
"#;
        assert_eq!(
            drop_hermes_hook(raw).expect("test"),
            "model:\n  default: x\nhooks:\n  pre_llm_call:\n    - command: /usr/local/bin/mine\n"
        );
        assert_eq!(drop_hermes_hook("model:\n  default: x\n"), None);
    }
}
