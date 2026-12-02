// SPDX-License-Identifier: Apache-2.0
//! The computer at `10.0.2.2` for WSL2 agents (`deputyos-ce
//! wsl-host-link`).
//!
//! On QEMU the user network gives agents this computer's loopback at
//! `10.0.2.2`. A WSL2 agent runs in a network namespace of its own, so its
//! connections to `10.0.2.2` go to a relay in the distro
//! (`deputyctl wsl-host-link serve`). This side keeps a few
//! `wsl.exe -d <agent> -u root -- deputyctl wsl-host-link attach` processes
//! waiting on it. The relay asks one of them for a port (`CONNECT <port>`);
//! this side connects to `127.0.0.1:<port>` (or `[::1]`) here, answers `OK`
//! or `ERR <reason>`, and joins the two. Each attached process carries one
//! connection; a new one takes its place as soon as it is used.
//!
//! Started by the Windows driver with the agent and stopped with it. It
//! also exits by itself once the distro stops taking attachments.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

/// Attached processes kept waiting for a connection.
pub const IDLE: usize = 2;
/// Give up once no attachment has worked for this long (the distro stopped).
const GIVE_UP_AFTER: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The `wsl.exe` command line that attaches to `distro`'s relay.
pub fn attach_argv(distro: &str) -> Vec<String> {
    [
        "wsl",
        "-d",
        distro,
        "-u",
        "root",
        "--",
        "/usr/local/bin/deputyctl",
        "wsl-host-link",
        "attach",
    ]
    .map(str::to_string)
    .to_vec()
}

/// What a `CONNECT` line asks for.
pub fn parse_connect(line: &str) -> Option<u16> {
    line.trim()
        .strip_prefix("CONNECT ")?
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
}

/// Run until the distro stops taking attachments. `attach` is the command
/// line of one attached process ([`attach_argv`], or something else that
/// speaks the same protocol on stdio).
pub fn run(attach: Vec<String>, idle: usize) -> Result<()> {
    if attach.is_empty() {
        bail!("no attach command");
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_async(Arc::new(attach), idle.max(1)))
}

struct Health {
    last_ok: Mutex<Instant>,
}

async fn run_async(attach: Arc<Vec<String>>, idle: usize) -> Result<()> {
    let health = Arc::new(Health {
        last_ok: Mutex::new(Instant::now()),
    });
    let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    for _ in 0..idle {
        tokio::spawn(slot(attach.clone(), health.clone(), done_tx.clone()));
    }
    // Every slot reports when it gave up; the process ends with the last.
    let mut finished = 0;
    while done_rx.recv().await.is_some() {
        finished += 1;
        if finished >= idle {
            break;
        }
    }
    Ok(())
}

type Done = tokio::sync::mpsc::UnboundedSender<()>;

/// One waiting attachment at a time: wait for its `CONNECT`, start the next
/// waiting one, then serve the connection. (Boxed: it spawns itself.)
fn slot(
    attach: Arc<Vec<String>>,
    health: Arc<Health>,
    done: Done,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(slot_loop(attach, health, done))
}

async fn slot_loop(attach: Arc<Vec<String>>, health: Arc<Health>, done: Done) {
    let mut backoff = Duration::from_millis(500);
    loop {
        match wait_for_connect(&attach).await {
            Ok((child, stdin, stdout, port)) => {
                *health.last_ok.lock().await = Instant::now();
                // This slot's process is now busy: start the next waiting one.
                tokio::spawn(slot(attach.clone(), health.clone(), done.clone()));
                serve(child, stdin, stdout, port).await;
                return;
            }
            Err(error) => {
                tracing::debug!(%error, "attachment ended before a connection");
                if health.last_ok.lock().await.elapsed() > GIVE_UP_AFTER {
                    let _ = done.send(());
                    return;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(10));
            }
        }
    }
}

async fn wait_for_connect(
    attach: &[String],
) -> Result<(Child, ChildStdin, BufReader<ChildStdout>, u16)> {
    let mut command = Command::new(&attach[0]);
    command
        .args(&attach[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command
        .spawn()
        .with_context(|| format!("running {}", attach[0]))?;
    let stdin = child.stdin.take().context("no stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().context("no stdout")?);
    let mut line = String::new();
    // Waits as long as the relay has nothing for it.
    if stdout.read_line(&mut line).await? == 0 {
        bail!("the attachment closed");
    }
    // The process stayed up long enough to be asked: the distro is there.
    let port = parse_connect(&line).with_context(|| format!("unexpected {line:?}"))?;
    Ok((child, stdin, stdout, port))
}

async fn connect_here(port: u16) -> std::io::Result<TcpStream> {
    let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(v4)).await {
        Ok(Ok(stream)) => Ok(stream),
        // Some apps listen on [::1] only ("localhost").
        _ => tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(v6))
            .await
            .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())),
    }
}

async fn serve(
    mut child: Child,
    mut stdin: ChildStdin,
    mut stdout: BufReader<ChildStdout>,
    port: u16,
) {
    let tcp = match connect_here(port).await {
        Ok(tcp) => tcp,
        Err(error) => {
            let _ = stdin
                .write_all(
                    format!("ERR nothing answers on this computer's port {port}: {error}\n")
                        .as_bytes(),
                )
                .await;
            let _ = stdin.shutdown().await;
            let _ = child.wait().await;
            return;
        }
    };
    if stdin.write_all(b"OK\n").await.is_err() || stdin.flush().await.is_err() {
        let _ = child.kill().await;
        return;
    }
    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let to_agent = async {
        let _ = tokio::io::copy(&mut stdout, &mut tcp_write).await;
        let _ = tcp_write.shutdown().await;
    };
    let from_agent = async {
        let _ = tokio::io::copy(&mut tcp_read, &mut stdin).await;
        let _ = stdin.shutdown().await;
        drop(stdin);
    };
    tokio::join!(to_agent, from_agent);
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_runs_deputyctl_as_root_in_the_distro() {
        assert_eq!(
            attach_argv("deputyos-abc"),
            vec![
                "wsl",
                "-d",
                "deputyos-abc",
                "-u",
                "root",
                "--",
                "/usr/local/bin/deputyctl",
                "wsl-host-link",
                "attach",
            ]
        );
    }

    #[test]
    fn connect_lines_name_a_port() {
        assert_eq!(parse_connect("CONNECT 11434\n"), Some(11434));
        assert_eq!(parse_connect("CONNECT 0"), None);
        assert_eq!(parse_connect("CONNECT 70000"), None);
        assert_eq!(parse_connect("HELLO"), None);
    }

    /// A stand-in for `wsl.exe … attach`: asks for `port`, prints the
    /// answer to `answer`, then echoes what it gets back.
    #[cfg(unix)]
    fn fake_attach(port: u16, answer: &std::path::Path) -> Vec<String> {
        vec![
            "sh".into(),
            "-c".into(),
            format!(
                "printf 'CONNECT {port}\\n'; IFS= read -r reply; printf '%s\\n' \"$reply\" > '{}'; \
                 [ \"$reply\" = OK ] && {{ printf 'ping'; head -c 4; }}",
                answer.display()
            ),
        ]
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_connection_is_joined_to_this_computers_port() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test setup");
        let port = listener.local_addr().expect("test setup").port();
        let dir = tempfile::tempdir().expect("test setup");
        let answer = dir.path().join("answer");
        let (child, stdin, stdout, asked) = wait_for_connect(&fake_attach(port, &answer))
            .await
            .expect("test setup");
        assert_eq!(asked, port);
        let served = tokio::spawn(serve(child, stdin, stdout, port));
        let (mut app, _) = listener.accept().await.expect("test setup");
        let mut got = [0u8; 4];
        app.read_exact(&mut got).await.expect("test setup");
        assert_eq!(&got, b"ping");
        app.write_all(b"pong").await.expect("test setup");
        drop(app);
        served.await.expect("test setup");
        assert_eq!(
            std::fs::read_to_string(&answer).expect("test setup"),
            "OK\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_closed_port_is_reported_to_the_relay() {
        // tcpmux: nothing listens there (a freed ephemeral port could be
        // taken by a test running alongside).
        let port = 1;
        let dir = tempfile::tempdir().expect("test setup");
        let answer = dir.path().join("answer");
        let (child, stdin, stdout, asked) = wait_for_connect(&fake_attach(port, &answer))
            .await
            .expect("test setup");
        serve(child, stdin, stdout, asked).await;
        let reply = std::fs::read_to_string(&answer).expect("test setup");
        assert!(reply.starts_with("ERR nothing answers"), "{reply}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_attachment_that_ends_early_is_an_error() {
        let error = wait_for_connect(&["true".to_string()])
            .await
            .expect_err("an error");
        assert!(error.to_string().contains("closed"), "{error}");
    }
}
