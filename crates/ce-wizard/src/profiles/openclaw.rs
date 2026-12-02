// SPDX-License-Identifier: Apache-2.0
//! OpenClaw: one JSON config, an OpenAI-compatible gateway with token auth.

use anyhow::{bail, Context, Result};
use deputyctl::model::Provider;
use serde_json::json;

use super::{ConfigPlan, PlannedFile, ProfileAdapter, SetupContext};
use crate::chat::{self, AgentReply};

pub struct OpenClaw;

/// Percent-encode everything but unreserved characters.
fn url_fragment(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl OpenClaw {
    fn config_path(cx: &SetupContext) -> std::path::PathBuf {
        cx.data_dir().join("openclaw.json")
    }

    fn base(cx: &SetupContext, endpoint_override: Option<&str>) -> String {
        endpoint_override
            .map(str::to_owned)
            .unwrap_or_else(|| chat::agent_base_from_health_check(&cx.profile.health.http_check))
    }
}

impl ProfileAdapter for OpenClaw {
    fn id(&self) -> &'static str {
        "openclaw"
    }

    /// The Control UI reads its gateway token from the URL fragment (what
    /// `openclaw dashboard` opens). Fragments never reach a server, so the
    /// token goes only to the owner's own browser, which already passed
    /// deputyOS sign-in.
    fn app_entry(&self, cx: &SetupContext) -> Option<String> {
        let path = cx.profile.ui.as_ref()?.path.clone();
        let token = std::fs::read_to_string(Self::config_path(cx))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|config| {
                config
                    .pointer("/gateway/auth/token")
                    .and_then(|v| v.as_str())
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
            });
        Some(match token {
            Some(token) => format!("{path}#token={}", url_fragment(&token)),
            None => path,
        })
    }

    fn supports(&self, provider: &Provider) -> bool {
        super::openai_style(provider) || provider.kind == "anthropic"
    }

    fn configure(&self, cx: &SetupContext, provider: &Provider, key: &str) -> Result<ConfigPlan> {
        let config_path = Self::config_path(cx);
        let mut config: serde_json::Value = match std::fs::read_to_string(&config_path) {
            Ok(raw) => {
                serde_json::from_str(&raw).context("reading existing agent configuration")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(e) => return Err(e.into()),
        };
        // Refuse to overwrite a manually customised shape we cannot preserve.
        for path in [
            "/gateway",
            "/gateway/auth",
            "/gateway/http",
            "/gateway/http/endpoints",
            "/models",
            "/models/providers",
            "/agents",
            "/agents/defaults",
        ] {
            if config.pointer(path).is_some_and(|v| !v.is_object()) {
                bail!("unsupported existing configuration shape");
            }
        }
        if !config.is_object() {
            bail!("expected an agent configuration object");
        }
        if config
            .pointer("/gateway/auth/mode")
            .and_then(|v| v.as_str())
            .is_some_and(|m| m != "token")
        {
            bail!("existing custom gateway authentication requires administrator review");
        }
        let token = config
            .pointer("/gateway/auth/token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| crate::auth::random_hex(32));
        config["gateway"]["mode"] = json!("local");
        config["gateway"]["bind"] = json!("loopback");
        config["gateway"]["auth"]["mode"] = json!("token");
        config["gateway"]["auth"]["token"] = json!(token);
        config["gateway"]["http"]["endpoints"]["chatCompletions"] = json!({"enabled":true});
        config["models"]["providers"][&provider.id] = json!({
            "baseUrl":provider.endpoint_default,
            "apiKey":format!("${{{}}}", provider.key_env_var),
            "api":if provider.kind == "anthropic" { "anthropic-messages" } else { "openai-completions" },
            "models":[{"id":provider.default_model,"name":provider.default_model}]
        });
        config["agents"]["defaults"]["model"] =
            json!({"primary":format!("{}/{}", provider.id, provider.default_model)});
        config["agents"]["defaults"]["workspace"] =
            json!(format!("{}/workspace", cx.profile.paths.data_dir));
        let ready_url = format!(
            "{}/readyz",
            cx.profile.health.http_check.trim_end_matches("/healthz")
        );
        Ok(ConfigPlan {
            files: vec![PlannedFile {
                path: config_path,
                contents: serde_json::to_string_pretty(&config)?,
                mode: 0o600,
            }],
            // The gateway expands `${KEY_ENV_VAR}` from its environment file.
            env: vec![(
                cx.path("/etc/deputyos/secrets.env"),
                provider.key_env_var.clone(),
                key.to_owned(),
            )],
            agent_commands: Vec::new(),
            restart: vec![cx.profile.service.unit.clone()],
            ready_url,
            ready_timeout: None,
            api_calls: Vec::new(),
        })
    }

    fn accepts_images(&self) -> bool {
        true
    }

    /// `mcp.servers.<name>` in openclaw.json, merged into the file: OpenClaw's
    /// own `openclaw mcp set` refuses to run while the gateway does. Remote
    /// servers use `transport: "streamable-http"` (the default is SSE), with a
    /// longer request timeout than OpenClaw's 60 s default. The gateway's default (hybrid)
    /// reload applies `mcp` changes without a restart; only when the owner
    /// turned reload off is it restarted.
    fn tools_plan(&self, cx: &SetupContext, servers: &[super::McpServer]) -> Option<ConfigPlan> {
        let path = Self::config_path(cx);
        let mut config: serde_json::Value = match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).ok()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(_) => return None,
        };
        // A shape we can't merge into is left for its owner.
        if !config.is_object()
            || ["/mcp", "/mcp/servers"]
                .iter()
                .any(|p| config.pointer(p).is_some_and(|v| !v.is_object()))
        {
            return None;
        }
        let mut map = config
            .pointer("/mcp/servers")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        super::replace_managed_mcp(&mut map, servers, |server| {
            let mut entry = json!({
                "url": server.url,
                "transport": "streamable-http",
                "connectionTimeoutMs": 15_000,
                "requestTimeoutMs": super::mcp_timeout_secs(server) * 1000,
            });
            if let Some(headers) = super::mcp_auth_headers(server) {
                entry["headers"] = headers;
            }
            entry
        });
        config["mcp"]["servers"] = serde_json::Value::Object(map);
        let reload_off = config
            .pointer("/gateway/reload/mode")
            .and_then(|v| v.as_str())
            == Some("off");
        Some(ConfigPlan {
            files: vec![PlannedFile {
                path,
                contents: serde_json::to_string_pretty(&config).ok()?,
                mode: 0o600,
            }],
            env: Vec::new(),
            agent_commands: Vec::new(),
            restart: if reload_off {
                vec![cx.profile.service.unit.clone()]
            } else {
                Vec::new()
            },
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
        let base = Self::base(cx, endpoint_override);
        let token = std::fs::read(Self::config_path(cx))
            .ok()
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
            .and_then(|c| {
                c.pointer("/gateway/auth/token")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            });
        let Some(token) = token else {
            return AgentReply::Unavailable(
                "Your agent’s connection is not ready. Choose Reconnect and try again.".into(),
            );
        };
        if let Err(reply) = super::wait_for_chat(&format!("{}/readyz", base.trim_end_matches('/')))
        {
            return reply;
        }
        super::chat_completion_stream(
            &format!("{}/v1/chat/completions", base.trim_end_matches('/')),
            &token,
            serde_json::json!({"model":"openclaw:main","user":input.session(),"messages":[{"role":"user","content":input.openai_content(true)}]}),
            &[],
            emit,
        )
    }

    fn chat(
        &self,
        cx: &SetupContext,
        endpoint_override: Option<&str>,
        message: &str,
    ) -> AgentReply {
        chat::ask_openclaw(
            &Self::base(cx, endpoint_override),
            &Self::config_path(cx),
            message,
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profiles::test_support::{manifest, provider};

    #[test]
    fn plan_enables_token_gateway_and_keeps_key_out_of_config() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("openclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        let plan = OpenClaw
            .configure(&cx, &provider("openai-compatible"), "sk-secret")
            .unwrap();
        let config: serde_json::Value = serde_json::from_str(&plan.files[0].contents).unwrap();
        assert_eq!(config["gateway"]["auth"]["mode"], "token");
        assert_eq!(config["gateway"]["bind"], "loopback");
        assert_eq!(
            config["models"]["providers"]["test-ai"]["apiKey"],
            "${TEST_AI_KEY}"
        );
        assert!(!plan.files[0].contents.contains("sk-secret"));
        assert_eq!(plan.env[0].1, "TEST_AI_KEY");
        assert_eq!(plan.restart, vec![profile.service.unit.clone()]);
        assert!(plan.ready_url.ends_with("/readyz"));
    }

    #[test]
    fn app_entry_signs_the_control_ui_in_through_the_fragment() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("openclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        assert_eq!(
            OpenClaw.app_entry(&cx).as_deref(),
            Some("/"),
            "before setup"
        );
        let plan = OpenClaw
            .configure(&cx, &provider("openai-compatible"), "sk-secret")
            .unwrap();
        std::fs::create_dir_all(plan.files[0].path.parent().unwrap()).unwrap();
        std::fs::write(&plan.files[0].path, &plan.files[0].contents).unwrap();
        let config: serde_json::Value = serde_json::from_str(&plan.files[0].contents).unwrap();
        let token = config["gateway"]["auth"]["token"].as_str().unwrap();
        assert_eq!(OpenClaw.app_entry(&cx).unwrap(), format!("/#token={token}"));
        assert_eq!(url_fragment("a b&c"), "a%20b%26c");
    }

    #[test]
    fn gbrain_becomes_a_streamable_http_server_and_user_servers_stay() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("openclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        std::fs::create_dir_all(cx.data_dir()).unwrap();
        std::fs::write(
            cx.data_dir().join("openclaw.json"),
            r#"{"gateway":{"auth":{"mode":"token","token":"x"}},
                "mcp":{"sessionIdleTtlMs":0,"servers":{
                  "docs":{"url":"https://mcp.example.com/mcp","transport":"streamable-http"},
                  "deputyos-old-laptop":{"url":"http://127.0.0.1:7903/mcp"}}}}"#,
        )
        .unwrap();
        let plan = OpenClaw
            .tools_plan(&cx, &crate::profiles::test_support::mcp_servers())
            .unwrap();
        assert!(plan.files[0]
            .path
            .ends_with("home/agent/.openclaw/openclaw.json"));
        assert_eq!(plan.files[0].mode, 0o600);
        let config: serde_json::Value = serde_json::from_str(&plan.files[0].contents).unwrap();
        let servers = config["mcp"]["servers"].as_object().unwrap();
        assert_eq!(servers.len(), 2);
        assert!(servers.contains_key("docs"), "the user's own server stays");
        assert!(
            !servers.contains_key("deputyos-old-laptop"),
            "an old deputyOS entry goes"
        );
        assert_eq!(
            servers["gbrain"],
            json!({"url":"http://127.0.0.1:7880/mcp","transport":"streamable-http",
                   "connectionTimeoutMs":15000,"requestTimeoutMs":180000,
                   "headers":{"Authorization":"Bearer gbrain_t0ken"}})
        );
        assert_eq!(config["mcp"]["sessionIdleTtlMs"], 0);
        assert_eq!(
            config["gateway"]["auth"]["token"], "x",
            "other settings stay"
        );
        assert!(plan.restart.is_empty(), "the gateway reloads mcp itself");
        assert!(plan.ready_url.is_empty());
    }

    #[test]
    fn tools_restart_the_gateway_only_when_reload_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("openclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        std::fs::create_dir_all(cx.data_dir()).unwrap();
        let path = cx.data_dir().join("openclaw.json");
        std::fs::write(&path, r#"{"gateway":{"reload":{"mode":"off"}}}"#).unwrap();
        let plan = OpenClaw.tools_plan(&cx, &[]).unwrap();
        assert_eq!(plan.restart, ["openclaw-gateway.service"]);
        std::fs::write(&path, r#"{"mcp":{"servers":[]}}"#).unwrap();
        assert!(OpenClaw.tools_plan(&cx, &[]).is_none(), "unknown shape");
    }

    #[test]
    fn existing_custom_auth_is_left_for_an_administrator() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("openclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        std::fs::create_dir_all(cx.data_dir()).unwrap();
        std::fs::write(
            cx.data_dir().join("openclaw.json"),
            r#"{"gateway":{"auth":{"mode":"password"}}}"#,
        )
        .unwrap();
        assert!(OpenClaw.configure(&cx, &provider("openai"), "k").is_err());
    }
}
