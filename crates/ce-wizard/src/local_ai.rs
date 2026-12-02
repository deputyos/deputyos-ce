// SPDX-License-Identifier: Apache-2.0
//! AI the owner chose for this agent by address: an OpenAI-compatible server
//! on the computer the agent runs on (Ollama, LM Studio, llama.cpp, mullama,
//! vLLM, Jan; reached as `http://10.0.2.2:<port>/v1`) or any other
//! OpenAI-compatible endpoint.
//!
//! The host's `deputyos-ce ai set` stores the offer with
//! `PUT /api/v1/local-ai`. Guided setup then lists it first, with no key to
//! paste; `POST /api/v1/local-ai/use` (and `POST /setup/local-ai`) connects
//! the agent to it. deputyOS CE bundles no model engine.

use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    Json,
};
use deputyctl::model::Provider;
use serde::{Deserialize, Serialize};

use crate::{apply, provider_check, routes::AppState};

/// The provider id written to `active-provider` when local AI is in use.
pub const PROVIDER_ID: &str = "local-ai";
const KEY_VAR: &str = "LOCAL_AI_API_KEY";
/// Local servers rarely ask for a key; platforms still want one set.
const NO_KEY: &str = "local";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    /// `ollama`, `lmstudio`, `llamacpp`, `mullama`, `vllm`, `jan` or `custom`.
    pub engine: String,
    /// Shown to the user, e.g. "Ollama".
    pub name: String,
    /// OpenAI-compatible base as the agent reaches it, ending in `/v1`.
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Offer {
    fn validate(&self) -> Result<(), &'static str> {
        let url = self.base_url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://"))
            || url.len() > 512
            || url.contains(char::is_whitespace)
        {
            return Err("base_url must be an http(s) address");
        }
        if self.model.trim().is_empty()
            || self.model.len() > 256
            || self.model.contains(char::is_control)
        {
            return Err("model is required");
        }
        if self.name.len() > 64
            || self.engine.len() > 32
            || !self
                .engine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("invalid engine");
        }
        if self.key.as_deref().is_some_and(|k| {
            k.len() > 4096 || k.chars().any(|c| c.is_whitespace() || c.is_control())
        }) {
            return Err("invalid key");
        }
        Ok(())
    }

    pub fn provider(&self) -> Provider {
        Provider {
            id: PROVIDER_ID.into(),
            display_name: format!("AI on this computer ({})", self.name),
            kind: "openai-compatible".into(),
            endpoint_default: self.base_url.trim_end_matches('/').into(),
            key_env_var: KEY_VAR.into(),
            key_format: String::new(),
            default_model: self.model.clone(),
            supported_models_hint: String::new(),
        }
    }

    fn key(&self) -> &str {
        self.key
            .as_deref()
            .filter(|k| !k.is_empty())
            .unwrap_or(NO_KEY)
    }
}

fn offer_path(app: &AppState) -> std::path::PathBuf {
    apply::root(app.apply_mode, app.dev_out.as_deref()).join("etc/deputyos/local-ai.json")
}

pub fn load(app: &AppState) -> Option<Offer> {
    let raw = std::fs::read(offer_path(app)).ok()?;
    serde_json::from_slice::<Offer>(&raw)
        .ok()
        .filter(|o| o.validate().is_ok())
}

fn active(app: &AppState) -> bool {
    let root = apply::root(app.apply_mode, app.dev_out.as_deref());
    std::fs::read_to_string(root.join("etc/deputyos/active-provider"))
        .is_ok_and(|p| p.trim() == PROVIDER_ID)
}

#[derive(Serialize)]
struct Status {
    offer: Option<PublicOffer>,
    active: bool,
}

#[derive(Serialize)]
struct PublicOffer {
    engine: String,
    name: String,
    base_url: String,
    model: String,
    has_key: bool,
}

pub async fn get(State(app): State<AppState>) -> Response {
    let offer = load(&app).map(|o| PublicOffer {
        has_key: o.key.as_deref().is_some_and(|k| !k.is_empty()),
        engine: o.engine,
        name: o.name,
        base_url: o.base_url,
        model: o.model,
    });
    Json(Status {
        offer,
        active: active(&app),
    })
    .into_response()
}

pub async fn put(State(app): State<AppState>, Json(offer): Json<Offer>) -> Response {
    if let Err(message) = offer.validate() {
        return (StatusCode::BAD_REQUEST, message).into_response();
    }
    let body = serde_json::to_string_pretty(&offer).unwrap_or_default();
    match apply::write_atomic(&offer_path(&app), &body, 0o600) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn delete(State(app): State<AppState>) -> Response {
    let _ = std::fs::remove_file(offer_path(&app));
    StatusCode::NO_CONTENT.into_response()
}

/// Why connecting failed, for the user.
#[derive(Debug, PartialEq, Eq)]
pub enum UseError {
    NoOffer,
    Unsupported,
    Unreachable,
    KeyRejected,
    Configure,
}

impl UseError {
    /// The message key in the wizard's catalogs.
    pub fn key(&self) -> &'static str {
        match self {
            Self::NoOffer => "local.errorNoOffer",
            Self::Unsupported => "local.errorUnsupported",
            Self::Unreachable => "local.errorUnreachable",
            Self::KeyRejected => "local.errorKeyRejected",
            Self::Configure => "local.errorConfigure",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::NoOffer => "No AI on this computer has been offered to this agent. Turn it on in the deputyOS app's Settings → Local AI.",
            Self::Unsupported => "This agent's software can't be connected automatically.",
            Self::Unreachable => "The agent can't reach the AI app on your computer. Check that it is running and serving its API, then try again.",
            Self::KeyRejected => "The AI app on your computer did not accept the key.",
            Self::Configure => "We couldn't finish connecting the agent. Your files are safe; please try again.",
        }
    }
}

/// Check the server answers from inside the agent, then connect the platform.
pub async fn connect(app: &AppState) -> Result<(), UseError> {
    let offer = load(app).ok_or(UseError::NoOffer)?;
    let provider = offer.provider();
    let (profile, adapter) = crate::setup::installed_profile(app)
        .and_then(|m| crate::profiles::adapter_for(&m.profile.id).map(|a| (m, a)))
        .ok_or(UseError::Unsupported)?;
    if !adapter.supports(&provider) {
        return Err(UseError::Unsupported);
    }
    let key = offer.key().to_string();
    let (check_provider, check_key) = (provider.clone(), key.clone());
    let checked = tokio::task::spawn_blocking(move || {
        provider_check::check_with(
            &check_provider,
            &check_key,
            &check_provider.endpoint_default,
            Duration::from_secs(8),
        )
    })
    .await;
    match checked {
        Ok(provider_check::CheckResult::Ok) => {}
        Ok(provider_check::CheckResult::HttpError {
            status: 401 | 403, ..
        }) => return Err(UseError::KeyRejected),
        _ => return Err(UseError::Unreachable),
    }
    crate::setup::finish(app, adapter, profile, provider, key, false)
        .await
        .map_err(|error| {
            tracing::warn!(
                error = format!("{error:#}"),
                "could not connect the platform to local AI"
            );
            UseError::Configure
        })
}

#[derive(Debug, Default, Deserialize)]
pub struct UseQuery {
    /// Only connect an agent nobody has set up yet, so it never replaces an
    /// AI the owner chose.
    #[serde(default)]
    pub if_new: bool,
}

pub async fn use_it(
    State(app): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<UseQuery>,
) -> Response {
    if query.if_new && app.state.lock().expect("state lock").completed_at.is_some() {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "This agent already has its AI set up.",
                "already_set_up": true,
            })),
        )
            .into_response();
    }
    match connect(&app).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => {
            let status = match error {
                UseError::NoOffer => StatusCode::NOT_FOUND,
                UseError::Unsupported => StatusCode::CONFLICT,
                UseError::Unreachable | UseError::KeyRejected => StatusCode::BAD_GATEWAY,
                UseError::Configure => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (
                status,
                Json(serde_json::json!({ "error": error.message() })),
            )
                .into_response()
        }
    }
}

/// Guided setup's one-click button.
pub async fn setup_post(State(app): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    let display = crate::i18n::Display::from_request(None, None, &headers);
    match connect(&app).await {
        Ok(()) => Redirect::to("/chat").into_response(),
        Err(error) => {
            crate::setup::render(&app, &display, None, Some(&display.t(error.key(), &[])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Offer {
        Offer {
            engine: "ollama".into(),
            name: "Ollama".into(),
            base_url: "http://10.0.2.2:11434/v1/".into(),
            model: "llama3.2:3b".into(),
            key: None,
        }
    }

    #[test]
    fn an_offer_becomes_an_openai_compatible_provider_without_a_key() {
        let o = offer();
        assert!(o.validate().is_ok());
        let p = o.provider();
        assert_eq!(p.id, PROVIDER_ID);
        assert_eq!(p.kind, "openai-compatible");
        assert_eq!(p.endpoint_default, "http://10.0.2.2:11434/v1");
        assert_eq!(p.default_model, "llama3.2:3b");
        assert_eq!(o.key(), NO_KEY);
        assert!(crate::profiles::openai_style(&p));
    }

    #[test]
    fn any_openai_compatible_address_works_with_its_own_key() {
        let o = Offer {
            engine: "mullama".into(),
            name: "mullama".into(),
            base_url: "http://10.0.2.2:11483/v1".into(),
            model: "LFM2.5-350M".into(),
            key: Some("sk-abc_DEF-123".into()),
        };
        assert!(o.validate().is_ok());
        let p = o.provider();
        assert_eq!(p.display_name, "AI on this computer (mullama)");
        assert_eq!(p.default_model, "LFM2.5-350M");
        assert_eq!(o.key(), "sk-abc_DEF-123");
        assert!(crate::profiles::openai_style(&p));
    }

    #[test]
    fn bad_offers_are_refused() {
        let mut o = offer();
        o.base_url = "file:///etc/passwd".into();
        assert!(o.validate().is_err());
        let mut o = offer();
        o.model = " ".into();
        assert!(o.validate().is_err());
        let mut o = offer();
        o.engine = "../x".into();
        assert!(o.validate().is_err());
        let mut o = offer();
        o.key = Some("two words".into());
        assert!(o.validate().is_err());
    }
}
