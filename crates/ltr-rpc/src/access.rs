//! Which [`Role`] each RPC method needs: one table, [`METHOD_ROLES`], for every method the node
//! serves. The dispatcher refuses a method that is not in it ([`crate::methods::call`]), and the
//! tests below fail when a method is added to the dispatcher without a row here, so no method is
//! ever served without a decision about who may call it.
//!
//! `read`: changes nothing (no node state, mempool, peers, bans or files) and shows nothing of
//! the node's place in the network (no peer, added-node, banned or known address, no proxy or
//! onion address: `getconnectioncount` and `gethealth` give counts only). `mining`: what
//! `ltr-miner` and `ltr-pool` need besides. `wallet`: what `ltr-walletd` needs besides. `admin`:
//! everything else. REST (`/rest/…`) and the event stream (`/events`) are `read`.
//!
//! `gettxoutsetinfo` stays `read` (the explorer's supply check uses it), but reads the whole
//! UTXO set: for every role but `admin` it is computed at most once per interval and otherwise
//! answered from the last computation ([`crate::ServeLimits::utxo_stats_interval`]).

use crate::auth::Role;

/// Every method and the role it needs, in alphabetical order.
pub const METHOD_ROLES: &[(&str, Role)] = &[
    ("addnode", Role::Admin),
    ("addpeeraddress", Role::Admin),
    ("clearbanned", Role::Admin),
    ("decoderawtransaction", Role::Read),
    ("disconnectnode", Role::Admin),
    ("dumptxoutset", Role::Admin),
    ("estimatesmartfee", Role::Read),
    ("generatetoaddress", Role::Admin),
    ("getaddednodeinfo", Role::Admin),
    ("getbestblockhash", Role::Read),
    ("getblock", Role::Read),
    ("getblockchaininfo", Role::Read),
    ("getblockcount", Role::Read),
    ("getblockfilter", Role::Read),
    ("getblockhash", Role::Read),
    ("getblockheader", Role::Read),
    ("getblocktemplate", Role::Mining),
    ("getchainstates", Role::Read),
    ("getconnectioncount", Role::Read),
    ("gethealth", Role::Read),
    ("getindexinfo", Role::Read),
    ("getmempoolentry", Role::Read),
    ("getmempoolinfo", Role::Read),
    ("getnetworkinfo", Role::Admin),
    ("getnodeaddresses", Role::Admin),
    ("getpeerinfo", Role::Admin),
    ("getrawmempool", Role::Read),
    ("getrawtransaction", Role::Read),
    ("gettxout", Role::Read),
    ("gettxoutproof", Role::Read),
    ("gettxoutsetinfo", Role::Read),
    ("help", Role::Read),
    ("invalidateblock", Role::Admin),
    ("listbanned", Role::Admin),
    ("loadtxoutset", Role::Admin),
    ("reconsiderblock", Role::Admin),
    ("savemempool", Role::Admin),
    ("sendrawtransaction", Role::Wallet),
    ("setban", Role::Admin),
    ("setnetworkactive", Role::Admin),
    ("stop", Role::Admin),
    ("submitblock", Role::Mining),
    ("uptime", Role::Read),
    ("validateaddress", Role::Read),
    ("verifymessage", Role::Read),
    ("verifytxoutproof", Role::Read),
];

/// The role `method` needs; `None` for a method the node does not serve.
pub fn required_role(method: &str) -> Option<Role> {
    METHOD_ROLES
        .binary_search_by(|(name, _)| (*name).cmp(method))
        .ok()
        .and_then(|i| METHOD_ROLES.get(i))
        .map(|(_, role)| *role)
}

/// Whether `role` may call `method` (an unknown method: nobody).
pub fn allowed(role: Role, method: &str) -> bool {
    required_role(method).is_some_and(|needed| role.allows(needed))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;
    use crate::methods::METHODS;

    /// The method names of a dispatcher's `match method { "name" => … }` arms in `source`: lines
    /// indented by exactly eight spaces that start with a quoted lower-case name and `=>`.
    fn dispatched(source: &str) -> BTreeSet<String> {
        source
            .lines()
            .filter_map(|l| l.strip_prefix("        \""))
            .filter_map(|l| l.split_once('"'))
            .filter(|(name, rest)| {
                !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_lowercase())
                    && rest.trim_start().starts_with("=>")
            })
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    #[test]
    fn the_table_is_sorted_and_names_each_method_once() {
        for pair in METHOD_ROLES.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{} before {}", pair[0].0, pair[1].0);
        }
        for (name, role) in METHOD_ROLES {
            assert_eq!(required_role(name), Some(*role), "{name}");
        }
        assert_eq!(required_role("nosuchmethod"), None);
        assert!(!allowed(Role::Admin, "nosuchmethod"));
    }

    /// A method added to the dispatcher (or to `help`'s list) without a row in [`METHOD_ROLES`]
    /// fails here; so does a row for a method the dispatcher does not have.
    #[test]
    fn every_dispatched_method_has_exactly_one_role() {
        let table: BTreeSet<String> = METHOD_ROLES.iter().map(|(n, _)| (*n).to_owned()).collect();
        let help: BTreeSet<String> = METHODS
            .iter()
            .chain(crate::methods::NET_METHODS)
            .map(|n| (*n).to_owned())
            .collect();
        assert_eq!(help, table, "help's list and the role table differ");
        let mut arms = dispatched(include_str!("methods.rs"));
        arms.extend(dispatched(include_str!("methods/net.rs")));
        assert_eq!(
            arms, table,
            "the dispatchers' methods and the role table differ"
        );
        assert_eq!(table.len(), METHOD_ROLES.len());
    }

    #[test]
    fn read_changes_nothing_and_the_other_roles_add_only_their_own() {
        let of = |role: Role| -> Vec<&str> {
            METHOD_ROLES
                .iter()
                .filter(|(_, r)| *r == role)
                .map(|(n, _)| *n)
                .collect()
        };
        assert_eq!(of(Role::Mining), ["getblocktemplate", "submitblock"]);
        assert_eq!(of(Role::Wallet), ["sendrawtransaction"]);
        // Every method that writes a file, stops the node, mines, or changes the chain, the
        // mempool's file, peers or bans; and every one that shows peers' or the node's own
        // network addresses.
        assert_eq!(
            of(Role::Admin),
            [
                "addnode",
                "addpeeraddress",
                "clearbanned",
                "disconnectnode",
                "dumptxoutset",
                "generatetoaddress",
                "getaddednodeinfo",
                "getnetworkinfo",
                "getnodeaddresses",
                "getpeerinfo",
                "invalidateblock",
                "listbanned",
                "loadtxoutset",
                "reconsiderblock",
                "savemempool",
                "setban",
                "setnetworkactive",
                "stop",
            ]
        );
        // Counts of peers stay readable.
        for m in ["getconnectioncount", "gethealth"] {
            assert_eq!(required_role(m), Some(Role::Read), "{m}");
        }
        // What REST serves.
        for m in [
            "getblockchaininfo",
            "getblock",
            "getblockheader",
            "getblockhash",
            "getmempoolinfo",
            "getrawmempool",
        ] {
            assert_eq!(required_role(m), Some(Role::Read), "{m}");
        }
    }

    /// The Rust files under `path` (a file or a directory), relative to the workspace root.
    fn rust_files(path: &Path, out: &mut Vec<std::path::PathBuf>) {
        if path.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for p in entries {
                rust_files(&p, out);
            }
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path.to_owned());
        }
    }

    /// The node methods a client's source calls: `.call("name"` and `.request("name"`, in the
    /// files under `paths` but not those named in `except`.
    fn calls_in(paths: &[&str], except: &[&str]) -> BTreeSet<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for p in paths {
            rust_files(&root.join(p), &mut files);
        }
        files.retain(|f| !except.iter().any(|e| f.ends_with(e)));
        assert!(!files.is_empty(), "no source under {paths:?}");
        let mut out = BTreeSet::new();
        for f in files {
            let text =
                std::fs::read_to_string(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
            for marker in [".call(\"", ".request(\""] {
                for rest in text.split(marker).skip(1) {
                    if let Some((name, _)) = rest.split_once('"') {
                        out.insert(name.to_owned());
                    }
                }
            }
        }
        out
    }

    /// The services that talk to the node work with the role their deployment gives them: the
    /// explorer `read` (and its wallet service's broadcast, alone in `broadcast.rs`, `wallet`), the pool and the miner `mining`, the wallet service `wallet` (its node
    /// client, `node.rs`; the rest of it is the wallet's own API). Each client's calls are read
    /// from its source, so a new call outside its role fails here.
    #[test]
    fn each_service_calls_only_what_its_role_allows() {
        type Client<'a> = (&'a str, Role, &'a [&'a str], &'a [&'a str], &'a [&'a str]);
        let clients: [Client<'_>; 5] = [
            (
                "ltr-explorer",
                Role::Read,
                &["bins/ltr-explorer/src"],
                // The read credential never sends: broadcast.rs has its own entry below.
                &["bins/ltr-explorer/src/broadcast.rs"],
                &[
                    "estimatesmartfee",
                    "getbestblockhash",
                    "getblock",
                    "getblockchaininfo",
                    "getblockcount",
                    "getblockhash",
                    "gethealth",
                    "getmempoolinfo",
                    "getrawmempool",
                    "getrawtransaction",
                    "gettxoutsetinfo",
                ],
            ),
            // The wallet service's broadcast: its own file, its own credential (role `wallet`).
            (
                "ltr-explorer (broadcast)",
                Role::Wallet,
                &["bins/ltr-explorer/src/broadcast.rs"],
                &[],
                &["sendrawtransaction"],
            ),
            (
                "ltr-pool",
                Role::Mining,
                &["bins/ltr-pool/src"],
                // The payout wallet talks to ltr-walletd, not to the node.
                &["bins/ltr-pool/src/payout_wallet.rs"],
                &[
                    "getblockcount",
                    "getblockhash",
                    "getblocktemplate",
                    "submitblock",
                ],
            ),
            (
                "ltr-miner",
                Role::Mining,
                &["bins/ltr-miner/src"],
                &[],
                &["getblocktemplate", "submitblock"],
            ),
            (
                "ltr-walletd",
                Role::Wallet,
                &["bins/ltr-walletd/src/node.rs"],
                &[],
                &[
                    "estimatesmartfee",
                    "getbestblockhash",
                    "getblock",
                    "getblockchaininfo",
                    "getblockcount",
                    "getblockhash",
                    "getblockheader",
                    "getmempoolentry",
                    "getrawmempool",
                    "getrawtransaction",
                    "sendrawtransaction",
                ],
            ),
        ];
        for (client, role, files, except, known) in clients {
            let found = calls_in(files, except);
            for m in known {
                assert!(
                    found.contains(*m),
                    "{client} no longer calls {m}: update this test"
                );
            }
            for m in &found {
                assert!(
                    allowed(role, m),
                    "{client} calls {m}, which the {role} role does not allow"
                );
            }
            // Nothing beyond the role is needed: one role less would not do.
            if role != Role::Read {
                assert!(
                    found.iter().any(|m| !allowed(Role::Read, m)),
                    "{client} needs only read"
                );
            }
        }
    }
}
