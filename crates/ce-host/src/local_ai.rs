// SPDX-License-Identifier: Apache-2.0
//! Pointing an agent at an AI service: your own provider's OpenAI-compatible
//! address and key, or an engine running on this computer (Ollama, LM
//! Studio, llama.cpp, mullama, …), which the agent reaches at `10.0.2.2`.
//!
//! Through the agent's own pages, signed in like the browser:
//! `PUT /api/v1/local-ai` stores the offer, then `POST
//! /api/v1/local-ai/use` sets the platform up with it (older pages: `POST
//! /setup/local-ai`).

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::agent_chat::AgentChat;

/// What the agent is offered (the shape its pages take).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    /// `ollama`, `lmstudio`, `llamacpp`, `vllm`, `jan`, `mullama`, `custom`, …
    pub engine: String,
    /// Shown to the user.
    pub name: String,
    /// OpenAI-compatible base address as the agent reaches it (ends in `/v1`).
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Offer {
    /// Check what can be checked here, so mistakes are explained before
    /// anything reaches the agent.
    pub fn validate(&self) -> Result<()> {
        let url = self.base_url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://"))
            || url.contains(char::is_whitespace)
        {
            bail!(
                "--base-url must be an http:// or https:// address, like http://10.0.2.2:11434/v1"
            );
        }
        if url::Url::parse(url).is_err() {
            bail!("--base-url {url:?} is not a valid address");
        }
        if self.model.trim().is_empty() || self.model.contains(char::is_control) {
            bail!("--model is required");
        }
        if self.engine.is_empty()
            || self.engine.len() > 32
            || !self
                .engine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("--engine may use letters, digits and '-' only");
        }
        if self
            .key
            .as_deref()
            .is_some_and(|k| k.is_empty() || k.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            bail!("the key is empty or has spaces in it");
        }
        Ok(())
    }

    /// A guess at the engine from a local address's port, for the name shown.
    pub fn engine_for(base_url: &str) -> &'static str {
        let port = url::Url::parse(base_url).ok().and_then(|u| u.port());
        match port {
            Some(11434) => "ollama",
            Some(1234) => "lmstudio",
            Some(8080) => "llamacpp",
            _ => "custom",
        }
    }

    /// A display name for an engine id.
    pub fn name_for(engine: &str) -> String {
        match engine {
            "ollama" => "Ollama".into(),
            "lmstudio" => "LM Studio".into(),
            "llamacpp" => "llama.cpp".into(),
            "mullama" => "mullama".into(),
            "vllm" => "vLLM".into(),
            "custom" => "Your AI service".into(),
            other => other.to_string(),
        }
    }
}

/// Error text from the agent: its `{"error": …}` or the body itself.
fn reason(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().chars().take(300).collect())
}

/// Offer `offer` to the agent and have it set up its platform with it.
pub fn configure(chat: &AgentChat, offer: &Offer) -> Result<()> {
    offer.validate()?;
    let body = serde_json::to_value(offer)?;
    let (status, text) = chat.request("PUT", "/api/v1/local-ai", Some(&body))?;
    match status {
        200..=299 => {}
        404 | 405 => bail!("this agent's image does not support setting its AI from here"),
        _ => bail!(
            "the agent refused the settings (HTTP {status}): {}",
            reason(&text)
        ),
    }
    let (status, text) = chat.request("POST", "/api/v1/local-ai/use", None)?;
    match status {
        200..=299 => Ok(()),
        // Older pages: the form handler, which redirects to the chat when
        // it worked and shows the setup page again when it didn't.
        404 | 405 if text.trim().is_empty() => {
            let (status, text) = chat.request("POST", "/setup/local-ai", None)?;
            match status {
                300..=399 => Ok(()),
                _ => bail!(
                    "the agent could not use this AI (HTTP {status}): {}",
                    reason(&text)
                ),
            }
        }
        _ => bail!(
            "the agent could not use this AI (HTTP {status}): {}",
            reason(&text)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::prelude::*;

    fn offer() -> Offer {
        Offer {
            engine: "ollama".into(),
            name: "Ollama".into(),
            base_url: "http://10.0.2.2:11434/v1".into(),
            model: "llama3.2:3b".into(),
            key: None,
        }
    }

    fn chat_for(server: &MockServer) -> AgentChat {
        server.mock(|when, then| {
            when.method(GET).path("/api/chat/info");
            then.status(200)
                .header("Set-Cookie", "s=1; Path=/")
                .json_body(serde_json::json!({ "ready": false }));
        });
        let base = server.base_url();
        AgentChat::new(Box::new(move || Ok(format!("{base}/?token=t"))))
    }

    #[test]
    fn offers_are_checked_here_first() {
        assert!(offer().validate().is_ok());
        for bad in [
            Offer {
                base_url: "file:///etc/passwd".into(),
                ..offer()
            },
            Offer {
                base_url: "http://a b/v1".into(),
                ..offer()
            },
            Offer {
                model: " ".into(),
                ..offer()
            },
            Offer {
                engine: "a b".into(),
                ..offer()
            },
            Offer {
                key: Some("two words".into()),
                ..offer()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert_eq!(Offer::engine_for("http://10.0.2.2:11434/v1"), "ollama");
        assert_eq!(Offer::engine_for("https://api.example.test/v1"), "custom");
        assert_eq!(Offer::name_for("lmstudio"), "LM Studio");
        let json = serde_json::to_value(offer()).expect("json");
        assert!(json.get("key").is_none(), "no key, no field");
    }

    #[test]
    fn the_offer_is_stored_then_used() {
        let server = MockServer::start();
        let chat = chat_for(&server);
        let put = server.mock(|when, then| {
            when.method(PUT)
                .path("/api/v1/local-ai")
                .json_body(serde_json::to_value(offer()).expect("json"));
            then.status(204);
        });
        let used = server.mock(|when, then| {
            when.method(POST).path("/api/v1/local-ai/use");
            then.status(204);
        });
        configure(&chat, &offer()).expect("configured");
        put.assert();
        used.assert();
    }

    #[test]
    fn refusals_say_why_and_older_pages_use_the_form() {
        let server = MockServer::start();
        let chat = chat_for(&server);
        server.mock(|when, then| {
            when.method(PUT).path("/api/v1/local-ai");
            then.status(204);
        });
        server.mock(|when, then| {
            when.method(POST).path("/api/v1/local-ai/use");
            then.status(502)
                .json_body(serde_json::json!({ "error": "Nothing answers at that address." }));
        });
        let error = configure(&chat, &offer()).expect_err("unreachable");
        assert!(
            format!("{error:#}").contains("Nothing answers"),
            "{error:#}"
        );

        let older = MockServer::start();
        let chat = chat_for(&older);
        older.mock(|when, then| {
            when.method(PUT).path("/api/v1/local-ai");
            then.status(204);
        });
        let form = older.mock(|when, then| {
            when.method(POST).path("/setup/local-ai");
            then.status(303).header("Location", "/chat");
        });
        configure(&chat, &offer()).expect("form");
        form.assert();
    }
}
