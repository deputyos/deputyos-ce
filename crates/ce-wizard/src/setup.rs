// SPDX-License-Identifier: Apache-2.0
//! Normal onboarding asks only for the AI service and its key (or a model
//! served on this computer, `/setup/local-ai`). Infrastructure belongs to
//! the image; the step-by-step wizard remains an advanced UI.

use axum::{
    extract::{Form, Query, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect, Response},
};
use deputyctl::{manifest::Manifest, model::Provider};
use serde::Deserialize;

use crate::{
    apply,
    i18n::Display,
    provider_check::{self, CheckResult},
    routes::AppState,
    state::{self, Step},
    templates,
};

// A second submit must never race config writes or restart a configured agent.
static SETUP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn installed_profile(app: &AppState) -> Option<Manifest> {
    let root = apply::root(app.apply_mode, app.dev_out.as_deref());
    let installed = std::fs::read_to_string(root.join("etc/deputyos/active-profile")).ok();
    let saved = app
        .state
        .lock()
        .expect("state lock")
        .answers
        .profile
        .clone();
    let selected = installed
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(saved.as_deref());
    match selected {
        Some(id) => app.profiles.iter().find(|(_, m)| m.profile.id == id),
        None if app.profiles.len() == 1 => app.profiles.first(),
        _ => None,
    }
    .map(|(_, m)| m.clone())
}

fn supported(provider: &Provider) -> bool {
    matches!(
        provider.kind.as_str(),
        "openai" | "openai-compatible" | "anthropic"
    ) && provider.id != "local-ollama"
        && !provider.key_env_var.is_empty()
        && !provider.default_model.is_empty()
}

/// A string for an inline `<script>`: JSON, with `</` broken up.
fn js_string(text: &str) -> String {
    serde_json::to_string(text)
        .unwrap_or_else(|_| "\"\"".into())
        .replace("</", "<\\/")
}

pub(crate) fn render(
    app: &AppState,
    display: &Display,
    selected: Option<&str>,
    error: Option<&str>,
) -> Response {
    let t = |key: &str| display.t(key, &[]);
    let profile = installed_profile(app);
    let adapter = profile
        .as_ref()
        .and_then(|m| crate::profiles::adapter_for(&m.profile.id));
    let supported_profile = adapter.is_some();
    let default_name = t("setup.defaultName");
    let name = profile
        .as_ref()
        .map(|m| m.profile.display_name.as_str())
        .unwrap_or(&default_name);
    let mut choices = String::new();
    for provider in app
        .providers
        .providers
        .iter()
        .filter(|p| supported(p) && adapter.is_some_and(|a| a.supports(p)))
    {
        let chosen = selected.unwrap_or("openrouter") == provider.id;
        choices.push_str(&format!(
            "<option value=\"{}\"{}>{}</option>",
            templates::escape(&provider.id),
            if chosen { " selected" } else { "" },
            templates::escape(&provider.display_name)
        ));
    }
    let error = error
        .map(|e| {
            format!(
                "<p class=\"error\" role=\"alert\">{}</p>",
                templates::escape(e)
            )
        })
        .unwrap_or_default();
    // AI on the user's own computer, set with `deputyos-ce ai set`: one
    // click, no key, listed first.
    let local = crate::local_ai::load(app)
        .filter(|o| adapter.is_some_and(|a| a.supports(&o.provider())))
        .map(|o| {
            let app_name = templates::escape(&o.name);
            let model = format!("<strong>{}</strong>", templates::escape(&o.model));
            format!(
                r#"<section class="card local-ai" aria-labelledby="local-ai-title">
<h2 id="local-ai-title">{title}</h2>
<p>{body}</p>
<form method="post" action="/setup/local-ai" id="local-form"><button type="submit" id="local-submit">{use_it}</button>
<p class="status-line" role="status"></p></form>
<p class="hint">{hint}</p>
</section>
<p class="or">{or}</p>"#,
                title = templates::escape(&t("local.title")),
                body = templates::escape(&display.t("local.body", &[("app", "\u{1}"), ("model", "\u{2}")]))
                    .replace('\u{1}', &app_name)
                    .replace('\u{2}', &model),
                use_it = templates::escape(&display.t("local.use", &[("app", &o.name)])),
                hint = templates::escape(&display.t("local.hint", &[("app", &o.name)])),
                or = templates::escape(&t("local.or")),
            )
        })
        // No offer yet: say how to point the agent at a model on this
        // computer before asking for a key.
        .unwrap_or_else(|| {
            format!(
                r#"<p class="local-ai hint">{}</p>"#,
                templates::escape(&t("local.signIn"))
            )
        });
    let form = if supported_profile {
        format!(
            r#"{local}<p>{lead}</p>
{error}
<form method="post" action="/setup" autocomplete="off" id="setup-form">
<label>{service}<select name="provider" required>{choices}</select></label>
<label>{key}<input name="api_key" type="password" required autocomplete="new-password" maxlength="4096" aria-describedby="key-help"></label>
<p id="key-help">{key_help}</p>
<p>{key_privacy}</p>
<button type="submit" id="setup-submit">{start}</button>
<p id="setup-progress" class="status-line" role="status">{progress}</p>
</form>
<script>{busy_script}</script>"#,
            busy_script = busy_script(&t("setup.checking")),
            lead = templates::escape(&display.t("setup.lead", &[("name", name)])),
            service = templates::escape(&t("setup.service")),
            key = templates::escape(&t("setup.key")),
            key_help = templates::escape(&t("setup.keyHelp")),
            key_privacy = templates::escape(&t("setup.keyPrivacy")),
            start = templates::escape(&t("setup.start")),
            progress = templates::escape(&t("setup.progress")),
        )
    } else {
        format!(
            "{error}<p>{}</p>",
            templates::escape(&t("setup.unsupported"))
        )
    };
    let advanced = format!(
        "<details><summary>{}</summary><p>{}</p><a href=\"/wizard/system\">{}</a></details>",
        templates::escape(&t("setup.advanced")),
        templates::escape(&t("setup.advancedBody")),
        templates::escape(&t("setup.advancedLink")),
    );
    let mut response = Html(templates::simple_page_for(
        display,
        &t("setup.title"),
        &format!("{form}{advanced}"),
    ))
    .into_response();
    for cookie in display.cookies() {
        if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
            response
                .headers_mut()
                .append(axum::http::header::SET_COOKIE, value);
        }
    }
    response
}

#[derive(Deserialize, Default)]
pub struct DisplayQuery {
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    theme: Option<String>,
}

pub async fn get(
    State(app): State<AppState>,
    Query(query): Query<DisplayQuery>,
    headers: HeaderMap,
) -> Response {
    let display = Display::from_request(query.lang.as_deref(), query.theme.as_deref(), &headers);
    let done = app.state.lock().expect("state lock").completed_at.is_some();
    if done {
        return Redirect::to("/").into_response();
    }
    render(&app, &display, None, None)
}

#[derive(Deserialize)]
pub struct SetupForm {
    provider: String,
    api_key: String,
}

pub async fn post(
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SetupForm>,
) -> Response {
    let display = Display::from_request(None, None, &headers);
    let _guard = SETUP_LOCK.lock().await;
    let saved = app.state.lock().expect("state lock").clone();
    if saved.completed_at.is_some() {
        return Redirect::to("/").into_response();
    }
    let fail = |key: &str| {
        render(
            &app,
            &display,
            Some(&form.provider),
            Some(&display.t(key, &[])),
        )
    };
    let Some((profile, adapter)) = installed_profile(&app)
        .and_then(|m| crate::profiles::adapter_for(&m.profile.id).map(|a| (m, a)))
    else {
        return fail("setup.errorPrepare");
    };
    let Some(provider) = app
        .providers
        .providers
        .iter()
        .find(|p| p.id == form.provider && supported(p) && adapter.supports(p))
        .cloned()
    else {
        return fail("setup.errorChoose");
    };
    let key = form.api_key.trim().to_owned();
    if key.is_empty()
        || key.len() > 4096
        || key.chars().any(char::is_whitespace)
        || key.chars().any(char::is_control)
    {
        return fail("setup.errorKeyFormat");
    }
    let checked_provider = provider.clone();
    let checked_key = key.clone();
    let checked =
        tokio::task::spawn_blocking(move || provider_check::check(&checked_provider, &checked_key))
            .await;
    match checked {
        Ok(CheckResult::Ok) => {}
        Ok(CheckResult::HttpError {
            status: 401 | 403, ..
        }) => return fail("setup.errorKeyRejected"),
        _ => return fail("setup.errorKeyCheck"),
    }
    drop(_guard);
    if let Err(error) = finish(&app, adapter, profile, provider, key, true).await {
        // The page says only "couldn't start"; the reason belongs in the log.
        tracing::warn!(
            error = format!("{error:#}"),
            "guided setup could not configure the platform"
        );
        return fail("setup.errorStart");
    }
    Redirect::to("/chat").into_response()
}

/// Connect the platform to `provider` and record setup as done. Also used
/// to switch an agent that is already set up (local AI).
pub(crate) async fn finish(
    app: &AppState,
    adapter: &'static dyn crate::profiles::ProfileAdapter,
    profile: Manifest,
    provider: Provider,
    key: String,
    first_setup: bool,
) -> anyhow::Result<()> {
    let _guard = SETUP_LOCK.lock().await;
    let mut saved = app.state.lock().expect("state lock").clone();
    if first_setup && saved.completed_at.is_some() {
        // Another submit finished first; never reconfigure behind it.
        return Ok(());
    }
    saved.answers.profile = Some(profile.profile.id.clone());
    saved.answers.provider = Some(provider.id.clone());
    saved.answers.guided_setup = true;
    // Leave host identity, SSH, shares and the existing network policy alone.
    // None of those is a prerequisite for local use.
    let work_app = app.clone();
    tokio::task::spawn_blocking(move || configure(&work_app, adapter, &profile, &provider, &key))
        .await
        .map_err(|_| anyhow::anyhow!("setup task failed"))??;
    saved.step = Step::Done;
    if saved.completed_at.is_none() {
        saved.completed_at = Some(
            time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        );
    }
    state::save(&app.state_file, &saved)?;
    *app.state.lock().expect("state lock") = saved;
    after_platform_configured(app);
    Ok(())
}

/// Once the platform is configured: GBrain set up for it when the image has
/// GBrain and it isn't set up yet (or Hermes now has the `SOUL.md` its
/// instructions go into), then deputyOS' MCP servers registered. In the
/// background: it can take a minute and nothing waits for it.
pub(crate) fn after_platform_configured(app: &AppState) {
    let app = app.clone();
    tokio::spawn(async move {
        let root = apply::root(app.apply_mode, app.dev_out.as_deref());
        if app.apply_mode == apply::ApplyMode::Production && needs_gbrain_setup(&app, &root) {
            let done = tokio::task::spawn_blocking(|| {
                std::process::Command::new("deputyctl")
                    .args(["gbrain", "setup", "--json"])
                    .stdin(std::process::Stdio::null())
                    .output()
            })
            .await;
            match done {
                Ok(Ok(out)) if out.status.success() => tracing::info!("GBrain set up"),
                Ok(Ok(out)) => tracing::warn!(
                    output = %String::from_utf8_lossy(&out.stdout),
                    "GBrain setup failed"
                ),
                _ => tracing::warn!("GBrain setup didn't run"),
            }
        }
        let result = crate::tools::configure_tools(&app, &root).await;
        tracing::info!(result, "agent tools checked");
    });
}

/// Whether `deputyctl gbrain setup` has something to do for this platform.
fn needs_gbrain_setup(app: &AppState, root: &std::path::Path) -> bool {
    if !root.join("opt/gbrain/src/cli.ts").is_file() {
        return false;
    }
    let Some(p) = crate::assistant::platform(app)
        .filter(|p| deputyctl::gbrain::PLATFORMS.contains(&p.profile.as_str()))
    else {
        return false;
    };
    let enabled = deputyctl::gbrain::read_state(root)
        .get(deputyctl::gbrain::ID)
        .is_some_and(|s| s.enabled);
    if !enabled {
        return true;
    }
    // Hermes takes GBrain's instructions only once SOUL.md has something in it.
    p.profile == "hermes"
        && std::fs::read_to_string(p.data_dir.join("SOUL.md"))
            .is_ok_and(|soul| !soul.trim().is_empty() && !soul.to_lowercase().contains("gbrain"))
}

fn configure(
    app: &AppState,
    adapter: &dyn crate::profiles::ProfileAdapter,
    profile: &Manifest,
    provider: &Provider,
    key: &str,
) -> anyhow::Result<()> {
    let root = apply::root(app.apply_mode, app.dev_out.as_deref());
    let cx = crate::profiles::SetupContext {
        root: &root,
        profile,
    };
    let plan = adapter.configure(&cx, provider, key)?;
    apply::write_atomic(
        &root.join("etc/deputyos/active-provider"),
        &format!("{}\n", provider.id),
        0o644,
    )?;
    apply::write_atomic(
        &root.join("etc/deputyos/active-profile"),
        &format!("{}\n", profile.profile.id),
        0o644,
    )?;
    crate::profiles::apply(app.apply_mode, &root, &plan)
}

/// While a setup form submits (it can take a minute): the button shows a
/// spinner and can't be pressed again, and the status line says what's
/// happening. Coming back with the browser's Back button resets it.
fn busy_script(checking: &str) -> String {
    let checking = js_string(checking);
    format!(
        r#"(function () {{
  var forms = [['setup-form', 'setup-submit', 'setup-progress'], ['local-form', 'local-submit', null]];
  forms.forEach(function (ids) {{
    var form = document.getElementById(ids[0]);
    if (!form) return;
    var button = document.getElementById(ids[1]);
    var status = ids[2] ? document.getElementById(ids[2]) : form.querySelector('.status-line');
    var idle = button.innerHTML, before = status ? status.textContent : '';
    form.addEventListener('submit', function () {{
      button.disabled = true;
      button.setAttribute('aria-busy', 'true');
      button.innerHTML = '<span class="spinner" aria-hidden="true"></span>' + idle;
      if (status) {{ status.textContent = {checking}; status.classList.add('working'); }}
    }});
    window.addEventListener('pageshow', function (event) {{
      if (!event.persisted) return;
      button.disabled = false;
      button.removeAttribute('aria-busy');
      button.innerHTML = idle;
      if (status) {{ status.textContent = before; status.classList.remove('working'); }}
    }});
  }});
}})();"#
    )
}
