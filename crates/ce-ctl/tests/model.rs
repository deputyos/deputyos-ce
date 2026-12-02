// SPDX-License-Identifier: Apache-2.0
//! Integration tests for `deputyctl model list` data plumbing.
//!
//! Here we just guarantee:
//! - the baked `providers.json` parses and is non-trivial,
//! - the secrets parser handles a missing file gracefully,
//! - the parser correctly extracts plain, quoted, and `export`-prefixed lines.

use std::path::PathBuf;

use deputyctl::model::{load_providers_from, load_secrets_from};

fn providers_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("etc")
        .join("providers.json")
}

#[test]
fn providers_json_parses() {
    let p = load_providers_from(&providers_path()).expect("providers.json must parse");
    assert!(
        p.providers.len() >= 10,
        "expected at least 10 providers, got {}",
        p.providers.len(),
    );
    // Every provider must have non-empty id, display_name, key_env_var.
    for prov in &p.providers {
        assert!(!prov.id.is_empty(), "empty id");
        assert!(
            !prov.display_name.is_empty(),
            "empty display_name in {}",
            prov.id
        );
        assert!(
            !prov.key_env_var.is_empty(),
            "empty key_env_var in {}",
            prov.id
        );
    }
    // OpenRouter is the documented recommended path; sanity-check it's present.
    assert!(p.providers.iter().any(|x| x.id == "openrouter"));
}

#[test]
fn model_list_handles_missing_secrets() {
    let nonexistent = PathBuf::from("/tmp/deputyos-this-file-does-not-exist-xyz");
    let secrets = load_secrets_from(&nonexistent);
    assert!(secrets.is_empty());
}

#[test]
fn secrets_parser_handles_quoted_and_export_lines() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secrets.env");
    let body = r#"# a comment
PLAIN=plainval
QUOTED="quoted val"
SINGLE='singleq'
export EXPORTED=exp1
EMPTY=
"#;
    std::fs::write(&path, body).expect("write secrets");
    let parsed = load_secrets_from(&path);
    assert_eq!(parsed.get("PLAIN").map(String::as_str), Some("plainval"));
    assert_eq!(parsed.get("QUOTED").map(String::as_str), Some("quoted val"));
    assert_eq!(parsed.get("SINGLE").map(String::as_str), Some("singleq"));
    assert_eq!(parsed.get("EXPORTED").map(String::as_str), Some("exp1"));
    assert_eq!(parsed.get("EMPTY").map(String::as_str), Some(""));
}

// ---------------------------------------------------------------------------
// M4.5 Lane A test gap: the airgap model functions (`airgap_active`,
// `load_airgap_models`, `register_gguf`) had no coverage because every path
// they touched was hardcoded under /opt + /etc. The paths.rs refactor added
// `DEPUTYOS_AIRGAP_*` env overrides, so these are now hermetic. We never enable
// a systemd unit here (enable=false), so no systemctl shell-out.

#[test]
fn every_provider_is_one_you_bring_your_own_key_or_address_to() {
    let p = load_providers_from(&providers_path()).expect("providers.json must parse");
    for prov in &p.providers {
        let text = format!(
            "{} {} {}",
            prov.id, prov.display_name, prov.endpoint_default
        )
        .to_ascii_lowercase();
        assert!(!text.contains("deputyos"), "a hosted entry: {}", prov.id);
    }
    assert!(p.providers.iter().any(|p| p.id == "custom"));
}
