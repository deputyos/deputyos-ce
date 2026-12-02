// SPDX-License-Identifier: Apache-2.0
//! Axum router + handlers.
//!
//! State lives in [`AppState`], shared via `Arc`. Each route handler reads
//! the current wizard state, optionally mutates it, persists, and renders a
//! response. Auth is a tiny middleware that gates every route except
//! `/healthz` and `/static/*`; a path that isn't a route is a 404.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use serde::Deserialize;

use deputyctl::limits::Limits;
use deputyctl::manifest::Manifest;
use deputyctl::model::{Provider, ProvidersFile};

use crate::apply::{self, ApplyMode};
use crate::auth::{
    extract_session_cookie, set_cookie_header, AuthOutcome, AuthState, COOKIE_NAME_DEV,
    COOKIE_NAME_PROD,
};
use crate::chat::{self, AgentReply, ChatTurn};
use crate::provider_check::{self, CheckResult};
use crate::state::{self, Step, WizardState};
use crate::templates::{self, ProfileChoice, ProviderChoice};

#[derive(Clone)]
pub struct AppState {
    pub auth: AuthState,
    pub state_file: PathBuf,
    pub state: Arc<Mutex<WizardState>>,
    pub providers: Arc<ProvidersFile>,
    pub profiles: Arc<Vec<(String, Manifest)>>,
    pub limits: Arc<Option<Limits>>,
    pub apply_mode: ApplyMode,
    /// In dev mode, root for the mirrored output tree. `None` means "use the
    /// default resolution" (`DEPUTYWIZARD_DEV_OUT` env var or `./dev-out`).
    pub dev_out: Option<PathBuf>,
    pub secure_cookies: bool,
    /// Pending provider key, set at step 3 and cleared by the apply step.
    /// Lives only in memory; never written to the wizard state file.
    pub pending_secret: Arc<Mutex<Option<PendingSecret>>>,
    /// Optional override of the agent base URL used by `/chat`. Tests set
    /// this to a local mock; in production the app derives it from the
    /// active profile's `[health].http_check`.
    pub agent_base_override: Option<String>,
    /// Optional override of the chat history file path. Tests pin this to
    /// a tempdir so they can run in parallel without colliding on a shared
    /// env var. In production this is `None` and the path is derived from
    /// the active profile's `data_dir`.
    pub chat_history_override: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct PendingSecret {
    pub provider_id: String,
    pub api_key: String,
}

impl AppState {
    pub fn cookie_name(&self) -> &'static str {
        if self.secure_cookies {
            COOKIE_NAME_PROD
        } else {
            COOKIE_NAME_DEV
        }
    }
}

/// Top-level router.
pub fn router(app: AppState) -> Router {
    let auth_layer = middleware::from_fn_with_state(app.clone(), require_auth);

    let protected = Router::new()
        .route("/", get(get_index))
        .route("/wizard", get(get_index))
        .route("/setup", get(crate::setup::get).post(crate::setup::post))
        .route("/setup/local-ai", post(crate::local_ai::setup_post))
        .route(
            "/api/v1/local-ai",
            get(crate::local_ai::get)
                .put(crate::local_ai::put)
                .delete(crate::local_ai::delete),
        )
        .route("/api/v1/local-ai/use", post(crate::local_ai::use_it))
        .route(
            "/api/v1/routines",
            get(crate::routines::get_list).post(crate::routines::post),
        )
        .route(
            "/api/v1/routines/:id",
            axum::routing::patch(crate::routines::patch).delete(crate::routines::remove),
        )
        .route("/api/v1/routines/:id/run", post(crate::routines::run))
        .route("/api/v1/memory", get(crate::memory::list))
        .route("/api/v1/memory/forget-all", post(crate::memory::forget))
        .route("/api/v1/memory/export", get(crate::memory::download))
        .route(
            "/api/v1/memory/:id",
            axum::routing::put(crate::memory::put).delete(crate::memory::delete),
        )
        .route(
            "/api/v1/persona",
            get(crate::memory::get_persona).put(crate::memory::put_persona),
        )
        .route("/wizard/system", get(get_system).post(post_system))
        .route("/wizard/profile", get(get_profile).post(post_profile))
        .route("/wizard/provider", get(get_provider).post(post_provider))
        .route("/wizard/channels", get(get_channels).post(post_channels))
        .route("/wizard/egress", get(get_egress).post(post_egress))
        .route("/wizard/ssh", get(get_ssh).post(post_ssh))
        .route("/wizard/drives", get(get_drives).post(post_drives))
        .route("/wizard/review", get(get_review))
        .route("/wizard/review/apply", post(post_apply))
        .route("/wizard/done", get(get_done))
        .route("/chat", get(get_chat))
        .route("/chat/assets/*path", get(crate::chat_api::page_asset))
        .route("/chat/message", post(post_chat_message))
        .route("/api/chat/info", get(crate::chat_api::info))
        .route(
            "/api/chat/conversations",
            get(crate::chat_api::list).post(crate::chat_api::create),
        )
        .route(
            "/api/chat/conversations/:id",
            axum::routing::patch(crate::chat_api::rename).delete(crate::chat_api::remove),
        )
        .route(
            "/api/chat/conversations/:id/messages",
            get(crate::chat_api::messages).post(crate::chat_api::send),
        )
        .route(
            "/api/chat/uploads",
            post(crate::chat_api::upload).layer(axum::extract::DefaultBodyLimit::max(
                crate::chat_api::MAX_UPLOAD_BYTES + 1024,
            )),
        )
        .route("/api/chat/files/:id", get(crate::chat_api::file))
        .route("/mounts", get(get_mounts).post(post_mounts_add))
        .route("/mounts/remove", post(post_mounts_remove))
        .route("/mounts/network-add", post(post_mounts_network_add))
        // Only on routes that exist: anything else is a plain 404, signed in
        // or not.
        .route_layer(auth_layer);

    let style_css = templates::STYLE_CSS;
    let public = Router::new().route("/healthz", get(healthz)).route(
        "/static/style.css",
        get(move || async move {
            (
                [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                style_css,
            )
        }),
    );

    public.merge(protected).with_state(app)
}

// ---------------------------------------------------------------------------
// Auth middleware
// ---------------------------------------------------------------------------

/// Browsers send 127.0.0.1 cookies to every port, so a page on another
/// loopback port (such as the platform UI behind the App proxy) could post
/// to the wizard with the owner's session. Refuse a loopback `Origin` that
/// is not this server's own address.
fn cross_port_loopback(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(authority) = origin.strip_prefix("http://") else {
        return false;
    };
    let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
    if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
        return false;
    }
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|own| !own.eq_ignore_ascii_case(authority))
}

#[derive(Debug, Default, Deserialize)]
struct TokenQuery {
    #[serde(default)]
    token: Option<String>,
}

async fn require_auth(
    State(app): State<AppState>,
    headers: HeaderMap,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    if crate::app_proxy::is_unsafe_method(req.method()) && cross_port_loopback(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request refused").into_response();
    }
    // Pull token from query string or Authorization: Bearer.
    let qs = req.uri().query().unwrap_or("");
    let q: TokenQuery = serde_urlencoded::from_str(qs).unwrap_or_default();
    let token = q.token.or_else(|| {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer ").map(String::from))
    });

    let cookie_header = headers
        .get(header::COOKIE)
        .and_then(|h| h.to_str().ok())
        .map(String::from);
    let cookie_value =
        extract_session_cookie(cookie_header.as_deref(), crate::auth::COOKIE_NAME_DESKTOP)
            .filter(|value| app.auth.is_desktop_session(value))
            .or_else(|| extract_session_cookie(cookie_header.as_deref(), app.cookie_name()));

    let outcome = app
        .auth
        .check_or_issue(token.as_deref(), cookie_value.as_deref());
    match outcome {
        AuthOutcome::Authorized { issue } => {
            let mut response = next.run(req).await;
            if let Some(session) = issue {
                let desktop = app.auth.is_desktop_session(&session);
                let name = if desktop {
                    crate::auth::COOKIE_NAME_DESKTOP
                } else {
                    app.cookie_name()
                };
                let cookie = set_cookie_header(name, &session, app.secure_cookies && !desktop);
                if let Ok(v) = HeaderValue::from_str(&cookie) {
                    response.headers_mut().append(header::SET_COOKIE, v);
                }
            }
            response
        }
        AuthOutcome::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            templates::page_unauthorized(),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Healthz / index
// ---------------------------------------------------------------------------

async fn healthz() -> &'static str {
    "ok"
}

#[derive(Debug, Default, Deserialize)]
struct DisplayQuery {
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    theme: Option<String>,
    /// A prompt to type into a new chat.
    #[serde(default)]
    draft: Option<String>,
}

impl DisplayQuery {
    /// The requested language and theme, carried to the next page.
    fn suffix(&self) -> String {
        let mut parts = Vec::new();
        if let Some(lang) = self.lang.as_deref().filter(|l| {
            !l.is_empty()
                && l.len() <= 16
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            parts.push(format!("lang={lang}"));
        }
        if let Some(theme) = self
            .theme
            .as_deref()
            .filter(|t| matches!(*t, "light" | "dark"))
        {
            parts.push(format!("theme={theme}"));
        }
        if let Some(draft) = self
            .draft
            .as_deref()
            .filter(|d| !d.is_empty() && d.len() <= 8000)
        {
            parts.push(format!("draft={}", crate::chat_api::urlencode(draft)));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("?{}", parts.join("&"))
        }
    }
}

async fn get_index(State(app): State<AppState>, Query(display): Query<DisplayQuery>) -> Response {
    let state = app.state.lock().expect("state lock");
    let destination = if state.completed_at.is_none() {
        "/setup"
    } else if state.answers.guided_setup {
        "/chat"
    } else {
        "/wizard/done"
    };
    Redirect::to(&format!("{destination}{}", display.suffix())).into_response()
}

fn step_url(s: Step) -> String {
    match s {
        Step::Done => "/wizard/done".into(),
        _ => format!("/wizard/{}", s.slug()),
    }
}

// ---------------------------------------------------------------------------
// Step 1: system (hostname + timezone)
// ---------------------------------------------------------------------------

async fn get_system(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let html = templates::step_system(&s, app.limits.as_ref().as_ref(), None);
    Html(html).into_response()
}

#[derive(Debug, Deserialize)]
struct SystemForm {
    hostname: String,
    timezone: String,
}

async fn post_system(State(app): State<AppState>, Form(f): Form<SystemForm>) -> Response {
    let hostname = f.hostname.trim().to_string();
    let timezone = f.timezone.trim().to_string();
    let err = validate_hostname(&hostname).err().or_else(|| {
        if timezone.is_empty() || timezone.contains(char::is_whitespace) {
            Some("Timezone must be a non-empty IANA name (e.g. UTC, America/Los_Angeles).".into())
        } else {
            None
        }
    });
    if let Some(e) = err {
        return render_step_with_error(&app, Step::System, &e);
    }
    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.hostname = Some(hostname);
        g.answers.timezone = Some(timezone);
        g.step = Step::Profile;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Profile)).into_response()
}

fn validate_hostname(h: &str) -> Result<(), String> {
    if h.is_empty() {
        return Err("Hostname is required.".into());
    }
    if h.len() > 63 {
        return Err("Hostname must be 63 characters or fewer.".into());
    }
    if !h
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("Hostname may only contain lowercase letters, digits, and hyphens.".into());
    }
    if h.starts_with('-') || h.ends_with('-') {
        return Err("Hostname must not start or end with a hyphen.".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Step 2: profile
// ---------------------------------------------------------------------------

async fn get_profile(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let choices = profile_choices(&app);
    let html = templates::step_profile(&s, app.limits.as_ref().as_ref(), &choices, None);
    Html(html).into_response()
}

fn profile_choices(app: &AppState) -> Vec<ProfileChoice> {
    app.profiles
        .iter()
        .map(|(_, m)| ProfileChoice {
            id: m.profile.id.clone(),
            display_name: m.profile.display_name.clone(),
            version: m.version.as_ref().and_then(|v| {
                deputyctl::software::platform_version(&deputyctl::software::Root::default(), v)
            }),
            min_ram_mb: m.profile.min_ram_mb,
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct ProfileForm {
    profile: String,
}

async fn post_profile(State(app): State<AppState>, Form(f): Form<ProfileForm>) -> Response {
    let id = f.profile.trim().to_string();
    if !app.profiles.iter().any(|(_, m)| m.profile.id == id) {
        return render_step_with_error(&app, Step::Profile, "Unknown profile id.");
    }
    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.profile = Some(id);
        g.step = Step::Provider;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Provider)).into_response()
}

// ---------------------------------------------------------------------------
// Step 3: provider
// ---------------------------------------------------------------------------

async fn get_provider(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let choices = provider_choices(&app);
    let html = templates::step_provider(&s, app.limits.as_ref().as_ref(), &choices, None);
    Html(html).into_response()
}

/// The providers in `providers.json`. `openrouter` is the pre-selected
/// default.
fn provider_choices(app: &AppState) -> Vec<ProviderChoice> {
    app.providers
        .providers
        .iter()
        .map(|p| ProviderChoice {
            id: p.id.clone(),
            display_name: p.display_name.clone(),
            key_env_var: p.key_env_var.clone(),
            key_format: p.key_format.clone(),
            default: p.id == "openrouter",
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct ProviderForm {
    provider: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    skip_validation: Option<String>,
}

async fn post_provider(State(app): State<AppState>, Form(f): Form<ProviderForm>) -> Response {
    let provider_id = f.provider.trim().to_string();
    let key = f.api_key;
    let skip_validation = f.skip_validation.is_some();

    let provider = app
        .providers
        .providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned();
    let provider = match provider {
        Some(p) => p,
        None => return render_step_with_error(&app, Step::Provider, "Unknown provider id."),
    };
    if key.trim().is_empty() {
        return render_step_with_error(&app, Step::Provider, "API key is required.");
    }

    // Round-trip validation. The check itself blocks on a network call;
    // run it on a tokio blocking thread so the runtime stays responsive.
    if !skip_validation {
        let provider_for_check = provider.clone();
        let key_for_check = key.clone();
        let result = tokio::task::spawn_blocking(move || {
            provider_check::check(&provider_for_check, &key_for_check)
        })
        .await
        .unwrap_or(CheckResult::Network {
            message: "validation task panicked".into(),
        });
        if !result.is_ok() {
            let msg = match result {
                CheckResult::HttpError { status, hint } => {
                    format!("Provider returned HTTP {status}. {hint} (or tick \"Skip validation\")")
                }
                CheckResult::Network { message } => format!(
                    "Could not reach provider: {message}. \
                     Check your network, or tick \"Skip validation\" to bypass."
                ),
                _ => unreachable!("is_ok handled Ok and Skipped above"),
            };
            return render_step_with_error(&app, Step::Provider, &msg);
        }
    }

    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.provider = Some(provider_id.clone());
        g.step = Step::Channels;
        let _ = state::save(&app.state_file, &g);
    }
    *app.pending_secret.lock().expect("pending lock") = Some(PendingSecret {
        provider_id,
        api_key: key,
    });
    Redirect::to(&step_url(Step::Channels)).into_response()
}

// ---------------------------------------------------------------------------
// Step 4: channels
// ---------------------------------------------------------------------------

async fn get_channels(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let (supported, disabled) = channel_lists(&app, &s);
    let html = templates::step_channels(
        &s,
        app.limits.as_ref().as_ref(),
        &supported,
        &disabled,
        None,
    );
    Html(html).into_response()
}

fn channel_lists(app: &AppState, s: &WizardState) -> (Vec<String>, Vec<String>) {
    let supported = s
        .answers
        .profile
        .as_deref()
        .and_then(|id| {
            app.profiles
                .iter()
                .find(|(_, m)| m.profile.id == id)
                .and_then(|(_, m)| m.channels.as_ref().map(|c| c.supported.clone()))
        })
        .unwrap_or_default();
    let disabled = app
        .limits
        .as_ref()
        .as_ref()
        .map(|l| l.capabilities.channels_disabled_by_ram.clone())
        .unwrap_or_default();
    (supported, disabled)
}

async fn post_channels(State(app): State<AppState>, body: String) -> Response {
    // Manual parse: `Form` would only give us the last `channels` value.
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(&body).unwrap_or_default();
    let chosen: Vec<String> = pairs
        .into_iter()
        .filter(|(k, _)| k == "channels")
        .map(|(_, v)| v)
        .collect();

    let s = app.state.lock().expect("state lock").clone();
    let (supported, disabled) = channel_lists(&app, &s);
    let chosen_set: std::collections::BTreeSet<&String> = chosen.iter().collect();

    // Reject channels not in the profile's supported list.
    if let Some(unknown) = chosen.iter().find(|c| !supported.contains(c)) {
        return render_step_with_error(
            &app,
            Step::Channels,
            &format!("Channel '{unknown}' is not supported by this profile."),
        );
    }

    // Reject channels disabled by limits.
    let blocked: Vec<&String> = disabled.iter().filter(|d| chosen_set.contains(d)).collect();
    if !blocked.is_empty() {
        let names = blocked
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let msg = format!(
            "{names} disabled by RAM tier on this device. Upgrade to a higher-RAM target to enable.",
        );
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Html(templates::step_channels(
                &s,
                app.limits.as_ref().as_ref(),
                &supported,
                &disabled,
                Some(&msg),
            )),
        )
            .into_response();
    }

    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.channels = chosen;
        g.step = Step::Egress;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Egress)).into_response()
}

// ---------------------------------------------------------------------------
// Step 5: egress (M5.5)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct EgressForm {
    egress_mode: String,
}

async fn get_egress(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let (mode, hosts) = profile_egress_hints(&app, &s);
    let html = templates::step_egress(&s, app.limits.as_ref().as_ref(), &mode, &hosts);
    Html(html).into_response()
}

async fn post_egress(State(app): State<AppState>, Form(f): Form<EgressForm>) -> Response {
    let mode = f.egress_mode.trim().to_string();
    if !matches!(mode.as_str(), "open" | "whitelist" | "airgap") {
        return render_step_with_error(&app, Step::Egress, "Choose open, whitelist, or airgap.");
    }
    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.egress_mode = Some(mode);
        g.step = Step::Ssh;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Ssh)).into_response()
}

// ---------------------------------------------------------------------------
// Step 6: ssh
// ---------------------------------------------------------------------------

async fn get_ssh(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let html = templates::step_ssh(&s, app.limits.as_ref().as_ref(), None);
    Html(html).into_response()
}

#[derive(Debug, Deserialize)]
struct SshForm {
    ssh_keys: String,
}

async fn post_ssh(State(app): State<AppState>, Form(f): Form<SshForm>) -> Response {
    let keys: Vec<String> = f
        .ssh_keys
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    for k in &keys {
        if let Err(e) = validate_ssh_key(k) {
            return render_step_with_error(&app, Step::Ssh, &e);
        }
    }
    if keys.is_empty() {
        return render_step_with_error(&app, Step::Ssh, "At least one SSH key is required.");
    }
    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.ssh_keys = keys;
        g.step = Step::Drives;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Drives)).into_response()
}

fn validate_ssh_key(k: &str) -> Result<(), String> {
    let prefixes = [
        "ssh-rsa ",
        "ssh-ed25519 ",
        "ssh-ecdsa ",
        "ecdsa-sha2-nistp256 ",
        "ecdsa-sha2-nistp384 ",
        "ecdsa-sha2-nistp521 ",
        "sk-ssh-ed25519@openssh.com ",
        "sk-ecdsa-sha2-nistp256@openssh.com ",
    ];
    if !prefixes.iter().any(|p| k.starts_with(p)) {
        return Err(format!(
            "SSH key must start with a known algorithm prefix (got: {})",
            k.split_whitespace().next().unwrap_or("?")
        ));
    }
    if k.split_whitespace().count() < 2 {
        return Err("SSH key must include a key body after the algorithm prefix.".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Step 7: drives (hybrid). Surfaces configured mounts + the active
// profile's suggested paths and links to the standalone /mounts page for
// add/revoke. The step itself only flips `drives_acknowledged`; it does not
// mutate the mounts policy (mounts are live-mutable, not a one-shot choice).
// ---------------------------------------------------------------------------

async fn get_drives(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let entries = tokio::task::spawn_blocking(|| deputyctl::mounts::list(None))
        .await
        .unwrap_or_else(|_| Ok(Vec::new()))
        .unwrap_or_default();
    let (suggested, default_mode) = profile_mounts_hints(&app, &s);
    let html = templates::step_drives(
        &s,
        app.limits.as_ref().as_ref(),
        &entries,
        &suggested,
        &default_mode,
        None,
    );
    Html(html).into_response()
}

#[derive(Debug, Deserialize)]
struct DrivesForm {}

async fn post_drives(State(app): State<AppState>, Form(_f): Form<DrivesForm>) -> Response {
    {
        let mut g = app.state.lock().expect("state lock");
        g.answers.drives_acknowledged = true;
        g.step = Step::Review;
        let _ = state::save(&app.state_file, &g);
    }
    Redirect::to(&step_url(Step::Review)).into_response()
}

/// Pull the active profile's `[mounts]` hints (suggested paths + default mode)
/// for the Drives step. Returns `(Vec::new(), "ro")` when the profile has no
/// `[mounts]` section or no profile is chosen yet — the step renders a muted
/// "no suggestions" line in that case.
fn profile_mounts_hints(app: &AppState, s: &state::WizardState) -> (Vec<String>, String) {
    let id = match s.answers.profile.as_deref() {
        Some(id) => id,
        None => return (Vec::new(), "ro".into()),
    };
    let manifest = match app.profiles.iter().find(|(_, m)| m.profile.id == id) {
        Some((_, m)) => m,
        None => return (Vec::new(), "ro".into()),
    };
    match &manifest.mounts {
        Some(sec) => (
            sec.suggested_paths.clone(),
            if sec.default_mode.is_empty() {
                "ro".into()
            } else {
                sec.default_mode.clone()
            },
        ),
        None => (Vec::new(), "ro".into()),
    }
}

/// Resolve the active profile's `[default_egress]` hints for the Egress step
/// (M5.5 Lane F): a recommended mode to pre-select and a starter allow-list
/// to show as hints. Returns `("open", [])` when no profile is chosen or the
/// profile declares no `[default_egress]` section — the wizard's open default.
fn profile_egress_hints(app: &AppState, s: &state::WizardState) -> (String, Vec<String>) {
    let id = match s.answers.profile.as_deref() {
        Some(id) => id,
        None => return ("open".into(), Vec::new()),
    };
    let manifest = match app.profiles.iter().find(|(_, m)| m.profile.id == id) {
        Some((_, m)) => m,
        None => return ("open".into(), Vec::new()),
    };
    match &manifest.default_egress {
        Some(sec) => (
            if sec.mode.is_empty() {
                "open".into()
            } else {
                sec.mode.clone()
            },
            sec.allow_hosts.clone(),
        ),
        None => ("open".into(), Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// Final step: review + apply
// ---------------------------------------------------------------------------

async fn get_review(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let html = templates::step_review(&s, app.limits.as_ref().as_ref());
    Html(html).into_response()
}

async fn post_apply(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let pending = app.pending_secret.lock().expect("pending lock").take();

    let provider: Option<Provider> = s
        .answers
        .provider
        .as_deref()
        .and_then(|id| app.providers.providers.iter().find(|p| p.id == id))
        .cloned();
    let provider_secret = match (provider.as_ref(), pending.as_ref()) {
        (Some(p), Some(ps)) if ps.provider_id == p.id => Some((p, ps.api_key.as_str())),
        _ => None,
    };

    let active_manifest = s
        .answers
        .profile
        .as_deref()
        .and_then(|id| app.profiles.iter().find(|(_, m)| m.profile.id == id));
    let ports: Vec<u16> = active_manifest
        .map(|(_, m)| m.service.ports.clone())
        .unwrap_or_default();
    let unit = active_manifest.map(|(_, m)| m.service.unit.as_str());

    match apply::apply(
        app.apply_mode,
        app.dev_out.as_deref(),
        &s.answers,
        provider_secret,
        &ports,
        unit,
    ) {
        Ok(_report) => {
            {
                let mut g = app.state.lock().expect("state lock");
                g.step = Step::Done;
                g.completed_at = Some(now_rfc3339());
                let _ = state::save(&app.state_file, &g);
            }
            crate::setup::after_platform_configured(&app);
            Redirect::to("/wizard/done").into_response()
        }
        Err(e) => render_step_with_error(&app, Step::Review, &format!("Apply failed: {e}")),
    }
}

// ---------------------------------------------------------------------------
// /chat — built-in private web chat
// ---------------------------------------------------------------------------

async fn get_chat(State(app): State<AppState>) -> Response {
    // The rich chat app when this build carries it; the plain page otherwise.
    if crate::chat_api::app_available() {
        return crate::chat_api::page().await;
    }
    let s = app.state.lock().expect("state lock").clone();
    let history = chat::load_history(&chat_history_path(&app, &s));
    let html = templates::page_chat(&s, app.limits.as_ref().as_ref(), &history);
    Html(html).into_response()
}

#[derive(Debug, Deserialize)]
struct ChatMessageForm {
    message: String,
}

async fn post_chat_message(
    State(app): State<AppState>,
    Form(f): Form<ChatMessageForm>,
) -> Response {
    let msg = f.message.trim().to_string();
    if msg.is_empty() {
        return Html("<div class=\"error\">message is empty</div>").into_response();
    }
    let s = app.state.lock().expect("state lock").clone();
    let endpoint = agent_base(&app, &s);
    let now = now_rfc3339();
    let user_turn = ChatTurn {
        role: "user".into(),
        content: msg.clone(),
        at: now.clone(),
    };
    let path = chat_history_path(&app, &s);
    let _ = chat::append_turn(&path, &user_turn);

    let endpoint_for_call = endpoint.clone();
    let msg_for_call = msg.clone();
    // Guided setup configured a platform we know how to talk to.
    let guided = guided_adapter(&app, &s);
    let root = apply::root(app.apply_mode, app.dev_out.as_deref());
    let endpoint_override = app.agent_base_override.clone();
    let reply = tokio::task::spawn_blocking(move || match guided {
        Some((adapter, profile)) => {
            let cx = crate::profiles::SetupContext {
                root: &root,
                profile: &profile,
            };
            adapter.chat(&cx, endpoint_override.as_deref(), &msg_for_call)
        }
        None => chat::ask_agent(&endpoint_for_call, &msg_for_call),
    })
    .await
    .unwrap_or(AgentReply::Unavailable("chat task panicked".into()));
    let assistant_text = match reply {
        AgentReply::Ok(t) => t,
        AgentReply::Unavailable(t) => t,
    };
    let assistant_turn = ChatTurn {
        role: "assistant".into(),
        content: assistant_text,
        at: now_rfc3339(),
    };
    let _ = chat::append_turn(&path, &assistant_turn);

    let history = chat::load_history(&path);
    let body = templates::render_chat_messages(&history);
    Html(body).into_response()
}

/// The platform adapter guided setup configured, with its manifest.
pub(crate) fn guided_adapter(
    app: &AppState,
    s: &WizardState,
) -> Option<(&'static dyn crate::profiles::ProfileAdapter, Manifest)> {
    let id = s
        .answers
        .profile
        .as_deref()
        .filter(|_| s.answers.guided_setup)?;
    let adapter = crate::profiles::adapter_for(id)?;
    let manifest = app
        .profiles
        .iter()
        .find(|(_, m)| m.profile.id == id)?
        .1
        .clone();
    Some((adapter, manifest))
}

pub(crate) fn chat_history_path(app: &AppState, s: &WizardState) -> PathBuf {
    if let Some(p) = app.chat_history_override.as_ref() {
        return p.clone();
    }
    if let Ok(p) = std::env::var("DEPUTYWIZARD_CHAT_HISTORY") {
        return PathBuf::from(p);
    }
    // Honour the active profile's data_dir if known. In dev mode, root the
    // path under dev-out so we don't write into a real ~/.openclaw.
    let data_dir = s
        .answers
        .profile
        .as_deref()
        .and_then(|id| app.profiles.iter().find(|(_, m)| m.profile.id == id))
        .map(|(_, m)| PathBuf::from(&m.paths.data_dir));
    if app.apply_mode == ApplyMode::Dev {
        let root = app
            .dev_out
            .clone()
            .unwrap_or_else(|| PathBuf::from("dev-out"));
        if let Some(d) = data_dir {
            let stripped: PathBuf = d
                .strip_prefix("/")
                .map(|p| p.to_path_buf())
                .unwrap_or(d.clone());
            return root.join(stripped).join("chat-history.jsonl");
        }
        return root.join("chat-history.jsonl");
    }
    chat::history_path(data_dir.as_deref())
}

pub(crate) fn agent_base(app: &AppState, s: &WizardState) -> String {
    if let Some(o) = app.agent_base_override.as_deref() {
        return o.to_string();
    }
    s.answers
        .profile
        .as_deref()
        .and_then(|id| app.profiles.iter().find(|(_, m)| m.profile.id == id))
        .map(|(_, m)| chat::agent_base_from_health_check(&m.health.http_check))
        .unwrap_or_else(|| "http://127.0.0.1:8080".into())
}

async fn get_done(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let mode = match app.apply_mode {
        ApplyMode::Production => "production",
        ApplyMode::Dev => "dev",
    };
    let html = templates::page_done(&s, app.limits.as_ref().as_ref(), mode);
    Html(html).into_response()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn render_step_with_error(app: &AppState, step: Step, error: &str) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let html = match step {
        Step::System => templates::step_system(&s, app.limits.as_ref().as_ref(), Some(error)),
        Step::Profile => {
            let choices = profile_choices(app);
            templates::step_profile(&s, app.limits.as_ref().as_ref(), &choices, Some(error))
        }
        Step::Provider => {
            let choices = provider_choices(app);
            templates::step_provider(&s, app.limits.as_ref().as_ref(), &choices, Some(error))
        }
        Step::Channels => {
            let (supported, disabled) = channel_lists(app, &s);
            templates::step_channels(
                &s,
                app.limits.as_ref().as_ref(),
                &supported,
                &disabled,
                Some(error),
            )
        }
        Step::Egress => {
            let (mode, hosts) = profile_egress_hints(app, &s);
            templates::step_egress(&s, app.limits.as_ref().as_ref(), &mode, &hosts)
        }
        Step::Ssh => templates::step_ssh(&s, app.limits.as_ref().as_ref(), Some(error)),
        Step::Drives => {
            let entries = deputyctl::mounts::list(None).unwrap_or_default();
            let (suggested, default_mode) = profile_mounts_hints(app, &s);
            templates::step_drives(
                &s,
                app.limits.as_ref().as_ref(),
                &entries,
                &suggested,
                &default_mode,
                Some(error),
            )
        }
        Step::Review => templates::step_review(&s, app.limits.as_ref().as_ref()),
        Step::Done => templates::page_done(&s, app.limits.as_ref().as_ref(), "dev"),
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response()
}

fn now_rfc3339() -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

// ---------------------------------------------------------------------------
// Mounts (M3.5) — standalone page outside the linear wizard step machine.
// Reachable at /mounts after the wizard completes (or at any time during it
// once the user knows what they want to share). Backed by deputyctl::mounts.
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct MountsAddForm {
    id: String,
    host_path: String,
    guest_path: String,
    mode: String,
}

#[derive(Debug, Deserialize)]
struct MountsRemoveForm {
    id: String,
}

async fn get_mounts(State(app): State<AppState>) -> Response {
    let entries = tokio::task::spawn_blocking(|| deputyctl::mounts::list(None))
        .await
        .unwrap_or_else(|_| Ok(Vec::new()))
        .unwrap_or_default();
    let html = templates::page_mounts(app.limits.as_ref().as_ref(), &entries, None);
    Html(html).into_response()
}

async fn post_mounts_add(State(app): State<AppState>, Form(f): Form<MountsAddForm>) -> Response {
    use std::str::FromStr;
    let mode = match deputyctl::mounts::Mode::from_str(&f.mode) {
        Ok(m) => m,
        Err(e) => {
            let entries = deputyctl::mounts::list(None).unwrap_or_default();
            return Html(templates::page_mounts(
                app.limits.as_ref().as_ref(),
                &entries,
                Some(&format!("Bad mode: {e}")),
            ))
            .into_response();
        }
    };
    let id = f.id.clone();
    let res = tokio::task::spawn_blocking(move || {
        deputyctl::mounts::add_host_fs(None, &f.id, &f.host_path, &f.guest_path, mode)
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("add task panicked: {e}")));
    let flash = match res {
        Ok(_) => format!("Added mount {id:?}."),
        Err(e) => format!("Could not add {id:?}: {e}"),
    };
    let entries = deputyctl::mounts::list(None).unwrap_or_default();
    Html(templates::page_mounts(
        app.limits.as_ref().as_ref(),
        &entries,
        Some(&flash),
    ))
    .into_response()
}

async fn post_mounts_remove(
    State(app): State<AppState>,
    Form(f): Form<MountsRemoveForm>,
) -> Response {
    let id = f.id.clone();
    let res = tokio::task::spawn_blocking(move || deputyctl::mounts::remove_by_id(None, &f.id))
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("remove task panicked: {e}")));
    let flash = match res {
        Ok(_) => format!("Revoked mount {id:?}."),
        Err(e) => format!("Could not revoke {id:?}: {e}"),
    };
    let entries = deputyctl::mounts::list(None).unwrap_or_default();
    Html(templates::page_mounts(
        app.limits.as_ref().as_ref(),
        &entries,
        Some(&flash),
    ))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct MountsNetworkAddForm {
    id: String,
    kind: String,
    source: String,
    guest_path: String,
    mode: String,
    #[serde(default)]
    credentials_env: Option<String>,
}

async fn post_mounts_network_add(
    State(app): State<AppState>,
    Form(f): Form<MountsNetworkAddForm>,
) -> Response {
    use std::str::FromStr;
    let mode = match deputyctl::mounts::Mode::from_str(&f.mode) {
        Ok(m) => m,
        Err(e) => {
            let entries = deputyctl::mounts::list(None).unwrap_or_default();
            return Html(templates::page_mounts(
                app.limits.as_ref().as_ref(),
                &entries,
                Some(&format!("Bad mode: {e}")),
            ))
            .into_response();
        }
    };
    let creds = f
        .credentials_env
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let id = f.id.clone();
    let res = tokio::task::spawn_blocking(move || {
        deputyctl::mounts::add_network_mount(
            None,
            &f.id,
            &f.kind,
            &f.source,
            &f.guest_path,
            mode,
            creds.as_deref(),
        )
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("network-add task panicked: {e}")));
    let flash = match res {
        Ok(_) => format!("Added network share {id:?}."),
        Err(e) => format!("Could not add {id:?}: {e}"),
    };
    let entries = deputyctl::mounts::list(None).unwrap_or_default();
    Html(templates::page_mounts(
        app.limits.as_ref().as_ref(),
        &entries,
        Some(&flash),
    ))
    .into_response()
}
