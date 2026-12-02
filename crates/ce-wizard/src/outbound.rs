// SPDX-License-Identifier: Apache-2.0
//! HTTP calls the wizard makes on this agent (GBrain's loopback MCP server),
//! behind one small trait so tests answer them with fakes.

use std::io::Read as _;
use std::time::Duration;

use anyhow::{anyhow, Result};
/// A boxed, sendable future (what the [`Http`] trait returns).
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
use serde_json::Value;

/// The most of a response body read.
const MAX_BODY: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl HttpRequest {
    pub fn new(method: &str, url: impl Into<String>) -> Self {
        Self {
            method: method.to_string(),
            url: url.into(),
            ..Self::default()
        }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }

    pub fn json(mut self, body: &Value) -> Self {
        self.body = Some(serde_json::to_vec(body).unwrap_or_default());
        self.header("Content-Type", "application/json")
    }

    /// An `application/x-www-form-urlencoded` body.
    pub fn form(mut self, fields: &[(&str, &str)]) -> Self {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.body = Some(body.into_bytes());
        self.header("Content-Type", "application/x-www-form-urlencoded")
    }

    /// The value of a request header (case-insensitive).
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn body_json(&self) -> Value {
        self.body
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(Value::Null)
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(self.body.as_deref().unwrap_or_default()).into_owned()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: serde_json::to_vec(body).unwrap_or_default(),
        }
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn value(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The JSON body of a successful answer, or a short error.
    pub fn into_ok_json(self, what: &str) -> Result<Value> {
        if self.ok() {
            return Ok(self.value());
        }
        let detail = self.value();
        let message = detail["error"]["message"]
            .as_str()
            .or_else(|| detail["error_description"].as_str())
            .or_else(|| detail["message"].as_str())
            .or_else(|| detail["error"].as_str())
            .map(|m| format!(": {}", m.chars().take(200).collect::<String>()))
            .unwrap_or_default();
        Err(anyhow!("{what} failed (HTTP {}){message}", self.status))
    }
}

/// One HTTP exchange; any status is an answer (only a failure to connect is
/// an error).
pub trait Http: Send + Sync {
    fn send(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse>>;
}

/// The real network.
pub struct Network {
    agent: ureq::Agent,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout(Duration::from_secs(60))
                .redirects(0)
                .build(),
        }
    }
}

impl Http for Network {
    fn send(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse>> {
        let agent = self.agent.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut call = agent.request(&request.method, &request.url);
                for (name, value) in &request.headers {
                    call = call.set(name, value);
                }
                let result = match &request.body {
                    Some(body) => call.send_bytes(body),
                    None => call.call(),
                };
                let response = match result {
                    Ok(response) => response,
                    Err(ureq::Error::Status(_, response)) => response,
                    Err(other) => return Err(anyhow!("{other}")),
                };
                let status = response.status();
                let headers = response
                    .headers_names()
                    .into_iter()
                    .filter_map(|name| {
                        let value = response.header(&name)?.to_string();
                        Some((name, value))
                    })
                    .collect();
                let mut body = Vec::new();
                response
                    .into_reader()
                    .take(MAX_BODY)
                    .read_to_end(&mut body)?;
                Ok(HttpResponse {
                    status,
                    headers,
                    body,
                })
            })
            .await
            .map_err(|_| anyhow!("the request stopped"))?
        })
    }
}

/// Percent-encoding for a query or form value.
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// `base?k=v&…` with each value encoded.
pub fn with_query(base: &str, fields: &[(&str, &str)]) -> String {
    let query = fields
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    if query.is_empty() {
        base.to_string()
    } else if base.contains('?') {
        format!("{base}&{query}")
    } else {
        format!("{base}?{query}")
    }
}

/// Fakes for tests: answers by (method, URL prefix), and keeps every request.
pub mod fake {
    use super::*;
    use std::sync::Mutex;

    type Answer = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

    #[derive(Default)]
    pub struct FakeHttp {
        routes: Mutex<Vec<(String, String, std::sync::Arc<Answer>)>>,
        pub seen: Mutex<Vec<HttpRequest>>,
    }

    impl FakeHttp {
        /// Answer `method` requests whose URL starts with `prefix` (the
        /// latest matching route wins).
        pub fn on(
            &self,
            method: &str,
            prefix: &str,
            answer: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
        ) {
            self.routes.lock().unwrap_or_else(|e| e.into_inner()).push((
                method.to_string(),
                prefix.to_string(),
                std::sync::Arc::new(Box::new(answer)),
            ));
        }

        pub fn requests(&self) -> Vec<HttpRequest> {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        pub fn count(&self, method: &str, prefix: &str) -> usize {
            self.requests()
                .iter()
                .filter(|r| r.method == method && r.url.starts_with(prefix))
                .count()
        }
    }

    impl Http for FakeHttp {
        fn send(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse>> {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(request.clone());
            let answer = self
                .routes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .rev()
                .find(|(m, p, _)| *m == request.method && request.url.starts_with(p.as_str()))
                .map(|(_, _, a)| a.clone());
            Box::pin(async move {
                match answer {
                    Some(answer) => Ok(answer(&request)),
                    None => Err(anyhow!(
                        "no fake answer for {} {}",
                        request.method,
                        request.url
                    )),
                }
            })
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn queries_and_forms_are_encoded() {
        assert_eq!(
            with_query("https://x/a", &[("q", "from:sam a&b"), ("n", "1")]),
            "https://x/a?q=from%3Asam%20a%26b&n=1"
        );
        assert_eq!(
            with_query("https://x/a?z=1", &[("n", "2")]),
            "https://x/a?z=1&n=2"
        );
        let r = HttpRequest::new("POST", "https://t").form(&[("code", "a/b"), ("x", "y z")]);
        assert_eq!(r.body_text(), "code=a%2Fb&x=y%20z");
        assert_eq!(
            r.header_value("content-type"),
            Some("application/x-www-form-urlencoded")
        );
    }

    #[tokio::test]
    async fn the_fake_answers_by_prefix_and_keeps_requests() {
        let fake = fake::FakeHttp::default();
        fake.on("GET", "https://a.example/", |_| {
            HttpResponse::json(200, &serde_json::json!({"ok": 1}))
        });
        let r = fake
            .send(HttpRequest::new("GET", "https://a.example/x"))
            .await
            .unwrap();
        assert_eq!(r.value()["ok"], 1);
        assert!(fake
            .send(HttpRequest::new("POST", "https://a.example/x"))
            .await
            .is_err());
        assert_eq!(fake.count("GET", "https://a.example/"), 1);
        let err = HttpResponse::json(403, &serde_json::json!({"error": {"message": "nope"}}))
            .into_ok_json("Reading mail")
            .unwrap_err();
        assert_eq!(err.to_string(), "Reading mail failed (HTTP 403): nope");
    }
}
