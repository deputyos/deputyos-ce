// SPDX-License-Identifier: Apache-2.0
//! `deputyctl` — the management CLI inside a deputyOS CE agent.
//!
//! Everything it does stays on this agent: no account, no remote service.
//! Only `model test` (the provider you configured) and `update --check`
//! (the platform's own package registry) reach the network, and only when
//! you run them.
//!
//! Architectural notes: sync I/O end-to-end (no tokio) keeps the binary
//! small and CI fast. Every external command is a clean shell-out
//! (`systemctl`, `journalctl`, `ufw`, `timedatectl`) — robust across system
//! vs `--user` mode. Linux-specific checks return `Skip` on non-Linux dev
//! hosts so `cargo test` and `cargo run` work on macOS too.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use deputyctl::{
    audit, backup, cost, doctor, factory_reset, gbrain, limits, message_relay, model, model_set,
    model_test, mounts, network, paths, platform_update, profile, profile_switch, quiet_hours,
    reconcile, restore, shell, software, systemd, validate,
};

/// Exit code for "command parsed but feature not implemented yet".
/// Matches `EX_USAGE` from sysexits.h, which is what scripts probe for.
const EX_USAGE: u8 = 64;

#[derive(Debug, Parser)]
#[command(
    name = "deputyctl",
    version,
    about = "Management CLI inside a deputyOS CE agent",
    long_about = None,
)]
struct Cli {
    /// Increase log verbosity (overrides RUST_LOG). -v=debug, -vv=trace.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum WslHostLinkAction {
    /// Relay the agent's connections to 10.0.2.2 (redirected here by the
    /// distro's NAT table) to the computer, through `deputyos-ce`.
    Serve {
        /// The namespace link's outer address and the relay port.
        #[arg(long)]
        listen: std::net::SocketAddr,
        /// The agent's address (the namespace link's inner one).
        #[arg(long)]
        peer: std::net::IpAddr,
    },
    /// Join stdin/stdout to the relay (run by `deputyos-ce` via wsl.exe).
    Attach,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the setup wizard and chat page (web on :8088).
    Init,

    /// Profile inspection and switching.
    #[command(subcommand)]
    Profile(ProfileCmd),

    /// Start the active profile.
    Up,
    /// Stop the active profile.
    Down,
    /// Restart the active profile.
    Restart,
    /// Short health summary of the active profile.
    Status {
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stream the active profile's journal.
    Logs {
        /// Follow the journal (like `journalctl -f`).
        #[arg(long, short = 'f')]
        follow: bool,
    },
    /// Drop into the profile's CLI.
    Shell {
        /// Print the planned exec instead of running it.
        #[arg(long)]
        dry_run: bool,
    },

    /// Full health check; nonzero on any failure.
    Doctor {
        /// Emit a JSON report instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Check the agent's services and perform bounded, allow-listed repairs.
    Repair {
        /// Emit the repair report as JSON.
        #[arg(long)]
        json: bool,
        /// Repair on the first failed probe instead of waiting for two failures.
        #[arg(long)]
        force: bool,
    },
    /// Per-device capability + limitation report.
    Limits {
        /// Emit raw JSON instead of the human-readable block.
        #[arg(long)]
        json: bool,
    },
    /// Print SBOM + build manifest summary.
    Version {
        /// Emit JSON instead of key-value text.
        #[arg(long)]
        json: bool,
    },

    /// Model provider + model picker.
    #[command(subcommand)]
    Model(ModelCmd),

    /// Update the agent platform in place (OpenClaw, Hermes…), by hand. It
    /// asks the platform's own registry (npm, PyPI or GitHub).
    Update {
        /// Ask the platform's registry for its newest version.
        #[arg(long)]
        check: bool,
        /// Back up, install the newest version, roll back if unhealthy.
        #[arg(long)]
        apply: bool,
        /// Skip the confirmation prompt for --apply.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Emit structured JSON output.
        #[arg(long)]
        json: bool,
    },
    /// What is installed in this agent: platform, OS, deputyOS CE tools,
    /// starter image and update state, read from the agent itself.
    Software {
        /// Emit JSON.
        #[arg(long)]
        json: bool,
    },

    /// What this agent's disk is used for, and freeing what can be fetched again.
    Storage {
        #[arg(value_enum, default_value = "report")]
        action: StorageAction,
        #[arg(long)]
        json: bool,
        /// Also write the JSON result to this file.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Encrypted backups in this agent's local backup folder.
    #[command(subcommand)]
    Backup(BackupCmd),
    /// The local audit event log.
    #[command(subcommand)]
    Audit(AuditCmd),
    /// Restore a local backup.
    #[command(subcommand)]
    Restore(RestoreCmd),

    /// Wipe data partition; keep system partitions intact.
    FactoryReset {
        /// Skip the typed-confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Print planned actions without making changes.
        #[arg(long)]
        dry_run: bool,
    },

    /// WSL2: reach the computer this agent runs on at 10.0.2.2, through
    /// `deputyos-ce` (deputyos-wsl-host.service runs `serve`; the host CLI
    /// runs `attach` through wsl.exe).
    #[command(hide = true)]
    WslHostLink {
        #[command(subcommand)]
        action: WslHostLinkAction,
    },

    /// Cost guardrails: per-day + per-month caps with auto-pause, from the
    /// platform's local spend ledger.
    Cost {
        #[command(subcommand)]
        sub: Option<CostCmd>,
        /// Emit JSON for the default summary view.
        #[arg(long, global = true)]
        json: bool,
        /// Run the caps gate now; nonzero exit if tripped.
        #[arg(long)]
        check: bool,
    },

    /// Quiet-hours schedule: when to pause / refuse messages.
    #[command(name = "quiet-hours")]
    QuietHours {
        #[command(subcommand)]
        sub: Option<QuietHoursCmd>,
        /// Emit JSON for the default summary view.
        #[arg(long, global = true)]
        json: bool,
    },

    /// Network egress policy (open | whitelist | airgap), enforced by this
    /// agent's own nftables firewall.
    #[command(subcommand)]
    Network(NetworkCmd),

    /// Drive mounting policy: host-FS, removable, SMB / NFS shares.
    #[command(subcommand)]
    Mounts(MountsCmd),

    /// GBrain, the long-term memory built into this image: wire it into
    /// the platform (`setup`) or see how it is (`status`).
    #[command(subcommand)]
    Gbrain(GbrainCmd),
}

#[derive(Debug, Subcommand)]
enum GbrainCmd {
    /// Create the brain and its token, add GBrain's instructions to the
    /// platform and start gbrain.service. Idempotent; nothing is downloaded
    /// (bun and GBrain come with the image).
    Setup {
        /// Don't start the service (inside an image build, where systemd
        /// isn't running); it is enabled for the next boot.
        #[arg(long)]
        no_start: bool,
        #[arg(long)]
        json: bool,
    },
    /// Whether GBrain is installed, set up and running.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ProfileCmd {
    /// Show installed profiles + versions.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Detail on the active profile.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Stop old profile, start the new one.
    Switch {
        /// Profile id (e.g. "openclaw", "hermes").
        id: String,
        /// Skip the interactive confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Print planned actions without making changes.
        #[arg(long)]
        dry_run: bool,
    },
    /// Validate one or more profile manifests against the schema + invariants.
    Validate {
        /// One or more `.toml` paths. Globs are expanded by the shell.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Emit a structured JSON report.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ModelCmd {
    /// Show configured + available providers.
    List {
        /// Emit a structured JSON list.
        #[arg(long)]
        json: bool,
    },
    /// Interactive provider/model picker.
    Set {
        /// Skip the provider selection prompt.
        #[arg(long)]
        provider: Option<String>,
        /// Read the key from stdin instead of a TTY prompt.
        #[arg(long)]
        key_from_stdin: bool,
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Single-token round-trip test against the current config.
    Test {
        /// Test a specific provider id instead of the active one.
        #[arg(long)]
        provider: Option<String>,
        /// Emit structured JSON output.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum StorageAction {
    Report,
    Clean,
}

#[derive(Debug, Subcommand)]
enum BackupCmd {
    /// Write an encrypted bundle to this agent's local backup folder
    /// (/var/lib/deputyos/backups).
    Now {
        /// Accepted for compatibility; every backup is local.
        #[arg(long, hide = true)]
        local: bool,
    },
    /// Backups in this agent's local backup folder.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Configure a cron-like schedule.
    Schedule {
        /// Run every <interval> (e.g. `6h`, `30m`, `1d`). Default 6h.
        #[arg(long)]
        every: Option<String>,
        /// Run at <HH:MM> daily (mutually exclusive with --every).
        #[arg(long)]
        at: Option<String>,
        /// Print the current schedule.
        #[arg(long)]
        list: bool,
        /// Stop and remove the timer.
        #[arg(long)]
        disable: bool,
    },
    /// Create, export or import the stable backup recovery key.
    RecoveryKey {
        #[command(subcommand)]
        action: RecoveryKeyCmd,
    },
}

#[derive(Debug, Subcommand)]
enum RecoveryKeyCmd {
    /// Create a recovery key if one does not already exist.
    Init,
    /// Print the recovery key for secure offline storage.
    Export,
    /// Import a recovery key from a file.
    Import {
        file: PathBuf,
        /// Replace the current key. Export it first: old backups require it.
        #[arg(long)]
        replace: bool,
    },
}

#[derive(Debug, Subcommand)]
enum RestoreCmd {
    /// Backups in this agent's local backup folder (same as `backup list`).
    #[command(name = "list")]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Atomic restore from a bundle in this agent's local backup folder.
    Local {
        #[arg(long = "snapshot")]
        id: String,
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum AuditCmd {
    /// Append one audit event to the local spool.
    Emit {
        /// Event kind, e.g. backup_completed, update_applied, policy_changed.
        #[arg(long)]
        kind: String,
        /// JSON object payload.
        #[arg(long, default_value = "{}")]
        payload: String,
    },
    /// Show recent spooled events.
    List {
        /// Show the last N events.
        #[arg(long, default_value_t = 20)]
        last: usize,
        /// Emit JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum CostCmd {
    /// Update cost configuration (caps, behaviour).
    Set {
        /// Daily spend cap in USD.
        #[arg(long = "daily-cap")]
        daily_cap: Option<f64>,
        /// Monthly spend cap in USD.
        #[arg(long = "monthly-cap")]
        monthly_cap: Option<f64>,
        /// What to do on cap trip: pause | warn | nothing.
        #[arg(long = "on-cap-trip")]
        on_cap_trip: Option<String>,
        /// Fire CostAlert at this percentage of cap (0..=100).
        #[arg(long = "warn-at-pct")]
        warn_at_pct: Option<u32>,
    },
    /// Clear the tripped marker (does NOT touch the ledger).
    Reset,
    /// Dump recent ledger entries.
    Ledger {
        /// Show the last N entries (default 20).
        #[arg(long, default_value_t = 20)]
        last: usize,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum MountsCmd {
    /// List configured mounts (host-FS, removable, network).
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add a host-FS share. The guest path must live under /mnt/deputyos/.
    Add {
        /// Stable id (e.g. `documents`, `code`).
        #[arg(long)]
        id: String,
        /// Path on the host (informational; the helper materialises it).
        #[arg(long = "host-path")]
        host_path: String,
        /// Path inside the appliance, must start with /mnt/deputyos/.
        #[arg(long = "guest-path")]
        guest_path: String,
        /// Mount mode: ro (default) or rw.
        #[arg(long, default_value = "ro")]
        mode: String,
    },
    /// Remove a mount by id.
    Remove { id: String },
    /// Add a network share (CIFS or NFS).
    #[command(name = "network-add")]
    NetworkAdd {
        /// Stable id (e.g. "nas-photos").
        #[arg(long)]
        id: String,
        /// Kind: cifs or nfs.
        #[arg(long)]
        kind: String,
        /// Source: //nas/photos or nas:/srv/photos.
        #[arg(long)]
        source: String,
        /// Path inside the appliance, must start with /mnt/deputyos/.
        #[arg(long = "guest-path")]
        guest_path: String,
        /// Mount mode: ro (default) or rw.
        #[arg(long, default_value = "ro")]
        mode: String,
        /// Env var in secrets.env for credentials (CIFS).
        #[arg(long = "creds-env")]
        credentials_env: Option<String>,
    },
    /// Apply the current policy (restart deputyos-mounts.service).
    Apply,
    /// Health check on all configured mounts.
    Health {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum NetworkCmd {
    /// Show the current policy (mode + allow_hosts).
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Set the policy mode. `whitelist` seeds allow_hosts from
    /// network-defaults.json when the list is empty; run `network apply`
    /// afterwards to render + reload nftables.
    Mode {
        /// One of: open, whitelist, airgap.
        mode: String,
    },
    /// Convenience for `mode open` — flips an airgap image back to open.
    Unlock,
    /// Convenience for `mode airgap` — locks egress to RFC1918 + mDNS only.
    Lock,
    /// Print the firewall the current policy renders, without applying it.
    Render,
    /// Generate and reload nftables rules from the current policy.
    Apply,
    /// Mutate the allow-list.
    #[command(subcommand)]
    Allow(NetworkAllowCmd),
}

#[derive(Debug, Subcommand)]
enum NetworkAllowCmd {
    /// Add a host to the allow-list.
    Add {
        /// Host to allow (e.g. `api.openai.com`).
        host: String,
    },
    /// Remove a host from the allow-list.
    Remove { host: String },
}

#[derive(Debug, Subcommand)]
enum QuietHoursCmd {
    /// Update the schedule.
    Set {
        /// Start time HH:MM (local TZ).
        #[arg(long)]
        start: Option<String>,
        /// End time HH:MM (local TZ).
        #[arg(long)]
        end: Option<String>,
        /// Enable the schedule.
        #[arg(long)]
        enable: bool,
        /// Disable the schedule.
        #[arg(long)]
        disable: bool,
        /// What to do during quiet hours: pause | refuse | nothing.
        #[arg(long)]
        behaviour: Option<String>,
    },
}

fn main() -> ExitCode {
    // Hidden, library-only flag: `deputyctl --internal-run-relay <SOCKET>`.
    // Used by the systemd service that fronts the message relay so the
    // OpenClaw / Hermes agents can fire `pre-message` / `post-message` /
    // `cost-alert` hooks via a Unix socket. Intentionally not part of the
    // frozen subcommand surface (`docs/02-profiles.md`) and not shown in
    // `--help`. See `deputyctl/src/message_relay.rs` for the wire protocol.
    if let Some(code) = maybe_run_relay() {
        return ExitCode::from(code);
    }
    if let Some(code) = maybe_run_internal_maintenance() {
        return ExitCode::from(code);
    }

    let cli = Cli::parse();
    init_tracing(cli.verbose);

    match dispatch(cli.command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("deputyctl: error: {e:#}");
            ExitCode::from(1)
        }
    }
}

/// If argv contains the hidden `--internal-run-relay` flag, run the relay
/// to completion and return an exit code; otherwise return `None` so the
/// normal clap dispatch proceeds.
fn maybe_run_relay() -> Option<u8> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--internal-run-relay" {
            init_tracing(0);
            let socket = match args.next() {
                Some(p) => PathBuf::from(p),
                None => message_relay::default_socket_path(),
            };
            match message_relay::run_relay(&socket) {
                Ok(()) => return Some(0),
                Err(e) => {
                    eprintln!("deputyctl --internal-run-relay: {e:#}");
                    return Some(1);
                }
            }
        }
        // Stop scanning once we hit something that looks like a subcommand
        // — keeps us from accidentally swallowing user input.
        if !a.starts_with('-') {
            return None;
        }
    }
    None
}

/// Hidden maintenance entrypoints used by tightly sandboxed systemd units.
/// They run before clap and never become part of the public command surface.
fn maybe_run_internal_maintenance() -> Option<u8> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--internal-reconcile") {
        init_tracing(0);
        return Some(match reconcile::run(true, false) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("deputyctl reconcile: {error:#}");
                1
            }
        });
    }
    None
}

fn init_tracing(verbose: u8) {
    let default = match verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .without_time()
        .with_writer(std::io::stderr)
        .init();
}

fn dispatch(command: Command) -> Result<u8> {
    match command {
        Command::Version { json } => cmd_version(json),

        Command::Profile(p) => match p {
            ProfileCmd::List { json } => cmd_profile_list(json),
            ProfileCmd::Status { json } => cmd_profile_status(json),
            ProfileCmd::Switch { id, yes, dry_run } => {
                profile_switch::run(&id, profile_switch::SwitchOpts { yes, dry_run })
            }
            ProfileCmd::Validate { paths, json } => cmd_profile_validate(paths, json),
        },

        Command::Doctor { json } => cmd_doctor(json),
        Command::Repair { json, force } => reconcile::run(json, force),
        Command::Limits { json } => cmd_limits(json),

        Command::Up => cmd_lifecycle("start"),
        Command::Down => cmd_lifecycle("stop"),
        Command::Restart => cmd_lifecycle("restart"),
        Command::Status { json } => cmd_status(json),
        Command::Logs { follow } => cmd_logs(follow),

        Command::Init => cmd_init(),
        Command::Shell { dry_run } => shell::run(shell::ShellOpts { dry_run }),
        Command::Model(m) => match m {
            ModelCmd::List { json } => cmd_model_list(json),
            ModelCmd::Set {
                provider,
                key_from_stdin,
                yes,
            } => model_set::run(model_set::SetOpts {
                provider,
                key_from_stdin,
                yes,
            }),
            ModelCmd::Test { provider, json } => {
                model_test::run(model_test::TestOpts { provider, json })
            }
        },
        Command::Update {
            check,
            apply,
            yes,
            json,
        } => cmd_update(check, apply, yes, json),
        Command::Software { json } => cmd_software(json),
        Command::Storage {
            action,
            json,
            output,
        } => deputyctl::storage::run(
            matches!(action, StorageAction::Clean),
            json,
            output.as_deref(),
        ),
        Command::Backup(b) => match b {
            BackupCmd::Now { local: _ } => backup::run_local_backup(),
            BackupCmd::List { json } => cmd_backup_list(json),
            BackupCmd::Schedule {
                every,
                at,
                list,
                disable,
            } => backup::run_schedule(backup::ScheduleOpts {
                every,
                at,
                list,
                disable,
            }),
            BackupCmd::RecoveryKey { action } => match action {
                RecoveryKeyCmd::Init => {
                    let (info, secret) = deputyctl::recovery_key::initialize()?;
                    println!("key_id: {}", info.key_id);
                    println!("path:   {}", info.path);
                    if let Some(secret) = secret {
                        println!("recovery_key: {secret}");
                        eprintln!(
                            "Save this recovery key offline now. It will not be printed automatically again."
                        );
                    } else {
                        println!("status: already initialized");
                    }
                    Ok(0)
                }
                RecoveryKeyCmd::Export => {
                    println!("{}", deputyctl::recovery_key::load()?);
                    Ok(0)
                }
                RecoveryKeyCmd::Import { file, replace } => {
                    let secret = std::fs::read_to_string(&file)?;
                    let info = deputyctl::recovery_key::import(&secret, replace)?;
                    println!("key_id: {}", info.key_id);
                    println!("path:   {}", info.path);
                    Ok(0)
                }
            },
        },
        Command::Audit(a) => match a {
            AuditCmd::Emit { kind, payload } => audit::run_emit(audit::EmitOpts { kind, payload }),
            AuditCmd::List { last, json } => audit::run_list(audit::ListOpts { last, json }),
        },
        Command::Restore(r) => match r {
            RestoreCmd::List { json } => cmd_backup_list(json),
            RestoreCmd::Local { id, yes } => restore::run_local(restore::LocalOpts { id, yes }),
        },
        Command::FactoryReset { yes, dry_run } => factory_reset::run(factory_reset::ResetOpts {
            yes,
            dry_run,
            confirmation_override: None,
        }),
        Command::WslHostLink { action } => {
            let socket = std::path::Path::new(deputyctl::wsl_host_link::SOCKET);
            match action {
                WslHostLinkAction::Serve { listen, peer } => {
                    deputyctl::wsl_host_link::serve(listen, peer, socket)
                }
                WslHostLinkAction::Attach => deputyctl::wsl_host_link::attach(socket),
            }
            .map(|()| 0)
        }
        Command::Cost { sub, json, check } => match sub {
            None => cost::run_summary(cost::CostOpts { json, check }),
            Some(CostCmd::Set {
                daily_cap,
                monthly_cap,
                on_cap_trip,
                warn_at_pct,
            }) => cost::run_set(cost::SetOpts {
                daily_cap_usd: daily_cap,
                monthly_cap_usd: monthly_cap,
                on_cap_trip,
                warn_at_pct,
            }),
            Some(CostCmd::Reset) => cost::run_reset(),
            Some(CostCmd::Ledger { last, json: lj }) => cost::run_ledger_dump(cost::LedgerOpts {
                last,
                json: lj || json,
            }),
        },
        Command::QuietHours { sub, json } => match sub {
            None => quiet_hours::run_show(json),
            Some(QuietHoursCmd::Set {
                start,
                end,
                enable,
                disable,
                behaviour,
            }) => quiet_hours::run_set(quiet_hours::SetOpts {
                start,
                end,
                enable,
                disable,
                behaviour,
            }),
        },

        Command::Network(net) => cmd_network(net),
        Command::Mounts(mnt) => cmd_mounts(mnt),
        Command::Gbrain(cmd) => cmd_gbrain(cmd),
    }
}

// ---------------------------------------------------------------------------
// mounts
// ---------------------------------------------------------------------------

fn cmd_mounts(cmd: MountsCmd) -> Result<u8> {
    use std::str::FromStr;

    match cmd {
        MountsCmd::List { json } => {
            let entries = mounts::list(None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("(no mounts configured — see `deputyctl mounts add --help`)");
            } else {
                println!(
                    "{:<14} {:<16} {:<32} {:<4} source",
                    "kind", "id", "guest-path", "mode"
                );
                for e in entries {
                    println!(
                        "{:<14} {:<16} {:<32} {:<4} {}",
                        e.kind, e.id, e.guest_path, e.mode, e.source
                    );
                }
            }
            Ok(0)
        }
        MountsCmd::Add {
            id,
            host_path,
            guest_path,
            mode,
        } => {
            let m = mounts::Mode::from_str(&mode)?;
            let policy = mounts::add_host_fs(None, &id, &host_path, &guest_path, m)?;
            println!(
                "added host-fs mount {id:?}; policy now has {} entries",
                policy.host_fs.len()
            );
            println!(
                "apply with: sudo systemctl restart deputyos-mounts.service  # (M3.5 materialiser)"
            );
            Ok(0)
        }
        MountsCmd::Remove { id } => {
            mounts::remove_by_id(None, &id)?;
            println!("removed mount {id:?}");
            Ok(0)
        }
        MountsCmd::NetworkAdd {
            id,
            kind,
            source,
            guest_path,
            mode,
            credentials_env,
        } => {
            use std::str::FromStr;
            let m = mounts::Mode::from_str(&mode)?;
            let pol = mounts::add_network_mount(
                None,
                &id,
                &kind,
                &source,
                &guest_path,
                m,
                credentials_env.as_deref(),
            )?;
            println!(
                "added network mount {id:?} ({kind}); policy now has {} entries",
                pol.network.len()
            );
            println!("apply with: deputyctl mounts apply");
            Ok(0)
        }
        MountsCmd::Apply => {
            let count = mounts::apply_mounts()?;
            println!("mounts applied: {count} configured mount(s)");
            Ok(0)
        }
        MountsCmd::Health { json } => {
            let results = mounts::health_check(None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&results)?);
            } else if results.is_empty() {
                println!("(no mounts configured)");
            } else {
                println!(
                    "{:<16} {:<14} {:<32} {:<12} detail",
                    "id", "kind", "guest-path", "status"
                );
                for r in results {
                    println!(
                        "{:<16} {:<14} {:<32} {:<12} {}",
                        r.id,
                        r.kind,
                        r.guest_path,
                        r.status,
                        r.detail.as_deref().unwrap_or("")
                    );
                }
            }
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------------
// network
// ---------------------------------------------------------------------------

fn cmd_network(cmd: NetworkCmd) -> Result<u8> {
    use std::str::FromStr;

    match cmd {
        NetworkCmd::Status { json } => {
            let payload = network::status_json(None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                let mode = payload
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                println!("network mode: {mode}");
                if let Some(allow) = payload.get("allow_hosts").and_then(|v| v.as_array()) {
                    if allow.is_empty() {
                        println!("allow_hosts: (empty)");
                    } else {
                        println!("allow_hosts:");
                        for h in allow {
                            if let Some(s) = h.as_str() {
                                println!("  - {s}");
                            }
                        }
                    }
                }
            }
            Ok(0)
        }
        NetworkCmd::Mode { mode } => {
            let m = network::Mode::from_str(&mode)?;
            let pol = network::set_mode(m, None)?;
            println!("network mode now: {}", pol.mode);
            Ok(0)
        }
        NetworkCmd::Unlock => {
            let pol = network::set_mode(network::Mode::Open, None)?;
            println!("network mode now: {}", pol.mode);
            Ok(0)
        }
        NetworkCmd::Lock => {
            let pol = network::set_mode(network::Mode::Airgap, None)?;
            println!("network mode now: {}", pol.mode);
            Ok(0)
        }
        NetworkCmd::Render => {
            let pol = network::read(None)?;
            print!("{}", network::generate_nftables_ruleset(&pol)?);
            Ok(0)
        }
        NetworkCmd::Apply => {
            network::apply_ruleset(None)?;
            let pol = network::read(None)?;
            println!(
                "nftables ruleset applied — mode: {}, hosts: {}",
                pol.mode,
                pol.allow_hosts.len()
            );
            Ok(0)
        }
        NetworkCmd::Allow(NetworkAllowCmd::Add { host }) => {
            let pol = network::allow_mutate(None, |hosts| hosts.push(host.clone()))?;
            println!("allow_hosts: {} entries", pol.allow_hosts.len());
            println!("run 'deputyctl network apply' to reload nftables");
            Ok(0)
        }
        NetworkCmd::Allow(NetworkAllowCmd::Remove { host }) => {
            let pol = network::allow_mutate(None, |hosts| hosts.retain(|h| h != &host))?;
            println!("allow_hosts: {} entries", pol.allow_hosts.len());
            println!("run 'deputyctl network apply' to reload nftables");
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------------
// version
// ---------------------------------------------------------------------------

fn cmd_version(json: bool) -> Result<u8> {
    let bin_version = env!("CARGO_PKG_VERSION");
    let git_sha = option_env!("DEPUTYOS_GIT_SHA").unwrap_or("unknown");
    let build_date = option_env!("DEPUTYOS_BUILD_DATE").unwrap_or("unknown");
    let target = current_target_triple();
    let kernel = read_kernel_version();
    let apparmor = read_apparmor_mode();
    let profiles = profile::list().unwrap_or_default();

    if json {
        let payload = serde_json::json!({
            "binary_version": bin_version,
            "git_sha": git_sha,
            "build_date": build_date,
            "target": target,
            "kernel": kernel,
            "apparmor": apparmor,
            "profiles_dir": paths::profiles_dir().display().to_string(),
            "profiles": profiles,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("deputyctl version:    {bin_version}");
        println!("git_sha:             {git_sha}");
        println!("build_date:          {build_date}");
        println!("target:              {target}");
        println!("kernel:              {kernel}");
        println!("apparmor:            {apparmor}");
        println!("profiles_dir:        {}", paths::profiles_dir().display());
        if profiles.is_empty() {
            println!("profiles:            (none installed)");
        } else {
            println!("profiles:");
            for p in &profiles {
                let marker = if p.active { " *active*" } else { "" };
                println!(
                    "  - {} ({} {}){marker}",
                    p.id,
                    p.display_name,
                    p.version.as_deref().unwrap_or("not installed")
                );
            }
        }
    }
    Ok(0)
}

fn current_target_triple() -> &'static str {
    // Built-in env var available to build scripts and rustc.
    // `rustc -vV` "host:" matches when no build script overrides.
    option_env!("TARGET").unwrap_or(std::env::consts::ARCH)
}

fn read_kernel_version() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

fn read_apparmor_mode() -> String {
    let path = "/sys/kernel/security/apparmor/profiles";
    match std::fs::read_to_string(path) {
        Ok(s) if !s.is_empty() => {
            let n = s.lines().count();
            format!("loaded ({n} profiles)")
        }
        Ok(_) => "loaded (0 profiles)".into(),
        Err(_) => "unknown".into(),
    }
}

// ---------------------------------------------------------------------------
// profile list / status
// ---------------------------------------------------------------------------

fn cmd_profile_list(json: bool) -> Result<u8> {
    let profiles = profile::list()?;
    if profiles.is_empty() {
        eprintln!("no profiles installed");
        if json {
            println!("[]");
        }
        return Ok(0);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&profiles)?);
    } else {
        for p in &profiles {
            let marker = if p.active { " *" } else { "  " };
            println!(
                "{marker}{} {} {}",
                p.id,
                p.display_name,
                p.version.as_deref().unwrap_or("not installed")
            );
        }
    }
    Ok(0)
}

fn cmd_profile_status(json: bool) -> Result<u8> {
    let (id, m) = match profile::load_active() {
        Ok(x) => x,
        Err(_) => {
            eprintln!("no active profile");
            return Ok(1);
        }
    };
    let unit = m.service.unit.clone();
    let active_state = if systemd::available() {
        systemd::is_active(&unit)
            .map(|s| s.as_str().to_string())
            .unwrap_or_else(|_| "unknown".into())
    } else {
        "unavailable".into()
    };
    if json {
        let payload = serde_json::json!({
            "id": id,
            "display_name": m.profile.display_name,
            "version": installed_version(&m),
            "install_root": m.paths.install_root,
            "data_dir": m.paths.data_dir,
            "unit": unit,
            "active_state": active_state,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("id:              {id}");
        println!("display_name:    {}", m.profile.display_name);
        println!(
            "version:         {}",
            installed_version(&m).unwrap_or_else(|| "unknown".into())
        );
        println!("install_root:    {}", m.paths.install_root);
        println!("data_dir:        {}", m.paths.data_dir);
        println!("unit:            {unit}");
        println!("active_state:    {active_state}");
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// doctor / limits
// ---------------------------------------------------------------------------

fn installed_version(m: &deputyctl::manifest::Manifest) -> Option<String> {
    m.version
        .as_ref()
        .and_then(|v| software::platform_version(&software::Root::default(), v))
}

fn cmd_doctor(json: bool) -> Result<u8> {
    let report = doctor::run_all();
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", doctor::format_table(&report));
    }
    Ok(if report.fails == 0 { 0 } else { 1 })
}

fn cmd_limits(json: bool) -> Result<u8> {
    let l = limits::load()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&l)?);
    } else {
        print!("{}", limits::format_human(&l));
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// up / down / restart / status / logs
// ---------------------------------------------------------------------------

fn cmd_lifecycle(verb: &str) -> Result<u8> {
    if !systemd::available() {
        eprintln!("systemd not available on this platform");
        return Ok(1);
    }
    let (_id, m) = match profile::load_active() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("deputyctl {verb}: {e}");
            return Ok(1);
        }
    };
    let status = systemd::run(verb, &m.service.unit)?;
    Ok(if status.success() { 0 } else { 1 })
}

fn cmd_status(json: bool) -> Result<u8> {
    let (id, m) = match profile::load_active() {
        Ok(x) => x,
        Err(e) => {
            if json {
                let payload = serde_json::json!({
                    "profile_id": null,
                    "unit": null,
                    "active_state": "unknown",
                    "agent": {
                        "profile_id": null,
                        "unit": null,
                        "active_state": "unknown",
                    },
                    "uptime_seconds": 0,
                    "cost_tripped": cost::is_tripped(),
                    "error": e.to_string(),
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                eprintln!("deputyctl status: {e}");
            }
            return Ok(1);
        }
    };

    let systemd_available = systemd::available();
    let state = if systemd_available {
        systemd::is_active(&m.service.unit)
            .map(|s| s.as_str().to_string())
            .unwrap_or_else(|_| "unknown".into())
    } else {
        "unavailable".into()
    };
    let fails = doctor::quick_fail_count();

    if json {
        let payload = serde_json::json!({
            "profile_id": id,
            "unit": m.service.unit,
            "active_state": state,
            "agent": {
                "profile_id": id,
                "display_name": m.profile.display_name,
                "unit": m.service.unit,
                "active_state": state,
                "journal_unit": m.health.journal_unit,
            },
            "uptime_seconds": 0,
            "cost_tripped": cost::is_tripped(),
            "doctor_fails": fails,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(0);
    }

    if !systemd_available {
        eprintln!("systemd not available on this platform");
        return Ok(1);
    }
    println!("profile:  {id}");
    println!("unit:     {}", m.service.unit);
    println!("state:    {state}");
    println!("doctor:   {fails} failing check(s)");
    println!();
    let _ = systemd::status_print(&m.service.unit);
    // Surface non-zero if the unit is not active even if doctor passes.
    Ok(if state == "active" { 0 } else { 1 })
}

fn cmd_logs(follow: bool) -> Result<u8> {
    if !systemd::available() {
        eprintln!("systemd not available on this platform");
        return Ok(1);
    }
    let (_id, m) = match profile::load_active() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("deputyctl logs: {e}");
            return Ok(1);
        }
    };
    let unit = &m.health.journal_unit;
    let status = systemd::journal(unit, follow)?;
    Ok(if status.success() { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// profile validate
// ---------------------------------------------------------------------------

fn cmd_profile_validate(paths: Vec<PathBuf>, json: bool) -> Result<u8> {
    let total = paths.len();
    let mut ok_count = 0usize;
    let mut results = Vec::with_capacity(total);
    for path in &paths {
        let errs = validate::validate_profile_file(path);
        let ok = errs.is_empty();
        if ok {
            ok_count += 1;
        }
        if !json {
            for e in &errs {
                eprintln!("{}: {}: {}", path.display(), e.field, e.reason);
            }
        }
        results.push(validate::FileResult {
            path: path.clone(),
            ok,
            errors: errs,
        });
    }
    if json {
        let payload = serde_json::json!({ "results": results });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("validated: {ok_count}/{total}");
    }
    Ok(if ok_count == total { 0 } else { 1 })
}

// ---------------------------------------------------------------------------
// model list
// ---------------------------------------------------------------------------

fn cmd_model_list(json: bool) -> Result<u8> {
    let statuses = model::list_status()?;
    if json {
        let payload = serde_json::json!({
            "providers": statuses,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else if statuses.is_empty() {
        eprintln!("no providers in catalogue (this should never happen)");
        return Ok(1);
    } else {
        println!(
            "{:<24} {:<36} {:<22} status",
            "id", "display_name", "key_env_var"
        );
        for s in &statuses {
            let status = if s.configured {
                "configured"
            } else {
                "not configured"
            };
            println!(
                "{:<24} {:<36} {:<22} {status}",
                s.id, s.display_name, s.key_env_var,
            );
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// update
// ---------------------------------------------------------------------------

fn cmd_update(check: bool, apply: bool, yes: bool, json: bool) -> Result<u8> {
    if check == apply {
        eprintln!(
            "deputyctl update: pass --check to look for a newer version, or --apply to update"
        );
        return Ok(EX_USAGE);
    }
    if apply && !yes {
        use std::io::{BufRead, Write};
        print!("Back up, update the platform and restart it? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Ok(0);
        }
    }
    platform_update::run(apply, json)
}

fn cmd_software(json: bool) -> Result<u8> {
    let profile = profile::load_active().ok().map(|(_, m)| m);
    let report = software::report(&software::Root::default(), profile.as_ref());
    if json {
        println!("{}", serde_json::to_string(&report)?);
        return Ok(0);
    }
    if let Some(platform) = &report.platform {
        println!(
            "{:<16}{} {}",
            "platform:",
            platform.name,
            platform.version.as_deref().unwrap_or("(unknown)")
        );
        if let Some(runtime) = &platform.runtime {
            println!("{:<16}{runtime}", "runtime:");
        }
    }
    println!(
        "{:<16}{}",
        "os:",
        report.os.name.as_deref().unwrap_or("(unknown)")
    );
    println!(
        "{:<16}{}",
        "kernel:",
        report.os.kernel.as_deref().unwrap_or("(unknown)")
    );
    println!("{:<16}{}", "deputyOS CE:", software::RUNTIME_VERSION);
    if let Some(image) = &report.starter_image {
        println!("{:<16}{}", "started from:", image.id);
    }
    println!("{:<16}{}", "auto-update:", report.updates.mode.as_str());
    if let Some(result) = &report.updates.record.last_result {
        println!("{:<16}{result}", "last update:");
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// backups / gbrain
// ---------------------------------------------------------------------------

fn cmd_backup_list(json: bool) -> Result<u8> {
    let backups = backup::list_local(std::path::Path::new(deputyctl::protocol::LOCAL_BACKUP_DIR));
    if json {
        println!("{}", serde_json::to_string_pretty(&backups)?);
    } else if backups.is_empty() {
        println!("no local backups");
    } else {
        for b in &backups {
            println!(
                "{}  {}  {}",
                b.id,
                deputyctl::storage::human(b.size_bytes),
                b.key_id
            );
        }
    }
    Ok(0)
}

fn cmd_gbrain(cmd: GbrainCmd) -> Result<u8> {
    let root = std::path::Path::new("/");
    match cmd {
        GbrainCmd::Setup { no_start, json } => {
            let result = gbrain::Context::active()
                .and_then(|cx| gbrain::setup(&cx, gbrain::SetupOpts { start: !no_start }));
            match result {
                Ok(outcome) => {
                    if json {
                        println!("{}", serde_json::to_string(&outcome)?);
                    } else {
                        match &outcome {
                            gbrain::Outcome::Ready { profile } => println!(
                                "GBrain is set up for {profile} ({}{})",
                                gbrain::UNIT,
                                if no_start { ", starts at next boot" } else { ", running" }
                            ),
                            gbrain::Outcome::Unsupported { profile } => println!(
                                "GBrain isn't wired into {profile}; it works with Hermes Agent and OpenClaw"
                            ),
                        }
                    }
                    Ok(0)
                }
                Err(error) if json => {
                    println!("{}", serde_json::json!({"error": format!("{error:#}")}));
                    Ok(1)
                }
                Err(error) => Err(error),
            }
        }
        GbrainCmd::Status { json } => {
            let cx = gbrain::Context::active().ok();
            let status = gbrain::status(cx.as_ref(), root);
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!(
                    "installed: {}",
                    if status.installed {
                        format!("yes (GBrain {})", status.version)
                    } else {
                        "no".into()
                    }
                );
                println!(
                    "platform:  {}{}",
                    status.profile.as_deref().unwrap_or("(none)"),
                    if status.supported { "" } else { " (not wired)" }
                );
                println!("set up:    {}", if status.enabled { "yes" } else { "no" });
                println!(
                    "service:   {} {}",
                    status.unit,
                    if status.running {
                        "running"
                    } else {
                        "not running"
                    }
                );
                println!("mcp:       {}", status.mcp_url);
                if let Some(error) = &status.error {
                    println!("error:     {error}");
                }
            }
            Ok(u8::from(!(status.enabled && status.running)))
        }
    }
}

// ---------------------------------------------------------------------------
// init — spawn the deputywizard binary
// ---------------------------------------------------------------------------

fn cmd_init() -> Result<u8> {
    use std::process::Command as PCommand;

    // Locate the deputywizard binary. PATH first; then dev fallbacks under
    // target/{debug,release}/deputywizard so `cargo run -- init` works
    // without an install step.
    let candidate = which_deputywizard();
    let exe = match candidate {
        Some(p) => p,
        None => {
            eprintln!(
                "deputyctl init: deputywizard binary not found on PATH or in target/{{debug,release}}.\n\
                 Run `cargo build -p deputywizard` first, or install the deputywizard package."
            );
            return Ok(1);
        }
    };

    eprintln!("deputyctl init: starting wizard via {}", exe.display());
    eprintln!("deputyctl init: open http://localhost:8088/wizard once the URL is printed below.");
    let status = PCommand::new(&exe)
        .args(["serve", "--port", "8088"])
        .status();
    match status {
        Ok(s) if s.success() => Ok(0),
        Ok(s) => Ok(s.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("deputyctl init: failed to spawn deputywizard: {e}");
            Ok(1)
        }
    }
}

fn which_deputywizard() -> Option<PathBuf> {
    // PATH lookup.
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("deputywizard");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    // Dev fallbacks relative to the current working directory.
    for rel in ["target/debug/deputywizard", "target/release/deputywizard"] {
        let p = PathBuf::from(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
