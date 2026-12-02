// SPDX-License-Identifier: Apache-2.0
//! Hermes Agent (Nous Research).
//!
//! Model settings live in `~/.hermes/config.yaml`, edited with Hermes' own
//! `hermes config set` so its other settings and comments survive. Secrets live
//! in `~/.hermes/.env`, never on a command line: the config holds the literal
//! `${DEPUTYOS_AI_KEY}`, which Hermes expands when it loads. Chat goes through the
//! gateway's OpenAI-compatible API server, which Hermes refuses to start with
//! a guessable key; it listens on loopback only.

use anyhow::Result;
use deputyctl::model::Provider;
use serde_json::json;

use super::{ConfigPlan, ProfileAdapter, SetupContext};
use crate::chat::AgentReply;

pub struct Hermes;

/// config.yaml without deputyOS' MCP entries that aren't in `keep`, or `None`
/// when there is nothing to remove. Hermes writes block YAML: `mcp_servers:`
/// at the top level, one indented key per server.
fn drop_managed_mcp(raw: &str, keep: &[&str]) -> Option<String> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut out = Vec::new();
    let mut in_servers = false;
    let mut server_indent: Option<usize> = None;
    let mut dropping = false;
    let mut removed = false;
    for line in raw.lines() {
        let blank = line.trim().is_empty() || line.trim_start().starts_with('#');
        if !blank && indent(line) == 0 {
            in_servers = line.trim_end() == "mcp_servers:";
            server_indent = None;
            dropping = false;
        } else if in_servers && !blank {
            let level = *server_indent.get_or_insert(indent(line));
            if indent(line) <= level {
                let name = line
                    .trim()
                    .trim_end_matches(':')
                    .trim_matches(|c| c == '"' || c == '\'');
                dropping = line.trim_end().ends_with(':')
                    && super::is_managed_mcp(name)
                    && !keep.contains(&name);
                removed |= dropping;
            }
        }
        if !(dropping && in_servers) {
            out.push(line);
        }
    }
    if !removed {
        return None;
    }
    // A section left with no servers would read as null: make it empty.
    let mut text = Vec::with_capacity(out.len());
    for (i, line) in out.iter().enumerate() {
        let next_is_child = out[i + 1..]
            .iter()
            .find(|l| !l.trim().is_empty())
            .is_some_and(|l| indent(l) > 0);
        if line.trim_end() == "mcp_servers:" && !next_is_child {
            text.push("mcp_servers: {}".to_string());
        } else {
            text.push(line.to_string());
        }
    }
    let mut joined = text.join("\n");
    if raw.ends_with('\n') {
        joined.push('\n');
    }
    Some(joined)
}

const API_PORT: u16 = 8642;
const API_KEY_VAR: &str = "API_SERVER_KEY";
/// The provider key, referenced from config.yaml rather than copied into it.
const PROVIDER_KEY_VAR: &str = "DEPUTYOS_AI_KEY";
/// Hermes keeps one conversation per session id; the owner gets one thread.
const SESSION_ID: &str = "deputyos-owner";

impl Hermes {
    fn env_path(cx: &SetupContext) -> std::path::PathBuf {
        cx.data_dir().join(".env")
    }

    fn base(endpoint_override: Option<&str>) -> String {
        endpoint_override
            .map(|e| e.trim_end_matches('/').to_owned())
            .unwrap_or_else(|| format!("http://127.0.0.1:{API_PORT}"))
    }
}

impl ProfileAdapter for Hermes {
    fn id(&self) -> &'static str {
        "hermes"
    }

    fn supports(&self, provider: &Provider) -> bool {
        // Anthropic's native API needs Hermes' anthropic provider, which guided
        // setup has not been validated against yet.
        super::openai_style(provider)
    }

    fn configure(&self, cx: &SetupContext, provider: &Provider, key: &str) -> Result<ConfigPlan> {
        let env = Self::env_path(cx);
        let api_key = super::env_value(&env, API_KEY_VAR)
            .filter(|k| k.len() >= 32)
            .unwrap_or_else(|| crate::auth::random_hex(32));
        let hermes = cx.profile.paths.binary.clone();
        let set = |name: &str, value: &str| {
            vec![
                hermes.clone(),
                "config".into(),
                "set".into(),
                name.into(),
                value.into(),
            ]
        };
        let entries = [
            (PROVIDER_KEY_VAR, key.to_owned()),
            ("API_SERVER_ENABLED", "true".to_owned()),
            ("API_SERVER_HOST", "127.0.0.1".to_owned()),
            ("API_SERVER_PORT", API_PORT.to_string()),
            (API_KEY_VAR, api_key),
        ];
        let plan = ConfigPlan {
            files: Vec::new(),
            env: entries
                .into_iter()
                .map(|(name, value)| (env.clone(), name.to_owned(), value))
                .collect(),
            agent_commands: vec![
                set("model.provider", "custom"),
                set("model.base_url", &provider.endpoint_default),
                set("model.default", &provider.default_model),
                set("model.api_key", &format!("${{{PROVIDER_KEY_VAR}}}")),
            ],
            restart: vec![
                cx.profile.service.unit.clone(),
                "hermes-dashboard.service".into(),
            ],
            ready_url: format!("http://127.0.0.1:{API_PORT}/health"),
            ready_timeout: None,
            api_calls: Vec::new(),
        };
        Ok(plan)
    }

    fn accepts_images(&self) -> bool {
        true
    }

    /// `mcp_servers.<name>.url` in config.yaml (Hermes' streamable-HTTP
    /// client).
    fn tools_plan(&self, cx: &SetupContext, servers: &[super::McpServer]) -> Option<ConfigPlan> {
        let hermes = cx.profile.paths.binary.clone();
        let set = |name: String, value: &str| {
            vec![
                hermes.clone(),
                "config".into(),
                "set".into(),
                name,
                value.into(),
            ]
        };
        let mut commands = Vec::new();
        for server in servers {
            commands.push(set(format!("mcp_servers.{}.url", server.name), &server.url));
            commands.push(set(
                format!("mcp_servers.{}.timeout", server.name),
                &super::mcp_timeout_secs(server).to_string(),
            ));
            commands.push(set(
                format!("mcp_servers.{}.connect_timeout", server.name),
                "15",
            ));
            if let Some(token) = &server.bearer {
                commands.push(set(
                    format!("mcp_servers.{}.headers.Authorization", server.name),
                    &format!("Bearer {token}"),
                ));
            }
        }
        // `hermes config set` can't remove a key: servers no longer listed
        // are taken out of config.yaml directly (only deputyOS' own entries).
        let path = cx.data_dir().join("config.yaml");
        let current: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
        let mut files = Vec::new();
        if let Ok(original) = std::fs::read_to_string(&path) {
            let mut text = original.clone();
            if !current.contains(&"gbrain") {
                text = deputyctl::gbrain::drop_hermes_hook(&text).unwrap_or(text);
            }
            text = drop_managed_mcp(&text, &current).unwrap_or(text);
            if text != original {
                files.push(super::PlannedFile {
                    path,
                    contents: text,
                    mode: 0o600,
                });
            }
        }
        if commands.is_empty() && files.is_empty() {
            // Nothing of ours to add or remove: leave the agent running.
            return Some(ConfigPlan::default());
        }
        Some(ConfigPlan {
            files,
            env: Vec::new(),
            agent_commands: commands,
            restart: vec![
                cx.profile.service.unit.clone(),
                "hermes-dashboard.service".into(),
            ],
            // Tools don't need the model set up; its API may not run yet.
            ready_url: String::new(),
            ready_timeout: None,
            api_calls: Vec::new(),
        })
    }

    fn chat_input(
        &self,
        cx: &SetupContext,
        endpoint_override: Option<&str>,
        input: &super::ChatInput,
        emit: &mut dyn FnMut(&str),
    ) -> AgentReply {
        let Some(token) = super::env_value(&Self::env_path(cx), API_KEY_VAR) else {
            return AgentReply::Unavailable(
                "Your agent’s connection is not ready. Choose Reconnect and try again.".into(),
            );
        };
        let base = Self::base(endpoint_override);
        if let Err(reply) = super::wait_for_chat(&format!("{base}/health")) {
            return reply;
        }
        let messages = vec![json!({"role":"user","content":input.openai_content(true)})];
        super::chat_completion_stream(
            &format!("{base}/v1/chat/completions"),
            &token,
            json!({"model":"hermes-agent","messages":messages}),
            &[("X-Hermes-Session-Id", &input.session())],
            emit,
        )
    }

    fn chat(
        &self,
        cx: &SetupContext,
        endpoint_override: Option<&str>,
        message: &str,
    ) -> AgentReply {
        let Some(token) = super::env_value(&Self::env_path(cx), API_KEY_VAR) else {
            return AgentReply::Unavailable(
                "Your agent’s connection is not ready. Choose Reconnect and try again.".into(),
            );
        };
        let base = Self::base(endpoint_override);
        if let Err(reply) = super::wait_for_chat(&format!("{base}/health")) {
            return reply;
        }
        super::chat_completion(
            &format!("{base}/v1/chat/completions"),
            &token,
            json!({"model":"hermes-agent","stream":false,"messages":[{"role":"user","content":message}]}),
            &[("X-Hermes-Session-Id", SESSION_ID)],
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profiles::test_support::{manifest, provider};

    #[test]
    fn plan_points_hermes_at_the_provider_and_keeps_secrets_in_its_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("hermes");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        let plan = Hermes
            .configure(&cx, &provider("openai-compatible"), "sk-secret")
            .unwrap();
        let env_file = cx.data_dir().join(".env");
        let get = |name: &str| {
            plan.env
                .iter()
                .find(|(p, n, _)| p == &env_file && n == name)
                .map(|(_, _, v)| v.clone())
        };
        assert_eq!(get(PROVIDER_KEY_VAR).as_deref(), Some("sk-secret"));
        assert!(plan
            .agent_commands
            .iter()
            .any(|c| c.last().map(String::as_str) == Some("${DEPUTYOS_AI_KEY}")));
        assert_eq!(get("API_SERVER_HOST").as_deref(), Some("127.0.0.1"));
        assert!(
            get(API_KEY_VAR).unwrap().len() >= 32,
            "Hermes refuses short keys"
        );
        assert!(
            plan.agent_commands
                .iter()
                .flatten()
                .all(|arg| !arg.contains("sk-secret")),
            "the key never appears on a command line"
        );
        assert!(plan.agent_commands.contains(&vec![
            profile.paths.binary.clone(),
            "config".into(),
            "set".into(),
            "model.base_url".into(),
            "http://10.0.2.2:18555/v1".into()
        ]));
        assert!(plan
            .restart
            .contains(&"hermes-dashboard.service".to_string()));
        assert_eq!(plan.ready_url, "http://127.0.0.1:8642/health");
    }

    #[test]
    fn reconfiguring_keeps_the_api_server_key() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("hermes");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        let first = Hermes.configure(&cx, &provider("openai"), "k1").unwrap();
        crate::profiles::apply(crate::apply::ApplyMode::Dev, dir.path(), &first).unwrap();
        let second = Hermes.configure(&cx, &provider("openai"), "k2").unwrap();
        let key = |plan: &ConfigPlan| {
            plan.env
                .iter()
                .find(|(_, n, _)| n == API_KEY_VAR)
                .unwrap()
                .2
                .clone()
        };
        assert_eq!(key(&first), key(&second));
    }

    #[test]
    fn anthropic_native_is_not_offered_yet() {
        assert!(!Hermes.supports(&provider("anthropic")));
        assert!(Hermes.supports(&provider("openai-compatible")));
    }

    #[test]
    fn gbrain_is_registered_with_its_token() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("hermes");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        let plan = Hermes
            .tools_plan(&cx, &crate::profiles::test_support::mcp_servers())
            .unwrap();
        let set = |key: &str, value: &str| {
            vec![
                profile.paths.binary.clone(),
                "config".into(),
                "set".into(),
                key.into(),
                value.into(),
            ]
        };
        assert!(plan
            .agent_commands
            .contains(&set("mcp_servers.gbrain.url", "http://127.0.0.1:7880/mcp")));
        assert!(plan.agent_commands.contains(&set(
            "mcp_servers.gbrain.headers.Authorization",
            "Bearer gbrain_t0ken"
        )));
    }

    #[test]
    fn gbrain_and_its_turn_hook_leave_when_it_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("hermes");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        let config = cx.data_dir().join("config.yaml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            &config,
            "hooks:\n  pre_llm_call:\n  - command: '/bin/echo GBrain: before answering'\n    timeout: 10\nmcp_servers:\n  gbrain:\n    url: http://127.0.0.1:7880/mcp\n  mine:\n    url: http://a\n",
        )
        .unwrap();
        let plan = Hermes.tools_plan(&cx, &[]).unwrap();
        assert_eq!(
            plan.files[0].contents,
            "mcp_servers:\n  mine:\n    url: http://a\n"
        );
    }

    #[test]
    fn a_withdrawn_computer_is_removed_from_hermes() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("hermes");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        // Never given a computer: nothing to do, no restart.
        assert_eq!(Hermes.tools_plan(&cx, &[]), Some(ConfigPlan::default()));
        let config = cx.data_dir().join("config.yaml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            &config,
            "mcp_servers:\n  deputyos-studio:\n    url: http://b\n",
        )
        .unwrap();
        let plan = Hermes.tools_plan(&cx, &[]).unwrap();
        assert!(plan.agent_commands.is_empty());
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].contents, "mcp_servers: {}\n");
        assert!(!plan.restart.is_empty());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod mcp_cleanup_tests {
    use super::drop_managed_mcp;

    const CONFIG: &str = "model:\n  default: x\nmcp_servers:\n  mine:\n    url: http://a\n  deputyos-studio:\n    url: http://b\n    headers:\n      Authorization: Bearer t\n  deputyos-office:\n    url: http://c\nterminal:\n  backend: local\n";

    #[test]
    fn withdrawn_computers_leave_and_everything_else_stays() {
        let cleaned = drop_managed_mcp(CONFIG, &["deputyos-office"]).unwrap();
        assert_eq!(
            cleaned,
            "model:\n  default: x\nmcp_servers:\n  mine:\n    url: http://a\n  deputyos-office:\n    url: http://c\nterminal:\n  backend: local\n"
        );
        assert_eq!(
            drop_managed_mcp(CONFIG, &["deputyos-studio", "deputyos-office"]),
            None
        );
    }

    #[test]
    fn the_last_computer_leaves_an_empty_section() {
        let only_ours =
            "mcp_servers:\n  deputyos-studio:\n    url: http://b\nterminal:\n  backend: local\n";
        assert_eq!(
            drop_managed_mcp(only_ours, &[]).unwrap(),
            "mcp_servers: {}\nterminal:\n  backend: local\n"
        );
        assert_eq!(drop_managed_mcp("model:\n  default: x\n", &[]), None);
    }
}
