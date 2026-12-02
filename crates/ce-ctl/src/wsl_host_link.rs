// SPDX-License-Identifier: Apache-2.0
//! WSL2: the computer this agent runs on, at `10.0.2.2`.
//!
//! On QEMU the user network gives the guest the computer's loopback at
//! `10.0.2.2`; agents use it for AI apps on the computer, the desktop's
//! computer access and, in development, the local account service. On WSL2
//! the agent runs in a network namespace of its own (`deputyos-wsl-net`) and
//! Windows is not on the other side of it, so:
//!
//! - TCP to `10.0.2.2:<port>` leaves the namespace like any other traffic
//!   (through the agent's own egress firewall) and the distro's NAT table
//!   redirects it to [`serve`], listening on the namespace link's outer
//!   address.
//! - `deputyos-ce` on Windows keeps a few `wsl.exe -d <agent> -u root -- deputyctl
//!   wsl-host-link attach` processes waiting ([`attach`]: stdio to a Unix
//!   socket only root in this distro can open). [`serve`] hands each
//!   connection to one of them with `CONNECT <port>\n`; the desktop connects
//!   to Windows `127.0.0.1:<port>`, answers `OK\n` (or `ERR <reason>\n`), and
//!   the two are joined.
//!
//! No extra port, no administrator rights, and no firewall rule on Windows.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify};

/// The computer's address inside the agent's network, as on QEMU.
pub const HOST_ADDR: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// Where [`serve`] listens on the namespace link's outer address.
pub const RELAY_PORT: u16 = 7898;
/// The Unix socket [`attach`] connects to.
pub const SOCKET: &str = "/run/deputyos-wsl-host/link.sock";

/// How long a connection waits for the desktop to be attached.
const WAIT_FOR_DESKTOP: Duration = Duration::from_secs(10);

/// Desktop connections waiting for work.
#[derive(Default)]
struct Waiting {
    queue: Mutex<VecDeque<UnixStream>>,
    ready: Notify,
}

impl Waiting {
    async fn push(&self, stream: UnixStream) {
        self.queue.lock().await.push_back(stream);
        self.ready.notify_one();
    }

    async fn pop(&self, deadline: tokio::time::Instant) -> Option<UnixStream> {
        loop {
            let notified = self.ready.notified();
            if let Some(stream) = self.queue.lock().await.pop_front() {
                return Some(stream);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return None;
            }
        }
    }
}

/// `deputyctl wsl-host-link serve`: relay `10.0.2.2` connections from the
/// agent (only from `peer`, the namespace's inner address) to the desktop.
pub fn serve(listen: SocketAddr, peer: IpAddr, socket: &Path) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(serve_async(listen, peer, socket))
}

async fn serve_async(listen: SocketAddr, peer: IpAddr, socket: &Path) -> Result<()> {
    let _ = std::fs::remove_file(socket);
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let desktop =
        UnixListener::bind(socket).with_context(|| format!("binding {}", socket.display()))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    }
    let agent = TcpListener::bind(listen)
        .await
        .with_context(|| format!("listening on {listen}"))?;
    eprintln!(
        "wsl-host-link: {HOST_ADDR} for {peer} on {listen}, desktop at {}",
        socket.display()
    );

    let waiting = Arc::new(Waiting::default());
    let attached = waiting.clone();
    tokio::spawn(async move {
        loop {
            match desktop.accept().await {
                Ok((stream, _)) => attached.push(stream).await,
                Err(error) => {
                    eprintln!("wsl-host-link: desktop accept: {error}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });

    loop {
        let (tcp, from) = match agent.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                eprintln!("wsl-host-link: accept: {error}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        if from.ip() != peer {
            continue; // only this distro's agent
        }
        let port = match original_destination(&tcp) {
            Ok(dest) if *dest.ip() == HOST_ADDR => dest.port(),
            _ => continue,
        };
        let waiting = waiting.clone();
        tokio::spawn(async move {
            if let Err(error) = relay(tcp, port, &waiting).await {
                eprintln!("wsl-host-link: {HOST_ADDR}:{port}: {error:#}");
            }
        });
    }
}

/// Hand `tcp` to a waiting desktop connection, asking for `port`.
async fn relay(mut tcp: TcpStream, port: u16, waiting: &Waiting) -> Result<()> {
    let deadline = tokio::time::Instant::now() + WAIT_FOR_DESKTOP;
    loop {
        let Some(mut desktop) = waiting.pop(deadline).await else {
            bail!("the deputyOS app is not connected (is it running?)");
        };
        // A waiting desktop process may have gone away; try the next one.
        if desktop
            .write_all(format!("CONNECT {port}\n").as_bytes())
            .await
            .is_err()
        {
            continue;
        }
        let reply = match tokio::time::timeout_at(deadline, read_line(&mut desktop)).await {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None) | Err(_)) => continue,
            Err(_) => bail!("the deputyOS app did not answer"),
        };
        if reply != "OK" {
            bail!("{}", reply.strip_prefix("ERR ").unwrap_or(&reply));
        }
        tokio::io::copy_bidirectional(&mut tcp, &mut desktop).await?;
        return Ok(());
    }
}

/// One `\n`-terminated line, read a byte at a time so nothing after it is
/// consumed. `None` at end of stream.
async fn read_line(stream: &mut UnixStream) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        if stream.read(&mut byte).await? == 0 {
            return Ok(None);
        }
        if byte[0] == b'\n' {
            return Ok(Some(String::from_utf8_lossy(&line).trim().to_string()));
        }
        if line.len() >= 256 {
            return Err(std::io::Error::other("reply line too long"));
        }
        line.push(byte[0]);
    }
}

/// Where the agent was connecting before the NAT redirect.
fn original_destination(stream: &TcpStream) -> std::io::Result<SocketAddrV4> {
    socket2::SockRef::from(stream)
        .original_dst_v4()?
        .as_socket_ipv4()
        .ok_or_else(|| std::io::Error::other("not an IPv4 destination"))
}

/// `deputyctl wsl-host-link attach`: join this process's stdin and stdout
/// (a `wsl.exe` that `deputyos-ce` runs) to [`serve`]. Exits when the relay
/// closes the connection.
pub fn attach(socket: &Path) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let stream = UnixStream::connect(socket)
            .await
            .with_context(|| format!("connecting to {}", socket.display()))?;
        let (mut from_relay, mut to_relay) = stream.into_split();
        tokio::spawn(async move {
            let mut stdin = tokio::io::stdin();
            let _ = tokio::io::copy(&mut stdin, &mut to_relay).await;
            let _ = to_relay.shutdown().await;
        });
        let mut stdout = tokio::io::stdout();
        tokio::io::copy(&mut from_relay, &mut stdout).await?;
        stdout.flush().await?;
        anyhow::Ok(())
    })?;
    // stdin is read on a blocking thread that may never return; don't wait.
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_waiting_desktop_is_used_first_come_first_served() {
        let waiting = Waiting::default();
        let (a, _a) = UnixStream::pair().expect("test setup");
        let (b, _b) = UnixStream::pair().expect("test setup");
        let (a_addr, b_addr) = (
            format!("{:?}", a.local_addr().ok()),
            format!("{:?}", b.local_addr().ok()),
        );
        waiting.push(a).await;
        waiting.push(b).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        let first = waiting.pop(deadline).await.expect("test setup");
        assert_eq!(format!("{:?}", first.local_addr().ok()), a_addr);
        let second = waiting.pop(deadline).await.expect("test setup");
        assert_eq!(format!("{:?}", second.local_addr().ok()), b_addr);
    }

    #[tokio::test]
    async fn pop_waits_for_a_desktop_and_gives_up_at_the_deadline() {
        let waiting = Arc::new(Waiting::default());
        let deadline = tokio::time::Instant::now() + Duration::from_millis(50);
        assert!(waiting.pop(deadline).await.is_none());

        let later = waiting.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let (stream, other) = UnixStream::pair().expect("test setup");
            std::mem::forget(other);
            later.push(stream).await;
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        assert!(waiting.pop(deadline).await.is_some());
    }

    #[tokio::test]
    async fn relay_asks_for_the_port_and_joins_the_streams() {
        let waiting = Waiting::default();
        let (relay_side, mut desktop) = UnixStream::pair().expect("test setup");
        waiting.push(relay_side).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("test setup");
        let addr = listener.local_addr().expect("test setup");
        let client = tokio::spawn(async move {
            let mut agent = TcpStream::connect(addr).await.expect("test setup");
            agent.write_all(b"ping").await.expect("test setup");
            let mut reply = [0u8; 4];
            agent.read_exact(&mut reply).await.expect("test setup");
            reply
        });
        let (tcp, _) = listener.accept().await.expect("test setup");
        let relayed = tokio::spawn(async move { relay(tcp, 11434, &waiting).await });

        assert_eq!(
            read_line(&mut desktop)
                .await
                .expect("test setup")
                .as_deref(),
            Some("CONNECT 11434")
        );
        desktop.write_all(b"OK\n").await.expect("test setup");
        let mut request = [0u8; 4];
        desktop.read_exact(&mut request).await.expect("test setup");
        assert_eq!(&request, b"ping");
        desktop.write_all(b"pong").await.expect("test setup");
        assert_eq!(&client.await.expect("test setup"), b"pong");
        drop(desktop);
        relayed.await.expect("test setup").expect("test setup");
    }

    #[tokio::test]
    async fn relay_reports_a_refused_port() {
        let waiting = Waiting::default();
        let (relay_side, mut desktop) = UnixStream::pair().expect("test setup");
        waiting.push(relay_side).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("test setup");
        let addr = listener.local_addr().expect("test setup");
        let _client = TcpStream::connect(addr).await.expect("test setup");
        let (tcp, _) = listener.accept().await.expect("test setup");
        let relayed = tokio::spawn(async move { relay(tcp, 9, &waiting).await });
        assert_eq!(
            read_line(&mut desktop)
                .await
                .expect("test setup")
                .as_deref(),
            Some("CONNECT 9")
        );
        desktop
            .write_all(b"ERR nothing listens on 127.0.0.1:9\n")
            .await
            .expect("test setup");
        let error = relayed
            .await
            .expect("test setup")
            .expect_err("an error")
            .to_string();
        assert!(error.contains("nothing listens"), "{error}");
    }

    #[tokio::test]
    async fn relay_skips_a_desktop_connection_that_went_away() {
        let waiting = Waiting::default();
        let (dead, gone) = UnixStream::pair().expect("test setup");
        drop(gone);
        waiting.push(dead).await;
        let (alive, mut desktop) = UnixStream::pair().expect("test setup");
        waiting.push(alive).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("test setup");
        let addr = listener.local_addr().expect("test setup");
        let _client = TcpStream::connect(addr).await.expect("test setup");
        let (tcp, _) = listener.accept().await.expect("test setup");
        tokio::spawn(async move { relay(tcp, 1234, &waiting).await });
        assert_eq!(
            read_line(&mut desktop)
                .await
                .expect("test setup")
                .as_deref(),
            Some("CONNECT 1234")
        );
    }
}
