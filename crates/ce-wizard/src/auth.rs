// SPDX-License-Identifier: Apache-2.0
//! Auth: single-use token → session cookie, per docs/09-security.md §wizard.
//!
//! - The server is launched with a token (`--token <hex>` or auto-generated).
//! - First request must present the token (query param `?token=<hex>` or
//!   `Authorization: Bearer <hex>`). On match, the token is consumed and a
//!   session cookie is set.
//! - Subsequent requests carry the session cookie.
//! - Session cookie expires in 1h.
//! - In dev mode (`--no-token`), all requests are accepted without auth and
//!   `Secure` is dropped from the cookie attributes.
//! - The host's one-time sign-in grant: `deputyos-ce open|chat|ai set` writes
//!   `{"token":"<64 hex>","expires_at_unix":N}` to
//!   `/run/deputyos/desktop-launch.json` through the QEMU guest agent (or
//!   `wsl.exe`), then presents the token. A valid, unexpired grant is
//!   consumed (the file is removed) and mints a session, so each grant
//!   signs in exactly once.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::RngCore;

/// Cookie name. `__Host-` prefix forbids `Domain=` and forces `Secure` +
/// `Path=/`, but the prefix itself requires Secure, so we skip the prefix in
/// dev mode where Secure is absent.
pub const COOKIE_NAME_PROD: &str = "__Host-deputyos-session";
pub const COOKIE_NAME_DEV: &str = "deputyos-session";
pub const COOKIE_NAME_DESKTOP: &str = "deputyos-desktop-session";

const SESSION_TTL: Duration = Duration::from_secs(60 * 60); // 1h per docs/09

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Production: single-use token, session cookie, secure flag.
    Token,
    /// Dev: no auth (used by tests and local development).
    None,
}

/// The host's one-time sign-in grant (see the module docs).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DesktopLaunchGrant {
    pub token: String,
    pub expires_at_unix: u64,
}

#[derive(Debug)]
struct Inner {
    mode: AuthMode,
    /// The launch token. Consumed once: cleared to `None` after first
    /// successful exchange.
    token: Option<String>,
    /// Active session cookies (cookie value → expiry, from a host grant).
    sessions: Vec<(String, Instant, bool)>,
}

#[derive(Debug, Clone)]
pub struct AuthState {
    inner: Arc<Mutex<Inner>>,
    desktop_grant: Option<std::path::PathBuf>,
}

impl AuthState {
    pub fn new(mode: AuthMode, token: Option<String>) -> Self {
        Self {
            desktop_grant: None,
            inner: Arc::new(Mutex::new(Inner {
                mode,
                token,
                sessions: Vec::new(),
            })),
        }
    }

    pub fn mode(&self) -> AuthMode {
        self.inner.lock().expect("auth lock poisoned").mode
    }

    /// A separate session store that accepts only desktop launch grants,
    /// for a listener whose sessions must not open the wizard (the App
    /// proxy). The grant file is shared: each grant opens one listener.
    pub fn desktop_sessions_only(&self) -> Self {
        Self {
            desktop_grant: self.desktop_grant.clone(),
            inner: Arc::new(Mutex::new(Inner {
                mode: AuthMode::Token,
                token: None,
                sessions: Vec::new(),
            })),
        }
    }

    pub fn with_desktop_grant(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.desktop_grant = Some(path.into());
        self
    }

    /// Only sessions minted by the root-owned launch grant may use the
    /// loopback HTTP cookie.
    pub fn is_desktop_session(&self, cookie: &str) -> bool {
        let now = Instant::now();
        self.inner
            .lock()
            .expect("auth lock poisoned")
            .sessions
            .iter()
            .any(|(value, expires, desktop)| {
                *desktop && *expires > now && constant_time_eq(value.as_bytes(), cookie.as_bytes())
            })
    }

    /// True if a request bearing this `token_param` (query/header) and
    /// `cookie_value` (parsed `deputyos-session=...`) is authorized.
    /// Returns `Some(set_cookie_value)` if a new session must be issued.
    pub fn check_or_issue(
        &self,
        token_param: Option<&str>,
        cookie_value: Option<&str>,
    ) -> AuthOutcome {
        let mut g = self.inner.lock().expect("auth lock poisoned");
        if g.mode == AuthMode::None {
            return AuthOutcome::Authorized { issue: None };
        }

        // Expire stale sessions.
        let now = Instant::now();
        g.sessions.retain(|(_, exp, _)| *exp > now);

        // Existing session?
        if let Some(c) = cookie_value {
            if g.sessions.iter().any(|(v, _, _)| v == c) {
                return AuthOutcome::Authorized { issue: None };
            }
        }

        // The host writes this root-owned grant only through the guest agent
        // (or wsl.exe). Consume it before creating a session.
        if let (Some(provided), Some(path)) = (token_param, &self.desktop_grant) {
            let grant = read_private_grant(path)
                .and_then(|bytes| serde_json::from_slice::<DesktopLaunchGrant>(&bytes).ok());
            let unix_now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            if grant
                .as_ref()
                .is_some_and(|grant| grant.expires_at_unix <= unix_now)
            {
                // Expired: worth nothing, so it goes.
                let _ = std::fs::remove_file(path);
            }
            if let Some(grant) = grant {
                if grant.expires_at_unix > unix_now
                    && grant.expires_at_unix
                        <= unix_now.saturating_add(deputyctl::protocol::DESKTOP_LAUNCH_TTL_SECS)
                    && grant.token.len() == 64
                    && constant_time_eq(provided.as_bytes(), grant.token.as_bytes())
                    && std::fs::remove_file(path).is_ok()
                {
                    let session = random_hex(32);
                    g.sessions.push((session.clone(), now + SESSION_TTL, true));
                    return AuthOutcome::Authorized {
                        issue: Some(session),
                    };
                }
            }
        }

        // Token exchange?
        if let Some(provided) = token_param {
            if let Some(expected) = g.token.as_deref() {
                if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                    // Single-use: clear the token and mint a session.
                    g.token = None;
                    let session = random_hex(32);
                    g.sessions.push((session.clone(), now + SESSION_TTL, false));
                    return AuthOutcome::Authorized {
                        issue: Some(session),
                    };
                }
            }
        }

        AuthOutcome::Unauthorized
    }
}

/// Read the host's grant, but only if nobody but the wizard's own user could
/// have seen or changed it. It must be a regular file (not a link) owned by
/// the owner of its folder (root, for `/run/deputyos`), the folder must not
/// be writable by everyone, and either the file or the folder must be closed
/// to everyone else. The QEMU guest agent creates files readable and
/// writable by everyone, so in the agent the folder is what keeps it private
/// (`/run/deputyos` is 0700 root). A grant that fails these checks is
/// deleted: someone else may have read it, so it must never sign anyone in.
#[cfg(unix)]
fn read_private_grant(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let link = std::fs::symlink_metadata(path).ok()?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let reject = |why: &str| {
        tracing::warn!(path = %path.display(), "ignored a sign-in grant: {why}");
        let _ = std::fs::remove_file(path);
        None
    };
    let Ok(dir_meta) = std::fs::metadata(dir) else {
        return reject("its folder can't be checked");
    };
    if !link.file_type().is_file() {
        return reject("it is not a plain file");
    }
    if dir_meta.mode() & 0o002 != 0 {
        return reject("its folder can be written by anyone");
    }
    if link.uid() != dir_meta.uid() {
        return reject("it belongs to another user");
    }
    if link.mode() & 0o077 != 0 && dir_meta.mode() & 0o077 != 0 {
        return reject("other users can read it");
    }
    let mut file = std::fs::File::open(path).ok()?;
    let opened = file.metadata().ok()?;
    if opened.ino() != link.ino() || opened.dev() != link.dev() {
        return reject("it changed while being read");
    }
    let mut bytes = Vec::new();
    file.by_ref().take(4096).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(not(unix))]
fn read_private_grant(path: &std::path::Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

#[derive(Debug, Clone)]
pub enum AuthOutcome {
    Authorized { issue: Option<String> },
    Unauthorized,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    let mut s = String::with_capacity(bytes * 2);
    for b in buf {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Parse a Cookie header for the session cookie value.
pub fn extract_session_cookie(cookie_header: Option<&str>, name: &str) -> Option<String> {
    let header = cookie_header?;
    for part in header.split(';') {
        let p = part.trim();
        if let Some(v) = p.strip_prefix(&format!("{name}=")) {
            return Some(v.to_string());
        }
    }
    None
}

/// Build a Set-Cookie header value for a freshly minted session.
pub fn set_cookie_header(name: &str, value: &str, secure: bool) -> String {
    let secure_part = if secure { "; Secure" } else { "" };
    // Max-Age in seconds matches SESSION_TTL.
    format!(
        "{name}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={ttl}{secure_part}",
        ttl = SESSION_TTL.as_secs()
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Write a grant as the host does through wsl.exe: readable only by its owner.
    fn write_grant(path: &std::path::Path, grant: &DesktopLaunchGrant) {
        std::fs::write(path, serde_json::to_vec(grant).unwrap()).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
    }

    #[test]
    fn desktop_grants_expire_and_are_single_use() {
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("desktop-launch.json");
            let auth = AuthState::new(AuthMode::Token, None).with_desktop_grant(&path);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let token = "a".repeat(64);
            let mut grant = DesktopLaunchGrant {
                token: token.clone(),
                expires_at_unix: now - 1,
            };
            write_grant(&path, &grant);
            assert!(matches!(
                auth.check_or_issue(Some(&token), None),
                AuthOutcome::Unauthorized
            ));
            grant.expires_at_unix = now + 120;
            write_grant(&path, &grant);
            assert!(matches!(
                auth.check_or_issue(Some("wrong"), None),
                AuthOutcome::Unauthorized
            ));
            assert!(path.exists());
            let AuthOutcome::Authorized {
                issue: Some(cookie),
            } = auth.check_or_issue(Some(&token), None)
            else {
                panic!("grant rejected")
            };
            assert!(!path.exists());
            assert!(matches!(
                auth.check_or_issue(Some(&token), None),
                AuthOutcome::Unauthorized
            ));
            assert!(matches!(
                auth.check_or_issue(None, Some(&cookie)),
                AuthOutcome::Authorized { issue: None }
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn grants_others_could_read_are_refused_and_deleted() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = "b".repeat(64);
        let grant = serde_json::to_vec(&DesktopLaunchGrant {
            token: token.clone(),
            expires_at_unix: now + 100,
        })
        .unwrap();
        let try_grant = |dir_mode: u32, file_mode: u32| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("desktop-launch.json");
            std::fs::write(&path, &grant).unwrap();
            chmod(&path, file_mode);
            chmod(dir.path(), dir_mode);
            let auth = AuthState::new(AuthMode::Token, None).with_desktop_grant(&path);
            let signed_in = matches!(
                auth.check_or_issue(Some(&token), None),
                AuthOutcome::Authorized { issue: Some(_) }
            );
            let left = path.exists();
            chmod(dir.path(), 0o700);
            (signed_in, left)
        };
        // What the QEMU guest agent writes (0666), in a root-only folder.
        assert_eq!(try_grant(0o700, 0o666), (true, false));
        // A private file in a folder others can list.
        assert_eq!(try_grant(0o755, 0o600), (true, false));
        // The guest agent's 0666 file in a folder others can enter: refused
        // and deleted, since another user may have read it.
        assert_eq!(try_grant(0o755, 0o666), (false, false));
        assert_eq!(try_grant(0o755, 0o644), (false, false));
        // A folder others can write to: anyone could have planted it.
        assert_eq!(try_grant(0o777, 0o600), (false, false));

        // Not a plain file.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        std::fs::write(&real, &grant).unwrap();
        let path = dir.path().join("desktop-launch.json");
        std::os::unix::fs::symlink(&real, &path).unwrap();
        let auth = AuthState::new(AuthMode::Token, None).with_desktop_grant(&path);
        assert!(matches!(
            auth.check_or_issue(Some(&token), None),
            AuthOutcome::Unauthorized
        ));
        assert!(!path.exists() && real.exists());
    }

    #[test]
    fn expired_grants_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop-launch.json");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = "c".repeat(64);
        let grant = DesktopLaunchGrant {
            token: token.clone(),
            expires_at_unix: now - 1,
        };
        write_grant(&path, &grant);
        let auth = AuthState::new(AuthMode::Token, None).with_desktop_grant(&path);
        assert!(matches!(
            auth.check_or_issue(Some(&token), None),
            AuthOutcome::Unauthorized
        ));
        assert!(!path.exists());
    }

    #[test]
    fn dev_mode_authorizes_everything() {
        let a = AuthState::new(AuthMode::None, None);
        let r = a.check_or_issue(None, None);
        assert!(matches!(r, AuthOutcome::Authorized { issue: None }));
    }

    #[test]
    fn token_mode_rejects_no_token() {
        let a = AuthState::new(AuthMode::Token, Some("abc123".into()));
        let r = a.check_or_issue(None, None);
        assert!(matches!(r, AuthOutcome::Unauthorized));
    }

    #[test]
    fn token_mode_rejects_wrong_token() {
        let a = AuthState::new(AuthMode::Token, Some("abc123".into()));
        let r = a.check_or_issue(Some("nope"), None);
        assert!(matches!(r, AuthOutcome::Unauthorized));
    }

    #[test]
    fn token_mode_issues_session_then_token_is_consumed() {
        let a = AuthState::new(AuthMode::Token, Some("abc123".into()));
        let r = a.check_or_issue(Some("abc123"), None);
        let session = match r {
            AuthOutcome::Authorized { issue: Some(s) } => s,
            _ => panic!("expected new session"),
        };
        // Second use of the same token must fail.
        let r2 = a.check_or_issue(Some("abc123"), None);
        assert!(matches!(r2, AuthOutcome::Unauthorized));
        // But the issued session keeps working.
        let r3 = a.check_or_issue(None, Some(&session));
        assert!(matches!(r3, AuthOutcome::Authorized { issue: None }));
    }

    #[test]
    fn extract_session_cookie_picks_named_value() {
        let header = "foo=bar; deputyos-session=deadbeef; baz=quux";
        let v = extract_session_cookie(Some(header), "deputyos-session");
        assert_eq!(v.as_deref(), Some("deadbeef"));
    }

    #[test]
    fn random_hex_is_correct_length() {
        let h = random_hex(16);
        assert_eq!(h.len(), 32);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
