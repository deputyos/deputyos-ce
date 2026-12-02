// SPDX-License-Identifier: Apache-2.0
//! What this computer has: free disk space and memory.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The disk a folder is on.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct DiskSpace {
    pub path: PathBuf,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

/// Size and free space of the disk `path` is on (the longest mount point
/// that contains it). `path` need not exist yet: its nearest existing
/// parent is used.
pub fn disk_space(path: &Path) -> DiskSpace {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    // Without Windows' `\\?\` form, which never starts with a drive root.
    let probe = ce_release::fetch::absolute_path(&probe);
    let mut info = DiskSpace {
        path: path.to_path_buf(),
        ..DiskSpace::default()
    };
    let disks = sysinfo::Disks::new_with_refreshed_list();
    if let Some(disk) = disks
        .list()
        .iter()
        .filter(|disk| probe.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
    {
        info.total_bytes = Some(disk.total_space());
        info.free_bytes = Some(disk.available_space());
    }
    info
}

/// This computer's memory, in MiB.
pub fn memory_total_mib() -> Option<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let bytes = system.total_memory();
    (bytes > 0).then_some(bytes / 1024 / 1024)
}

/// Processors this computer has.
pub fn cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_of_a_folder_that_does_not_exist_yet_is_its_parents() {
        let dir = tempfile::tempdir().expect("tempdir");
        let space = disk_space(&dir.path().join("not/yet"));
        assert_eq!(space.path, dir.path().join("not/yet"));
        if let (Some(free), Some(total)) = (space.free_bytes, space.total_bytes) {
            assert!(free <= total);
        }
        assert!(cpus() >= 1);
    }
}
