//! `gethealth` ([OPS-1]): one summary of a node for its operator (chain, peers, disk, mempool,
//! clock) and the warnings that need attention. The Prometheus page shows the same facts
//! ([`crate::metrics`]).

use ltr_node::ops::DiskUsage;
use ltr_node::{Node, now};
use ltr_p2p::P2p;
use serde_json::{Value, json};

use crate::methods::progress;

/// Free space below which `low_disk` is raised: 1 GiB.
pub const LOW_DISK_BYTES: u64 = 1 << 30;
/// Clock offset (median of the outbound peers') above which `clock_offset` is raised: 10
/// minutes.
pub const CLOCK_WARN_SECS: u64 = 10 * 60;
/// A tip older than this many target spacings raises `stale_tip` (30 minutes on main's
/// one-minute blocks, the same wait as the extra outbound peer of [P2P-18] step 4).
pub const STALE_TIP_SPACINGS: u64 = 30;

/// Every warning code, in the order they are listed.
pub const WARNING_CODES: [&str; 6] = [
    "fatal_error",
    "low_disk",
    "network_inactive",
    "no_peers",
    "stale_tip",
    "clock_offset",
];

/// A condition the operator should look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    /// One of [`WARNING_CODES`].
    pub code: &'static str,
    /// What is wrong, for a person.
    pub message: String,
}

/// The addresses the node's address manager holds, as counts: the total and each network's, known
/// and tried ([P2P-9], [P2P-26]). `gethealth` (the `read` role, which may see counts of peers
/// only) and `getnetworkinfo` print them as the members `known_addresses`, `tried_addresses` and
/// `address_networks`; no address is ever printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddressCounts {
    /// Addresses known.
    pub known: usize,
    /// Of those, addresses in the *tried* table.
    pub tried: usize,
    /// The same for `ipv4`, `ipv6`, `onion` and `i2p`: (network, known, tried).
    pub networks: [(&'static str, usize, usize); 4],
}

impl AddressCounts {
    /// The counts in a service's network summary.
    pub fn of(info: &ltr_p2p::NetworkInfo) -> Self {
        Self {
            known: info.known_addresses,
            tried: info.tried_addresses,
            networks: info
                .address_networks
                .map(|r| (r.net.name(), r.known, r.tried)),
        }
    }

    /// The three members, added to the object `obj`.
    pub(crate) fn put(&self, obj: &mut serde_json::Map<String, Value>) {
        let networks: serde_json::Map<String, Value> = self
            .networks
            .iter()
            .map(|(n, known, tried)| ((*n).to_owned(), json!({ "known": known, "tried": tried })))
            .collect();
        obj.insert("known_addresses".into(), json!(self.known));
        obj.insert("tried_addresses".into(), json!(self.tried));
        obj.insert("address_networks".into(), Value::Object(networks));
    }
}

/// The node's peers, as `gethealth` counts them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peers {
    /// Connections in all.
    pub connections: usize,
    /// Inbound connections.
    pub inbound: usize,
    /// Outbound and manual connections.
    pub outbound: usize,
    /// Connections that finished the handshake.
    pub handshaken: usize,
    /// Connections per network: `ipv4`, `ipv6`, `onion`, `i2p` ([P2P-26]).
    pub by_network: [(&'static str, usize); 4],
    /// Networking is enabled (`setnetworkactive`).
    pub active: bool,
    /// What the address manager holds.
    pub addresses: AddressCounts,
}

/// The facts behind `gethealth`.
#[derive(Clone, Debug)]
pub struct Health {
    /// The node's clock (Unix seconds; shifted by `--mocktime-offset` on regtest, [OPS-4]).
    pub time: u64,
    /// The chain's facts, as JSON.
    pub chain: Value,
    /// Initial block download ([OPS-1], [`Node::is_initial_block_download`]).
    pub ibd: bool,
    /// Tip height over best header height, 4 decimals.
    pub verification_progress: String,
    /// `None` when the P2P service is not running.
    pub peers: Option<Peers>,
    /// Disk space.
    pub disk: DiskUsage,
    /// Mempool usage, as JSON.
    pub mempool: Value,
    /// Median of the outbound peers' clock offsets (theirs minus ours, seconds).
    pub clock_offset: Option<i64>,
    /// How many peers that median is over.
    pub clock_samples: usize,
    /// The failure that stopped the node, if one did.
    pub fatal: Option<String>,
    /// Height of the tip.
    pub height: u32,
    /// Seconds since the tip's timestamp, by the node's clock.
    pub tip_age: u64,
    /// A tip older than this (seconds) is stale.
    pub stale_after: u64,
    /// What needs attention.
    pub warnings: Vec<Warning>,
}

/// The median of `values` (the upper middle one for an even count); `None` when empty.
fn median(mut values: Vec<i64>) -> Option<i64> {
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

fn peers_of(p2p: &P2p) -> Option<(Peers, Vec<i64>)> {
    let list = p2p.peers().ok()?;
    let info = p2p.network_info().ok()?;
    let mut by_network = [("ipv4", 0), ("ipv6", 0), ("onion", 0), ("i2p", 0)];
    for p in &list {
        if let Some(slot) = by_network.iter_mut().find(|(n, _)| *n == p.network) {
            slot.1 += 1;
        }
    }
    let inbound = list.iter().filter(|p| p.inbound).count();
    // Outbound peers only: inbound ones are chosen by whoever connects, so they could skew it.
    let offsets = list
        .iter()
        .filter(|p| !p.inbound && p.handshake_done)
        .filter_map(|p| p.time_offset)
        .collect();
    Some((
        Peers {
            connections: list.len(),
            inbound,
            outbound: list.len() - inbound,
            handshaken: list.iter().filter(|p| p.handshake_done).count(),
            by_network,
            active: info.active,
            addresses: AddressCounts::of(&info),
        },
        offsets,
    ))
}

/// Gather the facts and the warnings for `node`; `p2p` is the network service, if it runs.
pub fn check(node: &Node, p2p: Option<&P2p>) -> Health {
    let time = now();
    let ibd = node.is_initial_block_download();
    let spacing = node.params().target_spacing;
    let (chain, tip_time, height, headers, mempool) = {
        let st = node.state();
        let c = &st.chain;
        let tip = c.tip();
        let headers = c.best_header().height;
        let pruned = c.is_pruning() || c.has_pruned();
        let snapshot = c.snapshot().map(|s| {
            json!({
                "status": "assumed-valid snapshot, background validation in progress",
                "base_height": s.base_height,
                "validated_height": s.validated_height,
                "progress": progress(s.validated_height, s.base_height),
            })
        });
        let chain = json!({
            "chain": node.network().name(),
            "blocks": tip.height,
            "headers": headers,
            "bestblockhash": tip.hash.to_string(),
            "tip_time": tip.header.time,
            "tip_age_secs": time.saturating_sub(tip.header.time),
            "pruned": pruned,
            "pruneheight": if pruned { Some(c.prune_height().unwrap_or(0)) } else { None },
            "snapshot": snapshot,
        });
        let i = st.mempool.info();
        let usage = progress(
            u32::try_from(i.vsize / 1_000).unwrap_or(u32::MAX),
            u32::try_from(i.max_vsize / 1_000).unwrap_or(u32::MAX),
        );
        let mempool = json!({
            "size": i.count,
            "bytes": i.vsize,
            "maxmempool": i.max_vsize,
            "usage": usage,
        });
        (chain, tip.header.time, tip.height, headers, mempool)
    };
    let disk = node.disk_usage();
    let (peers, offsets) = match p2p.and_then(peers_of) {
        Some((p, o)) => (Some(p), o),
        None => (None, Vec::new()),
    };
    let clock_samples = offsets.len();
    let mut h = Health {
        time,
        chain,
        ibd,
        verification_progress: progress(height, headers),
        peers,
        disk,
        mempool,
        clock_offset: median(offsets),
        clock_samples,
        fatal: node.fatal_error(),
        height,
        tip_age: time.saturating_sub(tip_time),
        stale_after: STALE_TIP_SPACINGS.saturating_mul(spacing),
        warnings: Vec::new(),
    };
    h.warnings = h.find_warnings();
    h
}

impl Health {
    fn find_warnings(&self) -> Vec<Warning> {
        let mut warnings = Vec::new();
        let mut warn =
            |code: &'static str, message: String| warnings.push(Warning { code, message });
        self.disk_and_peer_warnings(&mut warn);
        if self.tip_age > self.stale_after {
            warn(
                "stale_tip",
                format!(
                    "the tip (height {}) is {} minutes old: no block for more than {} minutes",
                    self.height,
                    self.tip_age / 60,
                    self.stale_after / 60
                ),
            );
        }
        if let Some(o) = self.clock_offset
            && o.unsigned_abs() > CLOCK_WARN_SECS
        {
            warn(
                "clock_offset",
                format!(
                    "peers' clocks differ from this node's by {o} s (median of {} outbound \
                     peers): check the system clock",
                    self.clock_samples
                ),
            );
        }
        warnings
    }

    fn disk_and_peer_warnings(&self, warn: &mut impl FnMut(&'static str, String)) {
        if let Some(f) = &self.fatal {
            warn("fatal_error", format!("the node stopped: {f}"));
        }
        if let Some(free) = self.disk.free_bytes
            && free < LOW_DISK_BYTES
        {
            warn(
                "low_disk",
                format!(
                    "only {} MiB free on the data directory's filesystem (warning below {} MiB)",
                    free >> 20,
                    LOW_DISK_BYTES >> 20
                ),
            );
        }
        if let Some(p) = &self.peers {
            if !p.active {
                warn(
                    "network_inactive",
                    "networking is switched off (setnetworkactive false)".into(),
                );
            } else if p.handshaken == 0 {
                warn("no_peers", "no peer is connected".into());
            }
        }
    }

    /// `error` after a fatal failure, `warning` with any warning, else `ok`.
    pub fn status(&self) -> &'static str {
        if self.fatal.is_some() {
            "error"
        } else if self.warnings.is_empty() {
            "ok"
        } else {
            "warning"
        }
    }

    /// The `gethealth` result (`docs/RPC.md`).
    pub fn to_json(&self) -> Value {
        let mut chain = self.chain.clone();
        if let Some(o) = chain.as_object_mut() {
            o.insert("initialblockdownload".into(), json!(self.ibd));
            o.insert(
                "verificationprogress".into(),
                json!(self.verification_progress),
            );
        }
        let peers = self.peers.as_ref().map(|p| {
            let networks: serde_json::Map<String, Value> = p
                .by_network
                .iter()
                .map(|(n, c)| ((*n).to_owned(), json!(c)))
                .collect();
            let mut v = json!({
                "connections": p.connections,
                "connections_in": p.inbound,
                "connections_out": p.outbound,
                "handshaken": p.handshaken,
                "networks": networks,
                "networkactive": p.active,
            });
            if let Some(o) = v.as_object_mut() {
                p.addresses.put(o);
            }
            v
        });
        json!({
            "status": self.status(),
            "time": self.time,
            "chain": chain,
            "peers": peers,
            "disk": {
                "free_bytes": self.disk.free_bytes,
                "datadir_bytes": self.disk.data_bytes,
                "low_disk_bytes": LOW_DISK_BYTES,
            },
            "mempool": self.mempool,
            "clock": {
                "offset_secs": self.clock_offset,
                "peers": self.clock_samples,
            },
            "fatal_error": self.fatal,
            "warnings": self
                .warnings
                .iter()
                .map(|w| json!({ "code": w.code, "message": w.message }))
                .collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use ltr_consensus::testkit::TestKey;
    use ltr_node::NodeConfig;
    use ltr_primitives::Network;

    fn codes(h: &Health) -> Vec<&'static str> {
        h.warnings.iter().map(|w| w.code).collect()
    }

    #[test]
    fn the_median_takes_the_middle_offset() {
        // covers: [OPS-1]
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![7]), Some(7));
        assert_eq!(median(vec![3_600, -5, 2]), Some(2));
        assert_eq!(median(vec![1, 4, 2, 3]), Some(3));
    }

    fn facts(free_bytes: Option<u64>) -> Health {
        Health {
            time: 1_000_000,
            chain: json!({}),
            ibd: false,
            verification_progress: "1.0000".into(),
            peers: None,
            disk: DiskUsage {
                free_bytes,
                data_bytes: 1,
            },
            mempool: json!({}),
            clock_offset: None,
            clock_samples: 0,
            fatal: None,
            height: 10,
            tip_age: 60,
            stale_after: 1_800,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn every_warning_in_its_order_and_the_status_they_give() {
        // covers: [OPS-1]
        let mut h = facts(Some(LOW_DISK_BYTES));
        assert_eq!(
            h.find_warnings(),
            Vec::<Warning>::new(),
            "1 GiB free is enough"
        );
        // Less than 1 GiB free.
        h.disk.free_bytes = Some(LOW_DISK_BYTES - 1);
        h.warnings = h.find_warnings();
        assert_eq!(codes(&h), ["low_disk"]);
        assert!(
            h.warnings[0].message.contains("1023 MiB"),
            "{:?}",
            h.warnings
        );
        assert_eq!(h.status(), "warning");
        // Unknown free space raises nothing.
        h.disk.free_bytes = None;
        assert_eq!(h.find_warnings(), Vec::<Warning>::new());
        // Everything at once, in the documented order; a fatal error makes the status `error`.
        h.disk.free_bytes = Some(5 << 20);
        h.fatal = Some("disk write failed".into());
        h.peers = Some(Peers {
            active: true,
            ..Peers::default()
        });
        h.tip_age = h.stale_after + 1;
        h.clock_offset = Some(-601);
        h.clock_samples = 3;
        h.warnings = h.find_warnings();
        assert_eq!(
            codes(&h),
            [
                "fatal_error",
                "low_disk",
                "no_peers",
                "stale_tip",
                "clock_offset"
            ]
        );
        assert!(h.warnings[0].message.contains("disk write failed"));
        assert_eq!(h.status(), "error");
        let v = h.to_json();
        assert_eq!(v["status"], "error");
        assert_eq!(v["fatal_error"], "disk write failed");
        // Networking switched off replaces `no_peers`; a fatal error alone is still `error`.
        h.peers = Some(Peers::default());
        h.warnings = h.find_warnings();
        assert_eq!(codes(&h)[2], "network_inactive");
        let mut h = facts(None);
        h.fatal = Some("x".into());
        assert_eq!(
            h.status(),
            "error",
            "the status follows the fatal error itself"
        );
        assert_eq!(h.find_warnings()[0].code, "fatal_error");
    }

    #[test]
    fn the_peers_object_counts_the_addresses_the_node_knows_and_never_lists_them() {
        // covers: [OPS-1] [P2P-9] [P2P-26]
        let mut h = facts(None);
        h.peers = Some(Peers {
            connections: 3,
            handshaken: 3,
            active: true,
            addresses: AddressCounts {
                known: 14,
                tried: 5,
                networks: [
                    ("ipv4", 9, 3),
                    ("ipv6", 2, 1),
                    ("onion", 2, 1),
                    ("i2p", 1, 0),
                ],
            },
            ..Peers::default()
        });
        let v = h.to_json();
        let p = &v["peers"];
        assert_eq!(p["known_addresses"], 14);
        assert_eq!(p["tried_addresses"], 5);
        assert_eq!(
            p["address_networks"],
            json!({
                "ipv4": { "known": 9, "tried": 3 },
                "ipv6": { "known": 2, "tried": 1 },
                "onion": { "known": 2, "tried": 1 },
                "i2p": { "known": 1, "tried": 0 },
            })
        );
        // Each row sums to the total, and the object holds counts and nothing else new.
        let sum = |key: &str| {
            p["address_networks"]
                .as_object()
                .expect("object")
                .values()
                .map(|n| n[key].as_u64().expect("count"))
                .sum::<u64>()
        };
        assert_eq!((sum("known"), sum("tried")), (14, 5));
        let mut keys: Vec<&str> = p
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "address_networks",
                "connections",
                "connections_in",
                "connections_out",
                "handshaken",
                "known_addresses",
                "networkactive",
                "networks",
                "tried_addresses",
            ],
            "counts only"
        );
        // Without the P2P service there is no object at all.
        assert_eq!(facts(None).to_json()["peers"], Value::Null);
    }

    #[test]
    fn a_node_reports_its_chain_disk_mempool_and_warnings() {
        // covers: [OPS-1]
        let dir = tempfile::tempdir().expect("tmp");
        let node = Node::open(NodeConfig::new(dir.path(), Network::Regtest)).expect("node");
        // Genesis is old: initial block download and a stale tip; no P2P service, so no peer
        // warning.
        let h = check(&node, None);
        assert!(h.ibd);
        assert_eq!(codes(&h), vec!["stale_tip"]);
        assert_eq!(h.status(), "warning");
        let v = h.to_json();
        assert_eq!(v["status"], "warning");
        assert_eq!(v["chain"]["blocks"], 0);
        assert_eq!(v["chain"]["initialblockdownload"], true);
        assert_eq!(v["chain"]["verificationprogress"], "1.0000");
        assert_eq!(v["peers"], Value::Null);
        assert_eq!(v["clock"]["offset_secs"], Value::Null);
        assert!(
            v["disk"]["datadir_bytes"].as_u64().expect("bytes") > 0,
            "{v}"
        );
        assert_eq!(v["mempool"]["size"], 0);
        assert_eq!(v["mempool"]["usage"], "0.0000");
        assert_eq!(v["warnings"][0]["code"], "stale_tip");

        // A fresh block: out of IBD, nothing to report.
        node.generate(1, &TestKey::new(1).lock(), 1_000_000)
            .expect("mine");
        let h = check(&node, None);
        assert!(!h.ibd);
        assert_eq!(codes(&h), Vec::<&str>::new());
        assert_eq!(h.to_json()["status"], "ok");
        assert!(h.to_json()["chain"]["tip_age_secs"].as_u64().expect("age") < 60);
    }
}
