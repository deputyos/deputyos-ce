// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce ai set`: the AI an agent uses.

use anyhow::Result;
use ce_host::local_ai::{configure, Offer};
use clap::Subcommand;
use serde_json::json;

use super::exit::{fail, Exit};
use super::Runner;

const SET_HELP: &str = "The address is as the agent sees it. An AI engine running on this \
computer is at 10.0.2.2 from inside an agent:\n  \
    Ollama      http://10.0.2.2:11434/v1\n  \
    LM Studio   http://10.0.2.2:1234/v1\n  \
    llama.cpp   http://10.0.2.2:8080/v1\n  \
    mullama     http://10.0.2.2:<its port>/v1\n\
(the engine must listen on this computer's loopback, 127.0.0.1).\n\n\
Your own provider: its OpenAI-compatible address, and its key on standard input:\n  \
    deputyos-ce ai set notes --base-url https://api.example.com/v1 --model some-model --key-stdin\n\n\
Examples:\n  \
    deputyos-ce ai set notes --base-url http://10.0.2.2:11434/v1 --model llama3.2:3b";

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Point an agent at an OpenAI-compatible AI service.
    #[command(after_help = SET_HELP)]
    Set {
        /// The agent (its name or id). It must be running.
        agent: String,
        /// The service's OpenAI-compatible address, ending in /v1.
        #[arg(long, value_name = "URL")]
        base_url: String,
        /// The model to use.
        #[arg(long)]
        model: String,
        /// Read the service's key from standard input (never from the
        /// command line, where other programs could see it).
        #[arg(long)]
        key_stdin: bool,
        /// Which engine it is (ollama, lmstudio, llamacpp, mullama, vllm,
        /// custom). Guessed from the address when left out.
        #[arg(long)]
        engine: Option<String>,
        /// The name the agent shows for it.
        #[arg(long)]
        name: Option<String>,
    },
}

pub fn run(r: &Runner, args: Args) -> Result<()> {
    match args.command {
        Command::Set {
            agent,
            base_url,
            model,
            key_stdin,
            engine,
            name,
        } => {
            let key = if key_stdin {
                let key = super::read_stdin_line("Key: ")?.trim().to_string();
                if key.is_empty() {
                    return fail(Exit::Usage, "No key was given on standard input.");
                }
                Some(key)
            } else {
                None
            };
            let engine = engine.unwrap_or_else(|| Offer::engine_for(&base_url).to_string());
            let offer = Offer {
                name: name.unwrap_or_else(|| Offer::name_for(&engine)),
                engine,
                base_url: base_url.trim().trim_end_matches('/').to_string(),
                model,
                key,
            };
            if let Err(error) = offer.validate() {
                return fail(Exit::Usage, format!("{error:#}"));
            }
            let instance = r.ops().instance(&agent)?;
            let chat = r.ops().chat(&instance.id)?;
            r.out.note(&format!(
                "Setting up {} with {} ({})…",
                instance.name, offer.model, offer.base_url
            ));
            configure(&chat, &offer)?;
            r.out.done(
                &format!(
                    "{} now uses {} at {}. Talk to it: deputyos-ce chat {}",
                    instance.name, offer.model, offer.base_url, instance.name
                ),
                json!({
                    "name": instance.name,
                    "engine": offer.engine,
                    "base_url": offer.base_url,
                    "model": offer.model,
                    "key": offer.key.is_some(),
                }),
            )
        }
    }
}
