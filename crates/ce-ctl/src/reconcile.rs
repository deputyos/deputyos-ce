// SPDX-License-Identifier: Apache-2.0
//! Bounded, typed health reconciliation for the agent's services.
//!
//! This is intentionally not a generic command runner. The component list and
//! every permitted systemd action are compiled in. A two-strike threshold
//! avoids restarting an agent for a transient failure; a health check that
//! only times out means a busy agent (a local model answering on a CPU can
//! hold it for minutes), so that takes five strikes, about ten minutes. While
//! the chat service is waiting for a reply (`crate::answering`), the platform
//! isn't restarted at all. `--force` is an explicit operator override.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const FAILURE_THRESHOLD: u32 = 2;
/// Consecutive health checks that only timed out before a restart.
const BUSY_THRESHOLD: u32 = 5;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROFILE_STARTUP_GRACE_SECS: u64 = 300;
const STATE_PATH: &str = "/var/lib/deputyos/reconcile-state.json";
const REPORT_PATH: &str = "/run/deputyos/reconcile.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ReconcileState {
    #[serde(default)]
    failures: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentReport {
    pub name: String,
    pub unit: String,
    pub healthy: bool,
    pub consecutive_failures: u32,
    pub action: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReconcileReport {
    pub checked_unix: u64,
    pub healthy: bool,
    pub components: Vec<ComponentReport>,
}

#[derive(Debug, Clone)]
struct Component {
    name: &'static str,
    unit: String,
    health_url: Option<String>,
    required: bool,
}

pub fn run(json: bool, force: bool) -> Result<u8> {
    let mut state = load_state();
    let components = components()?;
    let mut reports = Vec::with_capacity(components.len());

    for component in components {
        if !component.required {
            reports.push(ComponentReport {
                name: component.name.to_string(),
                unit: component.unit,
                healthy: true,
                consecutive_failures: 0,
                action: None,
                detail: "not provisioned; skipped".to_string(),
            });
            continue;
        }
        let initial = probe(&component);
        if initial.is_ok() {
            state.failures.remove(component.name);
            reports.push(ComponentReport {
                name: component.name.to_string(),
                unit: component.unit,
                healthy: true,
                consecutive_failures: 0,
                action: None,
                detail: "healthy".to_string(),
            });
            continue;
        }

        // A newly started gateway can briefly answer health checks before
        // loading its bundled plugins. Do not interrupt that cold start after
        // two slow probes, or carry failures from its previous process into it.
        if !force && component.name == "profile-agent" && unit_active(&component.unit) {
            if let Some(remaining) = startup_grace_remaining(&component.unit) {
                state.failures.remove(component.name);
                reports.push(ComponentReport {
                    name: component.name.to_string(),
                    unit: component.unit,
                    healthy: false,
                    consecutive_failures: 0,
                    action: None,
                    detail: format!("agent is starting; checking again automatically (up to {remaining}s remaining)"),
                });
                continue;
            }
        }

        // Answering a message: slow is not stuck. The chat service marks
        // replies in progress; a restart now would throw the answer away.
        if !force && component.name == "profile-agent" && crate::answering::in_progress() {
            reports.push(ComponentReport {
                name: component.name.to_string(),
                unit: component.unit,
                healthy: false,
                consecutive_failures: state.failures.get(component.name).copied().unwrap_or(0),
                action: None,
                detail: "answering a message; not restarted while it works".to_string(),
            });
            continue;
        }

        let failures = state
            .failures
            .entry(component.name.to_string())
            .or_default();
        *failures = failures.saturating_add(1);
        let busy = initial.as_ref().is_err_and(timed_out);
        let threshold = if busy {
            BUSY_THRESHOLD
        } else {
            FAILURE_THRESHOLD
        };
        let mut action = None;
        let mut final_probe = initial;
        if force || *failures >= threshold {
            let verb = if unit_active(&component.unit) {
                "restart"
            } else {
                "start"
            };
            action = Some(format!("{verb} {}", component.unit));
            final_probe = systemctl(verb, &component.unit).and_then(|_| {
                std::thread::sleep(Duration::from_secs(2));
                probe(&component)
            });
            if final_probe.is_ok() {
                state.failures.remove(component.name);
            }
        }
        let consecutive_failures = state.failures.get(component.name).copied().unwrap_or(0);
        reports.push(ComponentReport {
            name: component.name.to_string(),
            unit: component.unit,
            healthy: final_probe.is_ok(),
            consecutive_failures,
            action,
            detail: match final_probe {
                Ok(()) => "recovered".to_string(),
                Err(error) => format!("{error:#}"),
            },
        });
    }

    save_state(&state)?;
    let report = ReconcileReport {
        checked_unix: now_unix(),
        healthy: reports.iter().all(|report| report.healthy),
        components: reports,
    };
    write_report(&report)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for component in &report.components {
            let status = if component.healthy {
                "healthy"
            } else {
                "unhealthy"
            };
            match &component.action {
                Some(action) => println!(
                    "{:<18} {:<9} {} ({})",
                    component.name, status, component.detail, action
                ),
                None => println!("{:<18} {:<9} {}", component.name, status, component.detail),
            }
        }
    }
    Ok(if report.healthy { 0 } else { 1 })
}

fn components() -> Result<Vec<Component>> {
    let (_, manifest) = crate::profile::load_active()?;
    Ok(vec![
        Component {
            name: "profile-agent",
            unit: manifest.service.unit,
            health_url: Some(manifest.health.http_check),
            required: true,
        },
        Component {
            name: "wizard",
            unit: "deputywizard.service".to_string(),
            health_url: Some("http://127.0.0.1:8088/healthz".to_string()),
            required: true,
        },
        Component {
            name: "gbrain",
            unit: crate::gbrain::UNIT.to_string(),
            health_url: Some(format!("http://127.0.0.1:{}/health", crate::gbrain::PORT)),
            required: crate::gbrain::read_state(Path::new("/"))
                .get(crate::gbrain::ID)
                .is_some_and(|s| s.enabled),
        },
        Component {
            name: "backup-scheduler",
            unit: "deputyos-backup.timer".to_string(),
            health_url: None,
            required: crate::paths::systemd_unit_dir()
                .join("deputyos-backup.timer")
                .is_file(),
        },
    ])
}

fn probe(component: &Component) -> Result<()> {
    if !unit_active(&component.unit) {
        anyhow::bail!("{} is not active", component.unit);
    }
    match &component.health_url {
        Some(url) => check_http(url, PROBE_TIMEOUT),
        None => Ok(()),
    }
}

fn check_http(url: &str, timeout: Duration) -> Result<()> {
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout(timeout)
        .build()
        .get(url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    if !(200..400).contains(&response.status()) {
        anyhow::bail!("GET {url} returned HTTP {}", response.status());
    }
    Ok(())
}

/// The service accepted the connection but did not answer in time: it is
/// alive and busy, not stuck in a way a restart would fix sooner.
fn timed_out(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            )
        }) || cause.to_string().contains("timed out")
    })
}

fn unit_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", unit])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn grace_remaining(started_us: u64, uptime_us: u64) -> Option<u64> {
    if started_us == 0 {
        return None;
    }
    let age = uptime_us.checked_sub(started_us)?;
    let remaining = (PROFILE_STARTUP_GRACE_SECS * 1_000_000).checked_sub(age)?;
    (remaining > 0).then(|| remaining.div_ceil(1_000_000))
}

fn startup_grace_remaining(unit: &str) -> Option<u64> {
    let output = Command::new("systemctl")
        .args([
            "show",
            "--property=ActiveEnterTimestampMonotonic",
            "--value",
            unit,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let started = std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let uptime_secs: u64 = uptime
        .split_whitespace()
        .next()?
        .split('.')
        .next()?
        .parse()
        .ok()?;
    grace_remaining(started, uptime_secs.checked_mul(1_000_000)?)
}

fn systemctl(verb: &str, unit: &str) -> Result<()> {
    debug_assert!(matches!(verb, "start" | "restart"));
    let status = Command::new("systemctl")
        .args([verb, unit])
        .status()
        .with_context(|| format!("systemctl {verb} {unit}"))?;
    if !status.success() {
        anyhow::bail!("systemctl {verb} {unit} exited {status}");
    }
    Ok(())
}

fn state_path() -> PathBuf {
    std::env::var_os("DEPUTYOS_RECONCILE_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(STATE_PATH))
}

fn report_path() -> PathBuf {
    std::env::var_os("DEPUTYOS_RECONCILE_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(REPORT_PATH))
}

fn load_state() -> ReconcileState {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(state: &ReconcileState) -> Result<()> {
    atomic_json(&state_path(), state)
}

fn write_report(report: &ReconcileReport) -> Result<()> {
    atomic_json(&report_path(), report)
}

fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(value)?)
        .with_context(|| format!("writing {}", temporary.display()))?;
    std::fs::rename(&temporary, path).with_context(|| format!("renaming to {}", path.display()))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_agent_is_told_from_a_dead_one() {
        // Accepts the connection and never answers: busy.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let busy = check_http(
            &format!("http://{}/health", silent.local_addr().expect("addr")),
            Duration::from_millis(300),
        )
        .expect_err("no answer");
        assert!(timed_out(&busy), "{busy:#}");
        // Nothing listens: down.
        let free = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = free.local_addr().expect("addr");
        drop(free);
        let down = check_http(&format!("http://{addr}/health"), Duration::from_millis(300))
            .expect_err("refused");
        assert!(!timed_out(&down), "{down:#}");
    }

    #[test]
    fn state_round_trips() {
        let mut state = ReconcileState::default();
        state.failures.insert("profile-agent".to_string(), 2);
        let raw = serde_json::to_string(&state).expect("serialize");
        let decoded: ReconcileState = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(decoded.failures["profile-agent"], 2);
    }
}

#[cfg(test)]
mod startup_tests {
    use super::grace_remaining;

    #[test]
    fn cold_start_grace_is_bounded_and_rejects_invalid_process_timestamps() {
        assert_eq!(grace_remaining(1_000_000, 121_000_000), Some(180));
        assert_eq!(grace_remaining(1_000_000, 301_000_000), None);
        assert_eq!(grace_remaining(0, 121_000_000), None);
        assert_eq!(grace_remaining(200_000_000, 121_000_000), None);
    }
}
