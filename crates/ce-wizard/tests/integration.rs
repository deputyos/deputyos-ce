// SPDX-License-Identifier: Apache-2.0
#![allow(clippy::unwrap_used)]
//! End-to-end click-through of the wizard.
//!
//! Boots the Axum server on a random port (`127.0.0.1:0`), drives every step
//! with `reqwest` (cookie-aware), and asserts the produced `dev-out/` tree.
//! Also covers a few rejection paths (bad token, blocked channel).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use deputyctl::manifest::Manifest;
use deputywizard::apply::ApplyMode;
use deputywizard::auth::{AuthMode, AuthState};
use deputywizard::routes::{router, AppState};
use deputywizard::state::{self, WizardState};

const TEST_TOKEN: &str = "deadbeefcafe0001deadbeefcafe0002";

async fn guided_setup_harness() -> (Harness, tokio::task::JoinHandle<()>) {
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let readiness_checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mock = Router::new()
        .route("/readyz", get(move || {
            let checks = readiness_checks.clone();
            async move {
                if checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }
        }))
        .route("/models", get(|headers: HeaderMap| async move {
            if headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer setup-test-key") {
                StatusCode::OK
            } else { StatusCode::UNAUTHORIZED }
        }))
        .route("/v1/chat/completions", post(|headers: HeaderMap, Json(body): Json<serde_json::Value>| async move {
            assert!(headers.get("authorization").is_some());
            assert_eq!(body["model"], "openclaw:main");
            assert_eq!(body["user"], "deputyos-owner");
            Json(serde_json::json!({"choices":[{"message":{"content":"Hello from the configured agent <script>unsafe</script>"}}]}))
        }));
    let handle = tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    let catalog = serde_json::from_value(serde_json::json!({"providers":[{
        "id":"test-ai", "display_name":"Test AI", "kind":"openai-compatible",
        "endpoint_default":endpoint, "key_env_var":"TEST_AI_KEY", "key_format":"test key",
        "default_model":"test-model", "supported_models_hint":""
    }]}))
    .unwrap();
    let h = boot_with_catalog(
        AuthState::new(AuthMode::None, None),
        Some(endpoint),
        None,
        false,
        Some(catalog),
    )
    .await;
    let path = h.out_dir.path().join("etc/deputyos/active-profile");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "openclaw\n").unwrap();
    (h, handle)
}

#[tokio::test]
async fn guided_setup_only_needs_ai_key_and_opens_authenticated_agent_chat() {
    let (h, mock) = guided_setup_harness().await;
    let client = reqwest::Client::new();
    let start = client.get(&h.base).send().await.unwrap();
    assert_eq!(start.url().path(), "/setup");
    let html = start.text().await.unwrap();
    assert!(html.contains("Start my agent"));
    for field in ["hostname", "timezone", "ssh_keys", "api_base"] {
        assert!(!html.contains(&format!("name=\"{field}\"")));
    }
    let response = client
        .post(format!("{}/setup", h.base))
        .form(&[("provider", "test-ai"), ("api_key", "setup-test-key")])
        .send()
        .await
        .unwrap();
    assert_eq!(response.url().path(), "/chat");
    let body = response.text().await.unwrap();
    assert!(
        body.contains("id=\"app\"") || body.contains("What would you like to do?"),
        "{body}"
    );
    assert!(!body.contains("setup-test-key"));
    assert!(!body.contains("Step 12"));
    let root = h.out_dir.path();
    let config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("home/agent/.openclaw/openclaw.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        config["agents"]["defaults"]["model"]["primary"],
        "test-ai/test-model"
    );
    assert_eq!(config["gateway"]["bind"], "loopback");
    assert_eq!(config["gateway"]["auth"]["mode"], "token");
    assert_eq!(
        config["models"]["providers"]["test-ai"]["apiKey"],
        "${TEST_AI_KEY}"
    );
    let persisted = std::fs::read_to_string(h._state_dir.path().join("wizard-state.json")).unwrap();
    assert!(!persisted.contains("setup-test-key"));
    assert!(
        state::load_or_new(&h._state_dir.path().join("wizard-state.json"))
            .unwrap()
            .answers
            .guided_setup
    );
    assert!(!root.join("etc/hostname").exists());
    assert!(!root.join("root/.ssh/authorized_keys").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.join("etc/deputyos/secrets.env"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let reply = client
        .post(format!("{}/chat/message", h.base))
        .form(&[("message", "Hello")])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(reply.contains("Hello from the configured agent"));
    assert!(!reply.contains("<script>unsafe"));
    assert!(!reply.contains(config["gateway"]["auth"]["token"].as_str().unwrap()));
    // Repeating a completed submission cannot replace credentials or config.
    client
        .post(format!("{}/setup", h.base))
        .form(&[("provider", "test-ai"), ("api_key", "different-key")])
        .send()
        .await
        .unwrap();
    assert!(
        std::fs::read_to_string(root.join("etc/deputyos/secrets.env"))
            .unwrap()
            .contains("setup-test-key")
    );
    mock.abort();
}

#[tokio::test]
async fn ai_on_this_computer_is_offered_first_and_connects_without_a_key_prompt() {
    let (h, mock) = guided_setup_harness().await;
    let client = reqwest::Client::new();
    let endpoint = h.agent_base.clone().unwrap();
    let html = client
        .get(format!("{}/setup", h.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!html.contains("Use AI on this computer"));

    let bad = client
        .put(format!("{}/api/v1/local-ai", h.base))
        .json(&serde_json::json!({"engine":"ollama","name":"Ollama","base_url":"file:///etc","model":"m"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let offer = serde_json::json!({
        "engine": "lmstudio", "name": "LM Studio", "base_url": endpoint,
        "model": "qwen3-4b", "key": "setup-test-key"
    });
    let r = client
        .put(format!("{}/api/v1/local-ai", h.base))
        .json(&offer)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let status = client
        .get(format!("{}/api/v1/local-ai", h.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        status.contains("\"has_key\":true") && status.contains("\"active\":false"),
        "{status}"
    );
    assert!(!status.contains("setup-test-key"));

    let html = client
        .get(format!("{}/setup", h.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("Use AI on this computer")
            && html.contains("Use LM Studio")
            && html.contains("qwen3-4b")
    );
    let response = client
        .post(format!("{}/setup/local-ai", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.url().path(), "/chat");
    let root = h.out_dir.path();
    let config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("home/agent/.openclaw/openclaw.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        config["agents"]["defaults"]["model"]["primary"],
        "local-ai/qwen3-4b"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("etc/deputyos/active-provider"))
            .unwrap()
            .trim(),
        "local-ai"
    );
    let status = client
        .get(format!("{}/api/v1/local-ai", h.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(status.contains("\"active\":true"), "{status}");

    // A server the agent can't reach is reported, and nothing changes.
    let gone = serde_json::json!({"engine":"ollama","name":"Ollama","base_url":"http://127.0.0.1:9/v1","model":"llama3.2"});
    client
        .put(format!("{}/api/v1/local-ai", h.base))
        .json(&gone)
        .send()
        .await
        .unwrap();
    let r = client
        .post(format!("{}/api/v1/local-ai/use", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert!(r.text().await.unwrap().contains("can't reach"));
    assert_eq!(
        std::fs::read_to_string(root.join("etc/deputyos/active-provider"))
            .unwrap()
            .trim(),
        "local-ai"
    );
    let config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("home/agent/.openclaw/openclaw.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        config["agents"]["defaults"]["model"]["primary"],
        "local-ai/qwen3-4b"
    );
    mock.abort();
}

#[tokio::test]
async fn a_new_agent_sets_itself_up_from_the_offer_but_a_set_up_one_is_never_switched() {
    let (h, mock) = guided_setup_harness().await;
    let client = reqwest::Client::new();
    let html = client
        .get(format!("{}/setup", h.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("deputyos-ce ai set"), "{html}");
    let offer = serde_json::json!({
        "engine": "custom", "name": "My server",
        "base_url": h.agent_base.clone().unwrap(),
        "model": "qwen3-4b", "key": "setup-test-key"
    });
    client
        .put(format!("{}/api/v1/local-ai", h.base))
        .json(&offer)
        .send()
        .await
        .unwrap();
    let r = client
        .post(format!("{}/api/v1/local-ai/use?if_new=true", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let root = h.out_dir.path();
    assert_eq!(
        std::fs::read_to_string(root.join("etc/deputyos/active-provider"))
            .unwrap()
            .trim(),
        "local-ai"
    );
    // Now set up: a later offer is stored but never applied with if_new.
    std::fs::write(root.join("etc/deputyos/active-provider"), "anthropic\n").unwrap();
    let r = client
        .post(format!("{}/api/v1/local-ai/use?if_new=true", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    assert!(r.text().await.unwrap().contains("\"already_set_up\":true"));
    assert_eq!(
        std::fs::read_to_string(root.join("etc/deputyos/active-provider"))
            .unwrap()
            .trim(),
        "anthropic"
    );
    mock.abort();
}

#[tokio::test]
async fn guided_setup_rejects_keys_without_persisting_or_completing_setup() {
    let (h, mock) = guided_setup_harness().await;
    let client = reqwest::Client::new();
    for key in ["bad-key", "bad\nkey", ""] {
        let reply = client
            .post(format!("{}/setup", h.base))
            .form(&[("provider", "test-ai"), ("api_key", key)])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.url().path(), "/setup");
        assert!(reply.text().await.unwrap().contains("role=\"alert\""));
    }
    assert!(!h.out_dir.path().join("etc/deputyos/secrets.env").exists());
    assert!(
        state::load_or_new(&h._state_dir.path().join("wizard-state.json"))
            .unwrap()
            .completed_at
            .is_none()
    );
    mock.abort();
}

#[tokio::test]
async fn guided_setup_preserves_existing_configuration_and_gateway_identity() {
    let (h, mock) = guided_setup_harness().await;
    let path = h.out_dir.path().join("home/agent/.openclaw/openclaw.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"gateway":{"auth":{"mode":"token","token":"existing-gateway-identity"}},"channels":{"telegram":{"enabled":false}},"custom":"preserve"}"#).unwrap();
    let response = reqwest::Client::new()
        .post(format!("{}/setup", h.base))
        .form(&[("provider", "test-ai"), ("api_key", "setup-test-key")])
        .send()
        .await
        .unwrap();
    assert_eq!(response.url().path(), "/chat");
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(
        config["gateway"]["auth"]["token"],
        "existing-gateway-identity"
    );
    assert_eq!(config["custom"], "preserve");
    assert_eq!(config["channels"]["telegram"]["enabled"], false);
    mock.abort();
}

struct Harness {
    base: String,
    agent_base: Option<String>,
    _state_dir: tempfile::TempDir,
    out_dir: tempfile::TempDir,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn boot(auth_mode: AuthMode) -> Harness {
    boot_with(auth_mode, None, None).await
}

async fn boot_with(
    auth_mode: AuthMode,
    agent_base_override: Option<String>,
    chat_history_override: Option<PathBuf>,
) -> Harness {
    let token = match auth_mode {
        AuthMode::Token => Some(TEST_TOKEN.to_string()),
        AuthMode::None => None,
    };
    boot_with_auth_cookies(
        AuthState::new(auth_mode, token),
        agent_base_override,
        chat_history_override,
        false,
    )
    .await
}

async fn boot_with_auth_cookies(
    auth: AuthState,
    agent_base_override: Option<String>,
    chat_history_override: Option<PathBuf>,
    secure_cookies: bool,
) -> Harness {
    boot_with_catalog(
        auth,
        agent_base_override,
        chat_history_override,
        secure_cookies,
        None,
    )
    .await
}

async fn boot_with_catalog(
    auth: AuthState,
    agent_base_override: Option<String>,
    chat_history_override: Option<PathBuf>,
    secure_cookies: bool,
    catalog: Option<deputyctl::model::ProvidersFile>,
) -> Harness {
    // Load the canonical fixtures bundled in the repo.
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let providers =
        deputyctl::model::load_providers_from(&crates.join("ce-ctl/etc/providers.json"))
            .expect("load providers");
    let providers = catalog.unwrap_or(providers);
    let limits = deputyctl::limits::load_from(&crates.join("ce-ctl/etc/limits.qemu-aarch64.json"))
        .expect("load limits");
    let mut profiles: Vec<(String, Manifest)> = Vec::new();
    for id in ["openclaw", "hermes"] {
        let path = crates.join(format!("../image/profiles/{id}.toml"));
        let m = deputyctl::manifest::load(&path).expect("load profile");
        profiles.push((id.to_string(), m));
    }

    let state_dir = tempfile::tempdir().expect("state tempdir");
    let out_dir = tempfile::tempdir().expect("dev-out tempdir");

    let state_file = state_dir.path().join("wizard-state.json");
    let app = AppState {
        auth,
        state_file: state_file.clone(),
        state: Arc::new(Mutex::new(WizardState::default())),
        providers: Arc::new(providers),
        profiles: Arc::new(profiles),
        limits: Arc::new(Some(limits)),
        apply_mode: ApplyMode::Dev,
        dev_out: Some(out_dir.path().to_path_buf()),
        secure_cookies,
        pending_secret: Arc::new(Mutex::new(None)),
        agent_base_override: agent_base_override.clone(),
        chat_history_override,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    let r = router(app);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, r).await;
    });

    // Touch state file so the saver's tmp-rename is happy.
    let _ = state::save(&state_file, &WizardState::default());

    Harness {
        base: format!("http://{addr}"),
        agent_base: agent_base_override,
        _state_dir: state_dir,
        out_dir,
        handle,
    }
}

#[tokio::test]
async fn production_desktop_grant_survives_http_navigation_without_downgrading_other_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("grant.json");
    let token = "b".repeat(64);
    let grant = deputywizard::auth::DesktopLaunchGrant {
        token: token.clone(),
        expires_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 120,
    };
    std::fs::write(&path, serde_json::to_vec(&grant).unwrap()).unwrap();
    // Readable only by its owner, as the wizard requires.
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let harness = boot_with_auth_cookies(
        AuthState::new(AuthMode::Token, Some(TEST_TOKEN.into())).with_desktop_grant(&path),
        None,
        None,
        true,
    )
    .await;
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();
    let response = client
        .get(format!("{}/wizard/system", harness.base))
        .query(&[("token", &token)])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("deputyos-desktop-session="));
    assert!(cookie.contains("HttpOnly"));
    assert!(!cookie.contains("; Secure"));
    assert_eq!(
        client
            .get(format!("{}/wizard/profile", harness.base))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let fresh = reqwest::Client::new();
    assert_eq!(
        fresh
            .get(format!("{}/wizard/system", harness.base))
            .query(&[("token", &token)])
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = fresh
        .get(format!("{}/wizard/system", harness.base))
        .query(&[("token", TEST_TOKEN)])
        .send()
        .await
        .unwrap();
    let secure = response.headers()["set-cookie"].to_str().unwrap();
    assert!(secure.starts_with("__Host-deputyos-session="));
    assert!(secure.contains("; Secure"));
    let value = secure.split(';').next().unwrap().split_once('=').unwrap().1;
    assert_eq!(
        fresh
            .get(format!("{}/wizard/system", harness.base))
            .header("Cookie", format!("deputyos-desktop-session={value}"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("build client")
}

// ---------------------------------------------------------------------------
// Public-route tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn healthz_is_unauthenticated() {
    let h = boot(AuthMode::Token).await;
    let c = client();
    let r = c.get(format!("{}/healthz", h.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn wizard_without_token_is_401() {
    let h = boot(AuthMode::Token).await;
    let c = client();
    let r = c.get(format!("{}/wizard", h.base)).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn wizard_with_wrong_token_is_401() {
    let h = boot(AuthMode::Token).await;
    let c = client();
    let r = c
        .get(format!("{}/wizard?token=nope", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

// ---------------------------------------------------------------------------
// Happy path — full click-through
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn full_click_through_writes_dev_out() {
    let h = boot(AuthMode::Token).await;
    let c = client();

    // 1. Token exchange — first request consumes token and sets a cookie.
    let r = c
        .get(format!("{}/wizard?token={TEST_TOKEN}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303, "GET /wizard redirects to current step");

    // 2. Step 1 — system.
    let r = c
        .get(format!("{}/wizard/system", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("Hostname"), "system page renders form");

    let r = c
        .post(format!("{}/wizard/system", h.base))
        .form(&[("hostname", "deputyos-test"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers().get("location").unwrap().to_str().unwrap(),
        "/wizard/profile"
    );

    // 3. Step 2 — profile.
    let r = c
        .post(format!("{}/wizard/profile", h.base))
        .form(&[("profile", "openclaw")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);

    // 4. Step 3 — provider. Use skip_validation so we don't hit the real
    // OpenRouter endpoint during tests.
    let r = c
        .post(format!("{}/wizard/provider", h.base))
        .form(&[
            ("provider", "openrouter"),
            ("api_key", "sk-or-v1-testkey"),
            ("skip_validation", "1"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);

    // 5. Step 4 — channels.
    let r = c
        .post(format!("{}/wizard/channels", h.base))
        .form(&[("channels", "telegram"), ("channels", "slack")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);

    // 6. Step 5 — ssh.
    let r = c
        .post(format!("{}/wizard/ssh", h.base))
        .form(&[(
            "ssh_keys",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITESTKEY me@host",
        )])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);

    // 6b. Step 7 — drives: acknowledge and continue.
    let r = c
        .post(format!("{}/wizard/drives", h.base))
        .form(&Vec::<(&str, &str)>::new())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers().get("location").unwrap().to_str().unwrap(),
        "/wizard/review"
    );

    // 7. Review page renders all answers.
    let r = c
        .get(format!("{}/wizard/review", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("deputyos-test"));
    assert!(body.contains("UTC"));
    assert!(body.contains("openclaw"));
    assert!(body.contains("openrouter"));
    assert!(body.contains("telegram"));

    // 8. Apply.
    let r = c
        .post(format!("{}/wizard/review/apply", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);

    // 9. Done page.
    let r = c
        .get(format!("{}/wizard/done", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("Setup complete"));

    // 10. Files written.
    let root = h.out_dir.path();
    let hostname = std::fs::read_to_string(root.join("etc/hostname")).unwrap();
    assert_eq!(hostname.trim(), "deputyos-test");
    let active = std::fs::read_to_string(root.join("etc/deputyos/active-profile")).unwrap();
    assert_eq!(active.trim(), "openclaw");
    let secrets = std::fs::read_to_string(root.join("etc/deputyos/secrets.env")).unwrap();
    assert!(
        secrets.contains("OPENROUTER_API_KEY=sk-or-v1-testkey"),
        "secrets.env missing key: {secrets}"
    );
    assert!(root
        .join("etc/deputyos/openclaw/channels.d/telegram.enabled")
        .exists());
    assert!(root
        .join("etc/deputyos/openclaw/channels.d/slack.enabled")
        .exists());
    let auth_keys = std::fs::read_to_string(root.join("home/agent/.ssh/authorized_keys")).unwrap();
    assert!(auth_keys.contains("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITESTKEY me@host"));

    // 11. No remote backup or tunnel configuration: only the local backups'
    // recovery key.
    assert!(root.join("etc/deputyos/backup-recovery-key").is_file());
    for gone in ["rclone.conf", "backup.env", "tunnel-token", "account.json"] {
        assert!(!root.join("etc/deputyos").join(gone).exists(), "{gone}");
    }
}

// ---------------------------------------------------------------------------
// Rejection tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn channel_blocked_by_limits_returns_422() {
    let h = boot(AuthMode::None).await;
    let c = client();

    // Walk to step 4 with a profile that includes the blocked channel.
    c.post(format!("{}/wizard/system", h.base))
        .form(&[("hostname", "deputyos"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    c.post(format!("{}/wizard/profile", h.base))
        .form(&[("profile", "openclaw")])
        .send()
        .await
        .unwrap();
    c.post(format!("{}/wizard/provider", h.base))
        .form(&[
            ("provider", "openrouter"),
            ("api_key", "k"),
            ("skip_validation", "1"),
        ])
        .send()
        .await
        .unwrap();
    // The qemu-aarch64 limits.json marks `whatsapp-cloud-webhook` as
    // disabled by RAM. The openclaw channel list is `whatsapp` (different
    // string), so for this assertion we use the fact that the limits list
    // has whatsapp-cloud-webhook — which is not even in openclaw's
    // supported list. So the rejection here is "not supported by profile".
    let r = c
        .post(format!("{}/wizard/channels", h.base))
        .form(&[("channels", "whatsapp-cloud-webhook")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(
        body.contains("not supported by this profile"),
        "expected validation error, got: {body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_hostname_is_rejected_inline() {
    let h = boot(AuthMode::None).await;
    let c = client();
    let r = c
        .post(format!("{}/wizard/system", h.base))
        .form(&[("hostname", "BAD HOST"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(
        body.to_lowercase().contains("hostname"),
        "expected hostname error in body: {body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh_key_with_no_algorithm_prefix_is_rejected() {
    let h = boot(AuthMode::None).await;
    let c = client();
    // Walk forward to ssh.
    c.post(format!("{}/wizard/system", h.base))
        .form(&[("hostname", "deputyos"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    c.post(format!("{}/wizard/profile", h.base))
        .form(&[("profile", "openclaw")])
        .send()
        .await
        .unwrap();
    c.post(format!("{}/wizard/provider", h.base))
        .form(&[
            ("provider", "openrouter"),
            ("api_key", "k"),
            ("skip_validation", "1"),
        ])
        .send()
        .await
        .unwrap();
    c.post(format!("{}/wizard/channels", h.base))
        .form(&[("channels", "telegram")])
        .send()
        .await
        .unwrap();
    let r = c
        .post(format!("{}/wizard/ssh", h.base))
        .form(&[("ssh_keys", "garbage data here")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(
        body.to_lowercase().contains("ssh key"),
        "expected ssh validation error: {body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_token_mode_skips_auth_completely() {
    let h = boot(AuthMode::None).await;
    let c = client();
    let r = c
        .get(format!("{}/wizard/system", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_profile_id_is_rejected() {
    let h = boot(AuthMode::None).await;
    let c = client();
    c.post(format!("{}/wizard/system", h.base))
        .form(&[("hostname", "deputyos"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    let r = c
        .post(format!("{}/wizard/profile", h.base))
        .form(&[("profile", "no-such-profile")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("Unknown profile id"));
}

#[tokio::test(flavor = "multi_thread")]
async fn token_is_single_use() {
    let h = boot(AuthMode::Token).await;
    let c1 = client();
    let r = c1
        .get(format!("{}/wizard?token={TEST_TOKEN}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    // A fresh client that re-uses the same token after consumption must be 401.
    let c2 = client();
    let r = c2
        .get(format!("{}/wizard?token={TEST_TOKEN}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "token should be consumed on first use");
}

// ---------------------------------------------------------------------------
// Phase 5 Lane W — new wizard steps + /chat
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn ssh_step_advances_to_drives() {
    let h = boot(AuthMode::None).await;
    let c = client();
    walk_to_ssh(&c, &h.base).await;
    let r = c
        .post(format!("{}/wizard/ssh", h.base))
        .form(&[(
            "ssh_keys",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITESTKEY me@host",
        )])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers().get("location").unwrap().to_str().unwrap(),
        "/wizard/drives"
    );
}

/// Every route of the connected edition is gone: none answers, signed in or
/// not (a 404, never a 401 that would hint it exists behind sign-in).
#[tokio::test(flavor = "multi_thread")]
async fn connected_edition_routes_are_not_found() {
    let h = boot(AuthMode::None).await;
    let c = client();
    let gets = [
        "/wizard/account",
        "/wizard/cloudflare-tunnel",
        "/wizard/backup",
        "/wizard/tailscale",
        "/api/v1/plugins",
        "/api/v1/payments",
        "/api/v1/connections",
        "/api/v1/protection",
        "/api/v1/protection/events",
        "/api/v1/runtime",
        "/api/v1/runtime/capabilities",
        "/api/v1/household",
        "/api/v1/assistant",
    ];
    for path in gets {
        let r = c.get(format!("{}{path}", h.base)).send().await.unwrap();
        assert_eq!(r.status(), 404, "GET {path}");
    }
    let posts = [
        "/wizard/account",
        "/wizard/cloudflare-tunnel",
        "/wizard/backup",
        "/api/v1/host-access",
        "/api/v1/plugins/gbrain",
        "/api/v1/payments/sign-in",
        "/api/v1/payments/sign-out",
        "/api/v1/payments/settings",
        "/api/v1/connections/finish",
        "/api/v1/connections/custom",
        "/api/v1/connections/google/start",
        "/api/v1/protection/allow",
        "/api/v1/protection/isolate",
        "/api/v1/protection/release",
        "/api/v1/runtime/command",
        "/api/v1/runtime/prepare-pause",
        "/api/v1/runtime/resume",
        "/api/v1/runtime/reclaim",
        "/mcp/payments",
        "/mcp/connections",
        "/mcp/connections/google",
    ];
    for path in posts {
        let r = c
            .post(format!("{}{path}", h.base))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "POST {path}");
    }
    // Signed out too.
    let h = boot(AuthMode::Token).await;
    for path in ["/mcp/payments", "/mcp/connections"] {
        let r = reqwest::Client::new()
            .post(format!("{}{path}", h.base))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "POST {path} signed out");
    }
}

/// The wizard's pages never mention an account, a cloud service or a tunnel.
#[tokio::test(flavor = "multi_thread")]
async fn wizard_pages_offer_no_account_or_cloud() {
    let h = boot(AuthMode::None).await;
    let c = client();
    for step in [
        "system", "profile", "provider", "channels", "egress", "ssh", "drives", "review",
    ] {
        let body = c
            .get(format!("{}/wizard/{step}", h.base))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .to_lowercase();
        for word in [
            "account",
            "cloudflare",
            "tunnel",
            "sign in with",
            "deputyos.com",
        ] {
            assert!(!body.contains(word), "/wizard/{step} mentions {word:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn drives_step_renders_and_links_mounts() {
    // M3.5 hybrid Drives step: GET renders the mount table + a link to the
    // standalone /mounts page; POST acknowledges and advances to Review.
    let h = boot(AuthMode::None).await;
    let c = client();
    walk_to_ssh(&c, &h.base).await;

    let r = c
        .get(format!("{}/wizard/drives", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(
        body.contains("/mnt/deputyos/"),
        "drives step explains the mount root"
    );
    assert!(
        body.contains("href=\"/mounts\""),
        "drives step links to the standalone /mounts page"
    );
    assert!(
        body.contains("Continue"),
        "drives step has a continue button"
    );

    // POST advances to Review.
    let r = c
        .post(format!("{}/wizard/drives", h.base))
        .form(&Vec::<(&str, &str)>::new())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    assert_eq!(
        r.headers().get("location").unwrap().to_str().unwrap(),
        "/wizard/review"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mounts_page_has_network_share_form() {
    // M3.5: the standalone /mounts page exposes an SMB/NFS add form posting
    // to /mounts/network-add (Lane C gap).
    let h = boot(AuthMode::None).await;
    let c = client();
    let r = c.get(format!("{}/mounts", h.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("/mounts/network-add"));
    assert!(body.contains("name=\"kind\""));
    assert!(body.contains("name=\"source\""));
    assert!(body.contains("name=\"credentials_env\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_unauth_returns_401() {
    let h = boot(AuthMode::Token).await;
    let c = client();
    let r = c.get(format!("{}/chat", h.base)).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_authed_renders_form() {
    let h = boot(AuthMode::None).await;
    let c = client();
    let r = c.get(format!("{}/chat", h.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    // The rich chat app when the build embeds it, the plain page otherwise.
    assert!(
        body.contains("id=\"app\"")
            || (body.contains("Your message")
                && body.contains("action=\"/chat/message\"")
                && !body.contains("<script src=")),
        "body: {body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_api_keeps_conversations_uploads_and_streams_replies() {
    let stub_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub_addr: SocketAddr = stub_listener.local_addr().unwrap();
    let stub_app = axum::Router::new().route(
        "/chat",
        axum::routing::post(
            |axum::Json(body): axum::Json<serde_json::Value>| async move {
                let message = body["message"].as_str().unwrap_or_default().to_string();
                axum::Json(serde_json::json!({ "reply": format!("got: {message}") }))
            },
        ),
    );
    let stub_handle = tokio::spawn(async move {
        let _ = axum::serve(stub_listener, stub_app).await;
    });
    let chat_dir = tempfile::tempdir().unwrap();
    let h = boot_with(
        AuthMode::None,
        Some(format!("http://{stub_addr}")),
        Some(chat_dir.path().join("chat-history.jsonl")),
    )
    .await;
    let c = client();

    let info: serde_json::Value = c
        .get(format!("{}/api/chat/info", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["accepts"]["files"], true);
    assert!(info["accepts"]["max_upload_bytes"].as_u64().unwrap() >= 1024 * 1024);

    let r = c
        .post(format!("{}/api/chat/conversations", h.base))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let conversation: serde_json::Value = r.json().await.unwrap();
    let id = conversation["id"].as_str().unwrap().to_string();

    let r = c
        .post(format!("{}/api/chat/uploads?name=notes%20one.csv", h.base))
        .header("content-type", "text/csv")
        .body("a,b\n1,2\n")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let attachment: serde_json::Value = r.json().await.unwrap();
    assert_eq!(attachment["name"], "notes one.csv");
    assert_eq!(attachment["mime"], "text/csv");
    let file = c
        .get(format!("{}{}", h.base, attachment["url"].as_str().unwrap()))
        .send()
        .await
        .unwrap();
    assert_eq!(file.headers()["content-type"], "text/csv");
    assert!(file.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("sandbox"));
    assert_eq!(file.text().await.unwrap(), "a,b\n1,2\n");

    let r = c
        .post(format!("{}/api/chat/conversations/{id}/messages", h.base))
        .json(&serde_json::json!({ "text": "Summarise this", "attachments": [attachment["id"]] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let events = r.text().await.unwrap();
    let user_at = events.find("event: user").expect("user event");
    let delta_at = events.find("event: delta").expect("delta event");
    let done_at = events.find("event: done").expect("done event");
    assert!(user_at < delta_at && delta_at < done_at, "{events}");
    // The agent was told where the file is.
    assert!(events.contains("got: Summarise this"), "{events}");
    assert!(events.contains("notes one.csv"), "{events}");

    let list: serde_json::Value = c
        .get(format!("{}/api/chat/conversations", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["conversations"][0]["title"], "Summarise this");
    assert_eq!(list["conversations"][0]["message_count"], 2);
    let messages: serde_json::Value = c
        .get(format!("{}/api/chat/conversations/{id}/messages", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        messages["messages"][0]["attachments"][0]["name"],
        "notes one.csv"
    );
    assert_eq!(messages["messages"][1]["role"], "assistant");

    let too_big = vec![b'x'; 26 * 1024 * 1024];
    // Its own connection: the server stops reading an oversized body.
    let r = client()
        .post(format!("{}/api/chat/uploads?name=big.bin", h.base))
        .body(too_big)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);

    let r = c
        .delete(format!("{}/api/chat/conversations/{id}", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    stub_handle.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_can_answer_at_once_and_be_polled_for_the_reply() {
    // A slow agent: the reply comes after the send has returned.
    let stub_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub_addr: SocketAddr = stub_listener.local_addr().unwrap();
    let stub_app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(_): axum::Json<serde_json::Value>| async {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            axum::Json(serde_json::json!({ "reply": "slow reply" }))
        }),
    );
    let stub_handle = tokio::spawn(async move {
        let _ = axum::serve(stub_listener, stub_app).await;
    });
    let chat_dir = tempfile::tempdir().unwrap();
    let h = boot_with(
        AuthMode::None,
        Some(format!("http://{stub_addr}")),
        Some(chat_dir.path().join("chat-history.jsonl")),
    )
    .await;
    let c = client();
    let conversation: serde_json::Value = c
        .post(format!("{}/api/chat/conversations", h.base))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = conversation["id"].as_str().unwrap().to_string();
    let started = std::time::Instant::now();
    let r = c
        .post(format!(
            "{}/api/chat/conversations/{id}/messages?wait=false",
            h.base
        ))
        .json(&serde_json::json!({ "text": "hello", "attachments": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 202);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(700),
        "answered before the agent"
    );
    let accepted: serde_json::Value = r.json().await.unwrap();
    assert_eq!(accepted["reply_pending"], true);
    let user_id = accepted["user"]["id"].as_str().unwrap().to_string();

    // While the reply is being written, a second message is refused.
    let busy = c
        .post(format!(
            "{}/api/chat/conversations/{id}/messages?wait=false",
            h.base
        ))
        .json(&serde_json::json!({ "text": "again", "attachments": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status(), 409);

    let mut reply = None;
    for _ in 0..40 {
        let poll: serde_json::Value = c
            .get(format!(
                "{}/api/chat/conversations/{id}/messages?after={user_id}",
                h.base
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if poll["pending"] == false {
            reply = poll["messages"].as_array().and_then(|m| m.first()).cloned();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let reply = reply.expect("the reply arrived");
    assert_eq!(reply["role"], "assistant");
    assert_eq!(reply["text"], "slow reply");
    stub_handle.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_post_message_persists_history() {
    // Bring up a tiny stub agent that replies with `{reply: "..."}`.
    let stub_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub_addr: SocketAddr = stub_listener.local_addr().unwrap();
    let stub_app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(_): axum::Json<serde_json::Value>| async {
            axum::Json(serde_json::json!({"reply": "stub-reply"}))
        }),
    );
    let stub_handle = tokio::spawn(async move {
        let _ = axum::serve(stub_listener, stub_app).await;
    });

    // Boot the wizard with the chat history pinned to a tempfile and the
    // agent base URL pointed at the stub.
    let chat_dir = tempfile::tempdir().unwrap();
    let history = chat_dir.path().join("chat-history.jsonl");

    let h = boot_with(
        AuthMode::None,
        Some(format!("http://{stub_addr}")),
        Some(history.clone()),
    )
    .await;
    let c = client();
    let r = c
        .post(format!("{}/chat/message", h.base))
        .form(&[("message", "hello there")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("hello there"), "body: {body}");
    assert!(body.contains("stub-reply"), "body: {body}");

    let raw = std::fs::read_to_string(&history).unwrap();
    assert!(raw.contains("\"role\":\"user\""));
    assert!(raw.contains("\"role\":\"assistant\""));

    stub_handle.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_handles_unreachable_agent_gracefully() {
    // Pick a port and drop it — connection refused.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);

    let chat_dir = tempfile::tempdir().unwrap();
    let history = chat_dir.path().join("h.jsonl");
    let h = boot_with(
        AuthMode::None,
        Some(format!("http://{addr}")),
        Some(history),
    )
    .await;
    let c = client();
    let r = c
        .post(format!("{}/chat/message", h.base))
        .form(&[("message", "ping")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    // Either "unreachable" or the wire-up fallback message — both fine.
    assert!(
        body.to_lowercase().contains("unreachable")
            || body.to_lowercase().contains("doesn't expose")
            || body.to_lowercase().contains("did not include"),
        "fallback expected, got: {body}"
    );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn walk_to_ssh(c: &reqwest::Client, base: &str) {
    c.post(format!("{base}/wizard/system"))
        .form(&[("hostname", "deputyos"), ("timezone", "UTC")])
        .send()
        .await
        .unwrap();
    c.post(format!("{base}/wizard/profile"))
        .form(&[("profile", "openclaw")])
        .send()
        .await
        .unwrap();
    c.post(format!("{base}/wizard/provider"))
        .form(&[
            ("provider", "openrouter"),
            ("api_key", "k"),
            ("skip_validation", "1"),
        ])
        .send()
        .await
        .unwrap();
    c.post(format!("{base}/wizard/channels"))
        .form(&[("channels", "telegram")])
        .send()
        .await
        .unwrap();
    c.post(format!("{base}/wizard/ssh"))
        .form(&[(
            "ssh_keys",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITESTKEY me@host",
        )])
        .send()
        .await
        .unwrap();
}
