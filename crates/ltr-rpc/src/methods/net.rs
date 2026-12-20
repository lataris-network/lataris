//! Network methods: peers, `addnode`, bans, network on/off ([P2P-8] … [P2P-11]).

use std::net::{IpAddr, SocketAddr};

use ltr_node::{Node, now};
use ltr_p2p::{AddNode, NetworkInfo, P2p, PeerInfo, Stopped};
use serde_json::{Value, json};

use super::{Params, R};
use crate::error::{
    CLIENT_INVALID_IP_OR_SUBNET, CLIENT_NODE_ALREADY_ADDED, CLIENT_NODE_NOT_CONNECTED,
    INVALID_PARAMETER, MISC_ERROR, P2P_DISABLED, RpcError,
};
use crate::health::AddressCounts;

/// The network methods, for `help`.
pub(crate) const NET_METHODS: &[&str] = &[
    "addnode",
    "addpeeraddress",
    "clearbanned",
    "disconnectnode",
    "getaddednodeinfo",
    "getconnectioncount",
    "getnetworkinfo",
    "getnodeaddresses",
    "getpeerinfo",
    "listbanned",
    "setban",
    "setnetworkactive",
];

fn stopped(_: Stopped) -> RpcError {
    RpcError::new(P2P_DISABLED, "the p2p service has stopped")
}

/// `ip:port`, or a bare IP on the network's default port.
/// `ip:port`, `ip`, or an onion or I2P `name[:port]` ([P2P-22]), which is registered with the
/// P2P service so its internal address can be dialled.
fn peer_addr(node: &Node, net: &P2p, s: &str) -> Result<SocketAddr, RpcError> {
    if let Some((o, internal)) = ltr_p2p::overlay::parse_peer(s, node.network().default_p2p_port())
    {
        net.register_overlay(o).map_err(stopped)?;
        return Ok(internal);
    }
    s.parse::<SocketAddr>()
        .or_else(|_| {
            s.parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, node.network().default_p2p_port()))
        })
        .map_err(|_| RpcError::new(INVALID_PARAMETER, format!("{s} is not an ip:port address")))
}

fn peer_json(p: &PeerInfo) -> Value {
    json!({
        "id": p.id,
        "addr": p.name.as_ref().map_or_else(|| p.addr.to_string(), |n| format!("{n}:{}", p.addr.port())),
        // [P2P-26]; `onion` too for a peer on the onion listener ([P2P-27]).
        "network": p.network,
        "mapped_as": p.mapped_as,
        "addrlisten": p.listen_addr.map(|a| a.to_string()),
        "connection_type": p.kind,
        "inbound": p.inbound,
        "handshake": p.handshake_done,
        "version": p.protocol,
        "services": format!("{:016x}", p.services),
        "subver": p.user_agent,
        "startingheight": p.start_height,
        "synced_headers": p.synced_headers,
        "conntime": p.conn_time,
        "lastrecv_secs_ago": p.last_recv_secs,
        "bytessent": p.bytes_sent,
        "bytesrecv": p.bytes_recv,
        "pingtime": p.ping.map(|d| d.as_secs_f64()),
        "misbehavior": p.score,
        "inflight_blocks": p.blocks_in_flight,
        "relaytxes": p.relay,
        "transport_protocol_type": p.transport,
        "session_id": p.session_id.map(hex::encode),
        "authenticated": p.authenticated,
        // [OPS-1]: the peer's clock minus ours, from its `version`.
        "timeoffset": p.time_offset,
    })
}

/// The `getnetworkinfo` result: the node's network summary, with the counts of the addresses its
/// address manager holds ([`AddressCounts`]) and never the addresses.
fn network_info_json(i: &NetworkInfo) -> Value {
    let mut v = json!({
        "subversion": i.user_agent,
        "p2p_fingerprint": hex::encode(i.fingerprint),
        "protocolversion": ltr_p2p::wire::PROTOCOL_VERSION,
        "localaddress": i.local_addr.map(|a| a.to_string()),
        "proxy": i.proxy.map(|a| a.to_string()),
        "onlynet": i.onlynet.iter().map(|r| r.name()).collect::<Vec<_>>(),
        "onionaddress": i.onion_local_addr.map(|a| a.to_string()),
        "asmap": i.asmap.map(hex::encode),
        "connections": i.connections,
        "connections_in": i.inbound,
        "connections_out": i.outbound,
        "networkactive": i.active,
        "totalbytessent": i.bytes_sent,
        "totalbytesrecv": i.bytes_recv,
    });
    if let Some(o) = v.as_object_mut() {
        AddressCounts::of(i).put(o);
    }
    v
}

/// Run network method `method`; `None` if it is not one.
pub(super) fn call(node: &Node, p2p: Option<&P2p>, method: &str, p: &Params<'_>) -> Option<R> {
    if !NET_METHODS.contains(&method) {
        return None;
    }
    let Some(net) = p2p else {
        return Some(Err(RpcError::new(
            P2P_DISABLED,
            "p2p networking is disabled (--nolisten with no connections, or not started)",
        )));
    };
    Some(dispatch(node, net, method, p))
}

#[allow(clippy::too_many_lines)] // one flat dispatch table, like `methods::call`
fn dispatch(node: &Node, net: &P2p, method: &str, p: &Params<'_>) -> R {
    match method {
        "getconnectioncount" => Ok(json!(net.peers().map_err(stopped)?.len())),
        "getpeerinfo" => Ok(Value::Array(
            net.peers()
                .map_err(stopped)?
                .iter()
                .map(peer_json)
                .collect(),
        )),
        "getnetworkinfo" => Ok(network_info_json(&net.network_info().map_err(stopped)?)),
        "setnetworkactive" => {
            let active = p
                .get(0)
                .and_then(Value::as_bool)
                .ok_or_else(|| RpcError::params("parameter 1 (state) must be true or false"))?;
            net.set_network_active(active).map_err(stopped)?;
            Ok(json!(active))
        }
        "addnode" => {
            let addr = peer_addr(node, net, p.str(0, "node")?)?;
            let only = net.network_info().map_err(stopped)?.onlynet;
            if p.str(1, "command")? != "remove" && !ltr_p2p::onlynet::allows(&only, &addr) {
                return Err(RpcError::new(
                    INVALID_PARAMETER,
                    format!(
                        "{addr} is on network {}, which --onlynet leaves out",
                        ltr_p2p::onlynet::Reach::of(&addr)
                    ),
                ));
            }
            let cmd = match p.str(1, "command")? {
                "add" => AddNode::Add,
                "remove" => AddNode::Remove,
                "onetry" => AddNode::OneTry,
                other => {
                    return Err(RpcError::params(format!(
                        "command must be add, remove or onetry, not {other}"
                    )));
                }
            };
            net.add_node(addr, cmd).map_err(stopped)?.map_err(|m| {
                let code = if cmd == AddNode::Add {
                    CLIENT_NODE_ALREADY_ADDED
                } else {
                    crate::error::CLIENT_NODE_NOT_ADDED
                };
                RpcError::new(code, m)
            })?;
            Ok(Value::Null)
        }
        "getaddednodeinfo" => {
            let mut out = Vec::new();
            for (a, connected) in net.added_nodes().map_err(stopped)? {
                let shown = net.display_addr(a).map_err(stopped)?;
                out.push(json!({ "addednode": shown, "connected": connected }));
            }
            Ok(Value::Array(out))
        }
        "disconnectnode" => {
            let addr = match p.get(0).and_then(Value::as_str) {
                Some(s) if !s.is_empty() => Some(peer_addr(node, net, s)?),
                _ => None,
            };
            let id = p.get(1).and_then(Value::as_u64);
            if addr.is_none() && id.is_none() {
                return Err(RpcError::params("give an address or a node id"));
            }
            if net.disconnect(id, addr).map_err(stopped)? {
                Ok(Value::Null)
            } else {
                Err(RpcError::new(
                    CLIENT_NODE_NOT_CONNECTED,
                    "node not found in connected nodes",
                ))
            }
        }
        "setban" => {
            let ip: IpAddr = p
                .str(0, "ip")?
                .parse()
                .map_err(|_| RpcError::new(CLIENT_INVALID_IP_OR_SUBNET, "invalid IP address"))?;
            match p.str(1, "command")? {
                "add" => {
                    let secs = p.u64_or(2, "bantime", ltr_p2p::DISCOURAGE_SECS)?;
                    let absolute = p.bool_or(3, "absolute", false)?;
                    let until = if absolute {
                        secs
                    } else {
                        now().saturating_add(if secs == 0 {
                            ltr_p2p::DISCOURAGE_SECS
                        } else {
                            secs
                        })
                    };
                    net.ban(ip, until).map_err(stopped)?;
                    Ok(Value::Null)
                }
                "remove" => {
                    if net.unban(ip).map_err(stopped)? {
                        Ok(Value::Null)
                    } else {
                        Err(RpcError::new(
                            CLIENT_INVALID_IP_OR_SUBNET,
                            "IP was not banned",
                        ))
                    }
                }
                other => Err(RpcError::params(format!(
                    "command must be add or remove, not {other}"
                ))),
            }
        }
        "listbanned" => Ok(Value::Array(
            net.banned()
                .map_err(stopped)?
                .into_iter()
                .map(|(ip, until)| json!({ "address": ip.to_string(), "banned_until": until }))
                .collect(),
        )),
        "clearbanned" => {
            net.clear_banned().map_err(stopped)?;
            Ok(Value::Null)
        }
        "getnodeaddresses" => {
            let count = usize::try_from(p.u64_or(0, "count", 1)?).unwrap_or(usize::MAX);
            Ok(Value::Array(
                net.node_addresses(count.min(ltr_p2p::wire::MAX_ADDRS))
                    .map_err(stopped)?
                    .into_iter()
                    .map(|a| {
                        json!({
                            "time": a.time,
                            "services": a.services,
                            "address": a.addr.ip().to_string(),
                            "port": a.addr.port(),
                        })
                    })
                    .collect(),
            ))
        }
        "addpeeraddress" => {
            let ip: IpAddr = p
                .str(0, "address")?
                .parse()
                .map_err(|_| RpcError::new(CLIENT_INVALID_IP_OR_SUBNET, "invalid IP address"))?;
            let port = u16::try_from(p.u64(1, "port")?)
                .map_err(|_| RpcError::params("port out of range"))?;
            let added = net
                .add_address(SocketAddr::new(ip, port))
                .map_err(stopped)?;
            Ok(json!({ "success": added }))
        }
        _ => Err(RpcError::new(
            MISC_ERROR,
            format!("unhandled network method {method}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_p2p::NetworkInfo;
    use ltr_p2p::addrman::NetAddrs;
    use ltr_p2p::onlynet::Reach;

    fn info() -> NetworkInfo {
        let row = |net, known, tried| NetAddrs { net, known, tried };
        NetworkInfo {
            local_addr: None,
            connections: 2,
            inbound: 1,
            outbound: 1,
            known_addresses: 14,
            tried_addresses: 5,
            address_networks: [
                row(Reach::Ipv4, 9, 3),
                row(Reach::Ipv6, 2, 1),
                row(Reach::Onion, 2, 1),
                row(Reach::I2p, 1, 0),
            ],
            active: true,
            bytes_sent: 10,
            bytes_recv: 20,
            user_agent: "/test/".into(),
            fingerprint: [7; 32],
            proxy: None,
            onlynet: Vec::new(),
            onion_local_addr: None,
            asmap: None,
        }
    }

    #[test]
    fn getnetworkinfo_counts_the_addresses_it_knows_by_network_and_lists_none() {
        // covers: [P2P-9] [P2P-26]
        let v = network_info_json(&info());
        assert_eq!(v["known_addresses"], 14);
        assert_eq!(v["tried_addresses"], 5);
        assert_eq!(
            v["address_networks"],
            json!({
                "ipv4": { "known": 9, "tried": 3 },
                "ipv6": { "known": 2, "tried": 1 },
                "onion": { "known": 2, "tried": 1 },
                "i2p": { "known": 1, "tried": 0 },
            })
        );
        // What it printed before is still there.
        assert_eq!(v["connections"], 2);
        assert_eq!(v["p2p_fingerprint"], hex::encode([7u8; 32]));
        assert_eq!(v["totalbytesrecv"], 20);
    }
}
