//! `/api/region`: the language hint, from a country file built here (the MaxMind DB format,
//! which DB-IP Lite uses), without a node.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::match_single_binding,
    clippy::doc_markdown
)]

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use ltr_explorer::Explorer;
use ltr_explorer::api::{self, ClientIp, SiteOrigins, VisitorCaps};
use ltr_explorer::index::Index;
use ltr_explorer::node::NodeClient;
use ltr_explorer::region::Region;
use ltr_primitives::Network;
use ltr_rpc::client::Client;
use serde_json::Value;

/// A MaxMind DB file (IPv6 tree, 24-bit records) placing each network in a country.
fn mmdb(networks: &[(&str, &str)]) -> Vec<u8> {
    enum Rec {
        Empty,
        Node(usize),
        Data(usize),
    }
    let mut countries: Vec<&str> = Vec::new();
    let mut tree: Vec<[Rec; 2]> = vec![[Rec::Empty, Rec::Empty]];
    for (net, country) in networks {
        let (addr, len) = net.split_once('/').unwrap();
        let len: usize = len.parse().unwrap();
        let (bits, len): (u128, usize) = match addr.parse::<IpAddr>().unwrap() {
            // IPv4 lives under ::/96.
            IpAddr::V4(v4) => (u128::from(u32::from(v4)), 96 + len),
            IpAddr::V6(v6) => (u128::from(v6), len),
        };
        let data = countries
            .iter()
            .position(|c| c == country)
            .unwrap_or_else(|| {
                countries.push(country);
                countries.len() - 1
            });
        let mut at = 0;
        for i in 0..len {
            let bit = usize::from((bits >> (127 - i)) & 1 == 1);
            if i + 1 == len {
                tree[at][bit] = Rec::Data(data);
            } else {
                at = if let Rec::Node(n) = tree[at][bit] {
                    n
                } else {
                    tree.push([Rec::Empty, Rec::Empty]);
                    let n = tree.len() - 1;
                    tree[at][bit] = Rec::Node(n);
                    n
                };
            }
        }
    }
    // The data section: one map {country: {iso_code}} per country.
    let text = |s: &str| {
        let mut v = vec![0x40 | u8::try_from(s.len()).unwrap()];
        v.extend_from_slice(s.as_bytes());
        v
    };
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    for c in &countries {
        offsets.push(data.len());
        data.push(0xE1);
        data.extend(text("country"));
        data.push(0xE1);
        data.extend(text("iso_code"));
        data.extend(text(c));
    }
    let count = tree.len();
    let mut out = Vec::new();
    for node in &tree {
        let value = |r: &Rec| -> u32 {
            u32::try_from(match r {
                Rec::Empty => count,
                Rec::Node(n) => *n,
                Rec::Data(d) => count + 16 + offsets[*d],
            })
            .unwrap()
        };
        let (l, r) = (value(&node[0]), value(&node[1]));
        out.extend_from_slice(&l.to_be_bytes()[1..]);
        out.extend_from_slice(&r.to_be_bytes()[1..]);
    }
    out.extend_from_slice(&[0; 16]);
    out.extend(data);
    out.extend_from_slice(b"\xAB\xCD\xEFMaxMind.com");
    let uint = |kind: u8, n: u32| {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count().min(3);
        let mut v = vec![(kind << 5) | u8::try_from(4 - skip).unwrap()];
        v.extend_from_slice(&bytes[skip..]);
        v
    };
    out.push(0xE9);
    for (k, v) in [
        ("binary_format_major_version", uint(5, 2)),
        ("binary_format_minor_version", uint(5, 0)),
        // A uint64 is an extended type: size 4, then the type minus 7.
        (
            "build_epoch",
            [vec![4, 2], 1_700_000_000u32.to_be_bytes().to_vec()].concat(),
        ),
        ("database_type", text("DBIP-Country-Lite")),
        ("description", vec![0xE0]),
        ("ip_version", uint(5, 6)),
        ("languages", vec![0x00, 0x04]),
        ("node_count", uint(6, u32::try_from(count).unwrap())),
        ("record_size", uint(5, 24)),
    ] {
        out.extend(text(k));
        out.extend(v);
    }
    out
}

struct Served {
    base: String,
    agent: ureq::Agent,
    _rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

fn serve(db: Option<&[u8]>, cors: &[&str]) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::open(
        &dir.path().join("i.redb"),
        ltr_consensus::params(Network::Regtest),
    )
    .unwrap();
    let node = NodeClient::new(Client::with_user(
        "http://127.0.0.1:9/",
        "u",
        "p",
        Duration::from_secs(1),
    ));
    let mut ex = Explorer::new(ltr_consensus::params(Network::Regtest), index, node);
    if let Some(bytes) = db {
        let path = dir.path().join("country.mmdb");
        std::fs::write(&path, bytes).unwrap();
        ex = ex.with_region(Region::open(&path).unwrap());
    }
    let app = api::router_with(
        Arc::new(ex),
        None,
        None,
        SiteOrigins::parse(&cors.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()).unwrap(),
        ClientIp {
            header: Some("X-Forwarded-For".into()),
            trusted: vec!["127.0.0.1".parse().unwrap()],
        },
        VisitorCaps::default(),
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    Served {
        base,
        agent: ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into(),
        _rt: rt,
        _dir: dir,
    }
}

impl Served {
    /// `(status, headers, body)` of `/api/region` as seen from `from` (through the proxy header).
    fn region(
        &self,
        from: Option<&str>,
        origin: Option<&str>,
    ) -> (u16, Vec<(String, String)>, Value) {
        let mut req = self.agent.get(&format!("{}/api/region", self.base));
        if let Some(f) = from {
            req = req.header("X-Forwarded-For", f);
        }
        if let Some(o) = origin {
            req = req.header("Origin", o);
        }
        let mut r = req.call().unwrap();
        let headers = r
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
            .collect();
        let status = r.status().as_u16();
        let body = r.body_mut().read_to_string().unwrap();
        (status, headers, serde_json::from_str(&body).unwrap())
    }
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> &'a str {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.as_str())
}

const NETWORKS: [(&str, &str); 11] = [
    ("198.51.100.0/24", "ES"),
    ("203.0.113.0/24", "BR"),
    ("192.0.2.0/25", "RS"),
    ("192.0.2.128/25", "ME"),
    ("100.64.0.0/16", "MK"),
    ("100.65.0.0/16", "XK"),
    ("100.66.0.0/16", "US"),
    ("100.67.0.0/16", "DE"),
    ("2001:db8::/32", "JP"),
    ("2001:db9::/32", "EG"),
    ("100.68.0.0/16", "RU"),
];

#[test]
fn a_visitor_gets_the_language_of_their_country_and_nothing_else() {
    let s = serve(Some(&mmdb(&NETWORKS)), &[]);
    for (ip, language) in [
        ("198.51.100.7", Some("es")),
        ("203.0.113.9", Some("pt-BR")),
        ("100.65.1.1", Some("sq")),
        ("100.67.1.1", Some("de")),
        ("100.68.1.1", Some("ru")),
        ("2001:db8::5", Some("ja")),
        ("2001:db9::5", Some("ar")),
        // English-speaking: no hint to offer.
        ("100.66.1.1", None),
        // Serbia, Montenegro and North Macedonia never choose a language.
        ("192.0.2.10", None),
        ("192.0.2.200", None),
        ("100.64.1.1", None),
        // The file does not place it.
        ("8.8.8.8", None),
        ("::ffff:198.51.100.7", Some("es")),
    ] {
        let (status, h, v) = s.region(Some(ip), None);
        assert_eq!(status, 200, "{ip}");
        assert_eq!(header(&h, "cache-control"), "no-store", "{ip}");
        assert_eq!(v, serde_json::json!({ "language": language }), "{ip}");
    }
    // No forwarded address, so the visitor is the local proxy: not looked up.
    let (_, _, v) = s.region(None, None);
    assert_eq!(v["language"], Value::Null);
}

#[test]
fn without_a_country_file_the_answer_is_no_hint() {
    let s = serve(None, &[]);
    let (status, _, v) = s.region(Some("198.51.100.7"), None);
    assert_eq!((status, v), (200, serde_json::json!({ "language": null })));
}

#[test]
fn only_the_named_sites_may_read_it_from_a_browser() {
    let s = serve(Some(&mmdb(&NETWORKS)), &["https://lataris.test"]);
    let (_, h, _) = s.region(Some("198.51.100.7"), Some("https://lataris.test"));
    assert_eq!(
        header(&h, "access-control-allow-origin"),
        "https://lataris.test"
    );
    let (_, h, _) = s.region(Some("198.51.100.7"), Some("https://other.test"));
    assert_eq!(header(&h, "access-control-allow-origin"), "");
}

#[test]
fn a_file_that_is_not_a_country_file_is_refused_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.mmdb");
    std::fs::write(&path, b"not a database").unwrap();
    assert!(Region::open(&path).is_err());
    // One that is not there yet (the monthly refresh has not run): no hint, no error.
    let missing = Region::open(&dir.path().join("missing.mmdb")).unwrap();
    assert!(!missing.is_loaded());
    assert_eq!(missing.language("198.51.100.7".parse().unwrap()), None);
}

static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct LogWriter;

impl std::io::Write for LogWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn the_visitors_address_is_never_logged() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("ltr_explorer=trace"))
            .with_writer(|| LogWriter)
            .with_ansi(false)
            .init();
    });
    let s = serve(Some(&mmdb(&NETWORKS)), &[]);
    for ip in ["198.51.100.77", "2001:db8::77", "8.8.4.4"] {
        s.region(Some(ip), None);
    }
    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    for ip in ["198.51.100.77", "2001:db8::77", "8.8.4.4", "127.0.0.1"] {
        assert!(!log.contains(ip), "the log holds {ip}: {log}");
    }
}
