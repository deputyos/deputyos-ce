// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce image`: the images agents are made from.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use anyhow::Result;
use ce_host::library::{ImportOptions, ImportTrust};
use clap::Subcommand;
use serde_json::json;

use super::output::{bytes, table, when};
use super::Runner;

const IMPORT_HELP: &str = "Where from:\n  \
    a folder an image build made (it has a manifest.json), or that manifest.json\n  \
    a single image file (.qcow2, or .tar.gz for WSL2)\n  \
    an http(s):// address of either (the only time anything is downloaded)\n\n\
How it is checked:\n  \
    signed folder   --pubkey <key file or key> (or DEPUTYOS_CE_PUBKEY): the signature\n                  \
    must be from that key, and every image must match the sha256 it lists\n  \
    single file     --sha256 <hex> from whoever built it (or a .minisig beside it\n                  \
    and --pubkey)\n  \
    otherwise       --trust-unverified imports it anyway; a folder's own sha256s\n                  \
    are still checked, but nothing says who made it\n\n\
Examples:\n  \
    deputyos-ce image import build/release --pubkey ~/.config/deputyos-ce/images.pub\n  \
    deputyos-ce image import ce-qemu-x86_64-zeroclaw.qcow2 --sha256 9f2c…\n  \
    deputyos-ce image import build/release --trust-unverified";

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Add an image, after checking it.
    #[command(after_help = IMPORT_HELP)]
    Import {
        /// A folder, a manifest.json, an image file, or an http(s):// address.
        source: String,
        /// The sha256 the image must have (64 hexadecimal characters).
        #[arg(long, value_name = "HEX")]
        sha256: Option<String>,
        /// The public key signed images are checked with: a minisign .pub
        /// file, or the key itself. Also: DEPUTYOS_CE_PUBKEY.
        #[arg(long, value_name = "KEY")]
        pubkey: Option<String>,
        /// Import even though nothing says who made it.
        #[arg(long)]
        trust_unverified: bool,
        /// Only this kind of agent (hermes, openclaw, zeroclaw); for a single
        /// file whose name doesn't say, what kind it is.
        #[arg(long, value_name = "PROFILE")]
        profile: Option<String>,
        /// Import images for another kind of computer (qemu-x86_64,
        /// qemu-aarch64, wsl2) instead of this one.
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
    },
    /// The images you have.
    #[command(alias = "ls")]
    List,
    /// Remove an image (agents made from it keep their own copy).
    #[command(alias = "rm")]
    Remove {
        /// Its sha256, the start of it, or its image id.
        image: String,
        /// Don't ask first.
        #[arg(long, short)]
        yes: bool,
    },
}

pub fn run(r: &Runner, args: Args) -> Result<()> {
    match args.command {
        Command::Import {
            source,
            sha256,
            pubkey,
            trust_unverified,
            profile,
            target,
        } => {
            let pubkey = ce_host::config::trusted_key(pubkey.as_deref())?.map(|(key, _)| key);
            let options = ImportOptions {
                trust: ImportTrust {
                    pubkey,
                    sha256,
                    trust_unverified,
                },
                profile,
                target: target.unwrap_or_else(|| r.ops().target().to_string()),
            };
            let mut progress = Progress::new(!r.out.json());
            let report = r.ops().library().import(
                &source,
                &options,
                Some(&mut |done, total| progress.update(done, total)),
            )?;
            progress.finish();
            r.out.print_with(&report, |report| {
                let mut lines: Vec<String> = report
                    .images
                    .iter()
                    .map(|i| {
                        format!(
                            "{} {} image {} ({}, {}): {}",
                            if i.added { "Added" } else { "Already had" },
                            ce_host::profiles::display_name(&i.image.profile),
                            &i.image.sha256[..12],
                            i.image.target,
                            bytes(i.image.size_bytes),
                            trust_words(i.image.trust)
                        )
                    })
                    .collect();
                if !report.skipped.is_empty() {
                    lines.push(format!(
                        "Left out (not for this computer, or not asked for): {}",
                        report.skipped.join(", ")
                    ));
                }
                lines.join("\n")
            })
        }
        Command::List => {
            let images = r.ops().library().images()?;
            r.out.print_with(&images, |images| {
                if images.is_empty() {
                    return "No images yet. Add one with `deputyos-ce image import <folder>`."
                        .into();
                }
                table(
                    &["image", "kind", "for", "size", "checked", "added", "id"],
                    images
                        .iter()
                        .map(|i| {
                            vec![
                                i.sha256[..12].to_string(),
                                i.profile.clone(),
                                i.target.clone(),
                                bytes(i.size_bytes),
                                i.trust.as_str().to_string(),
                                when(i.added_at),
                                i.image_id.clone(),
                            ]
                        })
                        .collect(),
                )
            })
        }
        Command::Remove { image, yes } => {
            let library = r.ops().library();
            let found = library.select(&image)?;
            super::confirm(
                yes,
                &format!(
                    "Remove the {} image {}?",
                    found.profile,
                    &found.sha256[..12]
                ),
            )?;
            let removed = library.remove(&found.sha256)?;
            r.out.done(
                &format!("Removed image {}.", &removed.sha256[..12]),
                json!({ "sha256": removed.sha256 }),
            )
        }
    }
}

fn trust_words(trust: ce_host::Trust) -> &'static str {
    match trust {
        ce_host::Trust::Signed => "signature checked",
        ce_host::Trust::Sha256 => "sha256 checked",
        ce_host::Trust::Unverified => "unverified (imported with --trust-unverified)",
    }
}

/// `copying 45% (1.2 GB of 2.6 GB)` on a terminal, at most a few times a
/// second.
struct Progress {
    show: bool,
    last: Option<Instant>,
    shown: bool,
}

impl Progress {
    fn new(wanted: bool) -> Self {
        Self {
            show: wanted && std::io::stderr().is_terminal(),
            last: None,
            shown: false,
        }
    }

    fn update(&mut self, done: u64, total: Option<u64>) {
        if !self.show
            || self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        self.last = Some(Instant::now());
        self.shown = true;
        let text = match total {
            Some(total) if total > 0 => format!(
                "copying {}% ({} of {})",
                done.saturating_mul(100) / total,
                bytes(done),
                bytes(total)
            ),
            _ => format!("copying {}", bytes(done)),
        };
        let _ = write!(std::io::stderr(), "\r{text}\x1b[K");
    }

    fn finish(&self) {
        if self.shown {
            let _ = write!(std::io::stderr(), "\r\x1b[K");
        }
    }
}
