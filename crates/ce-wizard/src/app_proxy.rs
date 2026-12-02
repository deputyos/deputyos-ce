// SPDX-License-Identifier: Apache-2.0
//! The App tab: the agent platform's own web interface, behind deputyOS
//! sign-in.
//!
//! Platforms serve their UIs on guest loopback only (OpenClaw's Control UI,
//! the Hermes dashboard). This listener is the one way in from the host: it
//! accepts a single-use launch grant from the host's `deputyos-ce`, keeps its own session cookie
//! (separate from the wizard's), and forwards HTTP and WebSocket traffic to
//! the platform as if the browser were local — `Host` and `Origin` name the
//! loopback address, and nothing deputyOS-specific reaches the platform.
//! A platform may ask for a small script in its own HTML pages
//! ([`crate::profiles::ProfileAdapter::app_page_script`]); nothing else in
//! its responses changes.

use std::net::SocketAddr;

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    Router,
};
use hyper_util::rt::TokioIo;

use crate::apply;
use crate::auth::{extract_session_cookie, set_cookie_header, AuthOutcome, AuthState};
use crate::routes::AppState;

pub const APP_COOKIE: &str = "deputyos-app-session";
/// Guest port the host forwards its per-agent App port to.
pub const DEFAULT_APP_PORT: u16 = 8089;
const SETUP_FIRST: &str = "/_deputyos/setup-first";
/// Larger pages pass through untouched (platform pages are a few KiB).
const MAX_SCRIPTED_PAGE: usize = 2 * 1024 * 1024;

#[derive(Clone)]
struct AppProxy {
    /// Sessions for this listener only: a wizard session cannot open the
    /// platform UI and an App session cannot drive the wizard.
    auth: AuthState,
    wizard: AppState,
    /// Tests point the proxy at a stand-in platform.
    upstream_port: Option<u16>,
}

struct Target {
    port: u16,
    entry: String,
    /// Runs in the platform's HTML pages before its own code.
    page_script: Option<&'static str>,
}

pub fn router(wizard: AppState) -> Router {
    router_with_upstream(wizard, None)
}

pub fn router_with_upstream(wizard: AppState, upstream_port: Option<u16>) -> Router {
    let proxy = AppProxy {
        auth: wizard.auth.desktop_sessions_only(),
        wizard,
        upstream_port,
    };
    Router::new().fallback(handle).with_state(proxy)
}

impl AppProxy {
    fn setup_done(&self) -> bool {
        self.wizard
            .state
            .lock()
            .map(|s| s.completed_at.is_some())
            .unwrap_or(false)
    }

    /// The installed platform: the one guided setup chose, or the only one.
    fn target(&self) -> Option<Target> {
        let chosen = self
            .wizard
            .state
            .lock()
            .ok()
            .and_then(|s| s.answers.profile.clone());
        let profiles = self.wizard.profiles.as_slice();
        let manifest = match chosen {
            Some(id) => profiles.iter().find(|(_, m)| m.profile.id == id),
            None if profiles.len() == 1 => profiles.first(),
            None => None,
        }
        .map(|(_, m)| m)?;
        let ui = manifest.ui.as_ref()?;
        let root = apply::root(self.wizard.apply_mode, self.wizard.dev_out.as_deref());
        let cx = crate::profiles::SetupContext {
            root: &root,
            profile: manifest,
        };
        let adapter = crate::profiles::adapter_for(&manifest.profile.id);
        let entry = adapter
            .and_then(|adapter| adapter.app_entry(&cx))
            .unwrap_or_else(|| ui.path.clone());
        Some(Target {
            port: self.upstream_port.unwrap_or(ui.port),
            entry,
            page_script: adapter.and_then(|adapter| adapter.app_page_script(self.setup_done())),
        })
    }
}

async fn handle(State(proxy): State<AppProxy>, request: Request) -> Response {
    let Some(target) = proxy.target() else {
        return page(
            StatusCode::NOT_FOUND,
            "No app for this agent",
            "This agent platform does not have its own web interface. Use Setup &amp; chat instead.",
        );
    };
    let token = query_token(request.uri());
    let cookie = request
        .headers()
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| extract_session_cookie(Some(v), APP_COOKIE));
    let issued = match proxy.auth.check_or_issue(token.as_deref(), cookie.as_deref()) {
        AuthOutcome::Unauthorized => {
            return page(
                StatusCode::UNAUTHORIZED,
                "Open this agent from deputyOS",
                "For your security, this agent's app opens only from the deputyOS app on this computer. Open the agent there and choose the App tab.",
            )
        }
        AuthOutcome::Authorized { issue } => issue,
    };
    if token.is_some() || issued.is_some() {
        // Land on the platform without the grant in the address bar.
        let location = if proxy.setup_done() {
            target.entry.clone()
        } else {
            SETUP_FIRST.to_string()
        };
        let mut response = see_other(&location);
        if let Some(session) = issued {
            if let Ok(value) =
                HeaderValue::from_str(&set_cookie_header(APP_COOKIE, &session, false))
            {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        return response;
    }
    if request.uri().path() == SETUP_FIRST {
        return page(
            StatusCode::OK,
            "Connect an AI service first",
            &format!(
                "This agent needs an AI service before its own interface is useful. Choose <b>Setup &amp; chat</b> to connect one, then come back. <p><a href=\"{}\">Open it anyway</a></p>",
                html_escape(&target.entry)
            ),
        );
    }
    forward(request, target.port, target.page_script).await
}

async fn forward(mut request: Request, port: u16, page_script: Option<&'static str>) -> Response {
    let upgrade = wants_upgrade(request.headers());
    let page_script = page_script.filter(|_| request.method() == Method::GET && !upgrade);
    let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut request));
    let (mut parts, body) = request.into_parts();
    let authority = format!("127.0.0.1:{port}");
    parts.uri = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .parse()
        .unwrap_or_else(|_| Uri::from_static("/"));
    rewrite_request_headers(&mut parts.headers, &authority, upgrade);
    let upstream_request = Request::from_parts(parts, body);

    let unavailable = || {
        waiting_page(
            StatusCode::BAD_GATEWAY,
            "Still starting",
            "The agent's own interface isn't answering yet. It can take a minute after the agent starts or after setup. This page tries again by itself.",
        )
    };
    let Ok(stream) = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).await
    else {
        return unavailable();
    };
    let Ok((mut sender, connection)) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    else {
        return unavailable();
    };
    tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
    });
    let Ok(mut response) = sender.send_request(upstream_request).await else {
        return unavailable();
    };

    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        if let Some(client_upgrade) = client_upgrade {
            let upstream_upgrade = hyper::upgrade::on(&mut response);
            tokio::spawn(async move {
                if let (Ok(client), Ok(upstream)) = (client_upgrade.await, upstream_upgrade.await) {
                    let mut client = TokioIo::new(client);
                    let mut upstream = TokioIo::new(upstream);
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                }
            });
        }
        let (parts, _) = response.into_parts();
        return Response::from_parts(parts, Body::empty());
    }
    let (mut parts, body) = response.into_parts();
    rewrite_response_headers(&mut parts.headers, port);
    let Some(script) = page_script.filter(|_| scriptable_page(parts.status, &parts.headers)) else {
        return Response::from_parts(parts, Body::new(body));
    };
    let Ok(page) = axum::body::to_bytes(Body::new(body), MAX_SCRIPTED_PAGE).await else {
        return unavailable();
    };
    let page = with_head_script(&page, script).unwrap_or_else(|| page.to_vec());
    parts.headers.remove(header::ETAG);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(page.len()));
    Response::from_parts(parts, Body::from(page))
}

/// A whole, uncompressed HTML page of known, modest size.
fn scriptable_page(status: StatusCode, headers: &HeaderMap) -> bool {
    let html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/html"))
        });
    let identity = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| v.trim().eq_ignore_ascii_case("identity"));
    let modest = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
        .is_some_and(|len| len <= MAX_SCRIPTED_PAGE);
    status == StatusCode::OK && html && identity && modest
}

/// `page` with `script` run just before `</head>` closes, ahead of the
/// page's own modules (which are deferred). `None` when there is no head.
fn with_head_script(page: &[u8], script: &str) -> Option<Vec<u8>> {
    const CLOSE: &[u8] = b"</head>";
    let at = page
        .windows(CLOSE.len())
        .position(|w| w.eq_ignore_ascii_case(CLOSE))?;
    let tag = format!("<script>{script}</script>");
    let mut out = Vec::with_capacity(page.len() + tag.len());
    out.extend_from_slice(&page[..at]);
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(&page[at..]);
    Some(out)
}

fn wants_upgrade(headers: &HeaderMap) -> bool {
    let has = |name: header::HeaderName, value: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case(value))
    };
    has(header::CONNECTION, "upgrade") && has(header::UPGRADE, "websocket")
}

const HOP_BY_HOP: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
];

/// Make the request look like it came from a browser on the agent itself.
fn rewrite_request_headers(headers: &mut HeaderMap, authority: &str, upgrade: bool) {
    for name in HOP_BY_HOP {
        if !(upgrade && name == "connection") {
            headers.remove(name);
        }
    }
    headers.remove(header::TRANSFER_ENCODING);
    if !upgrade {
        headers.remove(header::UPGRADE);
    }
    for name in [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
    ] {
        headers.remove(name);
    }
    headers.remove(header::REFERER);
    if let Ok(host) = HeaderValue::from_str(authority) {
        headers.insert(header::HOST, host);
    }
    if headers.contains_key(header::ORIGIN) {
        if let Ok(origin) = HeaderValue::from_str(&format!("http://{authority}")) {
            headers.insert(header::ORIGIN, origin);
        }
    }
    // Browsers send every 127.0.0.1 cookie to every port. Keep deputyOS's
    // own sessions away from the platform.
    let kept: Vec<String> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|c| {
            let name = c.split('=').next().unwrap_or("");
            !c.is_empty() && !name.starts_with("deputyos-") && !name.starts_with("__Host-deputyos-")
        })
        .map(str::to_owned)
        .collect();
    headers.remove(header::COOKIE);
    if !kept.is_empty() {
        if let Ok(value) = HeaderValue::from_str(&kept.join("; ")) {
            headers.insert(header::COOKIE, value);
        }
    }
}

fn rewrite_response_headers(headers: &mut HeaderMap, port: u16) {
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    headers.remove(header::UPGRADE);
    // A redirect to the platform's own loopback address stays on this one.
    if let Some(location) = headers.get(header::LOCATION).and_then(|v| v.to_str().ok()) {
        for prefix in [
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ] {
            if let Some(rest) = location.strip_prefix(&prefix) {
                let relative = if rest.is_empty() { "/" } else { rest };
                if let Ok(value) = HeaderValue::from_str(relative) {
                    headers.insert(header::LOCATION, value);
                }
                break;
            }
        }
    }
}

fn query_token(uri: &Uri) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Query {
        token: Option<String>,
    }
    serde_urlencoded::from_str::<Query>(uri.query()?)
        .ok()
        .and_then(|q| q.token)
}

fn see_other(location: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A small page in deputyOS's style for the moments the platform can't show.
fn page(status: StatusCode, title: &str, body_html: &str) -> Response {
    styled_page(status, title, body_html, false)
}

/// [`page`] with a spinner that tries again every few seconds (the agent's
/// interface is still starting; Reconnect stays available).
fn waiting_page(status: StatusCode, title: &str, body_html: &str) -> Response {
    styled_page(status, title, body_html, true)
}

/// deputyOS's colours (light, dark, and a `?theme=` choice).
fn styled_page(status: StatusCode, title: &str, body_html: &str, retry: bool) -> Response {
    let (spinner, script) = if retry {
        (
            r#"<span class="spinner" aria-hidden="true"></span>"#,
            "<script>setTimeout(function(){location.reload()},3000)</script>",
        )
    } else {
        ("", "")
    };
    let html = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title>
<script>(function(){{var t=new URLSearchParams(location.search).get('theme');if(t==='dark'||t==='light')document.documentElement.dataset.theme=t;}})();</script>
<style>:root{{color-scheme:light dark;--bg:#f7f4ee;--fg:#0f1626;--muted:#485063;--card:#fffdf9;--line:#e2dcd0;--accent:#bd3c0a}}
@media (prefers-color-scheme:dark){{:root:not([data-theme=light]){{--bg:#090d16;--fg:#f3efe8;--muted:#aab0c0;--card:#101624;--line:#212b42;--accent:#ff7034}}}}
:root[data-theme=dark]{{color-scheme:dark;--bg:#090d16;--fg:#f3efe8;--muted:#aab0c0;--card:#101624;--line:#212b42;--accent:#ff7034}}
:root[data-theme=light]{{color-scheme:light}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--fg);font:15px/1.55 system-ui,-apple-system,"Segoe UI",sans-serif}}
main{{max-width:30rem;margin:1.5rem;padding:2rem;background:var(--card);border:1px solid var(--line);border-radius:14px;text-align:center}}
h1{{font-size:1.15rem;margin:0 0 .5rem;display:flex;align-items:center;justify-content:center;gap:.5rem}}p,div{{color:var(--muted)}}a{{color:var(--accent);font-weight:600}}
.spinner{{display:inline-block;width:1em;height:1em;border:2px solid var(--accent);border-right-color:transparent;border-radius:50%;animation:spin .8s linear infinite}}
@keyframes spin{{to{{transform:rotate(360deg)}}}}@media (prefers-reduced-motion:reduce){{.spinner{{animation-duration:2.4s}}}}</style></head>
<body><main><h1>{spinner}{title}</h1><div>{body_html}</div></main>{script}</body></html>"#
    );
    let mut response = (status, html).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if retry {
        // Tells an embedding client to show this page (it retries by
        // itself) rather than its own "couldn't reach" message.
        response
            .headers_mut()
            .insert("x-deputyos-retry", HeaderValue::from_static("1"));
    }
    response
}

/// Methods that change state. The wizard refuses these from another loopback
/// origin (such as the App port), since browsers share cookies across ports.
pub fn is_unsafe_method(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn requests_reach_the_platform_as_local_without_deputyos_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:35509".parse().unwrap());
        headers.insert(header::ORIGIN, "http://127.0.0.1:35509".parse().unwrap());
        headers.insert(header::REFERER, "http://127.0.0.1:35509/x".parse().unwrap());
        headers.insert("x-forwarded-for", "10.0.2.2".parse().unwrap());
        headers.insert(
            header::COOKIE,
            "deputyos-app-session=s1; theme=dark; deputyos-desktop-session=s2; __Host-deputyos-session=s3"
                .parse()
                .unwrap(),
        );
        headers.insert(header::CONNECTION, "keep-alive".parse().unwrap());
        rewrite_request_headers(&mut headers, "127.0.0.1:8080", false);
        assert_eq!(headers[header::HOST], "127.0.0.1:8080");
        assert_eq!(headers[header::ORIGIN], "http://127.0.0.1:8080");
        assert_eq!(headers[header::COOKIE], "theme=dark");
        assert!(headers.get(header::REFERER).is_none());
        assert!(headers.get("x-forwarded-for").is_none());
        assert!(headers.get(header::CONNECTION).is_none());
    }

    #[test]
    fn websocket_upgrades_keep_their_connection_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONNECTION, "keep-alive, Upgrade".parse().unwrap());
        headers.insert(header::UPGRADE, "websocket".parse().unwrap());
        assert!(wants_upgrade(&headers));
        rewrite_request_headers(&mut headers, "127.0.0.1:8080", true);
        assert_eq!(headers[header::UPGRADE], "websocket");
        assert!(headers.get(header::CONNECTION).is_some());
        assert!(
            headers.get(header::ORIGIN).is_none(),
            "no origin is invented"
        );
    }

    #[test]
    fn page_scripts_go_in_the_head_before_the_platform_code() {
        let page = b"<!DOCTYPE html><html><HEAD><title>x</title><script type=\"module\" src=\"/a.js\"></script></HEAD><body></body></html>";
        let out = String::from_utf8(with_head_script(page, "window.x=1;").unwrap()).unwrap();
        assert_eq!(
            out,
            "<!DOCTYPE html><html><HEAD><title>x</title><script type=\"module\" src=\"/a.js\"></script><script>window.x=1;</script></HEAD><body></body></html>"
        );
        assert!(with_head_script(b"{\"json\":true}", "window.x=1;").is_none());
    }

    #[test]
    fn only_whole_uncompressed_html_pages_get_a_script() {
        let headers = |pairs: &[(header::HeaderName, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(k.clone(), v.parse().unwrap());
            }
            h
        };
        let html = [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LENGTH, "512"),
        ];
        assert!(scriptable_page(StatusCode::OK, &headers(&html)));
        assert!(!scriptable_page(StatusCode::NOT_FOUND, &headers(&html)));
        let mut gzip = html.to_vec();
        gzip.push((header::CONTENT_ENCODING, "gzip"));
        assert!(!scriptable_page(StatusCode::OK, &headers(&gzip)));
        assert!(
            !scriptable_page(
                StatusCode::OK,
                &headers(&[(header::CONTENT_TYPE, "text/html")]),
            ),
            "streamed pages pass through"
        );
        assert!(!scriptable_page(
            StatusCode::OK,
            &headers(&[
                (header::CONTENT_TYPE, "text/html"),
                (header::CONTENT_LENGTH, "999999999"),
            ]),
        ));
        assert!(!scriptable_page(
            StatusCode::OK,
            &headers(&[
                (header::CONTENT_TYPE, "application/javascript"),
                (header::CONTENT_LENGTH, "512"),
            ]),
        ));
    }

    #[test]
    fn redirects_to_the_platform_address_stay_relative() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::LOCATION,
            "http://127.0.0.1:9119/login?x=1".parse().unwrap(),
        );
        rewrite_response_headers(&mut headers, 9119);
        assert_eq!(headers[header::LOCATION], "/login?x=1");
        headers.insert(header::LOCATION, "https://example.com/".parse().unwrap());
        rewrite_response_headers(&mut headers, 9119);
        assert_eq!(headers[header::LOCATION], "https://example.com/");
    }
}
