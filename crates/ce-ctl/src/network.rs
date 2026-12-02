// SPDX-License-Identifier: Apache-2.0
//! `deputyctl network` — read + mutate `/etc/deputyos/network-policy.json`.
//!
//! Three modes:
//! - `open` — outbound network unrestricted (the default for non-airgap builds).
//! - `whitelist` — allow only the hosts in `allow_hosts`, enforced by an
//!   nftables `output` chain `policy drop` plus `ip daddr <resolved> accept`
//!   per host. The generator resolves each hostname at apply time and pins
//!   those addresses (by address, not by TLS name). Switching to `whitelist` with an
//!   empty `allow_hosts` seeds from `/etc/deputyos/network-defaults.json` if
//!   present (idempotent).
//! - `airgap` — deny everything except RFC1918 + mDNS (the computer the
//!   agent runs on included, so a model served there keeps working).
//!
//! Writes are atomic-rename onto `/etc/deputyos/network-policy.json`. Applying
//! renders the firewall ([`crate::firewall`]) to
//! `/etc/deputyos/firewall.d/deputyos.nft` and loads it with `nft -f`.
//! No host is ever allowed by default: the allow-list is the owner's.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::paths;

/// Resolve the policy path: an explicit test arg, else `paths::network_policy_file()`
/// (which honours `DEPUTYOS_NETWORK_POLICY` for hermetic tests, mirroring mounts).
fn resolve_path(path: Option<&Path>) -> PathBuf {
    path.map(Path::to_path_buf)
        .unwrap_or_else(paths::network_policy_file)
}

/// Path to the per-profile network-defaults seed (`/etc/deputyos/network-defaults.json`
/// by default, or `DEPUTYOS_NETWORK_DEFAULTS` for hermetic tests). Returns `None`
/// when no seed file exists — seeding is then a no-op.
fn defaults_file() -> Option<PathBuf> {
    let p = std::env::var("DEPUTYOS_NETWORK_DEFAULTS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/deputyos/network-defaults.json"));
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

pub use crate::firewall::{Mode, NetworkPolicy as Policy, SCHEMA};

/// The shape of `/etc/deputyos/network-defaults.json` — a per-profile curated
/// seed list, baked at image time from `roles/deputyos/files/network-defaults.<profile>.json`.
/// Only `allow_hosts` is read when seeding; `mode`/`profile` are informational.
#[derive(Debug, Deserialize)]
struct DefaultsFile {
    #[serde(default)]
    allow_hosts: Vec<String>,
}

/// Read the live policy file. If it doesn't exist (e.g. on a non-airgap dev
/// host), synthesise a default `open` policy.
pub fn read(path: Option<&Path>) -> Result<Policy> {
    Policy::read(&resolve_path(path))
}

/// Atomic-rename onto the policy path (default `/etc/deputyos/network-policy.json`,
/// or `DEPUTYOS_NETWORK_POLICY` if set).
pub fn write(path: Option<&Path>, policy: &Policy) -> Result<PathBuf> {
    let p = resolve_path(path);
    let parent = p.parent().context("network-policy path has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("ensuring {} exists", parent.display()))?;
    let tmp = parent.join(".network-policy.json.tmp");
    let mut policy = policy.clone();
    policy.schema = SCHEMA.to_string();
    let body = serde_json::to_string_pretty(&policy).context("serialising policy")?;
    fs::write(&tmp, body.as_bytes()).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, &p).with_context(|| format!("renaming → {}", p.display()))?;
    Ok(p)
}

/// `deputyctl network status [--json]`.
pub fn status_json(path: Option<&Path>) -> Result<serde_json::Value> {
    let policy = read(path)?;
    Ok(serde_json::json!({
        "mode": policy.mode.to_string(),
        "allow_hosts": policy.allow_hosts,
        "set_at_build_time": policy.set_at_build_time,
        "tier": policy.tier,
        "hw": policy.hw,
        "profile": policy.profile,
        "policy_path": path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| resolve_path(None).to_string_lossy().into_owned()),
    }))
}

/// `deputyctl network mode <mode>` (or `--unlock`/`--lock --airgap`).
///
/// Switching to `whitelist` with an empty `allow_hosts` seeds the list from
/// `/etc/deputyos/network-defaults.json` (the per-profile curated seed) when one
/// exists — idempotent: a non-empty, user-curated list is never clobbered.
pub fn set_mode(new_mode: Mode, path: Option<&Path>) -> Result<Policy> {
    let mut policy = read(path)?;
    policy.mode = new_mode;
    policy.set_at_build_time = false;

    if new_mode == Mode::Whitelist && policy.allow_hosts.is_empty() {
        if let Some(dp) = defaults_file() {
            if let Ok(body) = fs::read_to_string(&dp) {
                if let Ok(defaults) = serde_json::from_str::<DefaultsFile>(&body) {
                    if !defaults.allow_hosts.is_empty() {
                        policy.allow_hosts = defaults.allow_hosts;
                        policy.allow_hosts.sort();
                        policy.allow_hosts.dedup();
                        eprintln!(
                            "network: seeded {} allow-host{} from {} (run `deputyctl network apply`)",
                            policy.allow_hosts.len(),
                            if policy.allow_hosts.len() == 1 { "" } else { "s" },
                            dp.display()
                        );
                    }
                }
            }
        }
    }

    write(path, &policy)?;
    Ok(policy)
}

/// `deputyctl network allow add <host>` / `remove <host>`.
///
/// Mutating allow_hosts is permitted in any mode so an operator can pre-stage
/// hosts. The list has no effect on egress until `mode=whitelist`, at which
/// point `deputyctl network apply` resolves each host to an IP and pins it.
pub fn allow_mutate<F>(path: Option<&Path>, mutate: F) -> Result<Policy>
where
    F: FnOnce(&mut Vec<String>),
{
    let mut policy = read(path)?;
    mutate(&mut policy.allow_hosts);
    policy.allow_hosts.sort();
    policy.allow_hosts.dedup();
    policy.set_at_build_time = false;
    write(path, &policy)?;
    Ok(policy)
}

/// Generate the agent's firewall (`table inet deputyos`) from the policy.
/// Only the deputyos table is replaced, so ufw's rules survive.
pub fn generate_nftables_ruleset(policy: &Policy) -> Result<String> {
    Ok(crate::firewall::render(policy))
}

/// What `/etc/nftables.conf` holds on a deputyOS VM: our firewall only, never
/// `flush ruleset` (which would also drop ufw's rules).
pub const NFTABLES_CONF: &str = "#!/usr/sbin/nft -f\n\
# Managed by deputyOS. Loads the deputyOS firewall at boot; ufw keeps its own\n\
# tables. Edit the policy with `deputyctl network`, not this file.\n\
include \"/etc/deputyos/firewall.d/*.nft\"\n";

/// Apply the current policy: render the firewall to
/// `/etc/deputyos/firewall.d/deputyos.nft`, make sure `/etc/nftables.conf`
/// only includes it (older images wrote a `flush ruleset` there), and load it.
pub fn apply_ruleset(path: Option<&Path>) -> Result<()> {
    let policy = read(path)?;
    let conf = Path::new("/etc/nftables.conf");
    if std::env::var_os("DEPUTYOS_FIREWALL_FILE").is_none()
        && fs::read_to_string(conf).ok().as_deref() != Some(NFTABLES_CONF)
    {
        let tmp = conf.with_extension("conf.tmp");
        fs::write(&tmp, NFTABLES_CONF).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, conf).with_context(|| format!("renaming -> {}", conf.display()))?;
    }
    crate::firewall::apply(&policy)
}

#[cfg(test)]
mod tests {

    use super::*;
    use tempfile::TempDir;

    fn temp_policy_path() -> (TempDir, PathBuf) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("network-policy.json");
        (dir, path)
    }

    #[test]
    fn read_missing_returns_open() {
        let (_d, p) = temp_policy_path();
        let pol = read(Some(&p)).expect("read");
        assert_eq!(pol.mode, Mode::Open);
    }

    #[test]
    fn write_then_read_roundtrip() {
        let (_d, p) = temp_policy_path();
        let mut pol = Policy::open();
        pol.mode = Mode::Airgap;
        pol.allow_hosts.push("api.openai.com".into());
        write(Some(&p), &pol).expect("write");
        let read_back = read(Some(&p)).expect("read");
        assert_eq!(read_back.mode, Mode::Airgap);
        assert_eq!(read_back.allow_hosts, vec!["api.openai.com"]);
    }

    #[test]
    fn whitelist_mode_accepted() {
        let (_d, p) = temp_policy_path();
        let pol = set_mode(Mode::Whitelist, Some(&p)).expect("whitelist accepted");
        assert_eq!(pol.mode, Mode::Whitelist);
    }

    /// Switching to `whitelist` with an empty list seeds `allow_hosts` from the
    /// per-profile `network-defaults.json`; a non-empty list is never clobbered.
    #[test]
    fn whitelist_seeds_from_defaults_when_empty() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().expect("tempdir");
        let policy_path = dir.path().join("policy.json");
        let defaults_path = dir.path().join("network-defaults.json");
        std::env::set_var("DEPUTYOS_NETWORK_DEFAULTS", &defaults_path);

        // No defaults file → stays empty (no-op seed).
        let pol = set_mode(Mode::Whitelist, Some(&policy_path)).expect("set");
        assert!(pol.allow_hosts.is_empty(), "no defaults → no seed");

        // Defaults file present → seeds, sorted + deduped.
        std::fs::write(
            &defaults_path,
            r#"{"$schema":"x","profile":"openclaw","mode":"open","allow_hosts":["b.example","a.example","a.example"]}"#,
        )
        .expect("write defaults");
        // Reset to empty for the seeding to trigger.
        let mut fresh = Policy::open();
        fresh.mode = Mode::Open;
        write(Some(&policy_path), &fresh).expect("reset empty");
        let pol = set_mode(Mode::Whitelist, Some(&policy_path)).expect("set");
        assert_eq!(pol.allow_hosts, vec!["a.example", "b.example"]);

        // Non-empty, user-curated list is never clobbered.
        let mut curated = Policy::open();
        curated.mode = Mode::Open;
        curated.allow_hosts = vec!["user.curated.example".into()];
        write(Some(&policy_path), &curated).expect("write curated");
        let pol = set_mode(Mode::Whitelist, Some(&policy_path)).expect("set");
        assert_eq!(
            pol.allow_hosts,
            vec!["user.curated.example"],
            "curated list must not be clobbered"
        );

        std::env::remove_var("DEPUTYOS_NETWORK_DEFAULTS");
    }

    #[test]
    fn generate_airgap_ruleset_drops_egress() {
        let pol = Policy {
            mode: Mode::Airgap,
            ..Policy::open()
        };
        let rules = generate_nftables_ruleset(&pol).expect("generate");
        assert!(
            rules.contains("policy drop"),
            "airgap must drop by default: {rules}"
        );
        assert!(
            rules.contains("ct state established"),
            "must allow established: {rules}"
        );
    }

    #[test]
    fn generate_whitelist_ruleset_includes_resolved_hosts() {
        let pol = Policy {
            mode: Mode::Whitelist,
            allow_hosts: vec!["127.0.0.1".into()],
            ..Policy::open()
        };
        let rules = generate_nftables_ruleset(&pol).expect("generate");
        assert!(
            rules.contains("policy drop"),
            "whitelist must drop by default: {rules}"
        );
        assert!(
            rules.contains("127.0.0.1"),
            "must include resolved host: {rules}"
        );
    }

    #[test]
    fn written_policies_carry_this_editions_schema() {
        let (_d, p) = temp_policy_path();
        std::fs::write(&p, r#"{"$schema":"other","mode":"open","allow_hosts":[]}"#).expect("write");
        let pol = read(Some(&p)).expect("read");
        write(Some(&p), &pol).expect("write");
        let body = std::fs::read_to_string(&p).expect("read back");
        assert!(body.contains(SCHEMA), "{body}");
    }

    #[test]
    fn open_mode_renders_a_firewall_that_keeps_ufw() {
        let rules = generate_nftables_ruleset(&Policy::open()).expect("generate");
        assert!(!rules.contains("flush ruleset"), "{rules}");
        assert!(rules.contains("policy accept"), "{rules}");
    }

    #[test]
    fn nothing_is_allowed_by_default() {
        let (_d, p) = temp_policy_path();
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("DEPUTYOS_NETWORK_DEFAULTS", _d.path().join("none.json"));
        let pol = set_mode(Mode::Whitelist, Some(&p)).expect("set");
        std::env::remove_var("DEPUTYOS_NETWORK_DEFAULTS");
        assert!(pol.allow_hosts.is_empty());
        let rules = generate_nftables_ruleset(&pol).expect("generate");
        assert!(!rules.contains("elements"), "{rules}");
    }

    #[test]
    fn allow_add_dedupes_and_sorts() {
        let (_d, p) = temp_policy_path();
        allow_mutate(Some(&p), |hosts| hosts.push("b.example".into())).expect("add");
        allow_mutate(Some(&p), |hosts| hosts.push("a.example".into())).expect("add");
        allow_mutate(Some(&p), |hosts| hosts.push("a.example".into())).expect("add");
        let pol = read(Some(&p)).expect("read");
        assert_eq!(pol.allow_hosts, vec!["a.example", "b.example"]);
    }

    #[test]
    fn mode_parse_round_trip() {
        for m in [Mode::Open, Mode::Whitelist, Mode::Airgap] {
            let s = m.to_string();
            assert_eq!(s.parse::<Mode>().expect("parse"), m);
        }
    }

    /// `DEPUTYOS_NETWORK_POLICY` routes read/write to an override path, so the
    /// policy surface is hermetic-testable exactly like mounts (M1).
    #[test]
    fn env_override_routes_to_override_path() {
        let _g = crate::env_mutex().lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().expect("tempdir");
        let override_path = dir.path().join("policy.json");

        // Point the override at our temp file and write+read through `None`
        // (the path the CLI uses in production).
        std::env::set_var("DEPUTYOS_NETWORK_POLICY", &override_path);
        let mut pol = Policy::open();
        pol.mode = Mode::Whitelist;
        pol.allow_hosts.push("api.openai.com".into());
        write(None, &pol).expect("write via env override");
        let read_back = read(None).expect("read via env override");
        assert_eq!(read_back.mode, Mode::Whitelist);
        assert_eq!(read_back.allow_hosts, vec!["api.openai.com"]);
        assert!(override_path.exists(), "override file was written");
        std::env::remove_var("DEPUTYOS_NETWORK_POLICY");
    }
}
