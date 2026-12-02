// SPDX-License-Identifier: Apache-2.0
#![allow(clippy::unwrap_used)]
//! The App proxy end to end: a desktop launch grant opens the platform's own
//! UI once, the platform sees a local browser, and WebSockets pass through.

use std::path::Path;
use std::sync::{Arc, Mutex};

use deputyctl::manifest::Manifest;
use deputywizard::apply::ApplyMode;
use deputywizard::auth::{AuthMode, AuthState};
use deputywizard::routes::AppState;
use deputywizard::state::WizardState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GRANT: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";

fn write_grant(path: &Path) {
    let grant = deputywizard::auth::DesktopLaunchGrant {
        token: GRANT.into(),
        expires_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 120,
    };
    std::fs::write(path, serde_json::to_vec(&grant).unwrap()).unwrap();
    // Readable only by its owner, as the wizard requires.
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

/// A stand-in platform UI, one request per connection: echoes the headers
/// it was sent, serves an HTML page, redirects to its own loopback address,
/// and accepts a WebSocket-style upgrade that then echoes bytes.
const PAGE: &str = "<!DOCTYPE html><html><head><title>Platform</title><script type=\"module\" src=\"/app.js\"></script></head><body></body></html>";

async fn platform() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let mut len = 0;
                while !buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut buf[len..]).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    len += n;
                }
                let head = String::from_utf8_lossy(&buf[..len]).to_string();
                let header = |name: &str| {
                    head.lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case(name)
                                .then(|| v.trim().to_string())
                        })
                        .unwrap_or_default()
                };
                let reply = |status: &str, extra: &str, body: &str| {
                    format!(
                        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                if head.starts_with("GET /ws ") {
                    assert_eq!(header("host"), format!("127.0.0.1:{port}"));
                    socket
                        .write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
                        .await
                        .unwrap();
                    let mut data = [0u8; 64];
                    let n = socket.read(&mut data).await.unwrap();
                    socket.write_all(&data[..n]).await.unwrap();
                } else if head.starts_with("GET /page ") {
                    let response = reply(
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8\r\nETag: \"v1\"\r\n",
                        PAGE,
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                } else if head.starts_with("GET /go ") {
                    let response = reply(
                        "302 Found",
                        &format!("Location: http://127.0.0.1:{port}/landed\r\n"),
                        "",
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                } else {
                    let body = serde_json::json!({
                        "host": header("host"),
                        "origin": header("origin"),
                        "cookie": header("cookie"),
                        "forwarded": header("x-forwarded-for"),
                    })
                    .to_string();
                    let response = reply("200 OK", "Content-Type: application/json\r\n", &body);
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            });
        }
    });
    port
}

async fn boot(root: &Path, grant: &Path, upstream: u16, setup_done: bool) -> String {
    boot_profile(root, grant, upstream, setup_done, "openclaw").await
}

async fn boot_profile(
    root: &Path,
    grant: &Path,
    upstream: u16,
    setup_done: bool,
    profile: &str,
) -> String {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let profiles: Vec<(String, Manifest)> = [profile]
        .iter()
        .map(|id| {
            let manifest =
                deputyctl::manifest::load(workspace.join(format!("../image/profiles/{id}.toml")))
                    .unwrap();
            (id.to_string(), manifest)
        })
        .collect();
    let mut state = WizardState::default();
    if setup_done {
        state.completed_at = Some("2026-11-10T00:00:00Z".into());
        state.answers.guided_setup = true;
        state.answers.profile = Some(profile.into());
    }
    let app = AppState {
        auth: AuthState::new(AuthMode::Token, Some("wizard-token".into()))
            .with_desktop_grant(grant),
        state_file: root.join("state.json"),
        state: Arc::new(Mutex::new(state)),
        providers: Arc::new(
            deputyctl::model::load_providers_from(&workspace.join("ce-ctl/etc/providers.json"))
                .unwrap(),
        ),
        profiles: Arc::new(profiles),
        limits: Arc::new(None),
        apply_mode: ApplyMode::Dev,
        dev_out: Some(root.to_path_buf()),
        secure_cookies: false,
        pending_secret: Arc::new(Mutex::new(None)),
        agent_base_override: None,
        chat_history_override: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = deputywizard::app_proxy::router_with_upstream(app, Some(upstream));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    base
}

fn no_redirects() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

#[tokio::test]
async fn a_grant_opens_the_platform_ui_once_and_traffic_looks_local() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("home/agent/.openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        r#"{"gateway":{"auth":{"mode":"token","token":"gw token"}}}"#,
    )
    .unwrap();
    let grant = dir.path().join("grant.json");
    write_grant(&grant);
    let upstream = platform().await;
    let base = boot(dir.path(), &grant, upstream, true).await;
    let client = no_redirects();

    // Nothing without the grant.
    assert_eq!(
        client
            .get(format!("{base}/echo"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{base}/echo?token=wizard-token"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "the wizard's own token does not open the app"
    );

    let entry = client
        .get(format!("{base}/?token={GRANT}"))
        .send()
        .await
        .unwrap();
    assert_eq!(entry.status(), 303);
    assert_eq!(entry.headers()["location"], "/#token=gw%20token");
    let cookie = entry.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.starts_with("deputyos-app-session=") && cookie.contains("HttpOnly"));
    let session = cookie.split(';').next().unwrap().to_string();
    assert_eq!(
        client
            .get(format!("{base}/?token={GRANT}"))
            .send()
            .await
            .unwrap()
            .status(),
        401,
        "grants are single use"
    );

    let echoed: serde_json::Value = client
        .get(format!("{base}/echo"))
        .header(
            "cookie",
            format!("{session}; theme=dark; deputyos-desktop-session=x"),
        )
        .header("origin", base.as_str())
        .header("x-forwarded-for", "10.0.2.2")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(echoed["host"], format!("127.0.0.1:{upstream}"));
    assert_eq!(echoed["origin"], format!("http://127.0.0.1:{upstream}"));
    assert_eq!(echoed["cookie"], "theme=dark", "deputyOS cookies stay out");
    assert_eq!(echoed["forwarded"], "");

    let redirect = client
        .get(format!("{base}/go"))
        .header("cookie", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(redirect.headers()["location"], "/landed");

    // A WebSocket upgrade becomes a byte pipe to the platform.
    let mut socket = tokio::net::TcpStream::connect(base.trim_start_matches("http://"))
        .await
        .unwrap();
    socket
        .write_all(
            format!(
                "GET /ws HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nCookie: {session}\r\n\r\n",
                base.trim_start_matches("http://")
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = vec![0u8; 1024];
    let n = socket.read(&mut response).await.unwrap();
    let head = String::from_utf8_lossy(&response[..n]);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    socket.write_all(b"ping-through-proxy").await.unwrap();
    let mut echo = [0u8; 18];
    socket.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"ping-through-proxy");
}

#[tokio::test]
async fn before_setup_the_app_explains_what_to_do_first() {
    let dir = tempfile::tempdir().unwrap();
    let grant = dir.path().join("grant.json");
    write_grant(&grant);
    let base = boot(dir.path(), &grant, platform().await, false).await;
    let client = no_redirects();
    let entry = client
        .get(format!("{base}/?token={GRANT}"))
        .send()
        .await
        .unwrap();
    assert_eq!(entry.headers()["location"], "/_deputyos/setup-first");
    let session = entry.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let page = client
        .get(format!("{base}/_deputyos/setup-first"))
        .header("cookie", session)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("Connect an AI service first"));
}

#[tokio::test]
async fn the_wizard_refuses_posts_from_another_loopback_port() {
    // Browsers send 127.0.0.1 cookies to every port, so the platform UI on
    // the App port must not be able to post to the wizard as the owner.
    let dir = tempfile::tempdir().unwrap();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut state = WizardState::default();
    state.answers.profile = Some("openclaw".into());
    let app = AppState {
        auth: AuthState::new(AuthMode::None, None),
        state_file: dir.path().join("wizard.json"),
        state: Arc::new(Mutex::new(state)),
        providers: Arc::new(
            deputyctl::model::load_providers_from(&workspace.join("ce-ctl/etc/providers.json"))
                .unwrap(),
        ),
        profiles: Arc::new(Vec::new()),
        limits: Arc::new(None),
        apply_mode: ApplyMode::Dev,
        dev_out: Some(dir.path().to_path_buf()),
        secure_cookies: false,
        pending_secret: Arc::new(Mutex::new(None)),
        agent_base_override: None,
        chat_history_override: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let wizard = format!("http://{}", listener.local_addr().unwrap());
    let router = deputywizard::routes::router(app);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client = no_redirects();
    let forged = client
        .post(format!("{wizard}/chat"))
        .header("origin", "http://127.0.0.1:1")
        .form(&[("message", "hi")])
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), 403);
    let own = client
        .post(format!("{wizard}/chat"))
        .header("origin", wizard.as_str())
        .form(&[("message", "hi")])
        .send()
        .await
        .unwrap();
    assert_ne!(own.status(), 403, "the wizard's own pages still post");
    let remote = client
        .post(format!("{wizard}/chat"))
        .header("origin", "https://agent.tunnel.example")
        .form(&[("message", "hi")])
        .send()
        .await
        .unwrap();
    assert_ne!(remote.status(), 403, "tunnel origins are checked elsewhere");
}

/// Opens the App with a fresh grant and returns its session cookie.
async fn open_app(client: &reqwest::Client, base: &str) -> String {
    let entry = client
        .get(format!("{base}/?token={GRANT}"))
        .send()
        .await
        .unwrap();
    entry.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn fetch(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    session: &str,
) -> reqwest::Response {
    client
        .get(format!("{base}{path}"))
        .header("cookie", session)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn other_platforms_pages_are_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let grant = dir.path().join("grant.json");
    write_grant(&grant);
    let base = boot(dir.path(), &grant, platform().await, false).await;
    let client = no_redirects();
    let session = open_app(&client, &base).await;
    let page = fetch(&client, &base, "/page", &session).await;
    assert_eq!(page.headers()["etag"], "\"v1\"");
    assert_eq!(page.text().await.unwrap(), PAGE);
}
