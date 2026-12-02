// SPDX-License-Identifier: Apache-2.0
//! `deputyctl storage report|clean` — what an agent's disk is used for, and
//! freeing the parts it can download again.
//!
//! `--output` also leaves the JSON in a file (for oneshot units). Nothing here
//! deletes user data: only package caches, downloaded installers, old logs,
//! leftovers of interrupted backups, restore set-asides older than a week,
//! and local backups beyond the newest two (copy older ones off the agent
//! first if you want to keep them).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::protocol::{CleanupReport, CleanupStep, StorageReport, StorageUsage};
use anyhow::{Context, Result};

use crate::profile;

/// Where things live; tests point it at a temporary tree.
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub install_root: Option<PathBuf>,
    pub agent_home: PathBuf,
    pub backups: PathBuf,
}

impl Layout {
    pub fn system() -> Self {
        let manifest = profile::load_active().ok().map(|(_, m)| m);
        Self {
            root: PathBuf::from("/"),
            data_dir: manifest.as_ref().map(|m| PathBuf::from(&m.paths.data_dir)),
            install_root: manifest
                .as_ref()
                .map(|m| PathBuf::from(&m.paths.install_root)),
            agent_home: PathBuf::from("/home/agent"),
            backups: PathBuf::from(crate::protocol::LOCAL_BACKUP_DIR),
        }
    }

    fn at(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }

    /// Caches that are safe to delete: the tools fetch them again on demand.
    fn caches(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for home in [self.agent_home.clone(), self.at("/root")] {
            for rel in [
                ".npm/_cacache",
                ".npm/_npx",
                ".cache/pip",
                ".cache/uv",
                ".cache/node-gyp",
            ] {
                paths.push(home.join(rel));
            }
        }
        paths.push(self.at("/var/cache/apt/archives"));
        paths
    }

    fn temporary(&self) -> Vec<PathBuf> {
        vec![self.at("/var/tmp"), self.at("/tmp")]
    }

    /// `<path>.pre-restore-<ts>` set-asides left by restores.
    fn restore_asides(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for target in self
            .data_dir
            .iter()
            .chain(std::iter::once(&self.at("/etc/deputyos/hooks")))
        {
            let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
                continue;
            };
            let prefix = format!("{}.pre-restore-", name.to_string_lossy());
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().starts_with(&prefix) {
                        out.push(entry.path());
                    }
                }
            }
        }
        out
    }
}

/// Bytes on disk under `paths`, counting hard links once and staying on
/// each path's filesystem.
pub fn disk_usage(paths: &[PathBuf]) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut seen: HashSet<(u64, u64)> = HashSet::new();
        let mut total = 0u64;
        for root in paths {
            let Ok(meta) = std::fs::symlink_metadata(root) else {
                continue;
            };
            let device = meta.dev();
            let mut stack = vec![(root.clone(), meta)];
            while let Some((path, meta)) = stack.pop() {
                if meta.dev() != device {
                    continue;
                }
                if meta.nlink() <= 1 || seen.insert((meta.dev(), meta.ino())) {
                    total += meta.blocks() * 512;
                }
                if meta.is_dir() {
                    if let Ok(entries) = std::fs::read_dir(&path) {
                        for entry in entries.flatten() {
                            if let Ok(child) = entry.metadata() {
                                stack.push((entry.path(), child));
                            }
                        }
                    }
                }
            }
        }
        total
    }
    #[cfg(not(unix))]
    {
        let _ = paths;
        0
    }
}

fn usage(key: &str, label: &str, paths: &[PathBuf], cleanable: bool) -> StorageUsage {
    StorageUsage {
        key: key.to_string(),
        label: label.to_string(),
        bytes: disk_usage(paths),
        cleanable,
    }
}

/// The breakdown, plus "system" for everything else on the root filesystem.
pub fn breakdown(layout: &Layout, root_used_bytes: Option<u64>) -> Vec<StorageUsage> {
    let mut backups = vec![layout.backups.clone()];
    backups.extend(layout.restore_asides());
    let mut items = vec![
        usage(
            "data",
            "Agent data",
            &layout.data_dir.iter().cloned().collect::<Vec<_>>(),
            false,
        ),
        usage(
            "software",
            "Agent software",
            &layout.install_root.iter().cloned().collect::<Vec<_>>(),
            false,
        ),
        usage("caches", "Download caches", &layout.caches(), true),
        usage("logs", "Logs", &[layout.at("/var/log")], true),
        usage("backups", "Backups kept in the agent", &backups, true),
        usage("temporary", "Temporary files", &layout.temporary(), true),
    ];
    if let Some(used) = root_used_bytes {
        let counted: u64 = items.iter().map(|i| i.bytes).sum();
        items.push(StorageUsage {
            key: "system".to_string(),
            label: "Operating system".to_string(),
            bytes: used.saturating_sub(counted),
            cleanable: false,
        });
    }
    items
}

/// Root filesystem usage from `df`.
pub fn filesystems() -> Vec<crate::protocol::FilesystemReport> {
    let Ok(output) = Command::new("df")
        .args(["--output=size,used,avail,pcent,target", "-B1", "/"])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some(crate::protocol::FilesystemReport {
                total_bytes: fields.next()?.parse().ok()?,
                used_bytes: fields.next()?.parse().ok()?,
                available_bytes: fields.next()?.parse().ok()?,
                used_percent: fields.next()?.trim_end_matches('%').parse().ok()?,
                mount: fields.next()?.to_string(),
            })
        })
        .collect()
}

pub fn report(layout: &Layout) -> StorageReport {
    let filesystems = filesystems();
    let root_used = filesystems
        .iter()
        .find(|f| f.mount == "/")
        .map(|f| f.used_bytes);
    StorageReport {
        breakdown: breakdown(layout, root_used),
        filesystems,
    }
}

/// Delete the contents of `dir` (keeping `dir`), optionally only entries
/// matching `keep_if`. Returns bytes freed.
fn clear_dir(dir: &Path, remove: impl Fn(&Path) -> bool) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !remove(&path) {
            continue;
        }
        let bytes = disk_usage(std::slice::from_ref(&path));
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
        if removed.is_ok() {
            freed += bytes;
        }
    }
    freed
}

fn older_than(path: &Path, age: Duration) -> bool {
    std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|elapsed| elapsed >= age)
}

/// Local backups beyond the newest `keep` (by bundle modification time).
fn surplus_backups(dir: &Path, keep: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut bundles: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "age"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    bundles.sort_by_key(|b| std::cmp::Reverse(b.0));
    bundles.into_iter().skip(keep).map(|(_, p)| p).collect()
}

/// What `clean` would touch, split so tests can run without root tools.
pub fn clean_files(layout: &Layout) -> Vec<CleanupStep> {
    let week = Duration::from_secs(7 * 24 * 3600);
    let mut steps = Vec::new();

    let caches: u64 = layout
        .caches()
        .iter()
        .map(|dir| clear_dir(dir, |_| true))
        .sum();
    steps.push(CleanupStep {
        label: "Download caches".to_string(),
        freed_bytes: caches,
    });

    // Leftovers of interrupted backups and restores, and a week-old temp tree.
    let leftovers = |p: &Path| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        name.ends_with(".stage")
            || name.ends_with(".extract")
            || name.ends_with(".verify.tar.gz")
            || ((name.ends_with(".tar.gz") || name.ends_with(".age"))
                && older_than(p, Duration::from_secs(3600)))
    };
    let mut temporary = clear_dir(&layout.at("/var/tmp"), |p| {
        leftovers(p) || older_than(p, week)
    });
    temporary += clear_dir(&layout.at("/tmp"), |p| older_than(p, week));
    steps.push(CleanupStep {
        label: "Temporary files".to_string(),
        freed_bytes: temporary,
    });

    let mut backups = 0;
    for aside in layout.restore_asides() {
        if older_than(&aside, week) {
            let bytes = disk_usage(std::slice::from_ref(&aside));
            let removed = if aside.is_dir() {
                std::fs::remove_dir_all(&aside)
            } else {
                std::fs::remove_file(&aside)
            };
            if removed.is_ok() {
                backups += bytes;
            }
        }
    }
    for bundle in surplus_backups(&layout.backups, 2) {
        let bytes = disk_usage(std::slice::from_ref(&bundle));
        if std::fs::remove_file(&bundle).is_ok() {
            backups += bytes;
            let _ = std::fs::remove_file(bundle.with_extension("json"));
        }
    }
    steps.push(CleanupStep {
        label: "Old backups and restore copies".to_string(),
        freed_bytes: backups,
    });
    steps
}

/// Clean up and trim. Run as root.
pub fn clean(layout: &Layout) -> CleanupReport {
    let mut steps = clean_files(layout);

    let journal = layout.at("/var/log/journal");
    let before = disk_usage(std::slice::from_ref(&journal));
    let _ = Command::new("journalctl")
        .args(["--vacuum-size=64M", "--vacuum-time=14d"])
        .output();
    let _ = Command::new("apt-get").arg("clean").output();
    steps.push(CleanupStep {
        label: "Old logs".to_string(),
        freed_bytes: before.saturating_sub(disk_usage(std::slice::from_ref(&journal))),
    });

    // Hand freed blocks back to the host (the disk is attached with discard).
    let trimmed = Command::new("fstrim")
        .args(["--all"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    CleanupReport {
        freed_bytes: steps.iter().map(|s| s.freed_bytes).sum(),
        trimmed,
        steps,
    }
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(value)?)
        .with_context(|| format!("writing {}", temp.display()))?;
    std::fs::rename(&temp, path).with_context(|| format!("writing {}", path.display()))
}

/// `deputyctl storage report|clean [--json] [--output <file>]`.
pub fn run(clean_up: bool, json: bool, output: Option<&Path>) -> Result<u8> {
    let layout = Layout::system();
    if clean_up {
        let report = clean(&layout);
        if let Some(path) = output {
            write_json(path, &report)?;
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            for step in &report.steps {
                println!("{:<32} {:>10}", step.label, human(step.freed_bytes));
            }
            println!("{:<32} {:>10}", "Freed", human(report.freed_bytes));
            println!("trimmed: {}", report.trimmed);
        }
    } else {
        let report = report(&layout);
        if let Some(path) = output {
            write_json(path, &report)?;
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            for item in &report.breakdown {
                println!(
                    "{:<28} {:>10}{}",
                    item.label,
                    human(item.bytes),
                    if item.cleanable {
                        "  (can be freed)"
                    } else {
                        ""
                    }
                );
            }
            for fs in &report.filesystems {
                println!(
                    "{}: {} free of {}",
                    fs.mount,
                    human(fs.available_bytes),
                    human(fs.total_bytes)
                );
            }
        }
    }
    Ok(0)
}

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

    fn layout(root: &Path) -> Layout {
        Layout {
            root: root.to_path_buf(),
            data_dir: Some(root.join("home/agent/.hermes")),
            install_root: Some(root.join("opt/deputyos/profiles/hermes")),
            agent_home: root.join("home/agent"),
            backups: root.join("var/lib/deputyos/backups"),
        }
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().expect("test step")).expect("test step");
        std::fs::write(path, vec![7u8; bytes]).expect("test step");
    }

    #[test]
    fn breakdown_counts_each_category_and_leaves_the_rest_to_the_system() {
        let dir = tempfile::tempdir().expect("test step");
        let l = layout(dir.path());
        write(&dir.path().join("home/agent/.hermes/state.db"), 64 * 1024);
        write(&dir.path().join("home/agent/.npm/_cacache/a"), 32 * 1024);
        write(&dir.path().join("home/agent/.cache/uv/b"), 32 * 1024);
        write(&dir.path().join("var/log/journal/x.journal"), 16 * 1024);
        let items = breakdown(&l, Some(10 * 1024 * 1024));
        let get = |k: &str| items.iter().find(|i| i.key == k).expect("test step");
        assert!(get("data").bytes >= 64 * 1024 && !get("data").cleanable);
        assert!(get("caches").bytes >= 64 * 1024 && get("caches").cleanable);
        assert!(get("logs").bytes >= 16 * 1024);
        let counted: u64 = items
            .iter()
            .filter(|i| i.key != "system")
            .map(|i| i.bytes)
            .sum();
        assert_eq!(get("system").bytes, 10 * 1024 * 1024 - counted);
    }

    #[test]
    fn hard_links_count_once() {
        let dir = tempfile::tempdir().expect("test step");
        let a = dir.path().join("a");
        write(&a, 64 * 1024);
        std::fs::hard_link(&a, dir.path().join("b")).expect("test step");
        let once = disk_usage(std::slice::from_ref(&a));
        assert!(once >= 64 * 1024);
        // The directory plus one copy of the file, not two.
        assert!(disk_usage(&[dir.path().to_path_buf()]) < 2 * once);
    }

    #[test]
    fn cleaning_frees_caches_and_surplus_backups_but_never_agent_data() {
        let dir = tempfile::tempdir().expect("test step");
        let l = layout(dir.path());
        write(&dir.path().join("home/agent/.hermes/memory.db"), 64 * 1024);
        write(&dir.path().join("home/agent/.cache/pip/wheel"), 64 * 1024);
        write(
            &dir.path().join("home/agent/.cache/ms-playwright/chrome"),
            8 * 1024,
        );
        write(&dir.path().join("var/tmp/snap.stage/data/x"), 8 * 1024);
        for (i, name) in ["old", "mid", "new"].iter().enumerate() {
            let bundle = l.backups.join(format!("{name}.age"));
            write(&bundle, 4096);
            write(&bundle.with_extension("json"), 10);
            let t = SystemTime::now() - Duration::from_secs(3600 * (3 - i as u64));
            std::fs::File::options()
                .write(true)
                .open(&bundle)
                .expect("test step")
                .set_modified(t)
                .expect("test step");
        }
        let steps = clean_files(&l);
        assert!(steps[0].freed_bytes >= 64 * 1024);
        assert!(dir.path().join("home/agent/.hermes/memory.db").is_file());
        assert!(dir
            .path()
            .join("home/agent/.cache/ms-playwright/chrome")
            .is_file());
        assert!(dir.path().join("home/agent/.cache/pip").is_dir());
        assert!(!dir.path().join("var/tmp/snap.stage").exists());
        assert!(!l.backups.join("old.age").exists() && !l.backups.join("old.json").exists());
        assert!(l.backups.join("mid.age").exists() && l.backups.join("new.age").exists());
    }
}
