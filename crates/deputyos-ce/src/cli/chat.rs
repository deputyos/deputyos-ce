// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce chat`: a conversation with an agent in the terminal, its
//! reply appearing as it is written.
//!
//! Ctrl-C stops the reply being shown (the agent may still finish it; it
//! stays in the conversation) and, at the prompt, ends the chat. `/new`
//! starts a new conversation, `/attach <file>` adds a file to the next
//! message, `/exit` ends. Lines piped in are sent one by one.

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use anyhow::Result;

use super::exit::{fail, Exit};
use super::output::{BOLD, DIM, WARN};
use super::Runner;
use ce_host::agent_chat::{AgentChat, ChatError, Message};

#[derive(clap::Args, Debug)]
pub struct Args {
    /// The agent to talk to (its name or id). Optional when you have one.
    agent: Option<String>,
    /// Carry on in this conversation (its id).
    #[arg(long, value_name = "ID")]
    conversation: Option<String>,
}

/// Prompt state for the Ctrl-C handler.
const IDLE: u8 = 0;
const REPLYING: u8 = 1;
static STATE: AtomicU8 = AtomicU8::new(IDLE);
static CANCEL: AtomicBool = AtomicBool::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Whether the chat ended with Ctrl-C (exit code 130).
pub fn was_interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// The agent to talk to: the one named, or the only one here.
fn pick(r: &Runner, agent: Option<&str>) -> Result<ce_host::Instance> {
    if let Some(agent) = agent {
        return r.ops().instance(agent);
    }
    let all = r.ops().list()?;
    match all.as_slice() {
        [only] => Ok(only.clone()),
        [] => fail(
            Exit::NotFound,
            "No agents on this computer yet. Make one with `deputyos-ce agent create <name>`.",
        ),
        _ => fail(
            Exit::Usage,
            format!(
                "Which agent? Say `deputyos-ce chat <name>`. You have: {}",
                all.iter()
                    .map(|i| i.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
    }
}

fn chat_error(error: ChatError) -> anyhow::Error {
    anyhow::Error::new(error)
}

pub fn run(r: &Runner, args: Args) -> Result<()> {
    if r.out.json() {
        return fail(Exit::Usage, "A conversation can't be JSON.");
    }
    let agent = pick(r, args.agent.as_deref())?;
    interactive(r, &agent, args.conversation)
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("txt" | "log") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("html" | "htm") => "text/html",
        Some("mp3") => "audio/mpeg",
        Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

fn upload(chat: &AgentChat, path: &Path) -> Result<String> {
    let bytes =
        std::fs::read(path).map_err(|e| anyhow::anyhow!("can't read {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    chat.upload(&name, mime_for(path), &bytes)
        .map_err(chat_error)
}

fn install_ctrl_c() {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = ctrlc::set_handler(|| {
        if STATE.load(Ordering::SeqCst) == REPLYING {
            CANCEL.store(true, Ordering::SeqCst);
        } else {
            INTERRUPTED.store(true, Ordering::SeqCst);
            eprintln!();
            std::process::exit(i32::from(Exit::Interrupted.code()));
        }
    });
}

enum Event {
    Delta(String),
    Done(Result<(String, Message), ChatError>),
}

fn interactive(
    r: &Runner,
    agent: &ce_host::Instance,
    mut conversation: Option<String>,
) -> Result<()> {
    let chat = Arc::new(r.ops().chat(&agent.id)?);
    let name = agent.name.clone();
    // Say early when it can't chat yet.
    match chat.info() {
        Ok(info) if !info.ready => r.out.note(&format!(
            "{WARN}{name} has no AI connected yet{WARN:#}; it will say so until you choose one \
             (`deputyos-ce ai set {name} --base-url … --model …`, or its setup page: \
             `deputyos-ce open {name}`)."
        )),
        Ok(_) => {}
        Err(error) => return Err(chat_error(error)),
    }
    install_ctrl_c();
    let tty = std::io::stdin().is_terminal();
    if tty {
        r.out.note(&format!(
            "{DIM}Talking to {name}. /new starts over, /attach <file> adds a file, /exit ends. \
             Ctrl-C stops a reply.{DIM:#}"
        ));
    }
    let mut attachments: Vec<String> = Vec::new();
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if tty {
            anstream::print!("{BOLD}you › {BOLD:#}");
            let _ = std::io::stdout().flush();
        }
        let Some(line) = lines.next() else {
            if tty {
                println!();
            }
            return Ok(());
        };
        let line = line?;
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        match text
            .split_once(' ')
            .map_or((text, ""), |(a, b)| (a, b.trim()))
        {
            ("/exit" | "/quit", _) => return Ok(()),
            ("/new", _) => {
                conversation = None;
                attachments.clear();
                r.out.note("New conversation.");
                continue;
            }
            ("/attach", path) if !path.is_empty() => {
                match upload(&chat, Path::new(path)) {
                    Ok(id) => {
                        attachments.push(id);
                        r.out
                            .note(&format!("Attached {path}; it goes with your next message."));
                    }
                    Err(error) => r.out.error("attach", &format!("{error:#}")),
                }
                continue;
            }
            ("/help", _) | ("/attach", _) => {
                r.out.note("/new  start a new conversation\n/attach <file>  add a file to your next message\n/exit  end the chat");
                continue;
            }
            _ => {}
        }
        let (tx, rx) = mpsc::channel();
        let worker_chat = chat.clone();
        let worker_conversation = conversation.clone();
        let worker_text = text.to_string();
        let worker_attachments = std::mem::take(&mut attachments);
        CANCEL.store(false, Ordering::SeqCst);
        STATE.store(REPLYING, Ordering::SeqCst);
        std::thread::spawn(move || {
            let delta_tx = tx.clone();
            let result = worker_chat.ask_streaming(
                worker_conversation.as_deref(),
                &worker_text,
                &worker_attachments,
                &mut |piece| {
                    let _ = delta_tx.send(Event::Delta(piece.to_string()));
                },
            );
            let _ = tx.send(Event::Done(result));
        });
        anstream::print!("{BOLD}{name} › {BOLD:#}");
        let _ = std::io::stdout().flush();
        let mut shown = false;
        loop {
            if CANCEL.load(Ordering::SeqCst) {
                println!();
                r.out.note(&format!(
                    "{DIM}(stopped showing the reply; it stays in the conversation){DIM:#}"
                ));
                break;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Delta(piece)) => {
                    print!("{piece}");
                    let _ = std::io::stdout().flush();
                    shown = true;
                }
                Ok(Event::Done(Ok((id, reply)))) => {
                    conversation = Some(id);
                    if !shown {
                        if reply.role == "error" {
                            anstream::print!("{WARN}{}{WARN:#}", reply.text);
                        } else {
                            print!("{}", reply.text);
                        }
                    }
                    println!();
                    break;
                }
                Ok(Event::Done(Err(error))) => {
                    println!();
                    r.out.error("chat", &error.to_string());
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    println!();
                    break;
                }
            }
        }
        STATE.store(IDLE, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn files_get_a_type() {
        use std::path::Path;
        assert_eq!(super::mime_for(Path::new("a.PNG")), "image/png");
        assert_eq!(super::mime_for(Path::new("notes.md")), "text/markdown");
        assert_eq!(
            super::mime_for(Path::new("x.bin")),
            "application/octet-stream"
        );
    }
}
