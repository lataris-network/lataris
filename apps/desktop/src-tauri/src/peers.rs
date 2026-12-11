//! The peer list: what the node's `getpeerinfo` says about each connection, reduced to what a
//! person can use. A peer's address is not kept: the list shows the kind of network, which way the
//! connection was made, how it is encrypted and how fast it answers.

use serde::Serialize;
use serde_json::Value;

/// One connected peer, as the screen shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PeerView {
    /// The kind of address: `ipv4`, `ipv6`, `onion`, `i2p` or `other`.
    pub class: &'static str,
    /// Whether the peer connected to this node (`true`) or this node connected to it.
    pub inbound: bool,
    /// How the node reached or accepted it: `inbound`, `outbound`, `manual`, `block-relay-only` or
    /// `feeler`.
    pub connection: String,
    /// The encryption of the connection: `v2` (encrypted), `v1` (plain) or `unknown`.
    pub transport: &'static str,
    /// The last ping time in milliseconds, once measured.
    pub ping_ms: Option<u64>,
    /// The chain height the peer showed when it connected.
    pub height: Option<u64>,
}

fn class_of(network: &str) -> &'static str {
    match network {
        "ipv4" => "ipv4",
        "ipv6" => "ipv6",
        "onion" => "onion",
        "i2p" => "i2p",
        _ => "other",
    }
}

fn transport_of(v: &str) -> &'static str {
    match v {
        "v2" => "v2",
        "v1" => "v1",
        _ => "unknown",
    }
}

/// The peers that finished their handshake, in the order the node lists them; at most `max`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a ping in seconds, non-negative and finite, becomes whole milliseconds"
)]
pub fn parse(list: &[Value], max: usize) -> Vec<PeerView> {
    list.iter()
        .filter(|p| p.get("handshake").and_then(Value::as_bool) != Some(false))
        .take(max)
        .map(|p| {
            let connection = p
                .get("connection_type")
                .and_then(Value::as_str)
                .unwrap_or("outbound");
            PeerView {
                class: class_of(p.get("network").and_then(Value::as_str).unwrap_or("")),
                inbound: p
                    .get("inbound")
                    .and_then(Value::as_bool)
                    .unwrap_or(connection == "inbound"),
                connection: connection.to_owned(),
                transport: transport_of(
                    p.get("transport_protocol_type")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                ),
                ping_ms: p
                    .get("pingtime")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    // Seconds to whole milliseconds; a ping is never near the limits of a u64.
                    .map(|s| (s * 1_000.0).round() as u64),
                height: p.get("startingheight").and_then(Value::as_u64),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn peers_are_reduced_to_class_direction_transport_and_ping() {
        let list = vec![
            json!({"addr":"203.0.113.9:47433","network":"ipv4","inbound":false,"handshake":true,
                   "connection_type":"outbound","transport_protocol_type":"v2","pingtime":0.0421,
                   "startingheight":812}),
            json!({"addr":"[2001:db8::1]:47433","network":"ipv6","inbound":true,"handshake":true,
                   "connection_type":"inbound","transport_protocol_type":"v1","pingtime":null}),
            json!({"addr":"abcdefgh.onion:47433","network":"onion","inbound":false,"handshake":true,
                   "connection_type":"block-relay-only"}),
            json!({"addr":"198.51.100.1:47433","network":"ipv4","handshake":false}),
        ];
        let v = parse(&list, 100);
        assert_eq!(
            v.len(),
            3,
            "a peer that has not finished its handshake is left out"
        );
        assert_eq!(
            (
                v[0].class,
                v[0].inbound,
                v[0].transport,
                v[0].ping_ms,
                v[0].height
            ),
            ("ipv4", false, "v2", Some(42), Some(812))
        );
        assert_eq!(
            (v[1].class, v[1].inbound, v[1].transport, v[1].ping_ms),
            ("ipv6", true, "v1", None)
        );
        assert_eq!(
            (v[2].class, v[2].connection.as_str(), v[2].transport),
            ("onion", "block-relay-only", "unknown")
        );
        // The address of a peer is not in what the screen gets.
        let shown = serde_json::to_string(&v).unwrap();
        for secret in ["203.0.113.9", "2001:db8", "abcdefgh", "198.51.100.1"] {
            assert!(!shown.contains(secret), "{secret}");
        }
    }

    #[test]
    fn the_list_is_capped_and_odd_values_are_not_trusted() {
        let list: Vec<Value> = (0..300)
            .map(|_| {
                json!({"network":"something-new","handshake":true,"pingtime":-1.0,
                            "transport_protocol_type":"v9"})
            })
            .collect();
        let v = parse(&list, 125);
        assert_eq!(v.len(), 125);
        assert_eq!(v[0].class, "other");
        assert_eq!(v[0].transport, "unknown");
        assert_eq!(v[0].ping_ms, None);
        assert!(parse(&[], 10).is_empty());
    }
}
