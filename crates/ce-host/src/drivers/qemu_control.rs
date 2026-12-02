// SPDX-License-Identifier: Apache-2.0
//! Minimal QMP and QEMU Guest Agent clients used by the Linux backend.
//!
//! Both protocols are newline-delimited JSON over per-instance Unix sockets.
//! What this computer may do through the guest agent is fixed here: write
//! the one-time sign-in grant to [`crate::grant::GUEST_LAUNCH_FILE`], and
//! run `deputyctl stats net --json`. No caller-supplied path or command
//! reaches the guest.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde_json::{json, Value};

const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct QmpClient {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl QmpClient {
    pub fn connect(path: &Path) -> Result<Self> {
        let writer = connect(path, "QMP")?;
        let reader = BufReader::new(writer.try_clone().context("cloning QMP socket")?);
        let mut client = Self { reader, writer };
        let greeting = client.read_value().context("reading QMP greeting")?;
        if greeting.get("QMP").is_none() {
            bail!("invalid QMP greeting: {greeting}");
        }
        client
            .execute_with_id("qmp_capabilities", None, "capabilities")
            .context("negotiating QMP capabilities")?;
        Ok(client)
    }

    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> Result<Value> {
        self.execute_with_id(command, arguments, command)
    }

    pub fn status(&mut self) -> Result<String> {
        let response = self.execute("query-status", None)?;
        response
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("query-status response omitted status: {response}"))
    }

    pub fn resume(&mut self) -> Result<()> {
        self.execute("cont", None)?;
        Ok(())
    }

    fn execute_with_id(
        &mut self,
        command: &str,
        arguments: Option<Value>,
        id: &str,
    ) -> Result<Value> {
        let mut request = json!({ "execute": command, "id": id });
        if let Some(arguments) = arguments {
            request["arguments"] = arguments;
        }
        write_json(&mut self.writer, &request)?;
        loop {
            let response = self.read_value()?;
            if response.get("id").and_then(Value::as_str) != Some(id) {
                // Asynchronous event; keep waiting for this command's reply.
                continue;
            }
            if let Some(error) = response.get("error") {
                bail!("QMP {command} failed: {error}");
            }
            return response
                .get("return")
                .cloned()
                .ok_or_else(|| anyhow!("QMP {command} response omitted return: {response}"));
        }
    }

    fn read_value(&mut self) -> Result<Value> {
        read_json_line(&mut self.reader)
    }
}

/// QGA exposes one byte stream per guest. Serialize CLI, GUI polling and
/// management requests so a health refresh cannot consume another reply.
/// The returned lock must be held for as long as the stream is used.
fn open_guest_channel(path: &Path) -> Result<(std::fs::File, UnixStream)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options
        .open(path.with_extension("lock"))
        .context("opening guest control lock")?;
    lock.lock().context("locking guest control channel")?;
    let mut stream = connect(path, "QEMU guest agent")?;
    // guest-sync-delimited flushes any stale partial response left by a
    // previous client and proves the channel is alive.
    qga_request(
        &mut stream,
        "guest-sync-delimited",
        Some(json!({ "id": 0x4450_5459_u64 })),
        "sync",
    )?;
    Ok((lock, stream))
}

/// Write the one-time sign-in grant into the guest, as root (the guest
/// agent runs as root). The path is fixed; only the grant's bytes vary.
pub fn write_launch_grant(path: &Path, grant: &crate::grant::LaunchGrant) -> Result<()> {
    let (_lock, mut stream) = open_guest_channel(path)?;
    let handle = qga_request(
        &mut stream,
        "guest-file-open",
        Some(json!({ "path": crate::grant::GUEST_LAUNCH_FILE, "mode": "w" })),
        "open",
    )?;
    let handle = handle
        .as_i64()
        .ok_or_else(|| anyhow!("guest-file-open returned no handle"))?;
    let bytes = grant.to_json();
    let written = qga_request(
        &mut stream,
        "guest-file-write",
        Some(json!({
            "handle": handle,
            "buf-b64": base64::engine::general_purpose::STANDARD.encode(&bytes),
        })),
        "write",
    );
    let closed = qga_request(
        &mut stream,
        "guest-file-close",
        Some(json!({ "handle": handle })),
        "close",
    );
    let count = written?.get("count").and_then(Value::as_u64).unwrap_or(0);
    closed?;
    if count != bytes.len() as u64 {
        bail!(
            "the agent accepted {count} of {} bytes of the sign-in grant",
            bytes.len()
        );
    }
    Ok(())
}

/// Run one `guest-exec` and wait for it; its stdout when it exits 0.
fn exec_captured(
    stream: &mut UnixStream,
    arguments: Value,
    timeout: Duration,
    what: &str,
) -> Result<Vec<u8>> {
    let response = qga_request(stream, "guest-exec", Some(arguments), "exec")?;
    let pid = response
        .get("pid")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow!("guest-exec response omitted pid: {response}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            bail!("timed out waiting for {what} guest execution");
        }
        let status = qga_request(
            stream,
            "guest-exec-status",
            Some(json!({ "pid": pid })),
            "status",
        )?;
        if !status
            .get("exited")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        let exitcode = status.get("exitcode").and_then(Value::as_i64).unwrap_or(-1);
        let stdout = decode_capture(status.get("out-data"))?;
        let stderr = decode_capture(status.get("err-data"))?;
        if exitcode != 0 {
            bail!(
                "{what} guest command exited {exitcode}: {}",
                String::from_utf8_lossy(&stderr).trim()
            );
        }
        return Ok(stdout);
    }
}

/// `deputyctl stats net --json` in the guest. `None` when the agent's
/// deputyOS programs predate it.
pub fn guest_net_usage(path: &Path) -> Result<Option<crate::netstat::Counters>> {
    let (_lock, mut stream) = open_guest_channel(path)?;
    let arguments = json!({
        "path": crate::netstat::NET_USAGE_ARGV[0],
        "arg": &crate::netstat::NET_USAGE_ARGV[1..],
        "capture-output": true
    });
    match exec_captured(&mut stream, arguments, Duration::from_secs(10), "deputyctl") {
        Ok(stdout) => Ok(serde_json::from_slice(&stdout).ok()),
        // An older deputyctl doesn't know `stats`: no counters, not an error.
        Err(error) if format!("{error:#}").contains("unrecognized subcommand") => Ok(None),
        Err(error) => Err(error),
    }
}

fn qga_request(
    stream: &mut UnixStream,
    command: &str,
    arguments: Option<Value>,
    id: &str,
) -> Result<Value> {
    let mut request = json!({ "execute": command, "id": id });
    if let Some(arguments) = arguments {
        request["arguments"] = arguments;
    }
    write_json(stream, &request)?;
    let mut reader = BufReader::new(stream.try_clone().context("cloning QGA socket")?);
    loop {
        let response = read_json_line(&mut reader)?;
        if response.get("id").and_then(Value::as_str) != Some(id) {
            continue;
        }
        if let Some(error) = response.get("error") {
            bail!("QEMU guest agent {command} failed: {error}");
        }
        return response
            .get("return")
            .cloned()
            .ok_or_else(|| anyhow!("QGA {command} response omitted return: {response}"));
    }
}

fn connect(path: &Path, label: &str) -> Result<UnixStream> {
    let stream = UnixStream::connect(path)
        .with_context(|| format!("connecting {label} {}", path.display()))?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .context("setting socket read timeout")?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .context("setting socket write timeout")?;
    Ok(stream)
}

fn write_json(stream: &mut UnixStream, value: &Value) -> Result<()> {
    serde_json::to_writer(&mut *stream, value).context("encoding JSON protocol request")?;
    stream
        .write_all(b"\n")
        .context("terminating JSON request")?;
    stream.flush().context("flushing JSON request")
}

fn read_json_line(reader: &mut BufReader<UnixStream>) -> Result<Value> {
    loop {
        let mut line = Vec::new();
        let count = reader
            .read_until(b'\n', &mut line)
            .context("reading JSON protocol response")?;
        if count == 0 {
            bail!("control socket closed before a response");
        }
        let mut trimmed = line.as_slice().trim_ascii();
        if let Some(without_delimiter) = trimmed.strip_prefix(&[0xff]) {
            trimmed = without_delimiter.trim_ascii();
        }
        if trimmed.is_empty() {
            continue;
        }
        return serde_json::from_slice(trimmed).with_context(|| {
            format!(
                "decoding JSON protocol response: {}",
                String::from_utf8_lossy(trimmed)
            )
        });
    }
}

fn decode_capture(value: Option<&Value>) -> Result<Vec<u8>> {
    let Some(encoded) = value.and_then(Value::as_str) else {
        return Ok(Vec::new());
    };
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .context("decoding QGA captured output")
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;

    fn read_request(reader: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request");
        serde_json::from_str(&line).expect("request JSON")
    }

    #[test]
    fn capture_decoder_handles_base64_and_missing_values() {
        let value = Value::String("eyJvayI6dHJ1ZX0=".to_string());
        assert_eq!(
            decode_capture(Some(&value)).expect("decode"),
            br#"{"ok":true}"#
        );
        assert!(decode_capture(None).expect("missing").is_empty());
    }

    #[test]
    fn qmp_negotiates_and_reads_running_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&socket).expect("bind");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .write_all(b"{\"QMP\":{\"version\":{},\"capabilities\":[]}}\n")
                .expect("greeting");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let capabilities = read_request(&mut reader);
            assert_eq!(capabilities["execute"], "qmp_capabilities");
            stream
                .write_all(b"{\"return\":{},\"id\":\"capabilities\"}\n")
                .expect("capabilities response");
            let status = read_request(&mut reader);
            assert_eq!(status["execute"], "query-status");
            stream
                .write_all(
                    b"{\"return\":{\"running\":true,\"status\":\"running\"},\"id\":\"query-status\"}\n",
                )
                .expect("status response");
        });

        let mut client = QmpClient::connect(&socket).expect("QMP client");
        assert_eq!(client.status().expect("status"), "running");
        server.join().expect("server");
    }

    /// A stand-in guest agent: answers sync, then each request in turn
    /// with `answers`, handing the requests it saw back.
    fn fake_qga(socket: &Path, answers: Vec<Value>) -> thread::JoinHandle<Vec<Value>> {
        let listener = UnixListener::bind(socket).expect("bind");
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let sync = read_request(&mut reader);
            assert_eq!(sync["execute"], "guest-sync-delimited");
            stream
                .write_all(b"\xff{\"return\":1146115161,\"id\":\"sync\"}\n")
                .expect("sync response");
            let mut seen = Vec::new();
            for answer in answers {
                let request = read_request(&mut reader);
                let id = request["id"].clone();
                seen.push(request);
                let mut response = json!({ "return": answer, "id": id });
                if answer.is_null() {
                    response = json!({ "error": { "desc": "no" }, "id": id });
                }
                serde_json::to_writer(&mut stream, &response).expect("response");
                stream.write_all(b"\n").expect("newline");
            }
            seen
        })
    }

    #[test]
    fn the_grant_is_written_only_to_its_fixed_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("qga.sock");
        let grant = crate::grant::LaunchGrant::mint().expect("grant");
        let len = grant.to_json().len();
        let server = fake_qga(
            &socket,
            vec![json!(7), json!({ "count": len, "eof": false }), json!({})],
        );
        write_launch_grant(&socket, &grant).expect("written");
        let seen = server.join().expect("server");
        assert_eq!(seen[0]["execute"], "guest-file-open");
        assert_eq!(
            seen[0]["arguments"]["path"],
            "/run/deputyos/desktop-launch.json"
        );
        assert_eq!(seen[0]["arguments"]["mode"], "w");
        assert_eq!(seen[1]["execute"], "guest-file-write");
        assert_eq!(seen[1]["arguments"]["handle"], 7);
        let written = base64::engine::general_purpose::STANDARD
            .decode(seen[1]["arguments"]["buf-b64"].as_str().expect("b64"))
            .expect("decode");
        let back: crate::grant::LaunchGrant = serde_json::from_slice(&written).expect("json");
        assert_eq!(back, grant);
        assert_eq!(seen[2]["execute"], "guest-file-close");
    }

    #[test]
    fn a_short_write_is_an_error_and_the_file_is_still_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("qga.sock");
        let grant = crate::grant::LaunchGrant::mint().expect("grant");
        let server = fake_qga(&socket, vec![json!(3), json!({ "count": 1 }), json!({})]);
        let error = write_launch_grant(&socket, &grant).expect_err("short");
        assert!(format!("{error:#}").contains("accepted 1 of"), "{error:#}");
        let seen = server.join().expect("server");
        assert_eq!(seen[2]["execute"], "guest-file-close");
    }

    #[test]
    fn net_usage_uses_a_fixed_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("qga.sock");
        let counters = br#"{"at_unix":5,"rx_bytes":10,"tx_bytes":20,"boot_id":"b"}"#;
        let server = fake_qga(
            &socket,
            vec![
                json!({ "pid": 9 }),
                json!({
                    "exited": true,
                    "exitcode": 0,
                    "out-data": base64::engine::general_purpose::STANDARD.encode(counters),
                }),
            ],
        );
        let got = guest_net_usage(&socket).expect("usage").expect("counters");
        assert_eq!(got.rx_bytes, 10);
        let seen = server.join().expect("server");
        assert_eq!(seen[0]["arguments"]["path"], "/usr/local/bin/deputyctl");
        assert_eq!(
            seen[0]["arguments"]["arg"],
            json!(["stats", "net", "--json"])
        );
    }
}
