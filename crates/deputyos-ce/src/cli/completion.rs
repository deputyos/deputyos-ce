// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce completion <shell>`: tab completion for your shell.

use anyhow::Result;
use clap_complete::Shell;

const AFTER: &str = "To turn it on:\n  \
    bash:        deputyos-ce completion bash > ~/.local/share/bash-completion/completions/deputyos-ce\n  \
    zsh:         deputyos-ce completion zsh > \"${fpath[1]}/_deputyos-ce\"\n  \
    fish:        deputyos-ce completion fish > ~/.config/fish/completions/deputyos-ce.fish\n  \
    PowerShell:  deputyos-ce completion powershell | Out-String | Invoke-Expression\n               \
    (add that line to $PROFILE to keep it)";

#[derive(clap::Args, Debug)]
#[command(after_help = AFTER)]
pub struct Args {
    /// bash, zsh, fish, powershell or elvish.
    shell: Shell,
}

pub fn run(args: Args) -> Result<()> {
    use std::io::Write;
    let mut command = super::command();
    let mut buffer = Vec::new();
    clap_complete::generate(args.shell, &mut command, super::NAME, &mut buffer);
    std::io::stdout().write_all(&buffer)?;
    Ok(())
}
