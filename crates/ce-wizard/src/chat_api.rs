// SPDX-License-Identifier: Apache-2.0
//! The chat app (`/chat`) and its JSON API (`/api/chat/*`).
//!
//! The app is built from `web/chat` into `crates/ce-wizard/chat-dist/` and
//! embedded at compile time (see `build.rs`), so it works with no network.
//! Conversations are stored as `<data dir>/chats/index.json` plus one
//! `<id>.jsonl` per conversation; uploads go to the platform's workspace,
//! `<data dir>/uploads/<id>/<name>`, so the agent can open them with its own
//! tools. Everyone signed in to the wizard is the agent's owner.

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::apply::ApplyMode;
use crate::chat::AgentReply;
use crate::profiles::{ChatFile, ChatInput};
use crate::routes::AppState;

include!(concat!(env!("OUT_DIR"), "/chat_assets.rs"));

/// Largest upload accepted, per file.
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Serialises writes to the conversation store.
static STORE_LOCK: Mutex<()> = Mutex::new(());

/// Conversations whose reply is being written, with the text so far. Lets a
/// client that can't hold a streaming request open send with `?wait=false`
/// and poll `GET …/messages?after=`.
static PENDING: std::sync::LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Clears a conversation's pending reply however the agent call ends.
struct PendingGuard(String);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

fn pending_reply(conversation: &str) -> Option<String> {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(conversation)
        .cloned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    pub at: String,
}

/// An upload's `.meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct UploadMeta {
    #[serde(flatten)]
    attachment: Attachment,
}

/// Where one wizard keeps chats and uploads.
#[derive(Debug, Clone)]
pub struct Store {
    pub chats: PathBuf,
    pub uploads: PathBuf,
    /// The platform's data dir as the agent sees it (for paths in messages).
    pub agent_data_dir: Option<String>,
    /// Legacy single history, migrated into the first conversation.
    pub legacy: PathBuf,
    /// Uploads are owned by the agent user (production only).
    pub chown: bool,
}

fn now() -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A file name safe to store: no separators, no leading dots, bounded.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').to_string();
    let mut name = if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed
    };
    while name.len() > 120 {
        name.pop();
    }
    name
}

/// The type of a file from its name, when the browser did not say.
fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" => "application/json",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "py" | "rs" | "js" | "ts" | "go" | "java" | "c" | "cpp" | "h" | "sh" | "toml" | "yaml"
        | "yml" | "css" => "text/plain",
        _ => "application/octet-stream",
    }
}

impl Store {
    fn index_path(&self) -> PathBuf {
        self.chats.join("index.json")
    }

    fn messages_path(&self, id: &str) -> PathBuf {
        self.chats.join(format!("{id}.jsonl"))
    }

    pub fn conversations(&self) -> Vec<Conversation> {
        self.migrate();
        let mut list: Vec<Conversation> = std::fs::read(self.index_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list
    }

    fn save_index(&self, list: &[Conversation]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.chats)?;
        let path = self.index_path();
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(list).unwrap_or_default())?;
        std::fs::rename(temp, path)
    }

    pub fn create(&self, title: Option<String>) -> std::io::Result<Conversation> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.conversations();
        let at = now();
        let conversation = Conversation {
            id: crate::auth::random_hex(8),
            title: title
                .map(|t| t.trim().chars().take(120).collect())
                .filter(|t: &String| !t.is_empty())
                .unwrap_or_default(),
            created_at: at.clone(),
            updated_at: at,
            message_count: 0,
        };
        list.push(conversation.clone());
        self.save_index(&list)?;
        Ok(conversation)
    }

    pub fn rename(&self, id: &str, title: &str) -> Option<Conversation> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.conversations();
        let found = list.iter_mut().find(|c| c.id == id)?;
        found.title = title.trim().chars().take(120).collect();
        let result = found.clone();
        self.save_index(&list).ok()?;
        Some(result)
    }

    pub fn delete(&self, id: &str) -> bool {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.conversations();
        let before = list.len();
        list.retain(|c| c.id != id);
        if list.len() == before {
            return false;
        }
        let _ = std::fs::remove_file(self.messages_path(id));
        self.save_index(&list).is_ok()
    }

    pub fn messages(&self, id: &str) -> Vec<Message> {
        std::fs::read_to_string(self.messages_path(id))
            .map(|raw| {
                raw.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Append a message and update the conversation (title from the first
    /// user message until renamed).
    pub fn append(&self, id: &str, message: &Message) -> std::io::Result<()> {
        use std::io::Write;
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&self.chats)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.messages_path(id))?;
        writeln!(
            file,
            "{}",
            serde_json::to_string(message).unwrap_or_default()
        )?;
        let mut list = self.conversations();
        if let Some(conversation) = list.iter_mut().find(|c| c.id == id) {
            conversation.message_count += 1;
            conversation.updated_at = message.at.clone();
            if conversation.title.is_empty() && message.role == "user" {
                let first_line = message.text.lines().next().unwrap_or("").trim();
                let mut title: String = first_line.chars().take(60).collect();
                if first_line.chars().count() > 60 {
                    title.push('…');
                }
                if title.is_empty() {
                    title = message
                        .attachments
                        .first()
                        .map(|a| a.name.clone())
                        .unwrap_or_default();
                }
                conversation.title = title;
            }
        }
        self.save_index(&list)
    }

    /// The single history from earlier versions becomes a conversation.
    fn migrate(&self) {
        if self.index_path().exists() || !self.legacy.is_file() {
            return;
        }
        let turns = crate::chat::load_history(&self.legacy);
        if turns.is_empty() {
            return;
        }
        let at = turns.last().map(|t| t.at.clone()).unwrap_or_else(now);
        let id = crate::auth::random_hex(8);
        let lines: Vec<String> = turns
            .iter()
            .map(|t| {
                serde_json::to_string(&Message {
                    id: crate::auth::random_hex(8),
                    role: if t.role == "user" {
                        "user".into()
                    } else {
                        "assistant".into()
                    },
                    text: t.content.clone(),
                    attachments: Vec::new(),
                    at: t.at.clone(),
                })
                .unwrap_or_default()
            })
            .collect();
        let title = turns
            .iter()
            .find(|t| t.role == "user")
            .map(|t| t.content.chars().take(60).collect())
            .unwrap_or_default();
        if std::fs::create_dir_all(&self.chats).is_err()
            || std::fs::write(self.messages_path(&id), lines.join("\n") + "\n").is_err()
        {
            return;
        }
        let _ = self.save_index(&[Conversation {
            id,
            title,
            created_at: turns
                .first()
                .map(|t| t.at.clone())
                .unwrap_or_else(|| at.clone()),
            updated_at: at,
            message_count: turns.len(),
        }]);
    }

    fn upload_dir(&self, id: &str) -> PathBuf {
        self.uploads.join(id)
    }

    pub fn save_upload(
        &self,
        name: &str,
        mime: Option<&str>,
        bytes: &[u8],
    ) -> std::io::Result<Attachment> {
        let id = crate::auth::random_hex(8);
        let name = safe_name(name);
        let mime = mime
            .filter(|m| !m.is_empty() && *m != "application/octet-stream")
            .map(|m| m.split(';').next().unwrap_or(m).trim().to_string())
            .unwrap_or_else(|| mime_for(&name).to_string());
        let dir = self.upload_dir(&id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(&name), bytes)?;
        let attachment = Attachment {
            url: format!("/api/chat/files/{id}"),
            id,
            name,
            mime,
            size: bytes.len() as u64,
        };
        let meta = UploadMeta {
            attachment: attachment.clone(),
        };
        std::fs::write(
            dir.join(".meta.json"),
            serde_json::to_vec(&meta).unwrap_or_default(),
        )?;
        if self.chown {
            let _ = std::process::Command::new("chown")
                .args(["-R", "agent:agent", &self.uploads.to_string_lossy()])
                .status();
        }
        Ok(attachment)
    }

    /// An upload and where it is.
    pub fn upload(&self, id: &str) -> Option<(Attachment, PathBuf)> {
        if !valid_id(id) {
            return None;
        }
        let dir = self.upload_dir(id);
        let meta: UploadMeta =
            serde_json::from_slice(&std::fs::read(dir.join(".meta.json")).ok()?).ok()?;
        let path = dir.join(&meta.attachment.name);
        path.is_file().then_some((meta.attachment, path))
    }

    /// The conversation `id`, if there is one.
    pub fn visible(&self, id: &str) -> Option<Conversation> {
        if !valid_id(id) {
            return None;
        }
        self.conversations().into_iter().find(|c| c.id == id)
    }

    /// The file as the platform sees it.
    fn agent_path(&self, attachment: &Attachment) -> String {
        match &self.agent_data_dir {
            Some(dir) => format!("{dir}/uploads/{}/{}", attachment.id, attachment.name),
            None => self
                .upload_dir(&attachment.id)
                .join(&attachment.name)
                .to_string_lossy()
                .into_owned(),
        }
    }
}

/// The store for the current wizard (dev mode keeps it under dev-out).
pub fn store(app: &AppState) -> Store {
    let s = app.state.lock().expect("state lock").clone();
    let legacy = crate::routes::chat_history_path(app, &s);
    let base = legacy
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let agent_data_dir = s
        .answers
        .profile
        .as_deref()
        .and_then(|id| app.profiles.iter().find(|(_, m)| m.profile.id == id))
        .map(|(_, m)| m.paths.data_dir.clone());
    Store {
        chats: base.join("chats"),
        uploads: base.join("uploads"),
        agent_data_dir: if app.apply_mode == ApplyMode::Production {
            agent_data_dir
        } else {
            None
        },
        legacy,
        chown: app.apply_mode == ApplyMode::Production && base.starts_with("/home/agent"),
    }
}

// ---- page ----

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn asset(path: &str) -> Option<&'static [u8]> {
    CHAT_ASSETS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, bytes)| *bytes)
}

/// Whether the chat app is part of this build.
pub fn app_available() -> bool {
    asset("index.html").is_some()
}

pub async fn page() -> Response {
    match asset("index.html") {
        Some(html) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            html,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn page_asset(UrlPath(path): UrlPath<String>) -> Response {
    let key = format!("assets/{path}");
    match asset(&key) {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, content_type(&key)),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---- API ----

#[derive(Serialize)]
struct Info {
    platform: Platform,
    ready: bool,
    setup_url: &'static str,
    accepts: Accepts,
    streaming: bool,
}
#[derive(Serialize)]
struct Platform {
    id: String,
    name: String,
}
#[derive(Serialize)]
struct Accepts {
    images: bool,
    files: bool,
    max_upload_bytes: usize,
}

pub async fn info(State(app): State<AppState>) -> Response {
    let s = app.state.lock().expect("state lock").clone();
    let guided = crate::routes::guided_adapter(&app, &s);
    let profile = s
        .answers
        .profile
        .as_deref()
        .and_then(|id| app.profiles.iter().find(|(_, m)| m.profile.id == id));
    let streaming = matches!(
        guided.as_ref().map(|(a, _)| a.id()),
        Some("openclaw" | "hermes")
    );
    Json(Info {
        platform: Platform {
            id: profile
                .map(|(_, m)| m.profile.id.clone())
                .unwrap_or_default(),
            name: profile
                .map(|(_, m)| m.profile.display_name.clone())
                .unwrap_or_else(|| "Agent".into()),
        },
        ready: guided.is_some(),
        setup_url: "/setup",
        accepts: Accepts {
            images: guided.as_ref().is_some_and(|(a, _)| a.accepts_images()),
            files: true,
            max_upload_bytes: MAX_UPLOAD_BYTES,
        },
        streaming,
    })
    .into_response()
}

pub async fn list(State(app): State<AppState>) -> Response {
    let conversations = store(&app).conversations();
    Json(serde_json::json!({ "conversations": conversations })).into_response()
}

#[derive(Deserialize, Default)]
pub struct TitleBody {
    #[serde(default)]
    title: Option<String>,
}

pub async fn create(State(app): State<AppState>, body: Option<Json<TitleBody>>) -> Response {
    let title = body.and_then(|Json(b)| b.title);
    match store(&app).create(title) {
        Ok(c) => (StatusCode::CREATED, Json(c)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn rename(
    State(app): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<TitleBody>,
) -> Response {
    let store = store(&app);
    if store.visible(&id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match store.rename(&id, body.title.as_deref().unwrap_or("")) {
        Some(c) => Json(c).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn remove(State(app): State<AppState>, UrlPath(id): UrlPath<String>) -> Response {
    let store = store(&app);
    if store.visible(&id).is_some() && store.delete(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

#[derive(Deserialize, Default)]
pub struct MessagesQuery {
    /// Only messages after this one (polling).
    #[serde(default)]
    after: Option<String>,
}

pub async fn messages(
    State(app): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<MessagesQuery>,
) -> Response {
    let store = store(&app);
    if store.visible(&id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut all = store.messages(&id);
    if let Some(after) = query.after.as_deref() {
        if let Some(at) = all.iter().position(|m| m.id == after) {
            all.drain(..=at);
        }
    }
    let partial = pending_reply(&id);
    Json(serde_json::json!({
        "messages": all,
        "pending": partial.is_some(),
        "partial": partial.filter(|p| !p.is_empty()),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct UploadQuery {
    name: String,
}

pub async fn upload(
    State(app): State<AppState>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > MAX_UPLOAD_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let store = store(&app);
    let name = q.name;
    let saved =
        tokio::task::spawn_blocking(move || store.save_upload(&name, mime.as_deref(), &body)).await;
    match saved {
        Ok(Ok(a)) => (StatusCode::CREATED, Json(a)).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn file(State(app): State<AppState>, UrlPath(id): UrlPath<String>) -> Response {
    let Some((meta, path)) = store(&app).upload(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let disposition = format!("inline; filename*=UTF-8''{}", urlencode(&meta.name));
            (
                [
                    (header::CONTENT_TYPE, meta.mime.clone()),
                    (header::CONTENT_DISPOSITION, disposition),
                    (header::CACHE_CONTROL, "private, max-age=3600".into()),
                    // Never let an uploaded HTML or SVG file run as this origin.
                    (
                        header::CONTENT_SECURITY_POLICY,
                        "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'"
                            .into(),
                    ),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) fn urlencode(s: &str) -> String {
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

#[derive(Deserialize)]
pub struct SendBody {
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
}

fn sse(event: &str, data: &impl Serialize) -> Bytes {
    let json = serde_json::to_string(data).unwrap_or_else(|_| "{}".into());
    Bytes::from(format!("event: {event}\ndata: {json}\n\n"))
}

#[derive(Deserialize, Default)]
pub struct SendQuery {
    /// `false`: answer at once (202) and let the client poll for the reply.
    #[serde(default)]
    wait: Option<bool>,
}

pub async fn send(
    State(app): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<SendQuery>,
    Json(body): Json<SendBody>,
) -> Response {
    let store = store(&app);
    if store.visible(&id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if pending_reply(&id).is_some() {
        // One reply at a time per conversation (and never a resend).
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "busy" })),
        )
            .into_response();
    }
    let text = body.text.trim().to_string();
    let uploads: Vec<(Attachment, PathBuf)> = body
        .attachments
        .iter()
        .filter_map(|a| store.upload(a))
        .collect();
    if text.is_empty() && uploads.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let root = crate::apply::root(app.apply_mode, app.dev_out.as_deref());
    let user = Message {
        id: crate::auth::random_hex(8),
        role: "user".into(),
        text: text.clone(),
        attachments: uploads.iter().map(|(a, _)| a.clone()).collect(),
        at: now(),
    };
    if store.append(&id, &user).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let input = ChatInput {
        text: text.clone(),
        files: uploads
            .iter()
            .map(|(a, path)| ChatFile {
                name: a.name.clone(),
                mime: a.mime.clone(),
                size: a.size,
                path: path.clone(),
                agent_path: store.agent_path(a),
            })
            .collect(),
        conversation: id.clone(),
    };

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
    let _ = tx.send(sse("user", &user));
    let s = app.state.lock().expect("state lock").clone();
    let guided = crate::routes::guided_adapter(&app, &s);
    let endpoint = crate::routes::agent_base(&app, &s);
    let endpoint_override = app.agent_base_override.clone();
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.clone(), String::new());
    let pending_id = id.clone();
    tokio::task::spawn_blocking(move || {
        let _pending = PendingGuard(id.clone());
        // Health reconciliation leaves the platform alone while it answers.
        let _answering = deputyctl::answering::Answering::start(&id);
        let delta_tx = tx.clone();
        let mut emit = |text: &str| {
            if let Some(partial) = PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&pending_id)
            {
                partial.push_str(text);
            }
            let _ = delta_tx.send(sse("delta", &serde_json::json!({ "text": text })));
        };
        let reply = match guided {
            Some((adapter, profile)) => {
                let cx = crate::profiles::SetupContext {
                    root: &root,
                    profile: &profile,
                };
                adapter.chat_input(&cx, endpoint_override.as_deref(), &input, &mut emit)
            }
            None => {
                let reply = crate::chat::ask_agent(&endpoint, &input.as_prompt());
                if let AgentReply::Ok(text) = &reply {
                    emit(text);
                }
                reply
            }
        };
        let (role, text) = match reply {
            AgentReply::Ok(text) => ("assistant", text),
            AgentReply::Unavailable(text) => ("error", text),
        };
        let done = Message {
            id: crate::auth::random_hex(8),
            role: role.into(),
            text,
            attachments: Vec::new(),
            at: now(),
        };
        let _ = store.append(&id, &done);
        drop(_pending);
        let _ = tx.send(sse("done", &done));
    });

    if query.wait == Some(false) {
        drop(rx);
        return (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "user": user, "reply_pending": true })),
        )
            .into_response();
    }

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, Infallible>(chunk), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("X-Accel-Buffering", "no")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> Store {
        Store {
            chats: dir.join("chats"),
            uploads: dir.join("uploads"),
            agent_data_dir: Some("/home/agent/.hermes".into()),
            legacy: dir.join("chat-history.jsonl"),
            chown: false,
        }
    }

    #[test]
    fn conversations_are_created_titled_by_the_first_message_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let c = s.create(None).unwrap();
        let message = Message {
            id: "m1".into(),
            role: "user".into(),
            text: "Plan my week\nand more".into(),
            attachments: vec![],
            at: now(),
        };
        s.append(&c.id, &message).unwrap();
        let listed = s.conversations();
        assert_eq!(listed[0].title, "Plan my week");
        assert_eq!(listed[0].message_count, 1);
        assert_eq!(s.messages(&c.id)[0].text, message.text);
        assert_eq!(s.rename(&c.id, "Week").unwrap().title, "Week");
        assert!(s.delete(&c.id));
        assert!(s.conversations().is_empty());
    }

    #[test]
    fn the_old_single_history_becomes_a_conversation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("chat-history.jsonl"),
            "{\"role\":\"user\",\"content\":\"Hi\",\"at\":\"2026-11-01T10:00:00Z\"}\n{\"role\":\"assistant\",\"content\":\"Hello\",\"at\":\"2026-11-01T10:00:01Z\"}\n",
        )
        .unwrap();
        let s = store(dir.path());
        let list = s.conversations();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].message_count, 2);
        assert_eq!(s.messages(&list[0].id)[1].role, "assistant");
    }

    #[test]
    fn uploads_are_stored_safely_and_described_for_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let a = s.save_upload("../../etc/passwd", None, b"x").unwrap();
        assert_eq!(a.name, "passwd");
        let b = s
            .save_upload("report.csv", Some("text/csv; charset=utf-8"), b"a,b\n1,2\n")
            .unwrap();
        assert_eq!(b.mime, "text/csv");
        let (meta, path) = s.upload(&b.id).unwrap();
        assert!(path.starts_with(dir.path().join("uploads")));
        assert_eq!(
            s.agent_path(&meta),
            format!("/home/agent/.hermes/uploads/{}/report.csv", b.id)
        );
        assert!(s.upload("../x").is_none());
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(
            mime_for("x.XLSX"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
    }

    #[test]
    fn audio_files_are_accepted_as_audio() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        for (name, mime) in [
            ("note.m4a", "audio/mp4"),
            ("note.aac", "audio/aac"),
            ("note.ogg", "audio/ogg"),
            ("note.opus", "audio/opus"),
            ("note.wav", "audio/wav"),
            ("note.mp3", "audio/mpeg"),
        ] {
            assert_eq!(mime_for(name), mime);
            // Sent without a type (or as octet-stream): typed from the name.
            let a = s
                .save_upload(name, Some("application/octet-stream"), b"RIFF")
                .unwrap();
            assert_eq!(a.mime, mime);
        }
        // A type the browser sends is kept.
        let a = s
            .save_upload("Voice note.m4a", Some("audio/x-m4a"), b"....ftypM4A ")
            .unwrap();
        assert_eq!(a.mime, "audio/x-m4a");
        assert_eq!(a.name, "Voice note.m4a");
    }
}
