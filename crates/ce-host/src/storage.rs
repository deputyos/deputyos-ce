// SPDX-License-Identifier: Apache-2.0
//! Refusing work that would fill the disk.

use std::path::Path;

use anyhow::{bail, Result};

/// Below this much free space `doctor` warns.
pub const LOW_SPACE_BYTES: u64 = 10 * 1_000_000_000;
/// Never fill the disk past this much free space.
pub const RESERVE_BYTES: u64 = 2 * 1_000_000_000;

/// Refuse to write `needed` more bytes under `dir` when that would leave less
/// than [`RESERVE_BYTES`] free. Unknown free space is allowed.
pub fn ensure_space(dir: &Path, needed: u64, what: &str) -> Result<()> {
    let Some(free) = crate::host::disk_space(dir).free_bytes else {
        return Ok(());
    };
    check_space(free, needed, what)
}

fn check_space(free: u64, needed: u64, what: &str) -> Result<()> {
    if free.saturating_sub(needed) < RESERVE_BYTES {
        bail!(
            "not enough free space for {what}: it needs {}, and {} is free. Free up space, \
             or delete an image (`deputyos-ce image remove`) or an agent you no longer use.",
            human(needed + RESERVE_BYTES),
            human(free)
        );
    }
    Ok(())
}

/// `1.5 GB` for a byte count.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_that_would_fill_the_disk_is_refused() {
        assert!(check_space(50 * 1_000_000_000, 5 * 1_000_000_000, "this agent").is_ok());
        let error = check_space(6 * 1_000_000_000, 5 * 1_000_000_000, "this agent")
            .expect_err("too full")
            .to_string();
        assert!(
            error.contains("not enough free space for this agent"),
            "{error}"
        );
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human(999), "999 B");
        assert_eq!(human(1_500_000_000), "1.5 GB");
    }
}
