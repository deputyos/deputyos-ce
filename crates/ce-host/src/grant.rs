// SPDX-License-Identifier: Apache-2.0
//! The one-time sign-in grant for an agent's pages.
//!
//! This computer makes a random token and writes it into the agent, as root,
//! through a channel only this computer has (the QEMU guest agent, or
//! `wsl.exe` for WSL2), at [`GUEST_LAUNCH_FILE`]. The agent's setup service
//! accepts `?token=<it>` once, removes the file, and gives the browser a
//! session cookie. Nothing else ever sees the token, and a used or expired
//! one is worth nothing.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Where the agent's setup service looks for the grant.
pub const GUEST_LAUNCH_FILE: &str = "/run/deputyos/desktop-launch.json";

/// The agent refuses a grant that claims to last longer than this.
pub const LAUNCH_TTL_SECS: u64 = 120;

/// How long ours lasts: a little under the limit, so an agent whose clock
/// is a few seconds behind this computer's still accepts it.
const OUR_TTL_SECS: u64 = LAUNCH_TTL_SECS - 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaunchGrant {
    /// 64 lowercase hex characters (32 random bytes).
    pub token: String,
    pub expires_at_unix: u64,
}

impl LaunchGrant {
    /// A fresh random grant.
    pub fn mint() -> Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("making a sign-in token")?;
        Ok(Self {
            token: ce_release::hex(&bytes),
            expires_at_unix: crate::instance::now_unix() + OUR_TTL_SECS,
        })
    }

    /// The file's contents.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// `target` with this grant's token added.
    pub fn signed_url(&self, target: &str) -> String {
        let separator = if target.contains('?') { '&' } else { '?' };
        format!("{target}{separator}token={}", self.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_random_hex_and_short_lived() {
        let a = LaunchGrant::mint().expect("grant");
        let b = LaunchGrant::mint().expect("grant");
        assert_ne!(a.token, b.token);
        assert_eq!(a.token.len(), 64);
        assert!(a.token.bytes().all(|c| c.is_ascii_hexdigit()));
        let now = crate::instance::now_unix();
        assert!(a.expires_at_unix > now && a.expires_at_unix <= now + LAUNCH_TTL_SECS);
        let json: serde_json::Value = serde_json::from_slice(&a.to_json()).expect("json");
        assert_eq!(json["token"], a.token.as_str());
        assert_eq!(
            a.signed_url("http://localhost:1/"),
            format!("http://localhost:1/?token={}", a.token)
        );
        assert!(a.signed_url("http://x/?a=1").contains("?a=1&token="));
    }
}
