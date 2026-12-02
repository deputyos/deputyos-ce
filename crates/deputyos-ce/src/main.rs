// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce`: run AI agents on your own computer.

mod cli;

fn main() -> std::process::ExitCode {
    // Logging is opt-in (RUST_LOG); the commands print their own messages.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .try_init();
    cli::run()
}
