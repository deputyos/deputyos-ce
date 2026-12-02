// SPDX-License-Identifier: Apache-2.0
//! The command tree. One file per noun; output is readable by default and
//! JSON with `--json` ([`output`]); exit codes are in [`exit`].

pub mod exit;
pub mod output;

mod agent;
mod ai;
mod chat;
mod completion;
mod doctor;
mod image;
mod version;

use std::ffi::OsString;
use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

use exit::{CliError, Exit};
use output::Output;

/// The name people type.
pub const NAME: &str = "deputyos-ce";

const ABOUT: &str = "deputyOS CE runs AI agents on your own computer, each in a small \
                     virtual machine of its own. Nothing here needs an account, and \
                     nothing is downloaded unless you give an address.";

const AFTER_HELP: &str = "Getting started:\n  \
    deputyos-ce doctor                          check this computer can run agents\n  \
    deputyos-ce image import <folder>           add an image you built or downloaded\n  \
    deputyos-ce agent create notes --profile zeroclaw\n  \
    deputyos-ce agent start notes\n  \
    deputyos-ce open notes                      its setup and chat page, signed in\n\n\
    Run `deputyos-ce <command> --help` for more about a command.\n\
    Add --json to any command for output a program can read.";

#[derive(Parser, Debug)]
#[command(
    name = "deputyos-ce",
    bin_name = "deputyos-ce",
    version,
    about = "deputyOS CE: run AI agents on your own computer.",
    long_about = ABOUT,
    after_help = AFTER_HELP,
    propagate_version = true,
    disable_help_subcommand = true,
    max_term_width = 100
)]
pub struct Cli {
    /// Print JSON instead of tables (also: DEPUTYOS_CE_OUTPUT=json).
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Add, list and remove the images agents are made from.
    #[command(display_order = 1)]
    Image(image::Args),
    /// Create, start, stop and delete your agents.
    #[command(display_order = 2)]
    Agent(agent::Args),
    /// Open an agent's setup and chat page in your browser, signed in.
    #[command(display_order = 3)]
    Open(agent::OpenArgs),
    /// Talk to an agent in this terminal.
    #[command(display_order = 4)]
    Chat(chat::Args),
    /// Choose the AI an agent uses: your own provider, or one on this computer.
    #[command(display_order = 5)]
    Ai(ai::Args),
    /// Check that this computer can run agents (--install sets it up).
    #[command(display_order = 6)]
    Doctor(doctor::Args),
    /// Set up tab completion for your shell.
    #[command(display_order = 7)]
    Completion(completion::Args),
    /// Show this program's version.
    #[command(display_order = 8)]
    Version,
    /// Relay a WSL2 agent's connections to this computer (started by
    /// `agent start` on Windows).
    #[command(hide = true)]
    WslHostLink {
        /// Attached processes kept waiting.
        #[arg(long, default_value_t = ce_host::wsl_host_link::IDLE)]
        idle: usize,
        /// The command that attaches to the agent's relay.
        #[arg(last = true, required = true)]
        attach: Vec<String>,
    },
}

/// What every command gets.
pub struct Runner {
    pub out: Output,
    ops: std::sync::OnceLock<ce_host::InstanceOps>,
}

impl Runner {
    pub fn new(out: Output) -> Self {
        Self {
            out,
            ops: std::sync::OnceLock::new(),
        }
    }

    pub fn ops(&self) -> &ce_host::InstanceOps {
        self.ops.get_or_init(ce_host::InstanceOps::new)
    }
}

/// The whole command tree (for completions).
pub fn command() -> clap::Command {
    Cli::command()
}

/// Run with this process's arguments; returns the exit code.
pub fn run() -> ExitCode {
    ExitCode::from(run_with(std::env::args_os().collect()))
}

/// Run with `args` (the first is the program name).
pub fn run_with(args: Vec<OsString>) -> u8 {
    let wants_json = args.iter().any(|a| a == "--json");
    let matches = match command().try_get_matches_from(&args) {
        Ok(matches) => matches,
        Err(error) => {
            use clap::error::ErrorKind;
            let code = match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                _ => Exit::Usage.code(),
            };
            if code != 0 && Output::from_flag(wants_json, false).json() {
                Output::new(true).error(Exit::Usage.name(), error.render().to_string().trim());
            } else {
                let _ = error.print();
            }
            return code;
        }
    };
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return Exit::Usage.code();
        }
    };
    let out = Output::from_flag(cli.json, false);
    let runner = Runner::new(out);
    let chatting = matches!(cli.cmd, Cmd::Chat(_));
    match dispatch(&runner, cli.cmd) {
        Ok(()) => 0,
        Err(error) => {
            let exit = exit::classify(&error);
            if exit == Exit::Interrupted || (chatting && chat::was_interrupted()) {
                return Exit::Interrupted.code();
            }
            let message = match error.downcast_ref::<CliError>() {
                Some(cli) => cli.message.clone(),
                None => format!("{error:#}"),
            };
            out.error(exit.name(), &message);
            exit.code()
        }
    }
}

fn dispatch(r: &Runner, cmd: Cmd) -> anyhow::Result<()> {
    match cmd {
        Cmd::Image(a) => image::run(r, a),
        Cmd::Agent(a) => agent::run(r, a),
        Cmd::Open(a) => agent::open(r, a),
        Cmd::Chat(a) => chat::run(r, a),
        Cmd::Ai(a) => ai::run(r, a),
        Cmd::Doctor(a) => doctor::run(r, a),
        Cmd::Completion(a) => completion::run(a),
        Cmd::Version => version::run(r),
        Cmd::WslHostLink { idle, attach } => ce_host::wsl_host_link::run(attach, idle),
    }
}

/// Read one line from standard input (a secret: nothing is echoed back).
pub(crate) fn read_stdin_line(prompt: &str) -> anyhow::Result<String> {
    use std::io::{BufRead, IsTerminal, Write};
    if std::io::stdin().is_terminal() {
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Ask before something that can't be undone, unless `--yes`.
pub(crate) fn confirm(yes: bool, question: &str) -> anyhow::Result<()> {
    use std::io::IsTerminal;
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return exit::fail(
            Exit::Usage,
            format!("{question} Add --yes to confirm when not typing at a terminal."),
        );
    }
    let answer = read_stdin_line(&format!("{question} [y/N] "))?;
    if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        exit::fail(Exit::General, "Nothing was changed.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_tree_is_valid() {
        command().debug_assert();
    }
}
