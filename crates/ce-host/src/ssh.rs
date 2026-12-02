// SPDX-License-Identifier: Apache-2.0
//! SSH access to a local agent for advanced users.
//!
//! Each agent gets its own ed25519 key pair on this computer, kept next to
//! the agent's disk and never shared between agents. The agent's SSH server
//! is reachable only on this computer's loopback address (the QEMU driver
//! forwards a port to it). Putting the public key into the agent is left to
//! the image (deputyOS CE has no guest command for it yet).

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SshAccess {
    pub user: String,
    pub host: String,
    pub port: u16,
    pub key_path: PathBuf,
    pub known_hosts: PathBuf,
    /// Ready to paste into a terminal.
    pub command: String,
    /// The same, as separate arguments for launching `ssh` directly.
    pub args: Vec<String>,
}

impl SshAccess {
    pub fn new(user: String, port: u16, key_path: PathBuf, known_hosts: PathBuf) -> Self {
        let host = "127.0.0.1".to_string();
        let args = vec![
            "-i".to_string(),
            key_path.to_string_lossy().into_owned(),
            "-p".to_string(),
            port.to_string(),
            "-o".to_string(),
            "IdentitiesOnly=yes".to_string(),
            "-o".to_string(),
            format!("UserKnownHostsFile={}", known_hosts.to_string_lossy()),
            // Each agent has its own host key on its own port; trust it the
            // first time, then refuse a changed one.
            "-o".to_string(),
            "StrictHostKeyChecking=accept-new".to_string(),
            format!("{user}@{host}"),
        ];
        let command = std::iter::once("ssh".to_string())
            .chain(args.iter().map(|a| shell_quote(a)))
            .collect::<Vec<_>>()
            .join(" ");
        Self {
            user,
            host,
            port,
            key_path,
            known_hosts,
            command,
            args,
        }
    }
}

/// Quote for POSIX shells only when needed, so the usual command stays
/// readable.
fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=@:,+".contains(&b))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// Open the system terminal running `ssh` with these arguments.
pub fn open_in_terminal(access: &SshAccess) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let ssh: Vec<String> = std::iter::once("ssh".to_string())
            .chain(access.args.iter().cloned())
            .collect();
        // (program, arguments that come before the command)
        let mut candidates: Vec<(String, Vec<&str>)> = Vec::new();
        if let Ok(terminal) = std::env::var("TERMINAL") {
            if !terminal.trim().is_empty() && !terminal.contains(char::is_whitespace) {
                candidates.push((terminal, vec!["-e"]));
            }
        }
        for (program, prefix) in [
            ("x-terminal-emulator", vec!["-e"]),
            ("gnome-terminal", vec!["--"]),
            ("kgx", vec!["--"]),
            ("ptyxis", vec!["--"]),
            ("konsole", vec!["-e"]),
            ("xfce4-terminal", vec!["-x"]),
            ("tilix", vec!["-e"]),
            ("alacritty", vec!["-e"]),
            ("kitty", vec![]),
            ("foot", vec![]),
            ("wezterm", vec!["start", "--"]),
            ("xterm", vec!["-e"]),
        ] {
            candidates.push((program.to_string(), prefix));
        }
        for (program, prefix) in candidates {
            match Command::new(&program)
                .args(&prefix)
                .args(&ssh)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(_) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error).with_context(|| format!("starting {program}")),
            }
        }
        bail!("No terminal app was found. Copy the SSH command into your terminal instead.")
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = access;
        bail!("Copy the SSH command into your terminal.")
    }
}

/// Whether QEMU is forwarding this loopback port (agents started before SSH
/// access have no forward until they restart).
pub fn forward_is_open(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_secs(1),
    )
    .is_ok()
}

/// The agent's private key, created on first use with `ssh-keygen`.
pub fn ensure_key(agent_data_dir: &Path, agent_name: &str) -> Result<PathBuf> {
    let directory = agent_data_dir.join("ssh");
    let key = directory.join("id_ed25519");
    if key.is_file() && key.with_extension("pub").is_file() {
        return Ok(key);
    }
    std::fs::create_dir_all(&directory)
        .with_context(|| format!("creating {}", directory.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let comment: String = agent_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C"])
        .arg(format!("deputyos-ce-{comment}"))
        .arg("-f")
        .arg(&key)
        .status();
    match status {
        Ok(status) if status.success() => Ok(key),
        Ok(status) => bail!("ssh-keygen failed ({status})"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => bail!(
            "SSH needs OpenSSH on this computer. Install it (for example `sudo apt install openssh-client`) and try again."
        ),
        Err(error) => Err(error).context("running ssh-keygen"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_copyable_and_quotes_unusual_paths() {
        let access = SshAccess::new(
            "agent".into(),
            40222,
            PathBuf::from("/home/me/My Agents/ssh/id_ed25519"),
            PathBuf::from("/home/me/My Agents/ssh/known_hosts"),
        );
        assert_eq!(
            access.command,
            "ssh -i '/home/me/My Agents/ssh/id_ed25519' -p 40222 -o IdentitiesOnly=yes -o 'UserKnownHostsFile=/home/me/My Agents/ssh/known_hosts' -o StrictHostKeyChecking=accept-new agent@127.0.0.1"
        );
        assert_eq!(
            access.args.last().map(String::as_str),
            Some("agent@127.0.0.1")
        );
        assert_eq!(access.args.iter().filter(|a| *a == "-o").count(), 3);
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn keys_are_created_once_with_private_permissions() {
        if Command::new("ssh-keygen").arg("-?").output().is_err() {
            return; // ssh-keygen missing on this test host
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let key = ensure_key(dir.path(), "my agent").expect("key");
        let public = std::fs::read_to_string(key.with_extension("pub")).expect("pub");
        assert!(public.starts_with("ssh-ed25519 "));
        assert!(public.trim_end().ends_with("deputyos-ce-my-agent"));
        let again = ensure_key(dir.path(), "my agent").expect("key");
        assert_eq!(
            std::fs::read_to_string(again.with_extension("pub")).expect("pub"),
            public,
            "an existing key is reused"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(key.parent().expect("dir"))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
