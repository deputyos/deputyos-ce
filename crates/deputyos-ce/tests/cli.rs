// SPDX-License-Identifier: Apache-2.0
//! The `deputyos-ce` program, run as a program: its commands, exit codes,
//! JSON, image import and trust, and that it never reaches the network
//! unless given an address.

use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::prelude::*;
use sha2::{Digest, Sha256};

/// A data folder of its own and a clean environment for one test.
struct Ce {
    dir: tempfile::TempDir,
}

impl Ce {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("tempdir"),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("deputyos-ce").expect("binary");
        for var in [
            "DEPUTYOS_CE_PUBKEY",
            "DEPUTYOS_CE_OUTPUT",
            "DEPUTYOS_CE_QEMU_DIR",
            "RUST_LOG",
        ] {
            cmd.env_remove(var);
        }
        cmd.env("DEPUTYOS_CE_DATA_DIR", self.path().join("data"))
            .env("DEPUTYOS_CE_RUNTIME_DIR", self.path().join("run"))
            .env("DEPUTYOS_CE_CONFIG", self.path().join("config.toml"))
            .env("DEPUTYOS_CE_NO_BROWSER", "1")
            .env("NO_COLOR", "1");
        cmd
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.cmd().args(args).output().expect("run")
    }

    /// Run and parse stdout as JSON.
    fn json(&self, args: &[&str]) -> (i32, serde_json::Value) {
        let out = self.run(args);
        let code = out.status.code().unwrap_or(-1);
        let text = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!(
                "{args:?} did not print JSON ({e}): {text}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (code, value)
    }
}

fn code(out: &std::process::Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn host_target() -> &'static str {
    if cfg!(windows) {
        "wsl2"
    } else if std::env::consts::ARCH == "aarch64" {
        "qemu-aarch64"
    } else {
        "qemu-x86_64"
    }
}

/// An image build's output folder, signed with a throwaway key: a
/// `manifest.json` (+ `.minisig`) listing one image for this computer and
/// one for another, each signed too. Returns (folder, public key file).
fn signed_release(root: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(root).expect("root");
    let keypair = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
    let pubkey = root.join("images.pub");
    std::fs::write(&pubkey, keypair.pk.to_box().expect("pk").to_string()).expect("pk");
    let sign = |path: &Path| {
        let signature = minisign::sign(
            Some(&keypair.pk),
            &keypair.sk,
            std::fs::File::open(path).expect("open"),
            None,
            None,
        )
        .expect("sign");
        let mut sig = path.as_os_str().to_owned();
        sig.push(".minisig");
        std::fs::write(sig, signature.to_string()).expect("sig");
    };
    let folder = root.join("release");
    std::fs::create_dir_all(&folder).expect("folder");
    let other = if host_target() == "qemu-x86_64" {
        "qemu-aarch64"
    } else {
        "qemu-x86_64"
    };
    let mut images = Vec::new();
    for (target, bytes) in [
        (host_target(), &b"this computer's image"[..]),
        (other, b"other"),
    ] {
        let ext = if target == "wsl2" { "tar.gz" } else { "qcow2" };
        let filename = format!("ce-{target}-zeroclaw.{ext}");
        let path = folder.join(&filename);
        std::fs::write(&path, bytes).expect("image");
        sign(&path);
        images.push(serde_json::json!({
            "image_id": "20261202-fixture",
            "built_at": "2026-12-02T00:00:00Z",
            "target": target,
            "profile": "zeroclaw",
            "filename": filename,
            "format": ext,
            "size_bytes": bytes.len(),
            "sha256": sha256(bytes),
            "minisig_url": format!("{filename}.minisig"),
            "url": filename,
        }));
    }
    let manifest = folder.join("manifest.json");
    std::fs::write(
        &manifest,
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 2,
            "channel": "local",
            "generated_at": "2026-12-02T00:00:00Z",
            "images": images,
        }))
        .expect("json"),
    )
    .expect("manifest");
    sign(&manifest);
    (folder, pubkey)
}

/// The commands `--help` lists, in order.
fn listed_commands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| l.trim() != "Commands:")
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect()
}

#[test]
fn help_lists_exactly_the_commands() {
    let ce = Ce::new();
    let golden: [(&[&str], &[&str]); 4] = [
        (
            &["--help"],
            &[
                "image",
                "agent",
                "open",
                "chat",
                "ai",
                "doctor",
                "completion",
                "version",
            ],
        ),
        (&["image", "--help"], &["import", "list", "remove"]),
        (
            &["agent", "--help"],
            &["create", "start", "stop", "delete", "list", "status"],
        ),
        (&["ai", "--help"], &["set"]),
    ];
    for (args, expected) in golden {
        let out = ce.run(args);
        assert_eq!(code(&out), 0, "{args:?}");
        let help = String::from_utf8_lossy(&out.stdout);
        assert_eq!(listed_commands(&help), expected, "{args:?}:\n{help}");
        assert!(!help.contains("wsl-host-link"), "hidden: {help}");
    }
    let top = String::from_utf8_lossy(&ce.run(&["--help"]).stdout).to_string();
    assert!(top.contains("deputyOS CE"), "{top}");
    // No command at all is a usage error that shows the help.
    assert_eq!(code(&ce.run(&[])), 2);
    assert_eq!(code(&ce.run(&["frobnicate"])), 2);
    let version = String::from_utf8_lossy(&ce.run(&["version"]).stdout).to_string();
    assert!(
        version.starts_with("deputyOS CE (deputyos-ce) "),
        "{version}"
    );
    let completion = ce.run(&["completion", "bash"]);
    assert_eq!(code(&completion), 0);
    assert!(String::from_utf8_lossy(&completion.stdout).contains("deputyos-ce"));
}

#[test]
fn a_signed_folder_imports_with_its_key_and_only_with_it() {
    let ce = Ce::new();
    let (folder, pubkey) = signed_release(ce.path());
    let folder = folder.to_str().expect("utf8");

    // Signed, but no key given: say what to do (usage).
    let out = ce.run(&["image", "import", folder]);
    assert_eq!(code(&out), 2, "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--pubkey"));

    // Someone else's key: verification.
    let (_, other_key) = signed_release(&ce.path().join("other"));
    let out = ce.run(&[
        "image",
        "import",
        folder,
        "--pubkey",
        other_key.to_str().expect("utf8"),
    ]);
    assert_eq!(code(&out), 7, "{}", String::from_utf8_lossy(&out.stderr));

    let (status, report) = ce.json(&[
        "image",
        "import",
        folder,
        "--pubkey",
        pubkey.to_str().expect("utf8"),
        "--json",
    ]);
    assert_eq!(status, 0, "{report}");
    let images = report["images"].as_array().expect("images");
    assert_eq!(images.len(), 1, "only this computer's image: {report}");
    assert_eq!(images[0]["trust"], "signed");
    assert_eq!(images[0]["target"], host_target());
    assert_eq!(images[0]["added"], true);
    assert_eq!(report["skipped"].as_array().expect("skipped").len(), 1);

    // The key from the environment works too; it is already there.
    let out = ce
        .cmd()
        .args(["image", "import", folder, "--json"])
        .env("DEPUTYOS_CE_PUBKEY", &pubkey)
        .output()
        .expect("run");
    assert_eq!(code(&out), 0);
    let again: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(again["images"][0]["added"], false);

    let (status, list) = ce.json(&["image", "list", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(list.as_array().expect("list").len(), 1);
    assert_eq!(list[0]["profile"], "zeroclaw");

    // A changed image is refused (in a library that doesn't have it yet).
    let ce = Ce::new();
    let changed = ce.path().join("changed");
    let (changed_folder, changed_key) = signed_release(&changed);
    let image = std::fs::read_dir(&changed_folder)
        .expect("dir")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.to_string_lossy().contains(host_target())
                && !p.to_string_lossy().ends_with(".minisig")
        })
        .expect("image");
    std::fs::write(&image, b"tampered").expect("tamper");
    let out = ce.run(&[
        "image",
        "import",
        changed_folder.to_str().expect("utf8"),
        "--pubkey",
        changed_key.to_str().expect("utf8"),
    ]);
    assert_eq!(code(&out), 7, "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("sha256 mismatch"));
}

#[test]
fn a_bare_image_needs_its_sha256_and_a_wrong_one_is_refused() {
    let ce = Ce::new();
    let file = ce.path().join(format!("ce-{}-hermes.qcow2", host_target()));
    std::fs::write(&file, b"a bare image").expect("image");
    let path = file.to_str().expect("utf8");

    assert_eq!(code(&ce.run(&["image", "import", path])), 2);
    let wrong = "0".repeat(64);
    let out = ce.run(&["image", "import", path, "--sha256", &wrong]);
    assert_eq!(code(&out), 7, "{}", String::from_utf8_lossy(&out.stderr));
    let (_, list) = ce.json(&["image", "list", "--json"]);
    assert!(list.as_array().expect("list").is_empty(), "nothing added");

    let (status, report) = ce.json(&[
        "image",
        "import",
        path,
        "--sha256",
        &sha256(b"a bare image"),
        "--json",
    ]);
    assert_eq!(status, 0, "{report}");
    assert_eq!(report["images"][0]["trust"], "sha256");
    assert_eq!(report["images"][0]["profile"], "hermes");

    // Removing it, by the start of its sha256.
    let short = &sha256(b"a bare image")[..12];
    assert_eq!(code(&ce.run(&["image", "remove", short])), 2, "needs --yes");
    let (status, removed) = ce.json(&["image", "remove", short, "--yes", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(removed["ok"], true);
    assert_eq!(code(&ce.run(&["image", "remove", short, "--yes"])), 4);

    // --trust-unverified takes it as it is.
    let (status, report) = ce.json(&["image", "import", path, "--trust-unverified", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(report["images"][0]["trust"], "unverified");
}

#[test]
fn unknown_agents_are_not_found_and_errors_are_json_with_json() {
    let ce = Ce::new();
    for args in [
        &["agent", "status", "nobody"][..],
        &["agent", "start", "nobody"],
        &["agent", "stop", "nobody"],
        &["agent", "delete", "nobody", "--yes"],
        &["open", "nobody"],
        &["chat", "nobody"],
        &[
            "ai",
            "set",
            "nobody",
            "--base-url",
            "http://10.0.2.2:11434/v1",
            "--model",
            "m",
        ],
    ] {
        let out = ce.run(args);
        assert_eq!(
            code(&out),
            4,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = ce.run(&["agent", "status", "nobody", "--json"]);
    let error: serde_json::Value =
        serde_json::from_slice(&out.stderr).expect("JSON error on stderr");
    assert_eq!(error["error"]["code"], "not_found");

    // A bad address is a usage error before any agent is looked up.
    let out = ce.run(&[
        "ai",
        "set",
        "nobody",
        "--base-url",
        "file:///x",
        "--model",
        "m",
    ]);
    assert_eq!(code(&out), 2);
    // Nothing to make an agent from yet.
    let out = ce.run(&["agent", "create", "notes", "--profile", "zeroclaw"]);
    assert_eq!(code(&out), 5, "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("image import"));
    assert_eq!(code(&ce.run(&["agent", "create", "-x"])), 2);
}

#[test]
fn json_outputs_parse() {
    let ce = Ce::new();
    let (status, agents) = ce.json(&["agent", "list", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(agents, serde_json::json!([]));
    let (status, images) = ce.json(&["image", "list", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(images, serde_json::json!([]));
    let (status, version) = ce.json(&["version", "--json"]);
    assert_eq!(status, 0);
    assert_eq!(version["name"], "deputyos-ce");
    // DEPUTYOS_CE_OUTPUT=json does the same.
    let out = ce
        .cmd()
        .args(["agent", "list"])
        .env("DEPUTYOS_CE_OUTPUT", "json")
        .output()
        .expect("run");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("json"),
        serde_json::json!([])
    );
    // doctor reports problems with exit 5, but always prints its checks.
    let (status, doctor) = ce.json(&["doctor", "--json"]);
    assert!(status == 0 || status == 5, "{status}");
    assert_eq!(doctor["ok"], status == 0);
    let checks = doctor["checks"].as_array().expect("checks");
    assert!(checks.iter().any(|c| c["name"] == "Data folder"));
    assert_eq!(doctor["target"], host_target());

    // A signed import, then an agent made from it, listed and deleted.
    let (folder, pubkey) = signed_release(ce.path());
    let (status, _) = ce.json(&[
        "image",
        "import",
        folder.to_str().expect("utf8"),
        "--pubkey",
        pubkey.to_str().expect("utf8"),
        "--json",
    ]);
    assert_eq!(status, 0);
    if cfg!(target_os = "linux") || cfg!(target_os = "macos") {
        // Creating copies the image (no hypervisor needed until start).
        let has_qemu = ce.json(&["doctor", "--json"]).1["checks"][0]["state"] == "ok";
        if has_qemu {
            let (status, created) =
                ce.json(&["agent", "create", "notes", "--memory", "2G", "--json"]);
            assert_eq!(status, 0, "{created}");
            assert_eq!(created["name"], "notes");
            assert_eq!(created["state"], "stopped");
            assert_eq!(created["installed_image"]["trust"], "signed");
            assert_eq!(created["resources"]["memory_max_mib"], 2048);
            let (_, listed) = ce.json(&["agent", "list", "--json"]);
            assert_eq!(listed[0]["profile"], "zeroclaw");
            let (status, details) = ce.json(&["agent", "status", "notes", "--json"]);
            assert_eq!(status, 0);
            assert_eq!(details["ready"], false);
            let out = ce.run(&["open", "notes"]);
            assert_eq!(code(&out), 5, "not running");
            let (status, _) = ce.json(&["agent", "delete", "notes", "--yes", "--json"]);
            assert_eq!(status, 0);
        }
    }
}

#[test]
fn the_program_names_no_deputyos_service() {
    let binary = assert_cmd::cargo::cargo_bin("deputyos-ce");
    let bytes = std::fs::read(&binary).expect("read binary");
    // Spelled in pieces so this file itself never names them.
    let service = ["deputyos", ".com"].concat();
    let resident = ["deputy", "d"].concat();
    for needle in [
        service.as_bytes(),
        b"DEPUTYOS_API_BASE",
        resident.as_bytes(),
    ] {
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle),
            "{} contains {:?}",
            binary.display(),
            String::from_utf8_lossy(needle)
        );
    }
}

/// How to run a command with no network.
enum Isolation {
    /// `unshare -rn`: a network namespace with only a loopback that's down.
    Namespace,
    /// `strace`: every `connect` is recorded and checked afterwards.
    Trace,
}

fn isolation() -> Option<Isolation> {
    let works = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if works("unshare", &["-rn", "true"]) {
        return Some(Isolation::Namespace);
    }
    if works("strace", &["-f", "-qq", "-e", "trace=connect", "true"]) {
        return Some(Isolation::Trace);
    }
    None
}

/// `connect` calls in an strace log that leave this computer.
fn outbound_connects(log: &str) -> Vec<String> {
    log.lines()
        .filter(|l| l.contains("connect("))
        .filter(|l| l.contains("AF_INET"))
        .filter(|l| {
            !(l.contains("inet_addr(\"127.")
                || l.contains("\"::1\"")
                || l.contains("inet_pton(AF_INET6, \"::1\""))
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn doctor_import_and_list_never_use_the_network() {
    if !cfg!(target_os = "linux") {
        eprintln!("skip: the no-network check runs on Linux");
        return;
    }
    let Some(isolation) = isolation() else {
        eprintln!(
            "skip: neither `unshare -rn` (user and network namespaces) nor strace is permitted here"
        );
        return;
    };
    eprintln!(
        "no-network check: {}",
        match isolation {
            Isolation::Namespace => "unshare -rn (no network at all)",
            Isolation::Trace => "strace (no connect() outside loopback)",
        }
    );
    let ce = Ce::new();
    let (folder, pubkey) = signed_release(ce.path());
    let folder = folder.to_str().expect("utf8").to_string();
    let pubkey = pubkey.to_str().expect("utf8").to_string();
    let binary = assert_cmd::cargo::cargo_bin("deputyos-ce");
    let runs: [Vec<&str>; 4] = [
        vec!["doctor", "--json"],
        vec!["image", "import", &folder, "--pubkey", &pubkey, "--json"],
        vec!["image", "list", "--json"],
        vec!["agent", "list", "--json"],
    ];
    for args in runs {
        let log = ce.path().join("strace.log");
        let mut cmd = match isolation {
            Isolation::Namespace => {
                let mut c = Command::new("unshare");
                c.arg("-rn").arg(&binary);
                c
            }
            Isolation::Trace => {
                let mut c = Command::new("strace");
                c.args(["-f", "-qq", "-e", "trace=connect", "-o"])
                    .arg(&log)
                    .arg(&binary);
                c
            }
        };
        let template = ce.cmd();
        for (key, value) in template.get_envs() {
            match value {
                Some(v) => cmd.env(key, v),
                None => cmd.env_remove(key),
            };
        }
        let out = cmd.args(&args).output().expect("run");
        let status = code(&out);
        let ok = if args[0] == "doctor" {
            status == 0 || status == 5
        } else {
            status == 0
        };
        assert!(
            ok,
            "{args:?} exited {status}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).expect("JSON output");
        if let Isolation::Trace = isolation {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let outbound = outbound_connects(&text);
            assert!(outbound.is_empty(), "{args:?} connected out: {outbound:?}");
        }
    }
    let (_, list) = ce.json(&["image", "list", "--json"]);
    assert_eq!(list.as_array().expect("list").len(), 1);
}

#[test]
fn the_strace_reader_tells_loopback_from_outside() {
    let log = "123 connect(3, {sa_family=AF_INET, sin_port=htons(80), sin_addr=inet_addr(\"93.184.216.34\")}, 16) = 0\n\
               124 connect(4, {sa_family=AF_INET, sin_port=htons(8088), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = 0\n\
               125 connect(5, {sa_family=AF_UNIX, sun_path=\"/run/x\"}, 110) = 0\n";
    let outbound = outbound_connects(log);
    assert_eq!(outbound.len(), 1);
    assert!(outbound[0].contains("93.184.216.34"));
}
