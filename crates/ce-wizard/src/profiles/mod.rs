// SPDX-License-Identifier: Apache-2.0
//! Per-platform setup and chat: Hermes Agent, OpenClaw and ZeroClaw.
//!
//! Guided setup asks one question — the AI service and its key — whatever the
//! installed agent platform. Each platform turns that answer into a
//! [`ConfigPlan`] (data, so it can be tested without a VM) and knows how to
//! send a chat message. [`apply`] is the one place that touches the system.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use deputyctl::{manifest::Manifest, model::Provider};

use crate::apply::{self, ApplyMode};
use crate::chat::AgentReply;

mod hermes;
mod openclaw;
mod zeroclaw;

/// What a platform needs to inspect or write. `root` is `/` in production
/// and a scratch directory in development and tests.
/// An MCP server for a platform to use (streamable HTTP).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct McpServer {
    pub name: String,
    pub url: String,
    /// Sent as `Authorization: Bearer …`.
    #[serde(skip)]
    pub bearer: Option<String>,
}

/// Server names deputyOS used to give platforms (`deputyos-…`); still
/// recognised so an old entry is cleaned up. Every other entry in a
/// platform's MCP configuration is the user's own and is left alone.
pub(crate) const MANAGED_MCP_PREFIX: &str = "deputyos-";

/// Whether deputyOS manages this MCP entry: GBrain (`gbrain`) and any old
/// `deputyos-…` entry.
pub(crate) fn is_managed_mcp(name: &str) -> bool {
    name.starts_with(MANAGED_MCP_PREFIX) || deputyctl::gbrain::mcp_names().contains(&name)
}

/// Replace deputyOS' entries in a platform's `name → server` map with
/// `servers` (the full current list, so a removed server disappears),
/// keeping every other entry.
pub(crate) fn replace_managed_mcp(
    map: &mut serde_json::Map<String, serde_json::Value>,
    servers: &[McpServer],
    entry: impl Fn(&McpServer) -> serde_json::Value,
) {
    map.retain(|name, _| !is_managed_mcp(name));
    for server in servers {
        map.insert(server.name.clone(), entry(server));
    }
}

/// How long a tool call may take.
pub(crate) fn mcp_timeout_secs(_server: &McpServer) -> u64 {
    180
}

/// `{"Authorization": "Bearer …"}` when the server has a token, else `None`.
pub(crate) fn mcp_auth_headers(server: &McpServer) -> Option<serde_json::Value> {
    server
        .bearer
        .as_ref()
        .map(|token| serde_json::json!({ "Authorization": format!("Bearer {token}") }))
}

pub struct SetupContext<'a> {
    pub root: &'a Path,
    pub profile: &'a Manifest,
}

impl SetupContext<'_> {
    /// A path from the manifest or the guest filesystem, under `root`.
    pub fn path(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }

    pub fn data_dir(&self) -> PathBuf {
        self.path(&self.profile.paths.data_dir)
    }
}

/// One file the platform needs, written atomically and owned by `agent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub contents: String,
    pub mode: u32,
}

/// Everything guided setup changes for one platform.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfigPlan {
    /// Whole files, replaced atomically.
    pub files: Vec<PlannedFile>,
    /// `NAME=value` entries merged into env files (`/etc/deputyos/secrets.env`
    /// or a platform's own `.env`); other entries are preserved.
    pub env: Vec<(PathBuf, String, String)>,
    /// Commands run as the `agent` user after files are written, for
    /// platforms whose own CLI is the safe way to edit their configuration.
    pub agent_commands: Vec<Vec<String>>,
    /// Units restarted once configuration is in place.
    pub restart: Vec<String>,
    /// Polled until it answers 200 five times in a row; empty: don't wait.
    pub ready_url: String,
    /// How long to wait for `ready_url` (two minutes when unset).
    pub ready_timeout: Option<Duration>,
    /// Requests to the platform's own API once it is ready, for platforms
    /// configured through their API rather than files.
    pub api_calls: Vec<ApiCall>,
}

/// One JSON request to a platform's loopback API. A header value can come
/// from a file the platform writes (its session key), read when the call
/// is made so the key never appears in a plan, a log or a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiCall {
    pub method: &'static str,
    pub url: String,
    pub header_from_file: Option<(&'static str, PathBuf)>,
    pub body: serde_json::Value,
}

pub trait ProfileAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    /// Whether guided setup can connect this platform to `provider`.
    fn supports(&self, provider: &Provider) -> bool;
    /// The changes that connect the platform to `provider`. The key itself is
    /// written by [`apply`] to `/etc/deputyos/secrets.env` unless the plan
    /// stores it where the platform reads it.
    fn configure(&self, cx: &SetupContext, provider: &Provider, key: &str) -> Result<ConfigPlan>;
    /// Send one message and return the reply. Must not retry a request once
    /// it has been submitted: that could repeat an agent action or a paid call.
    fn chat(&self, cx: &SetupContext, endpoint_override: Option<&str>, message: &str)
        -> AgentReply;
    /// Whether images can go to the model as image input (OpenAI-style
    /// content parts). Other files are always given to the agent by path.
    fn accepts_images(&self) -> bool {
        false
    }
    /// Register deputyOS' MCP servers (GBrain). `None` when deputyOS can't
    /// configure MCP for this platform.
    fn tools_plan(&self, _cx: &SetupContext, _servers: &[McpServer]) -> Option<ConfigPlan> {
        None
    }
    /// Send a message with attachments; `emit` receives the reply as it is
    /// written (once, whole, for platforms that cannot stream). Same rule as
    /// [`ProfileAdapter::chat`]: never resend a submitted message.
    fn chat_input(
        &self,
        cx: &SetupContext,
        endpoint_override: Option<&str>,
        input: &ChatInput,
        emit: &mut dyn FnMut(&str),
    ) -> AgentReply {
        let reply = self.chat(cx, endpoint_override, &input.as_prompt());
        if let AgentReply::Ok(text) = &reply {
            emit(text);
        }
        reply
    }
    /// Where the App tab lands, relative to the platform's own web UI: its
    /// `[ui] path`, plus whatever the platform needs to sign the owner in.
    /// `None` when the platform has no web UI.
    fn app_entry(&self, cx: &SetupContext) -> Option<String> {
        cx.profile.ui.as_ref().map(|ui| ui.path.clone())
    }
    /// JavaScript the App proxy runs in the platform's own pages before the
    /// platform's code, for state the platform keeps only in the browser
    /// (a private browser window keeps no storage between visits). `configured` is whether guided setup has finished.
    /// Must not contain `</script`.
    fn app_page_script(&self, _configured: bool) -> Option<&'static str> {
        None
    }
}

static ADAPTERS: [&dyn ProfileAdapter; 3] =
    [&openclaw::OpenClaw, &hermes::Hermes, &zeroclaw::ZeroClaw];

pub fn adapter_for(profile_id: &str) -> Option<&'static dyn ProfileAdapter> {
    ADAPTERS.iter().copied().find(|a| a.id() == profile_id)
}

/// A file the user attached to a chat message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFile {
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Where the wizard can read it.
    pub path: PathBuf,
    /// Where the agent itself sees it (its workspace).
    pub agent_path: String,
}

impl ChatFile {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/") && self.mime != "image/svg+xml"
    }

    /// Small text files are given to the model inline as well as by path.
    fn inline_text(&self) -> Option<String> {
        const LIMIT: u64 = 48 * 1024;
        let texty = self.mime.starts_with("text/")
            || matches!(
                self.mime.as_str(),
                "application/json"
                    | "application/xml"
                    | "application/x-yaml"
                    | "application/yaml"
                    | "application/csv"
            );
        if !texty || self.size > LIMIT {
            return None;
        }
        std::fs::read_to_string(&self.path).ok()
    }
}

/// One user message: text plus attachments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatInput {
    pub text: String,
    pub files: Vec<ChatFile>,
    /// The deputyOS conversation this message belongs to; platforms that keep
    /// sessions get one per conversation, so "New chat" really starts fresh.
    pub conversation: String,
}

impl ChatInput {
    /// The platform session for this conversation (the owner's single
    /// session when there is none, as before conversations existed).
    pub fn session(&self) -> String {
        if self.conversation.is_empty() {
            "deputyos-owner".into()
        } else {
            format!("deputyos-{}", self.conversation)
        }
    }
}

impl ChatInput {
    /// The message as plain text for platforms that take text only: each
    /// file's location in the agent, and small text files inline.
    pub fn as_prompt(&self) -> String {
        let mut out = self.text.clone();
        for file in &self.files {
            out.push_str(&format!(
                "\n\n[Attached file: {} ({}, {} bytes), saved at {}]",
                file.name, file.mime, file.size, file.agent_path
            ));
            if let Some(text) = file.inline_text() {
                out.push_str(&format!("\n```\n{}\n```", text.trim_end()));
            }
        }
        out
    }

    /// OpenAI-style message content: text (with file notes) plus images.
    pub fn openai_content(&self, images: bool) -> serde_json::Value {
        let (pictures, others): (Vec<&ChatFile>, Vec<&ChatFile>) =
            self.files.iter().partition(|f| images && f.is_image());
        let text = ChatInput {
            text: self.text.clone(),
            files: others.into_iter().cloned().collect(),
            conversation: self.conversation.clone(),
        }
        .as_prompt();
        if pictures.is_empty() {
            return serde_json::Value::String(text);
        }
        let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
        for picture in pictures {
            if let Ok(bytes) = std::fs::read(&picture.path) {
                use base64::Engine;
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{data}", picture.mime)}
                }));
            }
        }
        serde_json::Value::Array(parts)
    }
}

/// POST an OpenAI-style chat completion with `"stream": true` and pass each
/// text delta to `emit`; accepts a plain JSON answer too. Returns the whole
/// reply. Upstream bodies are never shown.
pub(crate) fn chat_completion_stream(
    url: &str,
    token: &str,
    mut body: serde_json::Value,
    extra_headers: &[(&str, &str)],
    emit: &mut dyn FnMut(&str),
) -> AgentReply {
    use std::io::BufRead;
    body["stream"] = serde_json::Value::Bool(true);
    let client = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(300))
        .timeout_write(Duration::from_secs(30))
        .redirects(0)
        .build();
    let mut request = client
        .post(url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "text/event-stream");
    for (name, value) in extra_headers {
        request = request.set(name, value);
    }
    let response = match request.send_json(body) {
        Ok(response) => response,
        Err(_) => {
            return AgentReply::Unavailable(
                "Your agent couldn’t complete that request. Check your AI service’s key and available credit, then try again.".into(),
            )
        }
    };
    let streaming = response.content_type().contains("event-stream");
    if !streaming {
        let text = response
            .into_json::<serde_json::Value>()
            .ok()
            .and_then(|v| {
                v.pointer("/choices/0/message/content")
                    .and_then(|c| c.as_str())
                    .map(str::to_owned)
            });
        return match text.filter(|t| !t.trim().is_empty()) {
            Some(text) => {
                emit(&text);
                AgentReply::Ok(text)
            }
            None => AgentReply::Unavailable(
                "The agent returned an empty reply. Please try again.".into(),
            ),
        };
    }
    let mut full = String::new();
    for line in std::io::BufReader::new(response.into_reader()).lines() {
        let Ok(line) = line else { break };
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(delta) = event
            .pointer("/choices/0/delta/content")
            .and_then(|v| v.as_str())
        {
            if !delta.is_empty() {
                full.push_str(delta);
                emit(delta);
            }
        }
    }
    if full.trim().is_empty() {
        AgentReply::Unavailable("The agent returned an empty reply. Please try again.".into())
    } else {
        AgentReply::Ok(full)
    }
}

/// Provider kinds every adapter can reach with an OpenAI-style request.
pub(crate) fn openai_style(provider: &Provider) -> bool {
    matches!(provider.kind.as_str(), "openai" | "openai-compatible")
}

/// Apply a plan: files, env entries, agent commands, ownership, restarts,
/// then wait until the platform is ready. Development mode only writes files.
pub fn apply(mode: ApplyMode, root: &Path, plan: &ConfigPlan) -> Result<()> {
    for file in &plan.files {
        apply::write_atomic(&file.path, &file.contents, file.mode)
            .with_context(|| format!("writing {}", file.path.display()))?;
    }
    for (path, name, value) in &plan.env {
        deputyctl::model::write_secret_to(path, name, value)
            .with_context(|| format!("updating {}", path.display()))?;
    }
    if mode != ApplyMode::Production {
        return Ok(());
    }
    let agent_home = root.join("home/agent");
    let owned: Vec<&Path> = plan
        .files
        .iter()
        .map(|f| f.path.as_path())
        .chain(plan.env.iter().map(|(p, _, _)| p.as_path()))
        .filter(|p| p.starts_with(&agent_home))
        .collect();
    for path in owned {
        run("chown", &["agent:agent", &path.to_string_lossy()])?;
    }
    for command in &plan.agent_commands {
        let mut args: Vec<&str> = vec!["-u", "agent", "--", "env", "HOME=/home/agent"];
        args.extend(command.iter().map(String::as_str));
        run("runuser", &args)?;
    }
    if changes_units(root, plan) {
        run("systemctl", &["daemon-reload"])?;
    }
    for unit in &plan.restart {
        run("systemctl", &["restart", unit])?;
    }
    wait_ready(
        &plan.ready_url,
        plan.ready_timeout.unwrap_or(Duration::from_secs(120)),
    )?;
    for call in &plan.api_calls {
        api_call(call).with_context(|| format!("configuring the platform ({})", call.url))?;
    }
    Ok(())
}

/// Whether the plan writes systemd unit files (such as a drop-in), which
/// systemd reads again only after `daemon-reload`.
fn changes_units(root: &Path, plan: &ConfigPlan) -> bool {
    let units = root.join("etc/systemd/system");
    plan.files.iter().any(|f| f.path.starts_with(&units))
}

fn api_call(call: &ApiCall) -> Result<()> {
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .redirects(0)
        .build();
    let header = match &call.header_from_file {
        Some((name, path)) => {
            let value = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            Some((*name, value.trim().to_owned()))
        }
        None => None,
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let mut request = client.request(call.method, &call.url);
        if let Some((name, value)) = &header {
            request = request.set(name, value);
        }
        match request.send_json(call.body.clone()) {
            Ok(_) => return Ok(()),
            // Still starting: the request never reached the platform.
            Err(ureq::Error::Transport(_)) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(ureq::Error::Status(code, _)) => bail!("the platform answered {code}"),
            Err(error) => return Err(error.into()),
        }
    }
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let status = std::process::Command::new(program)
        .args(args)
        .status()
        .with_context(|| format!("starting {program}"))?;
    if !status.success() {
        bail!(
            "{program} {} failed",
            args.first().copied().unwrap_or_default()
        );
    }
    Ok(())
}

fn wait_ready(url: &str, timeout: Duration) -> Result<()> {
    // Nothing to wait for (a change that doesn't need the platform answering).
    if url.is_empty() {
        return Ok(());
    }
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .redirects(0)
        .build();
    let deadline = std::time::Instant::now() + timeout;
    let mut healthy = 0;
    while std::time::Instant::now() < deadline {
        if client.get(url).call().is_ok_and(|r| r.status() == 200) {
            healthy += 1;
            if healthy >= 5 {
                return Ok(());
            }
        } else {
            healthy = 0;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    bail!("agent service did not become healthy")
}

/// Wait for a platform to answer before submitting a message. A VM that just
/// booted serves this page before the agent itself is up.
pub(crate) fn wait_for_chat(url: &str) -> Result<(), AgentReply> {
    let client = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .redirects(0)
        .build();
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        if client.get(url).call().is_ok_and(|r| r.status() == 200) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(AgentReply::Unavailable(
                "Your agent is still starting. Your message hasn’t been sent; please try again shortly.".into(),
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// POST one OpenAI-style chat completion and return the first choice's text.
/// Upstream bodies are never shown: they can contain configuration or keys.
pub(crate) fn chat_completion(
    url: &str,
    token: &str,
    body: serde_json::Value,
    extra_headers: &[(&str, &str)],
) -> AgentReply {
    let client = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(300))
        .timeout_write(Duration::from_secs(10))
        .redirects(0)
        .build();
    let mut request = client
        .post(url)
        .set("Authorization", &format!("Bearer {token}"));
    for (name, value) in extra_headers {
        request = request.set(name, value);
    }
    match request.send_json(body) {
        Ok(response) => match response.into_json::<serde_json::Value>() {
            Ok(value) => value
                .pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .filter(|text| !text.trim().is_empty())
                .map(|text| AgentReply::Ok(text.into()))
                .unwrap_or_else(|| {
                    AgentReply::Unavailable("The agent returned an empty reply. Please try again.".into())
                }),
            Err(_) => AgentReply::Unavailable(
                "We couldn’t read the agent’s reply. Please try again.".into(),
            ),
        },
        Err(_) => AgentReply::Unavailable(
            "Your agent couldn’t complete that request. Check your AI service’s key and available credit, then try again.".into(),
        ),
    }
}

/// Read `NAME=value` from an env file written by [`apply`].
pub(crate) fn env_value(path: &Path, name: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.lines().find_map(|line| {
        let line = line.trim_start().trim_start_matches("export ");
        let value = line.strip_prefix(name)?.strip_prefix('=')?;
        let value = value.trim();
        let unquoted = value
            .strip_prefix('\'')
            .and_then(|v| v.strip_suffix('\''))
            .or_else(|| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
            .unwrap_or(value);
        Some(unquoted.to_string())
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use deputyctl::{manifest::Manifest, model::Provider};

    pub fn provider(kind: &str) -> Provider {
        serde_json::from_value(serde_json::json!({
            "id": "test-ai", "display_name": "Test AI", "kind": kind,
            "endpoint_default": "http://10.0.2.2:18555/v1", "key_env_var": "TEST_AI_KEY",
            "key_format": "fixture", "default_model": "test-model", "supported_models_hint": ""
        }))
        .expect("provider")
    }

    pub fn manifest(id: &str) -> Manifest {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../image/profiles");
        deputyctl::manifest::load(root.join(format!("{id}.toml"))).expect("manifest")
    }

    /// GBrain, as `deputyctl gbrain setup` offers it.
    pub fn mcp_servers() -> Vec<super::McpServer> {
        vec![super::McpServer {
            name: "gbrain".into(),
            url: "http://127.0.0.1:7880/mcp".into(),
            bearer: Some("gbrain_t0ken".into()),
        }]
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn every_guided_platform_has_an_adapter() {
        for id in ["openclaw", "hermes", "zeroclaw"] {
            assert_eq!(adapter_for(id).map(|a| a.id()), Some(id));
        }
        for gone in ["unknown", "khoj", "nanobot", "openhands", "agent-zero"] {
            assert!(adapter_for(gone).is_none(), "{gone}");
        }
    }

    #[test]
    fn web_ui_platforms_declare_a_loopback_port() {
        for (id, port) in [("openclaw", 8080), ("hermes", 9119), ("zeroclaw", 42617)] {
            let ui = test_support::manifest(id).ui.expect("ui section");
            assert_eq!((ui.port, ui.path.as_str()), (port, "/"));
        }
    }

    #[test]
    fn systemd_reloads_only_when_unit_files_change() {
        let root = Path::new("/scratch");
        let plan = |path: &str| ConfigPlan {
            files: vec![PlannedFile {
                path: root.join(path),
                contents: String::new(),
                mode: 0o644,
            }],
            ..ConfigPlan::default()
        };
        assert!(changes_units(
            root,
            &plan("etc/systemd/system/openclaw-gateway.service.d/deputyos.conf")
        ));
        assert!(!changes_units(
            root,
            &plan("home/agent/.openclaw/openclaw.json")
        ));
        assert!(!changes_units(
            Path::new("/"),
            &plan("etc/systemd/system/x.service")
        ));
        assert!(!changes_units(root, &ConfigPlan::default()));
    }

    #[test]
    fn env_values_are_read_back_with_or_without_quotes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "A=1\nexport B='two words'\nC=\"3\"\n").unwrap();
        assert_eq!(env_value(&path, "A").as_deref(), Some("1"));
        assert_eq!(env_value(&path, "B").as_deref(), Some("two words"));
        assert_eq!(env_value(&path, "C").as_deref(), Some("3"));
        assert_eq!(env_value(&path, "D"), None);
    }
}

#[cfg(test)]
mod session_tests {
    use super::ChatInput;

    #[test]
    fn each_conversation_gets_its_own_platform_session() {
        let input = |c: &str| ChatInput {
            text: "hi".into(),
            files: vec![],
            conversation: c.into(),
        };
        assert_eq!(input("").session(), "deputyos-owner");
        assert_eq!(input("ab12").session(), "deputyos-ab12");
        assert_ne!(input("one").session(), input("two").session());
    }
}
