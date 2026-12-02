// SPDX-License-Identifier: Apache-2.0
//! This computer's client for an agent's own pages: its chat API
//! (`/api/chat/*`) and its AI settings (`/api/v1/local-ai`).
//!
//! It signs in the way the browser does: a one-time grant
//! ([`crate::runtime::InstanceOps::signed_url`]) signs in once, and the
//! session cookie it sets carries the next requests. Sessions last an hour,
//! so the client signs in again after 55 minutes or on a 401.
//!
//! A message is never sent twice: when the reply stream breaks, the client
//! reads the conversation back (`GET …/messages`) and waits for the reply
//! there. A conversation the agent no longer has (404) is created again.

// ureq's error carries the whole response; boxing it at every request
// closure would only add noise.
#![allow(clippy::result_large_err)]

use std::io::{BufRead, BufReader};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// Sign in again before the agent's one-hour session ends.
const SESSION_REFRESH: Duration = Duration::from_secs(55 * 60);
/// How long an agent may take to answer one message.
const REPLY_TIMEOUT: Duration = Duration::from_secs(300);

/// Where a fresh signed-in address for the agent comes from: a closure
/// returning `http://host:port/?token=<one-time grant>`.
pub type GrantSource = Box<dyn Fn() -> anyhow::Result<String> + Send + Sync>;

#[derive(Debug)]
pub enum ChatError {
    /// The conversation (or upload) does not exist in the agent.
    NotFound,
    /// The agent refused the request.
    Status(u16, String),
    /// The agent could not be reached or the reply could not be read.
    Transport(String),
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatError::NotFound => write!(f, "the agent has no such conversation"),
            ChatError::Status(code, body) if body.is_empty() => {
                write!(f, "the agent answered with HTTP {code}")
            }
            ChatError::Status(code, body) => {
                write!(f, "the agent answered with HTTP {code}: {body}")
            }
            ChatError::Transport(e) => write!(f, "could not reach the agent: {e}"),
        }
    }
}

impl std::error::Error for ChatError {}

/// What the agent's chat accepts (`GET /api/chat/info`).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ChatInfo {
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub accepts: Accepts,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Accepts {
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub files: bool,
    #[serde(default)]
    pub max_upload_bytes: u64,
}

/// One stored chat message.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    /// `user`, `assistant` or `error`.
    pub role: String,
    #[serde(default)]
    pub text: String,
}

impl Message {
    pub fn is_reply(&self) -> bool {
        self.role == "assistant" || self.role == "error"
    }
}

#[derive(Debug, Deserialize)]
struct Created {
    id: String,
}

#[derive(Debug, Deserialize)]
struct MessageList {
    #[serde(default)]
    messages: Vec<Message>,
}

struct Session {
    base: String,
    cookie: String,
    since: Instant,
}

/// A signed-in chat client for one agent. Shareable between threads.
pub struct AgentChat {
    grant: GrantSource,
    session: Mutex<Option<Session>>,
    http: ureq::Agent,
    reply_timeout: Duration,
    poll_interval: Duration,
}

impl AgentChat {
    pub fn new(grant: GrantSource) -> Self {
        Self {
            grant,
            session: Mutex::new(None),
            http: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout_read(REPLY_TIMEOUT)
                .redirects(0)
                .build(),
            reply_timeout: REPLY_TIMEOUT,
            poll_interval: Duration::from_secs(3),
        }
    }

    /// Shorter waits, for tests.
    pub fn with_timings(mut self, reply_timeout: Duration, poll_interval: Duration) -> Self {
        self.reply_timeout = reply_timeout;
        self.poll_interval = poll_interval;
        self.http = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(reply_timeout)
            .redirects(0)
            .build();
        self
    }

    /// Sign in with a fresh grant; returns the chat's capabilities.
    fn sign_in(&self) -> Result<(Session, ChatInfo), ChatError> {
        let url = (self.grant)().map_err(|e| ChatError::Transport(format!("{e:#}")))?;
        let (base, query) = url.split_once('?').unwrap_or((&url, ""));
        // The forwards listen on IPv4 loopback; `localhost` can resolve to
        // `::1` first, which Windows takes about two seconds to refuse.
        let base = base
            .trim_end_matches('/')
            .replacen("://localhost:", "://127.0.0.1:", 1);
        let response = self
            .http
            .get(&format!("{base}/api/chat/info?{query}"))
            .call()
            .map_err(status_error)?;
        let cookie = response
            .all("set-cookie")
            .iter()
            .filter_map(|c| c.split(';').next())
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let info = response.into_json::<ChatInfo>().unwrap_or_default();
        Ok((
            Session {
                base,
                cookie,
                since: Instant::now(),
            },
            info,
        ))
    }

    /// The current session, signing in when there is none or it is old.
    fn session(&self) -> Result<(String, String), ChatError> {
        let mut slot = self
            .session
            .lock()
            .map_err(|_| ChatError::Transport("session lock poisoned".into()))?;
        if slot
            .as_ref()
            .is_none_or(|s| s.since.elapsed() >= SESSION_REFRESH)
        {
            *slot = Some(self.sign_in()?.0);
        }
        let s = slot
            .as_ref()
            .ok_or_else(|| ChatError::Transport("not signed in".into()))?;
        Ok((s.base.clone(), s.cookie.clone()))
    }

    fn forget_session(&self) {
        if let Ok(mut slot) = self.session.lock() {
            *slot = None;
        }
    }

    /// Run one request with the session; on 401 sign in again and retry once.
    fn call<T>(
        &self,
        request: impl Fn(&ureq::Agent, &str, &str) -> Result<T, ureq::Error>,
    ) -> Result<T, ChatError> {
        let (base, cookie) = self.session()?;
        match request(&self.http, &base, &cookie) {
            // Signed out (the session expired or the agent restarted), or
            // nothing listening at the old address (the agent restarted on
            // other ports): the request never ran, so sign in and retry once.
            Err(ureq::Error::Status(401, _)) => self.retry(&request),
            Err(ureq::Error::Transport(t))
                if matches!(
                    t.kind(),
                    ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns
                ) =>
            {
                self.retry(&request)
            }
            other => other.map_err(status_error),
        }
    }

    fn retry<T>(
        &self,
        request: &impl Fn(&ureq::Agent, &str, &str) -> Result<T, ureq::Error>,
    ) -> Result<T, ChatError> {
        self.forget_session();
        let (base, cookie) = self.session()?;
        request(&self.http, &base, &cookie).map_err(status_error)
    }

    /// Any request to the agent's pages with the session, `body` as JSON.
    /// Answers with the status and body whatever the status (the caller
    /// decides what each means); only a failure to reach the agent is an
    /// error.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, String), ChatError> {
        let send = |http: &ureq::Agent, base: &str, cookie: &str| {
            let request = http
                .request(method, &format!("{base}{path}"))
                .set("Cookie", cookie)
                .set("Accept", "application/json");
            match body {
                Some(body) => request.send_json(body.clone()),
                None => request.call(),
            }
        };
        let answer = match self.call(send) {
            Ok(response) => response,
            Err(ChatError::NotFound) => return Ok((404, String::new())),
            Err(ChatError::Status(code, body)) => return Ok((code, body)),
            Err(other) => return Err(other),
        };
        let status = answer.status();
        Ok((status, answer.into_string().unwrap_or_default()))
    }

    /// Whether the agent's guided setup has connected an AI service.
    pub fn info(&self) -> Result<ChatInfo, ChatError> {
        self.call(|http, base, cookie| {
            http.get(&format!("{base}/api/chat/info"))
                .set("Cookie", cookie)
                .call()
        })?
        .into_json()
        .map_err(|e| ChatError::Transport(e.to_string()))
    }

    pub fn create_conversation(&self, title: Option<&str>) -> Result<String, ChatError> {
        let body = match title {
            Some(title) => serde_json::json!({ "title": title }),
            None => serde_json::json!({}),
        };
        let created: Created = self
            .call(|http, base, cookie| {
                http.post(&format!("{base}/api/chat/conversations"))
                    .set("Cookie", cookie)
                    .send_json(body.clone())
            })?
            .into_json()
            .map_err(|e| ChatError::Transport(e.to_string()))?;
        Ok(created.id)
    }

    /// Remove a conversation (a check nobody needs to see again).
    pub fn delete_conversation(&self, conversation: &str) -> Result<(), ChatError> {
        self.call(|http, base, cookie| {
            http.delete(&format!(
                "{base}/api/chat/conversations/{}",
                path_segment(conversation)
            ))
            .set("Cookie", cookie)
            .call()
        })?;
        Ok(())
    }

    /// Upload a file; returns its attachment id.
    pub fn upload(&self, name: &str, mime: &str, bytes: &[u8]) -> Result<String, ChatError> {
        let created: Created = self
            .call(|http, base, cookie| {
                http.post(&format!("{base}/api/chat/uploads"))
                    .query("name", name)
                    .set("Cookie", cookie)
                    .set("Content-Type", mime)
                    .send_bytes(bytes)
            })?
            .into_json()
            .map_err(|e| ChatError::Transport(e.to_string()))?;
        Ok(created.id)
    }

    pub fn messages(&self, conversation: &str) -> Result<Vec<Message>, ChatError> {
        let list: MessageList = self
            .call(|http, base, cookie| {
                http.get(&format!(
                    "{base}/api/chat/conversations/{}/messages",
                    path_segment(conversation)
                ))
                .set("Cookie", cookie)
                .call()
            })?
            .into_json()
            .map_err(|e| ChatError::Transport(e.to_string()))?;
        Ok(list.messages)
    }

    /// Send one message and wait for the stored reply.
    pub fn send(
        &self,
        conversation: &str,
        text: &str,
        attachments: &[String],
    ) -> Result<Message, ChatError> {
        self.send_streaming(conversation, text, attachments, &mut |_| {})
    }

    /// [`AgentChat::send`], passing each piece of the reply to `on_delta`
    /// as the agent writes it (its `delta` events). When the stream breaks
    /// the stored reply is read back instead; the pieces seen so far are
    /// its start.
    pub fn send_streaming(
        &self,
        conversation: &str,
        text: &str,
        attachments: &[String],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<Message, ChatError> {
        let body = serde_json::json!({ "text": text, "attachments": attachments });
        let response = self.call(|http, base, cookie| {
            http.post(&format!(
                "{base}/api/chat/conversations/{}/messages",
                path_segment(conversation)
            ))
            .set("Cookie", cookie)
            .set("Accept", "text/event-stream")
            .send_json(body.clone())
        })?;
        let mut stream = SseReader::new(BufReader::new(response.into_reader()));
        let mut user_id = None;
        // Until `done`, or until the stream ends or breaks.
        while let Ok(Some((event, data))) = stream.next_event() {
            match event.as_str() {
                "user" => {
                    user_id = serde_json::from_str::<Message>(&data).ok().map(|m| m.id);
                }
                "delta" => {
                    if let Some(piece) = serde_json::from_str::<serde_json::Value>(&data)
                        .ok()
                        .and_then(|d| d["text"].as_str().map(str::to_string))
                    {
                        on_delta(&piece);
                    }
                }
                "done" => {
                    if let Ok(message) = serde_json::from_str::<Message>(&data) {
                        return Ok(message);
                    }
                    break;
                }
                _ => {}
            }
        }
        // Never send again: the agent may still be writing the reply.
        self.await_reply(conversation, user_id.as_deref(), text)
    }

    /// Read the conversation until the reply to our message is stored.
    fn await_reply(
        &self,
        conversation: &str,
        user_id: Option<&str>,
        text: &str,
    ) -> Result<Message, ChatError> {
        let deadline = Instant::now() + self.reply_timeout;
        loop {
            let messages = self.messages(conversation)?;
            let ours = match user_id {
                Some(id) => messages.iter().rposition(|m| m.id == id),
                None => messages
                    .iter()
                    .rposition(|m| m.role == "user" && m.text.trim() == text.trim()),
            };
            match ours {
                Some(index) => {
                    if let Some(reply) = messages[index + 1..].iter().find(|m| m.is_reply()) {
                        return Ok(reply.clone());
                    }
                }
                // The agent never stored the message; it is safe to say so.
                None if user_id.is_none() => {
                    return Err(ChatError::Transport(
                        "the message did not reach the agent".into(),
                    ))
                }
                None => {}
            }
            if Instant::now() >= deadline {
                return Err(ChatError::Transport(
                    "the agent did not answer in time".into(),
                ));
            }
            std::thread::sleep(self.poll_interval);
        }
    }

    /// Send in `conversation` (created when `None`, created again when the
    /// agent no longer has it). Returns the conversation used and the reply.
    pub fn ask(
        &self,
        conversation: Option<&str>,
        text: &str,
        attachments: &[String],
    ) -> Result<(String, Message), ChatError> {
        self.ask_streaming(conversation, text, attachments, &mut |_| {})
    }

    /// [`AgentChat::ask`] with the reply's pieces as they come.
    pub fn ask_streaming(
        &self,
        conversation: Option<&str>,
        text: &str,
        attachments: &[String],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(String, Message), ChatError> {
        let title = conversation_title(text);
        let id = match conversation {
            Some(id) => id.to_string(),
            None => self.create_conversation(Some(&title))?,
        };
        match self.send_streaming(&id, text, attachments, on_delta) {
            Err(ChatError::NotFound) => {
                // A 404 is answered before anything is stored: safe to resend.
                let id = self.create_conversation(Some(&title))?;
                let reply = self.send_streaming(&id, text, attachments, on_delta)?;
                Ok((id, reply))
            }
            other => other.map(|reply| (id, reply)),
        }
    }

    /// The agent's conversations, newest first as the agent lists them
    /// (`{id, title, updated_at, …}` each).
    pub fn conversations(&self) -> Result<Vec<serde_json::Value>, ChatError> {
        let answer: serde_json::Value = self
            .call(|http, base, cookie| {
                http.get(&format!("{base}/api/chat/conversations"))
                    .set("Cookie", cookie)
                    .call()
            })?
            .into_json()
            .map_err(|e| ChatError::Transport(e.to_string()))?;
        Ok(answer["conversations"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }
}

fn conversation_title(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let mut title: String = first.chars().take(60).collect();
    if title.is_empty() {
        title = "Chat".into();
    }
    title
}

/// Conversation ids are hex; keep anything else out of the path.
fn path_segment(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn status_error(e: ureq::Error) -> ChatError {
    match e {
        ureq::Error::Status(404, _) => ChatError::NotFound,
        ureq::Error::Status(code, response) => {
            let body = response.into_string().unwrap_or_default();
            ChatError::Status(code, body.chars().take(300).collect())
        }
        ureq::Error::Transport(t) => ChatError::Transport(t.to_string()),
    }
}

/// Minimal `text/event-stream` reader: `event:` and `data:` lines, events
/// separated by a blank line.
struct SseReader<R> {
    reader: R,
}

impl<R: BufRead> SseReader<R> {
    fn new(reader: R) -> Self {
        Self { reader }
    }

    fn next_event(&mut self) -> std::io::Result<Option<(String, String)>> {
        let mut event = String::new();
        let mut data: Vec<String> = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if event.is_empty() && data.is_empty() {
                    continue;
                }
                let name = if event.is_empty() {
                    "message".to_string()
                } else {
                    std::mem::take(&mut event)
                };
                return Ok(Some((name, data.join("\n"))));
            }
            if let Some(value) = line.strip_prefix("event:") {
                event = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("data:") {
                data.push(value.strip_prefix(' ').unwrap_or(value).to_string());
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use httpmock::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A grant source handing out `t1`, `t2`, … in turn.
    fn grants(server: &MockServer) -> (GrantSource, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let base = server.base_url();
        let counter = count.clone();
        (
            Box::new(move || {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(format!("{base}/?token=t{n}"))
            }),
            count,
        )
    }

    fn sign_in_mock<'a>(server: &'a MockServer, token: &str, cookie: &str) -> httpmock::Mock<'a> {
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/chat/info")
                .query_param("token", token);
            then.status(200)
                .header(
                    "Set-Cookie",
                    format!("deputyos-desktop-session={cookie}; Path=/; HttpOnly"),
                )
                .json_body(serde_json::json!({ "ready": true, "accepts": { "images": true, "files": true, "max_upload_bytes": 1000 } }));
        })
    }

    fn sse(events: &[(&str, serde_json::Value)]) -> String {
        events
            .iter()
            .map(|(e, d)| format!("event: {e}\ndata: {d}\n\n"))
            .collect()
    }

    #[test]
    fn signs_in_creates_a_conversation_and_reads_the_streamed_reply() {
        let server = MockServer::start();
        let (grant, count) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        let create = server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations")
                .header("Cookie", "deputyos-desktop-session=s1")
                .json_body(serde_json::json!({ "title": "What's on today?" }));
            then.status(201)
                .json_body(serde_json::json!({ "id": "c1", "title": "x" }));
        });
        let send = server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c1/messages")
                .header("Cookie", "deputyos-desktop-session=s1")
                .json_body(serde_json::json!({ "text": "What's on today?", "attachments": ["u1"] }));
            then.status(200).header("Content-Type", "text/event-stream").body(sse(&[
                ("user", serde_json::json!({ "id": "m1", "role": "user", "text": "What's on today?" })),
                ("delta", serde_json::json!({ "text": "Two " })),
                ("delta", serde_json::json!({ "text": "meetings." })),
                ("done", serde_json::json!({ "id": "m2", "role": "assistant", "text": "Two meetings." })),
            ]));
        });
        let chat = AgentChat::new(grant);
        let (conversation, reply) = chat.ask(None, "What's on today?", &["u1".into()]).unwrap();
        assert_eq!(conversation, "c1");
        assert_eq!(reply.text, "Two meetings.");
        assert_eq!(reply.role, "assistant");
        create.assert();
        send.assert();
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "one sign-in for both requests"
        );
    }

    #[test]
    fn the_reply_streams_piece_by_piece() {
        let server = MockServer::start();
        let (grant, _) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c1/messages");
            then.status(200)
                .header("Content-Type", "text/event-stream")
                .body(sse(&[
                    (
                        "user",
                        serde_json::json!({ "id": "m1", "role": "user", "text": "Hi" }),
                    ),
                    ("delta", serde_json::json!({ "text": "Hel" })),
                    ("delta", serde_json::json!({ "text": "lo!" })),
                    (
                        "done",
                        serde_json::json!({ "id": "m2", "role": "assistant", "text": "Hello!" }),
                    ),
                ]));
        });
        let chat = AgentChat::new(grant);
        let mut pieces = Vec::new();
        let reply = chat
            .send_streaming("c1", "Hi", &[], &mut |piece| pieces.push(piece.to_string()))
            .unwrap();
        assert_eq!(pieces, ["Hel", "lo!"]);
        assert_eq!(reply.text, "Hello!");
    }

    #[test]
    fn an_expired_session_signs_in_again() {
        let server = MockServer::start();
        let (grant, count) = grants(&server);
        sign_in_mock(&server, "t1", "old");
        sign_in_mock(&server, "t2", "new");
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c1/messages")
                .header("Cookie", "deputyos-desktop-session=old");
            then.status(401);
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c1/messages")
                .header("Cookie", "deputyos-desktop-session=new");
            then.status(200).body(sse(&[(
                "done",
                serde_json::json!({ "id": "m2", "role": "assistant", "text": "Hi" }),
            )]));
        });
        let chat = AgentChat::new(grant);
        let (_, reply) = chat.ask(Some("c1"), "Hello", &[]).unwrap();
        assert_eq!(reply.text, "Hi");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_agent_that_moved_to_other_ports_is_found_again() {
        use std::io::{Read, Write};
        // The old address answers the sign-in once, then nothing listens there.
        let old = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let old_addr = old.local_addr().unwrap();
        let old_base = format!("http://{old_addr}");
        let serve_once = std::thread::spawn(move || {
            let (mut stream, _) = old.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let body = r#"{"ready":true}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nSet-Cookie: deputyos-desktop-session=s1; Path=/\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            drop(stream);
            drop(old);
            // Keep the port bound but not listening, so connections there
            // are refused and no other test's server can take it over.
            let hold = tokio::net::TcpSocket::new_v4().unwrap();
            hold.set_reuseaddr(true).unwrap();
            hold.bind(old_addr).unwrap();
            hold
        });
        let server = MockServer::start();
        sign_in_mock(&server, "t2", "s2");
        server.mock(|when, then| {
            when.method(GET)
                .path("/api/chat/info")
                .header("Cookie", "deputyos-desktop-session=s2");
            then.status(200)
                .json_body(serde_json::json!({ "ready": true }));
        });
        let new_base = server.base_url();
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let chat = AgentChat::new(Box::new(move || {
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            let base = if n == 1 { &old_base } else { &new_base };
            Ok(format!("{base}/?token=t{n}"))
        }));
        chat.session().unwrap();
        let _held = serve_once.join().unwrap();
        assert!(chat.info().unwrap().ready);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_missing_conversation_is_created_again() {
        let server = MockServer::start();
        let (grant, _) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/gone/messages");
            then.status(404);
        });
        let create = server.mock(|when, then| {
            when.method(POST).path("/api/chat/conversations");
            then.status(201)
                .json_body(serde_json::json!({ "id": "c2" }));
        });
        server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c2/messages");
            then.status(200).body(sse(&[(
                "done",
                serde_json::json!({ "id": "m2", "role": "assistant", "text": "Fresh start" }),
            )]));
        });
        let chat = AgentChat::new(grant);
        let (conversation, reply) = chat.ask(Some("gone"), "Hello", &[]).unwrap();
        assert_eq!(conversation, "c2");
        assert_eq!(reply.text, "Fresh start");
        create.assert_hits(1);
    }

    #[test]
    fn a_broken_stream_reads_the_reply_back_without_resending() {
        let server = MockServer::start();
        let (grant, _) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        let send = server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/conversations/c1/messages");
            // The stream ends after the stored user message, before `done`.
            then.status(200).body(sse(&[(
                "user",
                serde_json::json!({ "id": "m1", "role": "user", "text": "Hello" }),
            )]));
        });
        server.mock(|when, then| {
            when.method(GET).path("/api/chat/conversations/c1/messages");
            then.status(200).json_body(serde_json::json!({ "messages": [
                { "id": "m0", "role": "assistant", "text": "Earlier" },
                { "id": "m1", "role": "user", "text": "Hello" },
                { "id": "m2", "role": "assistant", "text": "Recovered" },
            ] }));
        });
        let chat =
            AgentChat::new(grant).with_timings(Duration::from_secs(5), Duration::from_millis(10));
        let (_, reply) = chat.ask(Some("c1"), "Hello", &[]).unwrap();
        assert_eq!(reply.text, "Recovered");
        send.assert_hits(1);
    }

    #[test]
    fn uploads_send_the_name_and_type() {
        let server = MockServer::start();
        let (grant, _) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        let upload = server.mock(|when, then| {
            when.method(POST)
                .path("/api/chat/uploads")
                .query_param("name", "photo 1.jpg")
                .header("Content-Type", "image/jpeg")
                .body("JPEG");
            then.status(201)
                .json_body(serde_json::json!({ "id": "u9", "name": "photo 1.jpg" }));
        });
        let info = server.mock(|when, then| {
            when.method(GET)
                .path("/api/chat/info")
                .header("Cookie", "deputyos-desktop-session=s1");
            then.status(200)
                .json_body(serde_json::json!({ "ready": false }));
        });
        let chat = AgentChat::new(grant);
        assert_eq!(
            chat.upload("photo 1.jpg", "image/jpeg", b"JPEG").unwrap(),
            "u9"
        );
        upload.assert();
        assert!(!chat.info().unwrap().ready);
        info.assert();
    }

    #[test]
    fn requests_answer_with_their_status_and_body() {
        let server = MockServer::start();
        let (grant, _) = grants(&server);
        sign_in_mock(&server, "t1", "s1");
        let put = server.mock(|when, then| {
            when.method(PUT)
                .path("/api/v1/local-ai")
                .header("Cookie", "deputyos-desktop-session=s1")
                .json_body(serde_json::json!({ "model": "m" }));
            then.status(204);
        });
        server.mock(|when, then| {
            when.method(POST).path("/api/v1/local-ai/use");
            then.status(502)
                .json_body(serde_json::json!({ "error": "unreachable" }));
        });
        let chat = AgentChat::new(grant);
        assert_eq!(
            chat.request(
                "PUT",
                "/api/v1/local-ai",
                Some(&serde_json::json!({ "model": "m" }))
            )
            .unwrap()
            .0,
            204
        );
        put.assert();
        let (status, body) = chat.request("POST", "/api/v1/local-ai/use", None).unwrap();
        assert_eq!(status, 502);
        assert!(body.contains("unreachable"));
        assert_eq!(chat.request("GET", "/nowhere", None).unwrap().0, 404);
    }

    #[test]
    fn sse_parsing_handles_multiline_data_and_crlf() {
        let input =
            "event: delta\r\ndata: a\r\ndata: b\r\n\r\n: comment\n\nevent: done\ndata: {}\n\n";
        let mut reader = SseReader::new(BufReader::new(input.as_bytes()));
        assert_eq!(
            reader.next_event().unwrap(),
            Some(("delta".into(), "a\nb".into()))
        );
        assert_eq!(
            reader.next_event().unwrap(),
            Some(("done".into(), "{}".into()))
        );
        assert_eq!(reader.next_event().unwrap(), None);
    }
}
