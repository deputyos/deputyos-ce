// SPDX-License-Identifier: Apache-2.0
//! Embeds the chat app (`chat-dist/`, built from `web/chat` with
//! `npm run build:chat`) so the wizard serves it offline with no files beside
//! the binary. Without the directory the list is empty and `/chat` falls back
//! to the plain page. Needs no network: it only reads `chat-dist/`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect(&path, base, out);
        } else if let Ok(rel) = path.strip_prefix(base) {
            let key = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push((key, path));
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let dist = manifest_dir.join("chat-dist");
    println!("cargo:rerun-if-changed=chat-dist");
    let mut files = Vec::new();
    collect(&dist, &dist, &mut files);
    for (_, path) in &files {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let mut code = String::from("/// The chat app's files, by path relative to `chat-dist/`.\npub static CHAT_ASSETS: &[(&str, &[u8])] = &[\n");
    for (key, path) in &files {
        let _ = writeln!(
            code,
            "    ({key:?}, include_bytes!({:?})),",
            path.display().to_string()
        );
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("out dir")).join("chat_assets.rs");
    std::fs::write(out, code).expect("write chat_assets.rs");
}
