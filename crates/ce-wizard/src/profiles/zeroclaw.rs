// SPDX-License-Identifier: Apache-2.0
//! ZeroClaw.
//!
//! Settings live in `~/.zeroclaw/config.toml`, which ZeroClaw edits itself.
//! Guided setup merges an OpenAI-compatible provider (`custom.llm`) and an
//! `assistant` agent into it and leaves the rest alone. The key is passed in
//! the environment as ZeroClaw's provider variable, from
//! `~/.zeroclaw/deputyos.env` (read by the systemd unit), so it is never
//! written to the config.
//!
//! Chat goes to the daemon's `POST /webhook` in one fixed session. Pairing is
//! off: the daemon listens on loopback only, behind deputyOS's proxy.

use anyhow::{Context, Result};
use deputyctl::model::Provider;
use serde_json::json;
use toml::Value;

use super::{ConfigPlan, PlannedFile, ProfileAdapter, SetupContext};
use crate::chat::AgentReply;

pub struct ZeroClaw;

const BASE: &str = "http://127.0.0.1:42617";
const KEY_VAR: &str = "ZEROCLAW_providers__models__custom__llm__api_key";
const SESSION_ID: &str = "deputyos-owner";
/// How long a chat message may take, in seconds. ZeroClaw puts a long system
/// prompt (about 15,000 tokens) in front of every message, which a model on
/// the user's own computer can take a minute or more to read; ZeroClaw's
/// gateway would otherwise give up with a 408 after its default 30 s.
const REPLY_TIMEOUT_SECS: i64 = 300;

impl ZeroClaw {
    fn config_path(cx: &SetupContext) -> std::path::PathBuf {
        cx.data_dir().join("config.toml")
    }

    fn env_path(cx: &SetupContext) -> std::path::PathBuf {
        cx.data_dir().join("deputyos.env")
    }

    fn merged_config(cx: &SetupContext, provider: &Provider) -> Result<String> {
        let mut config: Value = match std::fs::read_to_string(Self::config_path(cx)) {
            Ok(raw) => toml::from_str(&raw).context("reading ZeroClaw's config.toml")?,
            Err(_) => Value::Table(Default::default()),
        };
        if !config.is_table() {
            config = Value::Table(Default::default());
        }
        let table = |pairs: &[(&str, Value)]| {
            Value::Table(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect(),
            )
        };
        set(&mut config, &["schema_version"], Value::Integer(3), false);
        // The provider: replaced, but a key someone stored there is dropped
        // in favour of the environment.
        set(
            &mut config,
            &["providers", "models", "custom", "llm"],
            table(&[
                ("uri", Value::String(provider.endpoint_default.clone())),
                ("model", Value::String(provider.default_model.clone())),
            ]),
            true,
        );
        set(
            &mut config,
            &["agents", "assistant", "enabled"],
            Value::Boolean(true),
            true,
        );
        set(
            &mut config,
            &["agents", "assistant", "model_provider"],
            Value::String("custom.llm".into()),
            true,
        );
        set(
            &mut config,
            &["agents", "assistant", "risk_profile"],
            Value::String("default".into()),
            false,
        );
        set(
            &mut config,
            &["agents", "assistant", "runtime_profile"],
            Value::String("default".into()),
            false,
        );
        set(
            &mut config,
            &["risk_profiles", "default"],
            table(&[]),
            false,
        );
        set(
            &mut config,
            &["runtime_profiles", "default"],
            table(&[]),
            false,
        );
        // Loopback only, behind deputyOS's owner-authenticated proxy.
        set(
            &mut config,
            &["gateway", "host"],
            Value::String("127.0.0.1".into()),
            true,
        );
        set(
            &mut config,
            &["gateway", "port"],
            Value::Integer(42617),
            true,
        );
        set(
            &mut config,
            &["gateway", "require_pairing"],
            Value::Boolean(false),
            true,
        );
        // Raised to the chat's own limit, never lowered.
        let timeout = config
            .get("gateway")
            .and_then(|g| g.get("request_timeout_secs"))
            .and_then(Value::as_integer)
            .unwrap_or(0);
        if timeout < REPLY_TIMEOUT_SECS {
            set(
                &mut config,
                &["gateway", "request_timeout_secs"],
                Value::Integer(REPLY_TIMEOUT_SECS),
                true,
            );
        }
        Ok(toml::to_string(&config)?)
    }
}

/// Set `path` in a TOML table tree, creating tables on the way. Without
/// `replace`, an existing value is kept.
fn set(root: &mut Value, path: &[&str], value: Value, replace: bool) {
    let mut node = root;
    for key in &path[..path.len() - 1] {
        let Value::Table(map) = node else { return };
        let entry = map
            .entry((*key).to_owned())
            .or_insert_with(|| Value::Table(Default::default()));
        if !entry.is_table() {
            *entry = Value::Table(Default::default());
        }
        node = entry;
    }
    if let Value::Table(map) = node {
        let last = path[path.len() - 1].to_owned();
        if replace || !map.contains_key(&last) {
            map.insert(last, value);
        }
    }
}

impl ProfileAdapter for ZeroClaw {
    fn id(&self) -> &'static str {
        "zeroclaw"
    }

    fn supports(&self, provider: &Provider) -> bool {
        super::openai_style(provider)
    }

    fn configure(&self, cx: &SetupContext, provider: &Provider, key: &str) -> Result<ConfigPlan> {
        Ok(ConfigPlan {
            files: vec![PlannedFile {
                path: Self::config_path(cx),
                contents: Self::merged_config(cx, provider)?,
                mode: 0o600,
            }],
            env: vec![(Self::env_path(cx), KEY_VAR.to_owned(), key.to_owned())],
            agent_commands: Vec::new(),
            restart: vec![cx.profile.service.unit.clone()],
            ready_url: format!("{BASE}/health"),
            ready_timeout: None,
            api_calls: Vec::new(),
        })
    }

    fn chat(
        &self,
        _cx: &SetupContext,
        endpoint_override: Option<&str>,
        message: &str,
    ) -> AgentReply {
        let base = endpoint_override
            .map(|e| e.trim_end_matches('/').to_owned())
            .unwrap_or_else(|| BASE.to_owned());
        if let Err(reply) = super::wait_for_chat(&format!("{base}/health")) {
            return reply;
        }
        let client = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(5))
            // A little longer than the gateway's own limit, so its 408 is
            // what ends a reply that takes too long.
            .timeout_read(std::time::Duration::from_secs(
                REPLY_TIMEOUT_SECS as u64 + 10,
            ))
            .redirects(0)
            .build();
        match client
            .post(&format!("{base}/webhook"))
            .set("X-Session-Id", SESSION_ID)
            .send_json(json!({ "message": message, "stream": false }))
        {
            Ok(response) => match response.into_json::<serde_json::Value>() {
                Ok(value) => value
                    .get("response")
                    .and_then(|v| v.as_str())
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| AgentReply::Ok(t.to_owned()))
                    .unwrap_or_else(|| {
                        AgentReply::Unavailable("The agent returned an empty reply. Please try again.".into())
                    }),
                Err(_) => AgentReply::Unavailable(
                    "We couldn’t read the agent’s reply. Please try again.".into(),
                ),
            },
            Err(ureq::Error::Status(408 | 504, _)) => AgentReply::Unavailable(
                "Your agent took too long to answer. A model on your own computer can be slow to start a reply: try again, or use a faster model.".into(),
            ),
            Err(_) => AgentReply::Unavailable(
                "Your agent couldn’t complete that request. Check your AI service’s key and available credit, then try again.".into(),
            ),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profiles::test_support::{manifest, provider};

    #[test]
    fn a_longer_gateway_timeout_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("zeroclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        std::fs::create_dir_all(cx.data_dir()).unwrap();
        let path = ZeroClaw::config_path(&cx);
        let timeout = |plan: &ConfigPlan| {
            let config: Value = toml::from_str(&plan.files[0].contents).unwrap();
            config["gateway"]["request_timeout_secs"].as_integer()
        };
        std::fs::write(&path, "[gateway]\nrequest_timeout_secs = 30\n").unwrap();
        let plan = ZeroClaw
            .configure(&cx, &provider("openai-compatible"), "k")
            .unwrap();
        assert_eq!(timeout(&plan), Some(REPLY_TIMEOUT_SECS), "raised");
        std::fs::write(&path, "[gateway]\nrequest_timeout_secs = 900\n").unwrap();
        let plan = ZeroClaw
            .configure(&cx, &provider("openai-compatible"), "k")
            .unwrap();
        assert_eq!(timeout(&plan), Some(900), "never lowered");
    }

    #[test]
    fn setup_merges_the_provider_and_passes_the_key_in_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let profile = manifest("zeroclaw");
        let cx = SetupContext {
            root: dir.path(),
            profile: &profile,
        };
        std::fs::create_dir_all(cx.data_dir()).unwrap();
        std::fs::write(
            ZeroClaw::config_path(&cx),
            "schema_version = 3\n[gateway]\ncheck_updates = false\n[providers.models.custom.llm]\napi_key = \"old\"\n[risk_profiles.default]\nallowed_commands = [\"git\"]\n",
        )
        .unwrap();
        let plan = ZeroClaw
            .configure(&cx, &provider("openai-compatible"), "sk-secret")
            .unwrap();
        let config: Value = toml::from_str(&plan.files[0].contents).unwrap();
        let get = |path: &str| {
            path.split('.')
                .try_fold(&config, |node, key| node.get(key))
                .cloned()
        };
        assert_eq!(
            get("providers.models.custom.llm.uri").unwrap().as_str(),
            Some("http://10.0.2.2:18555/v1")
        );
        assert_eq!(
            get("providers.models.custom.llm.model").unwrap().as_str(),
            Some("test-model")
        );
        assert!(
            get("providers.models.custom.llm.api_key").is_none(),
            "no key in the file"
        );
        assert_eq!(
            get("agents.assistant.model_provider").unwrap().as_str(),
            Some("custom.llm")
        );
        assert_eq!(
            get("gateway.check_updates").unwrap().as_bool(),
            Some(false),
            "kept"
        );
        assert_eq!(
            get("gateway.require_pairing").unwrap().as_bool(),
            Some(false)
        );
        assert_eq!(
            get("gateway.request_timeout_secs").unwrap().as_integer(),
            Some(REPLY_TIMEOUT_SECS),
            "long enough for a local model"
        );
        assert!(
            get("risk_profiles.default.allowed_commands").is_some(),
            "kept"
        );
        assert!(!plan.files[0].contents.contains("sk-secret"));
        assert_eq!(plan.env[0].1, KEY_VAR);
        assert_eq!(plan.env[0].2, "sk-secret");
        assert_eq!(plan.ready_url, "http://127.0.0.1:42617/health");
    }
}
