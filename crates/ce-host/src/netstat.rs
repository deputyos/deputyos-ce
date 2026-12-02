// SPDX-License-Identifier: Apache-2.0
//! Network use: this computer's, and each running agent's.
//!
//! Both come as cumulative byte counters; a rate is the difference between
//! two readings over the time between them. A counter that went backwards
//! (or an agent whose machine restarted) starts over without a bogus spike.
//!
//! - **This computer:** every physical interface (`sysinfo`), leaving out
//!   loopback, container and VM bridges and VPN tunnels, whose traffic is
//!   already counted on the interface underneath. Agents reach the world
//!   through this computer, so their traffic is part of it.
//! - **An agent:** `deputyctl stats net` inside it, through the guest
//!   channel (see [`crate::driver::Driver::guest_net_usage_with`]).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// The fixed command that reads an agent's counters (in the guest).
pub const NET_USAGE_ARGV: [&str; 4] = ["/usr/local/bin/deputyctl", "stats", "net", "--json"];

/// Cumulative counters at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counters {
    pub at_unix: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// Changes when the machine restarts (empty for this computer).
    #[serde(default)]
    pub boot_id: String,
}

/// Bytes per second received and sent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NetRate {
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// A rate at a moment, for a graph.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NetPoint {
    pub at: u64,
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// The rate between two readings, or `None` when they can't be compared:
/// no time passed, the machine restarted, or a counter went backwards.
pub fn rate(previous: &Counters, now: &Counters) -> Option<NetRate> {
    let seconds = now.at_unix.checked_sub(previous.at_unix)?;
    if seconds == 0
        || previous.boot_id != now.boot_id
        || now.rx_bytes < previous.rx_bytes
        || now.tx_bytes < previous.tx_bytes
    {
        return None;
    }
    Some(NetRate {
        rx_bps: (now.rx_bytes - previous.rx_bytes) as f64 / seconds as f64,
        tx_bps: (now.tx_bytes - previous.tx_bytes) as f64 / seconds as f64,
    })
}

/// Whether this computer's interface carries its own traffic (not loopback,
/// a bridge for containers or VMs, or a tunnel over another interface).
pub fn counts_interface(name: &str) -> bool {
    const SKIP: &[&str] = &[
        "lo",
        "docker",
        "veth",
        "br-",
        "virbr",
        "vnet",
        "tap",
        "tun",
        "wg",
        "tailscale",
        "zt",
        "utun",
        "awdl",
        "llw",
        "bridge",
        "anpi",
        "gif",
        "stf",
        "vEthernet",
        "Loopback",
        "cni",
        "flannel",
        "kube",
        "lxc",
        "lxd",
        "podman",
        "vboxnet",
        "vmnet",
    ];
    !SKIP.iter().any(|prefix| name.starts_with(prefix))
}

/// This computer's counters, summed over the interfaces that count.
pub fn host_counters(now: u64) -> Counters {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let (mut rx, mut tx) = (0u64, 0u64);
    for (name, data) in &networks {
        if counts_interface(name) {
            rx = rx.saturating_add(data.total_received());
            tx = tx.saturating_add(data.total_transmitted());
        }
    }
    Counters {
        at_unix: now,
        rx_bytes: rx,
        tx_bytes: tx,
        boot_id: String::new(),
    }
}

/// An hour of this computer's rates at 10 s readings.
const HOST_POINTS: usize = 360;

#[derive(Debug, Default)]
pub struct HostNetwork {
    last: Option<Counters>,
    points: VecDeque<NetPoint>,
}

impl HostNetwork {
    /// Take a reading; keep the rate since the last one.
    pub fn record(&mut self, counters: Counters) {
        if let Some(rate) = self.last.as_ref().and_then(|last| rate(last, &counters)) {
            self.points.push_back(NetPoint {
                at: counters.at_unix,
                rx_bps: rate.rx_bps,
                tx_bps: rate.tx_bps,
            });
            while self.points.len() > HOST_POINTS {
                self.points.pop_front();
            }
        }
        self.last = Some(counters);
    }

    pub fn points(&self) -> Vec<NetPoint> {
        self.points.iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: u64, rx: u64, tx: u64, boot: &str) -> Counters {
        Counters {
            at_unix: t,
            rx_bytes: rx,
            tx_bytes: tx,
            boot_id: boot.into(),
        }
    }

    #[test]
    fn rates_come_from_the_difference_over_time() {
        let r = rate(&at(100, 1_000, 500, "b"), &at(130, 31_000, 3_500, "b")).expect("rate");
        assert_eq!(r.rx_bps, 1_000.0);
        assert_eq!(r.tx_bps, 100.0);
    }

    #[test]
    fn a_restart_or_reset_starts_over_without_a_spike() {
        assert_eq!(
            rate(&at(100, 9_000, 9_000, "a"), &at(130, 10_000, 10_000, "b")),
            None
        );
        assert_eq!(
            rate(&at(100, 9_000, 9_000, "a"), &at(130, 10, 10, "a")),
            None
        );
        assert_eq!(rate(&at(100, 1, 1, "a"), &at(100, 2, 2, "a")), None);
    }

    #[test]
    fn bridges_tunnels_and_loopback_are_not_counted_twice() {
        for skip in [
            "lo",
            "docker0",
            "veth12ab",
            "br-3f2a",
            "virbr0",
            "tailscale0",
            "wg0",
            "utun3",
            "vEthernet (WSL)",
        ] {
            assert!(!counts_interface(skip), "{skip}");
        }
        for count in ["enp0s31f6", "wlp2s0", "eth0", "en0", "Wi-Fi", "Ethernet"] {
            assert!(counts_interface(count), "{count}");
        }
    }

    #[test]
    fn the_host_keeps_an_hour_of_rates() {
        let mut host = HostNetwork::default();
        host.record(at(0, 0, 0, ""));
        for i in 1..=400u64 {
            host.record(at(i * 10, i * 10_000, i * 1_000, ""));
        }
        let points = host.points();
        assert_eq!(points.len(), HOST_POINTS);
        assert_eq!(points.last().expect("point").rx_bps, 1_000.0);
    }
}
