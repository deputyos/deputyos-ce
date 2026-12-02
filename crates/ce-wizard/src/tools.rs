// SPDX-License-Identifier: Apache-2.0
//! The MCP servers deputyOS gives the platform: GBrain, once it is set up
//! (`deputyctl gbrain setup`). Every other entry in the platform's MCP
//! configuration is the user's own and is left alone.
//!
//! [`configure_tools`] points the platform at [`managed_servers`] (adding
//! and removing only deputyOS' own entries). The wizard runs it after it
//! configures the platform, and [`watch`] runs it again whenever GBrain's
//! state (`/etc/deputyos/plugins.json`) changes, so a `gbrain setup` run at
//! first boot or by hand reaches the platform without restarting anything
//! else.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::profiles::McpServer;
use crate::routes::AppState;

/// The active platform's adapter and manifest (from the wizard's answers,
/// else `/etc/deputyos/active-profile`).
pub(crate) fn active_platform(
    app: &AppState,
    root: &Path,
) -> Option<(
    &'static dyn crate::profiles::ProfileAdapter,
    deputyctl::manifest::Manifest,
)> {
    let profile = app
        .state
        .lock()
        .expect("state lock")
        .answers
        .profile
        .clone()
        .or_else(|| {
            std::fs::read_to_string(root.join("etc/deputyos/active-profile"))
                .ok()
                .map(|p| p.trim().to_string())
        })?;
    let adapter = crate::profiles::adapter_for(&profile)?;
    let manifest = app
        .profiles
        .iter()
        .find(|(_, m)| m.profile.id == profile)?
        .1
        .clone();
    Some((adapter, manifest))
}

/// Every MCP server deputyOS gives `profile`.
pub fn managed_servers(root: &Path, profile: &str) -> Vec<McpServer> {
    deputyctl::gbrain::mcp_servers(root, profile)
        .into_iter()
        .map(|p| McpServer {
            name: p.name,
            url: p.url,
            bearer: p.token,
        })
        .collect()
}

/// Point the platform at [`managed_servers`]. Returns what happened.
pub async fn configure_tools(app: &AppState, root: &Path) -> &'static str {
    let Some((adapter, manifest)) = active_platform(app, root) else {
        return "no platform";
    };
    let servers = managed_servers(root, &manifest.profile.id);
    let cx = crate::profiles::SetupContext {
        root,
        profile: &manifest,
    };
    // Applied with no servers too, so a withdrawn entry is removed from the
    // platform's configuration.
    match adapter.tools_plan(&cx, &servers) {
        Some(plan) if !changes_nothing(&plan) => {
            let mode = app.apply_mode;
            let root = root.to_path_buf();
            match tokio::task::spawn_blocking(move || crate::profiles::apply(mode, &root, &plan))
                .await
            {
                Ok(Ok(())) => "configured",
                Ok(Err(error)) => {
                    tracing::warn!(%error, "registering the agent's tools failed");
                    "failed"
                }
                Err(_) => "failed",
            }
        }
        Some(_) => "nothing to configure",
        None => "not supported",
    }
}

/// A plan whose files already read the same and that runs nothing: applying
/// it would only restart the platform.
fn changes_nothing(plan: &crate::profiles::ConfigPlan) -> bool {
    plan.agent_commands.is_empty()
        && plan.env.is_empty()
        && plan.api_calls.is_empty()
        && plan
            .files
            .iter()
            .all(|f| std::fs::read_to_string(&f.path).is_ok_and(|now| now == f.contents))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Re-register the tools whenever GBrain's state changes (checked every
/// `every`), once the platform is configured.
pub fn watch(app: AppState, root: PathBuf, every: Duration) {
    tokio::spawn(async move {
        let state = deputyctl::gbrain::state_path(&root);
        let mut seen = None;
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            let now = modified(&state);
            if now == seen {
                continue;
            }
            let ready = {
                let s = app.state.lock().expect("state lock").clone();
                crate::routes::guided_adapter(&app, &s).is_some()
            };
            if !ready {
                continue;
            }
            let result = configure_tools(&app, &root).await;
            tracing::info!(result, "agent tools checked");
            if result != "failed" {
                seen = now;
            }
        }
    });
}
