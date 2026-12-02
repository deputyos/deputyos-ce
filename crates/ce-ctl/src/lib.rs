// SPDX-License-Identifier: Apache-2.0
//! `deputyctl` library surface: the management tools inside a deputyOS CE
//! agent, shared by the `deputyctl` binary and `deputywizard`.
//!
//! Everything here works on this agent alone: no account, no remote
//! service, nothing fetched unless the owner asks (`model test`, `update`).

pub(crate) mod agekey;
pub mod answering;
pub mod audit;
pub mod backup;
pub mod cost;
pub mod doctor;
pub mod factory_reset;
pub mod firewall;
pub mod gbrain;
pub mod hooks;
pub mod limits;
pub mod manifest;
pub mod message_relay;
pub mod model;
pub mod model_set;
pub mod model_test;
pub mod mounts;
pub mod network;
pub mod paths;
pub mod platform_update;
pub mod profile;
pub mod profile_switch;
pub mod protocol;
pub mod quiet_hours;
pub mod reconcile;
pub mod recovery_key;
pub mod restore;
pub mod shell;
pub mod software;
pub mod storage;
pub mod systemd;
pub mod validate;
pub mod wsl_host_link;

/// Process-wide lock used by tests that mutate env vars. Tests acquire it on
/// entry to avoid racing each other; production code never touches it.
#[cfg(test)]
pub(crate) fn env_mutex() -> &'static std::sync::Mutex<()> {
    use std::sync::{Mutex, OnceLock};
    static M: OnceLock<Mutex<()>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(()))
}
