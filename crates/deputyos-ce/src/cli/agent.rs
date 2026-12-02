// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce agent`: create, start, stop and delete agents; and
//! `deputyos-ce open`.

use anyhow::Result;
use ce_host::runtime::InstanceDetails;
use ce_host::CreateRequest;
use clap::Subcommand;
use serde_json::json;

use super::exit::{fail, Exit};
use super::output::{pairs, table, when, DIM};
use super::Runner;

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Make a new agent from an image you imported.
    #[command(after_help = "Examples:\n  \
        deputyos-ce agent create notes --profile zeroclaw\n  \
        deputyos-ce agent create research --profile hermes --memory 6G --cpus 4")]
    Create {
        /// What to call it.
        name: String,
        /// The kind of agent: hermes, openclaw or zeroclaw.
        #[arg(long)]
        profile: Option<String>,
        /// A particular image (its sha256 or the start of it, from `image list`).
        #[arg(long, value_name = "IMAGE")]
        image: Option<String>,
        /// Memory it may use, like 4G or 2048M (a plain number is MB).
        #[arg(long, value_name = "SIZE", value_parser = parse_memory)]
        memory: Option<u64>,
        /// Processors it may use.
        #[arg(long, value_name = "N")]
        cpus: Option<u16>,
        /// Start it straight away.
        #[arg(long)]
        start: bool,
    },
    /// Start an agent and wait until its pages answer.
    Start {
        agent: String,
        /// Return once it is starting, without waiting.
        #[arg(long)]
        no_wait: bool,
        /// Then open its page in the browser, signed in.
        #[arg(long, conflicts_with = "no_wait")]
        open: bool,
    },
    /// Shut an agent down.
    Stop { agent: String },
    /// Delete an agent and everything in it.
    #[command(alias = "rm")]
    Delete {
        agent: String,
        /// Don't ask first.
        #[arg(long, short)]
        yes: bool,
    },
    /// Your agents.
    #[command(alias = "ls")]
    List,
    /// Everything about one agent.
    Status { agent: String },
}

#[derive(clap::Args, Debug)]
pub struct OpenArgs {
    /// The agent (its name or id).
    agent: String,
    /// Print the signed-in address instead of opening it (it works once,
    /// for two minutes).
    #[arg(long)]
    print: bool,
}

/// `512M`, `4G`, `4GB`, `6GiB` or a plain number of MB, in MiB.
fn parse_memory(text: &str) -> Result<u64, String> {
    let t = text.trim().to_ascii_lowercase();
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit = t[digits.len()..].trim();
    let n: u64 = digits
        .parse()
        .map_err(|_| format!("{text:?} is not a size; try 4G or 2048M"))?;
    let mib = match unit {
        "" | "m" | "mb" | "mib" => n,
        "g" | "gb" | "gib" => n.saturating_mul(1024),
        _ => return Err(format!("{text:?} is not a size; try 4G or 2048M")),
    };
    if mib < 512 {
        return Err("an agent needs at least 512M of memory".into());
    }
    Ok(mib)
}

pub fn run(r: &Runner, args: Args) -> Result<()> {
    let ops = r.ops();
    match args.command {
        Command::Create {
            name,
            profile,
            image,
            memory,
            cpus,
            start,
        } => {
            if cpus == Some(0) {
                return fail(Exit::Usage, "--cpus must be at least 1");
            }
            if let Err(error) = ce_host::instance::validate_name(&name) {
                return fail(Exit::Usage, format!("{error:#}"));
            }
            r.out.note(&format!("Creating {name}…"));
            let created = ops.create(&CreateRequest {
                name: name.clone(),
                profile,
                image,
                vcpus: cpus,
                memory_mib: memory,
            })?;
            if start {
                start_and_wait(r, &created.id, &created.name, true)?;
            }
            let details = ops.details(&created.id)?;
            let next = if start {
                format!("Open it: deputyos-ce open {}", shell_word(&created.name))
            } else {
                format!(
                    "Start it: deputyos-ce agent start {}",
                    shell_word(&created.name)
                )
            };
            r.out.print_with(&details, |d| {
                format!(
                    "Created {} ({}, {} processors, {} memory).\n{next}",
                    d.instance.name,
                    profile_name(d),
                    d.instance.resources.vcpus,
                    memory_words(d.instance.resources.memory_max_mib)
                )
            })
        }
        Command::Start {
            agent,
            no_wait,
            open,
        } => {
            let instance = ops.instance(&agent)?;
            start_and_wait(r, &instance.id, &instance.name, !no_wait)?;
            let url = instance_url(r, &instance.id)?;
            if open {
                let signed = ops.signed_url(&instance.id)?;
                ce_host::browser::open_url(&signed)?;
            }
            let message = if no_wait {
                format!(
                    "{} is starting. Its page will be at {url} (open it signed in with \
                     `deputyos-ce open {}`).",
                    instance.name,
                    shell_word(&instance.name)
                )
            } else {
                format!(
                    "{} is running at {url}. Open it: deputyos-ce open {}",
                    instance.name,
                    shell_word(&instance.name)
                )
            };
            r.out.done(
                &message,
                json!({ "id": instance.id, "name": instance.name, "url": url, "ready": !no_wait }),
            )
        }
        Command::Stop { agent } => {
            let instance = ops.instance(&agent)?;
            r.out.note(&format!("Stopping {}…", instance.name));
            ops.stop(&instance.id)?;
            r.out.done(
                &format!("{} has stopped.", instance.name),
                json!({ "id": instance.id, "name": instance.name }),
            )
        }
        Command::Delete { agent, yes } => {
            let instance = ops.instance(&agent)?;
            super::confirm(
                yes,
                &format!(
                    "Delete {} and everything in it (its chats, memory and settings)?",
                    instance.name
                ),
            )?;
            let deleted = ops.delete(&instance.id)?;
            r.out.done(
                &format!("Deleted {}.", deleted.name),
                json!({ "id": deleted.id, "name": deleted.name }),
            )
        }
        Command::List => {
            let agents = ops.list_details()?;
            r.out.print_with(&agents, |agents| {
                if agents.is_empty() {
                    return "No agents yet. Make one with `deputyos-ce agent create <name> --profile zeroclaw`."
                        .into();
                }
                table(
                    &["name", "kind", "state", "address", "memory", "created"],
                    agents
                        .iter()
                        .map(|d| {
                            vec![
                                d.instance.name.clone(),
                                d.instance.profile.clone().unwrap_or_default(),
                                d.state.to_string(),
                                d.url.clone(),
                                memory_words(d.instance.resources.memory_max_mib),
                                when(d.instance.created_at),
                            ]
                        })
                        .collect(),
                )
            })
        }
        Command::Status { agent } => {
            let details = ops.details(&agent)?;
            let ready = details.state == "running" && ops.healthy(&details.instance.id)?;
            let mut value = serde_json::to_value(&details)?;
            value["ready"] = json!(ready);
            r.out.print_with(&value, |_| status_text(&details, ready))
        }
    }
}

fn status_text(d: &InstanceDetails, ready: bool) -> String {
    let i = &d.instance;
    let state = match (d.state, ready) {
        ("running", true) => "running, its pages answer".to_string(),
        ("running", false) => "running (starting up, or its pages aren't answering)".to_string(),
        (other, _) => other.to_string(),
    };
    let mut rows = vec![
        ("Name", i.name.clone()),
        ("Kind", profile_name(d)),
        ("State", state),
        ("Address", d.url.clone()),
        (
            "Resources",
            format!(
                "{} processors, {} memory",
                i.resources.vcpus,
                memory_words(i.resources.memory_max_mib)
            ),
        ),
        ("Created", when(i.created_at)),
        ("Id", i.id.clone()),
    ];
    if let Some(image) = &d.installed_image {
        rows.push((
            "Image",
            format!(
                "{} ({}, {})",
                &image.sha256[..image.sha256.len().min(12)],
                image.image_id,
                image.trust.map_or("checked: unknown", |t| match t {
                    ce_host::Trust::Signed => "signature checked",
                    ce_host::Trust::Sha256 => "sha256 checked",
                    ce_host::Trust::Unverified => "unverified",
                })
            ),
        ));
    }
    pairs(&rows)
}

fn profile_name(d: &InstanceDetails) -> String {
    d.instance
        .profile
        .as_deref()
        .map(ce_host::profiles::display_name)
        .unwrap_or_else(|| "unknown".into())
}

fn memory_words(mib: u64) -> String {
    if mib.is_multiple_of(1024) {
        format!("{} GB", mib / 1024)
    } else {
        format!("{mib} MB")
    }
}

/// A name as it would be typed in a shell.
fn shell_word(name: &str) -> String {
    if name.contains(' ') {
        format!("\"{name}\"")
    } else {
        name.to_string()
    }
}

fn instance_url(r: &Runner, id: &str) -> Result<String> {
    Ok(r.ops().details(id)?.url)
}

/// Start an agent; with `wait`, until its pages answer.
fn start_and_wait(r: &Runner, id: &str, name: &str, wait: bool) -> Result<()> {
    r.out.note(&format!("Starting {name}…"));
    r.ops().start(id)?;
    if wait {
        r.out.note(&format!(
            "{DIM}Waiting for {name} to finish starting (the first start can take a few minutes)…{DIM:#}"
        ));
        r.ops().wait_ready(id)?;
    }
    Ok(())
}

/// `deputyos-ce open <agent>`.
pub fn open(r: &Runner, args: OpenArgs) -> Result<()> {
    let instance = r.ops().instance(&args.agent)?;
    if r.ops().status(&instance.id)?.as_str() == "stopped" {
        return fail(
            Exit::Precondition,
            format!(
                "{} is not running. Start it first: deputyos-ce agent start {}",
                instance.name,
                shell_word(&instance.name)
            ),
        );
    }
    let url = r.ops().signed_url(&instance.id)?;
    if args.print || r.out.json() {
        return r
            .out
            .print_with(&json!({ "name": instance.name, "url": url }), |_| {
                url.clone()
            });
    }
    ce_host::browser::open_url(&url)?;
    r.out.done(
        &format!("Opened {} in your browser.", instance.name),
        json!({}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_sizes_read_naturally() {
        assert_eq!(parse_memory("4G"), Ok(4096));
        assert_eq!(parse_memory("6 GiB"), Ok(6144));
        assert_eq!(parse_memory("2048"), Ok(2048));
        assert_eq!(parse_memory("1536M"), Ok(1536));
        assert!(parse_memory("100M").is_err());
        assert!(parse_memory("lots").is_err());
        assert!(parse_memory("4T").is_err());
        assert_eq!(memory_words(4096), "4 GB");
        assert_eq!(memory_words(1536), "1536 MB");
        assert_eq!(shell_word("my agent"), "\"my agent\"");
    }
}
