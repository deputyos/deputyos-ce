// SPDX-License-Identifier: Apache-2.0
//! `deputywizard` — the setup wizard and chat page inside a deputyOS CE
//! agent.
//!
//! The host's `deputyos-ce` CLI reaches it on port 8088 (forwarded to the
//! computer's loopback) and signs in with a one-time grant it writes into
//! the agent (`/run/deputyos/desktop-launch.json`). Nothing here talks to a
//! remote service: the AI provider is the one the owner configures.
//!
//! Architecture: Axum + tokio web server, in-process state machine, no
//! database. Wizard answers persist to a JSON file (canonical at
//! `/var/lib/deputyos/wizard-state.json`, env-overridable for tests). The
//! "apply" step is the only point at which we touch real config files
//! (`/etc/hostname`, `/etc/deputyos/active-profile`, `/etc/deputyos/secrets.env`,
//! `/home/agent/.ssh/authorized_keys`, ufw rules, systemctl). In dev mode,
//! all of those go to a `dev-out/` directory mirror so contributors can
//! exercise the full flow on a laptop without root.
//!
//! `deputyctl init` shells out to `deputywizard serve`.
//!
//! Lib surface kept narrow so integration tests can drive the router
//! directly.

pub mod app_proxy;
pub mod apply;
pub mod assistant;
pub mod auth;
pub mod chat;
pub mod chat_api;
pub mod i18n;
pub mod local_ai;
pub mod memory;
pub mod outbound;
pub mod profiles;
pub mod provider_check;
pub mod qr;
pub mod routes;
pub mod routines;
pub mod setup;
pub mod state;
pub mod templates;
pub mod tools;
