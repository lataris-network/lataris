//! The links the app opens in the person's browser, and how each is made.
//!
//! The screen never passes a URL. It names a [`Link`], and this module makes the address from
//! fixed parts and the few checked values each link takes (a transaction id, an address, the app's
//! version). So nothing a page, a peer or a file says can send the browser anywhere else, and the
//! bug report carries the three facts it names and nothing more.

use std::fmt::Write as _;

use crate::config::Network;
use crate::deeplink::percent_encode;

/// The help page of questions and answers.
pub const FAQ: &str = "https://lataris.com/faq";
/// The place to ask other people.
pub const DISCUSSIONS: &str = "https://github.com/lataris-network/lataris/discussions";
/// The page to open a bug report.
pub const NEW_ISSUE: &str = "https://github.com/lataris-network/lataris/issues/new";
/// Where test coins are given out.
pub const FAUCET: &str = "https://faucet.lataris.com/";
/// The block explorer.
pub const EXPLORER: &str = "https://explorer.lataris.com";

/// Every address the app may open starts with one of these.
pub const ALLOWED_PREFIXES: [&str; 4] = [
    "https://lataris.com/",
    "https://faucet.lataris.com/",
    "https://explorer.lataris.com/",
    "https://github.com/lataris-network/lataris/",
];

/// A link the screen may ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Questions and answers.
    Faq,
    /// Discussions on GitHub.
    Discussions,
    /// The download page (the update notice).
    Download,
    /// A new bug report, filled with the app's version, the system and the network.
    ReportBug,
    /// The faucet, with the wallet's address filled in. Testnet only.
    Faucet {
        /// A receive address of the wallet.
        address: String,
    },
    /// A transaction in the explorer. Testnet only.
    ExplorerTx {
        /// The transaction id (64 hex digits).
        txid: String,
    },
    /// An address in the explorer. Testnet only.
    ExplorerAddress {
        /// An address of this network.
        address: String,
    },
}

/// What a bug report may say about this computer: the app's version, the system and the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The app's version, `0.1.0`.
    pub version: String,
    /// The system, as `linux x86_64`.
    pub os: String,
    /// The network the app runs, as the app names it (`Testnet`), when it runs one.
    pub network: Option<String>,
}

impl Facts {
    /// The facts of this build and this system.
    pub fn here(network: Option<Network>) -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            network: network.map(|n| n.display_name().to_owned()),
        }
    }
}

/// An address of the test network, as far as it can be told without the checksum.
fn testnet_address(a: &str) -> bool {
    let lower = a.to_ascii_lowercase();
    a == lower
        && a.len() <= 200
        && a.starts_with("tlt1")
        && a.len() >= 12
        && a.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn txid(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether the links that point at test-network services are offered on `network`.
pub const fn testnet_services(network: Network) -> bool {
    matches!(network, Network::Devnet)
}

/// The address to open for `link`, or why there is none.
pub fn url(link: &Link, facts: &Facts, network: Option<Network>) -> Result<String, String> {
    let on_testnet = network.is_some_and(testnet_services);
    match link {
        Link::Faq => Ok(FAQ.to_owned()),
        Link::Discussions => Ok(DISCUSSIONS.to_owned()),
        Link::Download => Ok(crate::update::DOWNLOAD_URL.to_owned()),
        Link::ReportBug => Ok(report_url(facts)),
        Link::Faucet { address } => {
            if !on_testnet {
                return Err("the faucet gives out test coins on Testnet only".to_owned());
            }
            if !testnet_address(address) {
                return Err("that is not a Testnet address".to_owned());
            }
            Ok(format!("{FAUCET}?address={}", percent_encode(address)))
        }
        Link::ExplorerTx { txid: t } => {
            if !on_testnet {
                return Err("the explorer is offered on Testnet only".to_owned());
            }
            if !txid(t) {
                return Err("that is not a transaction id".to_owned());
            }
            Ok(format!("{EXPLORER}/tx/{}", t.to_ascii_lowercase()))
        }
        Link::ExplorerAddress { address } => {
            if !on_testnet {
                return Err("the explorer is offered on Testnet only".to_owned());
            }
            if !testnet_address(address) {
                return Err("that is not a Testnet address".to_owned());
            }
            Ok(format!("{EXPLORER}/address/{}", percent_encode(address)))
        }
    }
}

/// The new-issue page with a body that holds the version, the system and the network, and a place
/// for the person's own words.
pub fn report_url(facts: &Facts) -> String {
    let mut body = format!(
        "App version: {}\nSystem: {}\n",
        clean(&facts.version),
        clean(&facts.os)
    );
    if let Some(n) = &facts.network {
        let _ = writeln!(body, "Network: {}", clean(n));
    }
    body.push_str("\nWhat happened:\n");
    format!("{NEW_ISSUE}?body={}", percent_encode(&body))
}

/// A fact reduced to printable ASCII on one line, so nothing else can ride in it.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .take(64)
        .collect()
}

/// Whether `url` is one the app may hand to the system: https, one of the fixed sites, and
/// nothing a shell or a URL parser could read as something else.
pub fn allowed(url: &str) -> bool {
    url.len() <= 2_048
        && ALLOWED_PREFIXES.iter().any(|p| url.starts_with(p))
        && url.bytes().all(|b| {
            b.is_ascii_graphic()
                && !matches!(
                    b,
                    b'"' | b'\'' | b'`' | b'\\' | b'<' | b'>' | b'^' | b'|' | b'{' | b'}'
                )
        })
        && !url.contains("..")
        && !url.contains('@')
}

#[cfg(test)]
mod tests {
    use super::*;

    const TXID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const ADDR: &str = "tlt1qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3";

    fn facts() -> Facts {
        Facts {
            version: "0.1.0".into(),
            os: "linux x86_64".into(),
            network: Some("Testnet".into()),
        }
    }

    #[test]
    fn the_fixed_links_are_fixed() {
        for (link, want) in [
            (Link::Faq, "https://lataris.com/faq"),
            (
                Link::Discussions,
                "https://github.com/lataris-network/lataris/discussions",
            ),
            (Link::Download, "https://lataris.com/download"),
        ] {
            assert_eq!(url(&link, &facts(), None).unwrap(), want);
            assert!(allowed(want));
        }
    }

    #[test]
    fn the_bug_report_holds_the_version_the_system_and_the_network_only() {
        let u = url(&Link::ReportBug, &facts(), Some(Network::Devnet)).unwrap();
        assert!(u.starts_with("https://github.com/lataris-network/lataris/issues/new?body="));
        assert!(allowed(&u));
        let body = u.split_once("body=").unwrap().1;
        assert_eq!(
            body,
            "App%20version%3A%200.1.0%0ASystem%3A%20linux%20x86_64%0ANetwork%3A%20Testnet%0A%0AWhat%20happened%3A%0A"
        );
        // Without a network the line is left out.
        let f = Facts {
            network: None,
            ..facts()
        };
        assert!(!report_url(&f).contains("Network"));
        // Nothing but printable ASCII rides in a fact.
        let f = Facts {
            version: "0.1.0\nEvil: yes\u{202e}".into(),
            ..facts()
        };
        let u = report_url(&f);
        assert!(!u.contains("Evil%3A%20yes\n") && !u.contains("%E2%80%AE"));
        // Only the three facts and the closing prompt: no path, no user name, no address.
        let words = body_text(&report_url(&facts()));
        assert_eq!(words.lines().filter(|l| l.contains(':')).count(), 4);
    }

    fn body_text(u: &str) -> String {
        let raw = u.split_once("body=").unwrap().1;
        let mut out = Vec::new();
        let b = raw.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                out.push(u8::from_str_radix(&raw[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn test_coin_and_explorer_links_exist_on_testnet_only() {
        let t = Some(Network::Devnet);
        assert_eq!(
            url(
                &Link::Faucet {
                    address: ADDR.into()
                },
                &facts(),
                t
            )
            .unwrap(),
            format!("https://faucet.lataris.com/?address={ADDR}")
        );
        assert_eq!(
            url(&Link::ExplorerTx { txid: TXID.into() }, &facts(), t).unwrap(),
            format!("https://explorer.lataris.com/tx/{TXID}")
        );
        assert_eq!(
            url(
                &Link::ExplorerAddress {
                    address: ADDR.into()
                },
                &facts(),
                t
            )
            .unwrap(),
            format!("https://explorer.lataris.com/address/{ADDR}")
        );
        for other in [Some(Network::Main), Some(Network::Regtest), None] {
            for link in [
                Link::Faucet {
                    address: ADDR.into(),
                },
                Link::ExplorerTx { txid: TXID.into() },
                Link::ExplorerAddress {
                    address: ADDR.into(),
                },
            ] {
                assert!(url(&link, &facts(), other).is_err(), "{link:?} {other:?}");
            }
        }
    }

    #[test]
    fn values_in_a_link_are_checked() {
        let t = Some(Network::Devnet);
        for bad in [
            "",
            "tlt1",
            "lt1qpzry9x8gf2tvdw0s3jn54",
            "tlt1abc?x=1&y=2",
            "tlt1abc/../../x",
            "TLT1QPZRY9X8GF2TVDW0S3",
            "tlt1abc def",
            "tlt1abcdefgh\u{e9}",
        ] {
            assert!(
                url(
                    &Link::Faucet {
                        address: bad.into()
                    },
                    &facts(),
                    t
                )
                .is_err(),
                "{bad:?}"
            );
            assert!(
                url(
                    &Link::ExplorerAddress {
                        address: bad.into()
                    },
                    &facts(),
                    t
                )
                .is_err(),
                "{bad:?}"
            );
        }
        for bad in [
            "",
            "abc",
            &TXID[1..],
            &format!("{TXID}0"),
            &format!("{}g", &TXID[1..]),
            "../../x",
        ] {
            assert!(
                url(&Link::ExplorerTx { txid: bad.into() }, &facts(), t).is_err(),
                "{bad:?}"
            );
        }
        // Capitals in a transaction id are written the way the explorer does.
        let up = TXID.to_ascii_uppercase();
        assert!(
            url(&Link::ExplorerTx { txid: up }, &facts(), t)
                .unwrap()
                .ends_with(TXID)
        );
    }

    #[test]
    fn only_the_fixed_sites_may_be_opened() {
        assert!(allowed("https://lataris.com/download"));
        assert!(allowed("https://explorer.lataris.com/tx/abc"));
        for bad in [
            "http://lataris.com/",
            "https://lataris.com.evil.example/",
            "https://evil.example/https://lataris.com/",
            "https://lataris.com/x y",
            "https://lataris.com/\"; rm -rf ~",
            "https://lataris.com/a|calc",
            "https://lataris.com/a^&calc",
            "https://lataris.com@evil.example/",
            "https://lataris.com/../../etc",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!allowed(bad), "{bad:?}");
        }
        assert!(!allowed(&format!(
            "https://lataris.com/{}",
            "a".repeat(3_000)
        )));
    }
}
