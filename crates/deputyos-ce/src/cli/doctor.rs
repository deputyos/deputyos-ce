// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce doctor`: whether this computer can run agents, and what to
//! do about anything that's missing. `--install` sets up QEMU and KVM
//! access on Linux first.

use anyhow::Result;
use ce_host::doctor::State;
use serde_json::json;

use super::exit::{fail, Exit};
use super::output::{BAD, DIM, GOOD, WARN};
use super::Runner;

#[derive(clap::Args, Debug)]
pub struct Args {
    /// Install what's missing (Linux: QEMU, its tools and KVM access; asks
    /// for your password).
    #[arg(long)]
    install: bool,
}

pub fn run(r: &Runner, args: Args) -> Result<()> {
    let ops = r.ops();
    if args.install {
        r.out.note("Installing what agents need…");
        if let Some(note) = ce_host::host_setup::install_requirements()? {
            r.out.note(&note);
        }
    }
    let checks = ce_host::doctor::checks(ops.driver());
    let problems = checks.iter().filter(|c| c.state == State::Problem).count();
    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "target": ops.target(),
        "capabilities": ops.capabilities(),
        "checks": checks,
        "ok": problems == 0,
    });
    r.out.print_with(&report, |_| {
        let mut lines: Vec<String> = checks
            .iter()
            .map(|c| {
                let mark = match c.state {
                    State::Ok => format!("{GOOD}✓{GOOD:#}"),
                    State::Note => format!("{WARN}•{WARN:#}"),
                    State::Problem => format!("{BAD}✗{BAD:#}"),
                };
                let mut line = format!("{mark} {:<15} {}", c.name, c.detail);
                if let Some(fix) = &c.fix {
                    if c.state != State::Ok {
                        line.push_str(&format!("\n  {DIM}→ {fix}{DIM:#}"));
                    }
                }
                line
            })
            .collect();
        lines.push(String::new());
        lines.push(if problems == 0 {
            "This computer is ready to run agents.".into()
        } else {
            format!("{problems} thing(s) need attention before agents can run well.")
        });
        lines.join("\n")
    })?;
    if problems > 0 {
        return fail(
            Exit::Precondition,
            format!("{problems} check(s) found a problem."),
        );
    }
    Ok(())
}
