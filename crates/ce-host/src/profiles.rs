// SPDX-License-Identifier: Apache-2.0
//! The kinds of agent deputyOS CE images carry. The image's own profile
//! manifest (`image/profiles/<id>.toml`) is the full description; the host
//! only needs a name to show and a sensible amount of memory.

/// One kind of agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub id: &'static str,
    pub display_name: &'static str,
    /// Memory a new agent of this kind gets unless told otherwise, in MiB.
    pub default_memory_mib: u64,
}

/// The agents CE images are built with.
pub const KNOWN: [Profile; 3] = [
    Profile {
        id: "hermes",
        display_name: "Hermes Agent",
        default_memory_mib: 4096,
    },
    Profile {
        id: "openclaw",
        display_name: "OpenClaw",
        default_memory_mib: 4096,
    },
    Profile {
        id: "zeroclaw",
        display_name: "ZeroClaw",
        default_memory_mib: 2048,
    },
];

pub fn find(id: &str) -> Option<&'static Profile> {
    KNOWN.iter().find(|p| p.id == id)
}

/// The memory for a new agent of `id`: its own default, or 4 GiB for one
/// this version doesn't know.
pub fn default_memory_mib(id: &str) -> u64 {
    find(id).map_or(4096, |p| p.default_memory_mib)
}

/// A name to show. Unknown ids are title-cased (`my_new-agent` → `My New
/// Agent`), so a new kind of image needs no new host.
pub fn display_name(id: &str) -> String {
    if let Some(p) = find(id) {
        return p.display_name.to_string();
    }
    id.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The known profile named in an image's file name (`ce-qemu-x86_64-hermes.qcow2`).
pub fn from_file_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(['-', '_', '.']).collect();
    KNOWN.iter().find(|p| words.contains(&p.id)).map(|p| p.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_memory() {
        assert_eq!(display_name("hermes"), "Hermes Agent");
        assert_eq!(display_name("my_new-agent"), "My New Agent");
        assert_eq!(default_memory_mib("zeroclaw"), 2048);
        assert_eq!(default_memory_mib("unknown"), 4096);
        assert_eq!(
            from_file_name("ce-qemu-x86_64-zeroclaw.qcow2"),
            Some("zeroclaw")
        );
        assert_eq!(from_file_name("ce-wsl2-hermes.tar.gz"), Some("hermes"));
        assert_eq!(from_file_name("disk.qcow2"), None);
    }
}
