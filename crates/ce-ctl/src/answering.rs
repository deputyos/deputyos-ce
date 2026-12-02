// SPDX-License-Identifier: Apache-2.0
//! "The agent is answering a message": a marker the chat service keeps while
//! it waits for the platform's reply, so health reconciliation doesn't restart
//! a platform that is only slow (a local model on a CPU can take ten minutes
//! and more, and some platforms stop answering health checks meanwhile).
//!
//! One file per reply in progress under `/run/deputyos/answering/`, removed
//! when the reply ends. A marker older than [`STALE_AFTER`] is ignored, so a
//! crashed chat service can't hold restarts off for good.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Markers older than this don't count.
pub const STALE_AFTER: Duration = Duration::from_secs(30 * 60);

pub fn dir() -> PathBuf {
    std::env::var_os("DEPUTYOS_ANSWERING_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/deputyos/answering"))
}

/// Held while one reply is in progress; the marker goes with it.
#[derive(Debug)]
pub struct Answering(Option<PathBuf>);

impl Answering {
    /// Mark a reply as in progress. Best effort: without a marker the reply
    /// still goes ahead, it just isn't protected from a restart.
    pub fn start(id: &str) -> Self {
        Self::start_in(&dir(), id)
    }

    fn start_in(dir: &Path, id: &str) -> Self {
        let name: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(64)
            .collect();
        if name.is_empty() || std::fs::create_dir_all(dir).is_err() {
            return Self(None);
        }
        let path = dir.join(name);
        Self(std::fs::write(&path, b"").is_ok().then_some(path))
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Whether a reply is in progress now.
pub fn in_progress() -> bool {
    in_progress_in(&dir(), SystemTime::now())
}

fn in_progress_in(dir: &Path, now: SystemTime) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age < STALE_AFTER)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_in_progress_is_seen_until_it_ends() {
        let dir = tempfile::tempdir().expect("dir");
        let answers = dir.path().join("answering");
        assert!(!in_progress_in(&answers, SystemTime::now()));
        let reply = Answering::start_in(&answers, "conv/../1 2");
        assert!(in_progress_in(&answers, SystemTime::now()));
        assert!(
            answers.join("conv12").exists(),
            "the id is made a safe name"
        );
        let other = Answering::start_in(&answers, "conv-2");
        drop(reply);
        assert!(
            in_progress_in(&answers, SystemTime::now()),
            "another reply still runs"
        );
        drop(other);
        assert!(!in_progress_in(&answers, SystemTime::now()));
    }

    #[test]
    fn a_stale_marker_does_not_hold_restarts_off() {
        let dir = tempfile::tempdir().expect("dir");
        let _reply = Answering::start_in(dir.path(), "left-behind");
        let later = SystemTime::now() + STALE_AFTER + Duration::from_secs(1);
        assert!(!in_progress_in(dir.path(), later));
    }
}
