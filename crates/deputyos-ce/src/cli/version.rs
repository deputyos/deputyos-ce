// SPDX-License-Identifier: Apache-2.0
//! `deputyos-ce version`.

use anyhow::Result;
use serde_json::json;

use super::Runner;

pub fn run(r: &Runner) -> Result<()> {
    let about = json!({
        "name": super::NAME,
        "version": env!("CARGO_PKG_VERSION"),
        "target": r.ops().target(),
        "data_dir": ce_host::config::data_dir(),
    });
    r.out.print_with(&about, |_| {
        format!(
            "deputyOS CE ({}) {}",
            super::NAME,
            env!("CARGO_PKG_VERSION")
        )
    })
}
