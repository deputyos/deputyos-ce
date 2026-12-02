// SPDX-License-Identifier: Apache-2.0
//! Reading files from a path, a `file://` address or an `http(s)://`
//! address.
//!
//! There is no default address anywhere in deputyOS CE: these functions
//! touch the network only when the caller passes an `http(s)://` address,
//! which always comes from the user.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

/// Upper bound for a manifest or signature. Real ones are a few KiB.
pub const MAX_SMALL_BYTES: u64 = 4 * 1024 * 1024;

/// How far a download has got: bytes so far, and the total when known.
pub type Progress<'a> = &'a mut dyn FnMut(u64, Option<u64>);

/// Whether `location` is an `http(s)://` address (the only kind that uses
/// the network).
pub fn is_remote(location: &str) -> bool {
    let lower = location.trim_start().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The local path of a `file://` address or a bare path.
pub fn local_path(location: &str) -> PathBuf {
    let Some(rest) = location.strip_prefix("file://") else {
        return PathBuf::from(location);
    };
    let rest = rest
        .strip_prefix("localhost")
        .filter(|r| r.starts_with('/'))
        .unwrap_or(rest);
    PathBuf::from(windows_drive_path(rest).unwrap_or(rest))
}

/// `file:///C:/images/x.qcow2` names `C:/images/x.qcow2` on Windows.
fn windows_drive_path(rest: &str) -> Option<&str> {
    if !cfg!(windows) {
        return None;
    }
    match rest.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => Some(&rest[1..]),
        _ => None,
    }
}

/// The absolute, symlink-free form of `path` (or `path` itself when it
/// cannot be resolved). On Windows this avoids the `\\?\` form where a
/// plain path means the same, so it reads normally, compares with drive
/// roots and keeps working in places that treat `?` specially.
pub fn absolute_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if cfg!(windows) {
        if let Some(plain) = resolved.to_str().and_then(without_verbatim_prefix) {
            return PathBuf::from(plain);
        }
    }
    resolved
}

/// `\\?\C:\x` as `C:\x` and `\\?\UNC\server\share\x` as
/// `\\server\share\x`, when short enough to need no prefix.
fn without_verbatim_prefix(path: &str) -> Option<String> {
    const MAX_PATH: usize = 260;
    let plain = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        let rest = path.strip_prefix(r"\\?\")?;
        match rest.as_bytes() {
            [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => rest.to_string(),
            [drive, b':'] if drive.is_ascii_alphabetic() => format!(r"{rest}\"),
            _ => return None,
        }
    };
    (plain.len() < MAX_PATH).then_some(plain)
}

fn agent(read_timeout: Option<Duration>) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .user_agent(concat!("deputyos-ce/", env!("CARGO_PKG_VERSION")));
    if let Some(timeout) = read_timeout {
        builder = builder.timeout(timeout);
    }
    builder.build()
}

fn get(url: &str, read_timeout: Option<Duration>) -> Result<ureq::Response> {
    agent(read_timeout)
        .get(url)
        .call()
        .map_err(|e| anyhow!("could not download {url}: {e}"))
}

/// Read a small file (a manifest or a signature), bounded in size and time.
/// `Ok(None)` when it does not exist (a missing local file, or HTTP 404), so
/// callers can treat an absent signature as "unsigned".
pub fn fetch_small(location: &str) -> Result<Option<Vec<u8>>> {
    let read_bounded = |reader: &mut dyn Read| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader
            .take(MAX_SMALL_BYTES + 1)
            .read_to_end(&mut bytes)
            .context("reading")?;
        if bytes.len() as u64 > MAX_SMALL_BYTES {
            bail!("{location} is larger than {MAX_SMALL_BYTES} bytes");
        }
        Ok(bytes)
    };
    if is_remote(location) {
        return match agent(Some(Duration::from_secs(30))).get(location).call() {
            Ok(response) => read_bounded(&mut response.into_reader()).map(Some),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(anyhow!("could not download {location}: {e}")),
        };
    }
    let path = local_path(location);
    match std::fs::File::open(&path) {
        Ok(mut file) => read_bounded(&mut file).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("opening {}", path.display())),
    }
}

/// Copy or download `location` into `dest`. Returns the sha256 of what was
/// written (hashed on the way, so big images are read once).
pub fn fetch_to(location: &str, dest: &Path) -> Result<String> {
    fetch_to_with_progress(location, dest, None)
}

/// [`fetch_to`], telling `progress` how far it has got: once at the start,
/// after each chunk, and once at the end. The total comes from the server's
/// Content-Length or the file's size.
pub fn fetch_to_with_progress(
    location: &str,
    dest: &Path,
    mut progress: Option<Progress<'_>>,
) -> Result<String> {
    let mut report = |done: u64, total: Option<u64>| {
        if let Some(progress) = progress.as_mut() {
            progress(done, total);
        }
    };
    let (mut reader, total): (Box<dyn Read>, Option<u64>) = if is_remote(location) {
        let response = get(location, None)?;
        let total = response
            .header("Content-Length")
            .and_then(|len| len.trim().parse::<u64>().ok());
        (Box::new(response.into_reader()), total)
    } else {
        let src = local_path(location);
        // Copying a file onto itself would truncate it first.
        if src.canonicalize().ok().is_some() && src.canonicalize().ok() == dest.canonicalize().ok()
        {
            let size = std::fs::metadata(&src).ok().map(|m| m.len());
            report(size.unwrap_or(0), size);
            return crate::verify::sha256_hex(&src);
        }
        let file =
            std::fs::File::open(&src).with_context(|| format!("opening {}", src.display()))?;
        let total = file.metadata().ok().map(|m| m.len());
        (Box::new(file), total)
    };
    let mut file =
        std::fs::File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut hasher = Sha256::new();
    report(0, total);
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {location}")),
        };
        file.write_all(&buffer[..n])
            .with_context(|| format!("writing {}", dest.display()))?;
        hasher.update(&buffer[..n]);
        done += n as u64;
        report(done, total);
    }
    file.flush()
        .with_context(|| format!("writing {}", dest.display()))?;
    Ok(crate::verify::hex(&hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_downloads_report_progress() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        std::fs::write(&src, vec![7u8; 1000]).expect("source");
        let mut seen = Vec::new();
        fetch_to_with_progress(
            &format!("file://{}", src.display()),
            &dir.path().join("copy.bin"),
            Some(&mut |done, total| seen.push((done, total))),
        )
        .expect("copy");
        assert_eq!(seen, [(0, Some(1000)), (1000, Some(1000))]);

        // A small HTTP server on loopback: one response with a length.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let body = vec![1u8; 600 * 1024];
        let served = body.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served.len()
            )
            .expect("head");
            stream.write_all(&served).expect("body");
        });
        let dest = dir.path().join("download.bin");
        let mut seen = Vec::new();
        fetch_to_with_progress(
            &format!("http://127.0.0.1:{port}/image"),
            &dest,
            Some(&mut |done, total| seen.push((done, total))),
        )
        .expect("download");
        server.join().expect("server");
        assert_eq!(std::fs::read(&dest).expect("written"), body);
        assert_eq!(seen.first(), Some(&(0, Some(body.len() as u64))));
        assert_eq!(
            seen.last(),
            Some(&(body.len() as u64, Some(body.len() as u64)))
        );
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");

        let sha = fetch_to(src.to_str().expect("utf8"), &dir.path().join("plain.bin"))
            .expect("plain copy");
        assert_eq!(sha, crate::sha256_hex(&src).expect("sha"));
        // Onto itself: left alone, not truncated.
        fetch_to(src.to_str().expect("utf8"), &src).expect("self copy");
        assert_eq!(std::fs::read(&src).expect("src").len(), 1000);
    }

    #[test]
    fn small_files_missing_are_none_and_big_ones_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            fetch_small(dir.path().join("nope").to_str().expect("utf8")).expect("missing"),
            None
        );
        let big = dir.path().join("big");
        std::fs::write(&big, vec![0u8; (MAX_SMALL_BYTES + 1) as usize]).expect("big");
        assert!(fetch_small(big.to_str().expect("utf8")).is_err());
        let small = dir.path().join("small");
        std::fs::write(&small, b"hi").expect("small");
        assert_eq!(
            fetch_small(&format!("file://{}", small.display())).expect("small"),
            Some(b"hi".to_vec())
        );
    }

    #[test]
    fn file_addresses_and_windows_paths_read_as_plain_paths() {
        assert_eq!(local_path("/tmp/m.json"), PathBuf::from("/tmp/m.json"));
        assert_eq!(
            local_path("file:///tmp/m.json"),
            PathBuf::from("/tmp/m.json")
        );
        assert_eq!(
            local_path("file://localhost/tmp/m.json"),
            PathBuf::from("/tmp/m.json")
        );
        let drive = local_path("file:///C:/images/m.json");
        if cfg!(windows) {
            assert_eq!(drive, PathBuf::from("C:/images/m.json"));
        } else {
            assert_eq!(drive, PathBuf::from("/C:/images/m.json"));
        }
        assert_eq!(
            without_verbatim_prefix(r"\\?\C:\Users\me\x.qcow2").as_deref(),
            Some(r"C:\Users\me\x.qcow2")
        );
        assert_eq!(without_verbatim_prefix(r"\\?\D:").as_deref(), Some(r"D:\"));
        assert_eq!(
            without_verbatim_prefix(r"\\?\UNC\server\share\x").as_deref(),
            Some(r"\\server\share\x")
        );
        assert_eq!(without_verbatim_prefix(r"\\?\Volume{abc}\x"), None);
        assert_eq!(without_verbatim_prefix(r"C:\x"), None);
        let long = format!(r"\\?\C:\{}", "a".repeat(300));
        assert_eq!(without_verbatim_prefix(&long), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let resolved = absolute_path(dir.path());
        assert!(resolved.is_absolute());
        assert!(!resolved.to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn only_http_addresses_are_remote() {
        assert!(is_remote("https://example.test/m.json"));
        assert!(is_remote("HTTP://example.test/m.json"));
        assert!(!is_remote("file:///tmp/m.json"));
        assert!(!is_remote("/tmp/m.json"));
        assert!(!is_remote("build/release"));
    }
}
