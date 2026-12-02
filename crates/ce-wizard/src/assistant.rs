// SPDX-License-Identifier: Apache-2.0
//! What the assistant's own features share: routines ([`crate::routines`]),
//! memory and personality ([`crate::memory`]).
//!
//! - **Services**: loopback HTTP and the agent's GBrain memory, looked up by
//!   root so tests put fakes in their own scratch root ([`install`]).
//! - **Platform**: the active platform and its data folder; deputyOS keeps
//!   its own files for these features in `<data>/.deputyos/` (owner-only,
//!   inside the folder backups copy).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{anyhow, Result};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::outbound::{BoxFuture, Http, HttpRequest, Network};
use crate::routes::AppState;

/// The services one assistant uses.
pub struct Services {
    pub http: Arc<dyn Http>,
    /// The GBrain memory, once it is set up.
    pub brain: Option<Arc<dyn Brain>>,
}

static INSTALLED: LazyLock<Mutex<HashMap<PathBuf, Arc<Services>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Use `services` for the assistant at `root` (tests).
pub fn install(root: &Path, services: Services) {
    INSTALLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(root.to_path_buf(), Arc::new(services));
}

/// The services for the assistant at `root`: installed ones, else the
/// system's.
pub fn services(root: &Path) -> Arc<Services> {
    if let Some(s) = INSTALLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(root)
    {
        return s.clone();
    }
    let http: Arc<dyn Http> = Arc::new(Network::default());
    let brain = gbrain(root, http.clone());
    Arc::new(Services { brain, http })
}

pub fn root_of(app: &AppState) -> PathBuf {
    crate::apply::root(app.apply_mode, app.dev_out.as_deref())
}

/// The active platform: its id and data folder (under the root).
#[derive(Debug, Clone)]
pub struct Platform {
    pub profile: String,
    pub data_dir: PathBuf,
    /// The data folder as the platform sees it (`/home/agent/.hermes`).
    pub agent_data_dir: String,
}

impl Platform {
    /// deputyOS' own files for this assistant's features.
    pub fn private_dir(&self) -> PathBuf {
        self.data_dir.join(".deputyos")
    }
}

pub fn platform(app: &AppState) -> Option<Platform> {
    let root = root_of(app);
    let (_, manifest) = crate::tools::active_platform(app, &root)?;
    Some(Platform {
        profile: manifest.profile.id.clone(),
        data_dir: root.join(manifest.paths.data_dir.trim_start_matches('/')),
        agent_data_dir: manifest.paths.data_dir.clone(),
    })
}

/// `{"error": code, "message": plain words}`.
pub fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn rfc3339(unix: u64) -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::from_unix_timestamp(unix as i64)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

/// Write a file only its owner can read, making its folder (owner-only)
/// first.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    crate::apply::write_atomic_bytes(path, bytes, 0o600)
}

pub fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Give `path` the same owner as `like` (files deputyOS writes for the
/// platform stay the platform's). Best effort.
pub fn same_owner(path: &Path, like: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(like) {
            let _ = std::os::unix::fs::chown(path, Some(meta.uid()), Some(meta.gid()));
        }
    }
}

/// Write a platform file in place (keeping its owner and mode); a new file
/// gets the owner of the platform's data folder.
pub fn write_platform_file(path: &Path, text: &str, data_dir: &Path) -> Result<()> {
    let existed = path.exists();
    if let Some(dir) = path.parent() {
        if !dir.exists() {
            std::fs::create_dir_all(dir)?;
            same_owner(dir, data_dir);
        }
    }
    std::fs::write(path, text)?;
    if !existed {
        same_owner(path, data_dir);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// MCP client (streamable HTTP)
// ---------------------------------------------------------------------------

/// The JSON-RPC message in an MCP answer (plain JSON or server-sent events).
pub fn mcp_message(body: &str) -> Value {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        return v;
    }
    body.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or(Value::Null)
}

/// Call one tool on an MCP server; its text content.
pub async fn mcp_tool(
    http: &dyn Http,
    url: &str,
    token: Option<&str>,
    tool: &str,
    arguments: Value,
) -> Result<String> {
    let request = |body: Value, session: Option<&str>| {
        let mut r = HttpRequest::new("POST", url)
            .json(&body)
            .header("Accept", "application/json, text/event-stream");
        if let Some(token) = token {
            r = r.bearer(token);
        }
        if let Some(session) = session {
            r = r.header("Mcp-Session-Id", session);
        }
        r
    };
    let init = http
        .send(request(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": {"name": "deputywizard", "version": env!("CARGO_PKG_VERSION")}}}),
            None,
        ))
        .await?;
    if !init.ok() {
        return Err(anyhow!("the memory service answered {}", init.status));
    }
    let session = init.header("mcp-session-id").map(str::to_string);
    let _ = http
        .send(request(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            session.as_deref(),
        ))
        .await;
    let answer = http
        .send(request(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                   "params": {"name": tool, "arguments": arguments}}),
            session.as_deref(),
        ))
        .await?;
    let message = mcp_message(&answer.text());
    if let Some(error) = message.get("error") {
        return Err(anyhow!(
            "{}",
            error["message"].as_str().unwrap_or("the tool failed")
        ));
    }
    let text: String = message["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if message["result"]["isError"] == true {
        return Err(anyhow!("{text}"));
    }
    Ok(text)
}

// ---------------------------------------------------------------------------
// GBrain pages
// ---------------------------------------------------------------------------

/// One page in the memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub slug: String,
    pub title: String,
    pub text: String,
    pub updated_at: Option<String>,
}

/// The GBrain memory (its own service; a fake in tests).
pub trait Brain: Send + Sync {
    fn pages(&self) -> BoxFuture<'_, Result<Vec<Page>>>;
    fn put(&self, slug: String, text: String) -> BoxFuture<'_, Result<()>>;
    fn delete(&self, slug: String) -> BoxFuture<'_, Result<()>>;
}

/// GBrain's service on this assistant, through its MCP tools.
pub struct Gbrain {
    pub http: Arc<dyn Http>,
    pub url: String,
    pub token: Option<String>,
}

fn gbrain(root: &Path, http: Arc<dyn Http>) -> Option<Arc<dyn Brain>> {
    let server = deputyctl::gbrain::mcp_servers(root, "hermes")
        .into_iter()
        .next()?;
    Some(Arc::new(Gbrain {
        http,
        url: server.url,
        token: server.token,
    }))
}

impl Gbrain {
    async fn tool(&self, name: &str, arguments: Value) -> Result<Value> {
        let text = mcp_tool(
            self.http.as_ref(),
            &self.url,
            self.token.as_deref(),
            name,
            arguments,
        )
        .await?;
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn page(&self, slug: &str) -> Result<(String, Value)> {
        let page = self
            .tool("get_page", json!({"slug": slug, "include_content": true}))
            .await?;
        let page = if page.get("page").is_some() {
            page["page"].clone()
        } else {
            page
        };
        let text = ["content", "markdown", "compiled_truth", "body"]
            .iter()
            .find_map(|k| page[*k].as_str())
            .unwrap_or_default()
            .to_string();
        Ok((text, page["revision"].clone()))
    }
}

impl Brain for Gbrain {
    fn pages(&self) -> BoxFuture<'_, Result<Vec<Page>>> {
        Box::pin(async move {
            let listed = self
                .tool("list_pages", json!({"limit": 100, "sort": "updated_desc"}))
                .await?;
            let rows = listed
                .as_array()
                .cloned()
                .or_else(|| listed["pages"].as_array().cloned())
                .unwrap_or_default();
            let mut pages = Vec::new();
            for row in rows {
                let Some(slug) = row["slug"].as_str().map(str::to_string) else {
                    continue;
                };
                let text = self.page(&slug).await.map(|p| p.0).unwrap_or_default();
                pages.push(Page {
                    title: row["title"].as_str().unwrap_or(&slug).to_string(),
                    updated_at: row["updated_at"].as_str().map(str::to_string),
                    slug,
                    text,
                });
            }
            Ok(pages)
        })
    }

    fn put(&self, slug: String, text: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let (_, revision) = self.page(&slug).await.unwrap_or_default();
            let mut args = json!({"slug": slug, "content": text,
                                   "request_id": uuid::Uuid::new_v4().to_string()});
            if !revision.is_null() {
                args["expected_revision"] = revision;
            }
            self.tool("put_page", args).await.map(|_| ())
        })
    }

    fn delete(&self, slug: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let (_, revision) = self.page(&slug).await.unwrap_or_default();
            let mut args = json!({"slug": slug, "request_id": uuid::Uuid::new_v4().to_string()});
            if !revision.is_null() {
                args["expected_revision"] = revision;
            }
            self.tool("delete_page", args).await.map(|_| ())
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn mcp_answers_are_read_from_json_or_events() {
        let plain = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[]}}"#;
        assert!(mcp_message(plain)["result"].is_object());
        let events =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"x\":1}}\n\n";
        assert_eq!(mcp_message(events)["result"]["x"], 1);
    }
}
