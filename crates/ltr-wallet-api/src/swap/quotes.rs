//! Makers and their quotes (swaps design §3.2, §5.1): the signed maker list built into this
//! release, the makers the service was given, and the makers the user adds (kept with the wallet,
//! each pinned to the identity key it showed when added). There is no central book: every maker
//! is asked directly, and the quotes are ranked by what the user gets after both chains' fees.

use ltr_crypto::mldsa::PublicKey;
use ltr_json::json::put_amount;
use ltr_primitives::Amount;
use ltr_swap::btc::build::{HtlcSpend, claim_vsize};
use ltr_swap::btc::fees::FeeRate;
use ltr_swap::btc::script::{HtlcParams, p2wpkh};
use ltr_swap::btc::tx::OutPoint;
use ltr_swap::protocol::InfoResponse;
use ltr_swap::terms::{Direction, Quote, key_hash};
use serde_json::{Value, json};

/// Where a maker came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MakerSource {
    /// The signed maker list of this release.
    List,
    /// Added by the user (or given to the wallet service).
    Added,
}

/// A maker the wallet asks for quotes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Maker {
    /// Its name.
    pub name: String,
    /// Its base URL.
    pub url: String,
    /// Where it came from.
    pub source: MakerSource,
    /// SHA-256 of its identity key (hex): the list's, or the one pinned when it was added.
    pub key_hash: Option<String>,
}

impl Maker {
    /// `{name, url, source}` for the screens.
    pub fn json(&self) -> Value {
        json!({ "name": self.name, "url": self.url, "source": self.source })
    }

    /// Whether `pk` is this maker's identity key (a maker without a pinned hash takes any).
    pub fn is_identity(&self, pk: &PublicKey) -> bool {
        self.key_hash
            .as_ref()
            .is_none_or(|h| h.eq_ignore_ascii_case(&hex::encode(key_hash(pk))))
    }
}

/// A maker's base URL, checked: `https://`, or plain `http://` to this computer only (a maker
/// run beside the wallet, as in a local test).
pub fn check_url(url: &str) -> Result<String, String> {
    let u = url.trim().trim_end_matches('/');
    let host_of = |rest: &str| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if host.starts_with('[') {
            host.split(']')
                .next()
                .map_or_else(String::new, |h| format!("{h}]"))
        } else {
            host.split(':').next().unwrap_or("").to_owned()
        }
    };
    if u.chars().any(char::is_whitespace) {
        return Err("a maker's address has no spaces".into());
    }
    if let Some(rest) = u.strip_prefix("https://") {
        if host_of(rest).is_empty() {
            return Err("the maker's address has no host".into());
        }
        return Ok(u.to_owned());
    }
    if let Some(rest) = u.strip_prefix("http://")
        && matches!(host_of(rest).as_str(), "127.0.0.1" | "localhost" | "[::1]")
    {
        return Ok(u.to_owned());
    }
    Err(
        "a maker's address starts with https:// (plain http:// only for a maker on this computer)"
            .into(),
    )
}

/// The makers a user added, as kept in the wallet (swap setting `makers`).
pub fn parse_added(bytes: Option<&[u8]>) -> Vec<Maker> {
    bytes
        .and_then(|b| serde_json::from_slice::<Vec<Maker>>(b).ok())
        .unwrap_or_default()
}

/// A maker's identity key from its `/v1/info`, checked against what the wallet knows of it.
pub fn identity_of(maker: &Maker, info: &InfoResponse) -> Result<PublicKey, String> {
    let bytes = hex::decode(&info.identity_pk).map_err(|_| "a bad identity key".to_owned())?;
    let pk = PublicKey::from_slice(&bytes).map_err(|_| "a bad identity key".to_owned())?;
    if !maker.is_identity(&pk) {
        return Err("its identity key is not the one this wallet knows for it".into());
    }
    Ok(pk)
}

/// The network fees around one quote, on each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fees {
    /// Of this wallet's lock, on the pay chain.
    pub pay: u64,
    /// Of this wallet's claim, on the get chain.
    pub get: u64,
}

/// The virtual size of a swap's Bitcoin funding from one deposit (a P2WPKH input; the HTLC, the
/// memo and change outputs).
pub const BTC_FUNDING_VSIZE: u64 = 250;
/// The length of a taker's claim leaf on Lataris (version 1, one key: 3 + 1,953 + 12 + 32).
pub const LTR_CLAIM_LEAF_LEN: usize = 2_000;

/// The weight-based estimate of a Lataris payment from one P2PQH coin to the tree, the memo and
/// change, in virtual bytes.
pub fn ltr_funding_vsize() -> u64 {
    let witness = ltr_crypto::PUBLIC_KEY_LEN + ltr_crypto::SIGNATURE_LEN + 8;
    let base = 41 + 3 * 120 + 16;
    u64::try_from((base * 4 + witness).div_ceil(4)).unwrap_or(u64::MAX)
}

/// The Bitcoin claim's fee at `rate` (to a P2WPKH address).
pub fn btc_claim_fee(rate: FeeRate) -> u64 {
    let spend = HtlcSpend {
        outpoint: OutPoint {
            txid: [0; 32],
            vout: 0,
        },
        value: 0,
        params: HtlcParams {
            hash_lock: [0; 32],
            claim_pk: [2; 33],
            refund_pk: [3; 33],
            lock_time: 1_800_000_000,
        },
    };
    rate.max(FeeRate::MIN_RELAY)
        .fee_for(claim_vsize(&spend, &p2wpkh(&[2; 33])))
        .unwrap_or(u64::MAX)
}

/// LTR (in units) per 1 BTC for `ltr` units against `sats`.
pub fn ltr_per_btc(ltr: u64, sats: u64) -> u64 {
    if sats == 0 {
        return 0;
    }
    u64::try_from(u128::from(ltr) * 100_000_000 / u128::from(sats)).unwrap_or(u64::MAX)
}

/// One quote's row for the screens: what is paid and got, both fees, the rate before and after
/// them, and its expiry. `None` when the fees eat what the maker locks.
pub fn quote_row(
    maker: &Maker,
    signed: &ltr_swap::terms::Signed,
    q: &Quote,
    fees: Fees,
    limits: (u64, u64),
    now: u64,
) -> Option<Value> {
    let get = q.amount_c2.checked_sub(fees.get)?;
    let (pay_asset, get_asset, rate, effective) = match q.direction {
        Direction::SellLtrForBtc => (
            "LTR",
            "BTC",
            ltr_per_btc(q.amount_c1, q.amount_c2),
            ltr_per_btc(q.amount_c1.saturating_add(fees.pay), get),
        ),
        Direction::SellBtcForLtr => (
            "BTC",
            "LTR",
            ltr_per_btc(q.amount_c2, q.amount_c1),
            ltr_per_btc(get, q.amount_c1.saturating_add(fees.pay)),
        ),
    };
    let mut v = json!({
        "maker": maker.json(),
        "quote": signed,
        "pay_asset": pay_asset,
        "get_asset": get_asset,
        "expires": q.expires,
        "expires_in": q.expires.saturating_sub(now),
    });
    for (k, units) in [
        ("pay", q.amount_c1),
        ("pay_fee", fees.pay),
        ("maker_locks", q.amount_c2),
        ("get_fee", fees.get),
        ("get", get),
        ("rate", rate),
        ("effective_rate", effective),
        ("min", limits.0),
        ("max", limits.1),
    ] {
        put_amount(&mut v, k, Amount::from_units(units));
    }
    Some(v)
}

/// Best first: most got after fees, then the latest expiry.
pub fn rank(rows: &mut [Value]) {
    let key = |v: &Value| {
        (
            v.get("get_units").and_then(Value::as_u64).unwrap_or(0),
            v.get("expires").and_then(Value::as_u64).unwrap_or(0),
        )
    };
    rows.sort_by_key(|v| std::cmp::Reverse(key(v)));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_primitives::Network;
    use ltr_swap::chain::ChainTip;
    use ltr_swap::net::{BtcNetwork, SwapNetworks};

    fn maker(name: &str) -> Maker {
        Maker {
            name: name.into(),
            url: format!("https://{name}.example"),
            source: MakerSource::List,
            key_hash: None,
        }
    }

    fn quote(direction: Direction, c1: u64, c2: u64, expires: u64) -> Quote {
        let tip = ChainTip {
            height: 1,
            hash: [0; 32],
            time: 0,
            mtp: 0,
        };
        Quote {
            quote_id: [1; 16],
            networks: SwapNetworks {
                lataris: Network::Regtest,
                bitcoin: BtcNetwork::Regtest,
            },
            direction,
            amount_c1: c1,
            amount_c2: c2,
            expires,
            lataris_tip: tip,
            bitcoin_tip: tip,
        }
    }

    fn signed() -> ltr_swap::terms::Signed {
        ltr_swap::terms::Signed {
            bytes: vec![1],
            signature: vec![2],
        }
    }

    #[test]
    fn effective_rate_counts_both_fees() {
        // 800 LTR for 0.00192933 BTC; 5,420 units to lock, 1,240 sats to claim (the comp's).
        let q = quote(Direction::SellLtrForBtc, 80_000_000_000, 192_933, 1_041);
        let row = quote_row(
            &maker("halden"),
            &signed(),
            &q,
            Fees {
                pay: 5_420,
                get: 1_240,
            },
            (1, u64::MAX),
            1_000,
        )
        .unwrap();
        assert_eq!(row["get_units"], 191_693);
        assert_eq!(row["get"], "0.00191693");
        assert_eq!(row["expires_in"], 41);
        assert_eq!(row["pay_asset"], "LTR");
        // 1 BTC = 414 651.7 LTR before fees, 417 334.0 after.
        assert_eq!(row["rate_units"], ltr_per_btc(80_000_000_000, 192_933));
        assert_eq!(row["rate"], "414651.71847221");
        assert_eq!(row["effective_rate"], "417333.99456422");
        assert_eq!(
            row["effective_rate_units"],
            ltr_per_btc(80_000_005_420, 191_693)
        );
        assert!(row["effective_rate_units"].as_u64() > row["rate_units"].as_u64());
        // Buying LTR, the fees lower the LTR got per BTC.
        let q = quote(Direction::SellBtcForLtr, 100_000, 41_000_000_000, 2_000);
        let row = quote_row(
            &maker("k"),
            &signed(),
            &q,
            Fees {
                pay: 500,
                get: 700_000,
            },
            (1, u64::MAX),
            1_000,
        )
        .unwrap();
        assert!(row["effective_rate_units"].as_u64() < row["rate_units"].as_u64());
        assert_eq!(row["get_units"], 41_000_000_000_u64 - 700_000);
        // Fees above what the maker locks: no row.
        let q = quote(Direction::SellLtrForBtc, 1_000, 100, 2_000);
        assert!(
            quote_row(
                &maker("x"),
                &signed(),
                &q,
                Fees { pay: 1, get: 101 },
                (1, 9),
                0
            )
            .is_none()
        );
    }

    #[test]
    fn quotes_rank_by_what_you_get_after_fees() {
        let fees = Fees {
            pay: 10,
            get: 1_000,
        };
        let mut rows: Vec<Value> = [
            ("kestrel", 190_652, 2_000),
            ("halden", 192_933, 1_041),
            ("testnet", 192_438, 1_178),
        ]
        .iter()
        .map(|(n, c2, exp)| {
            quote_row(
                &maker(n),
                &signed(),
                &quote(Direction::SellLtrForBtc, 80_000_000_000, *c2, *exp),
                fees,
                (1, u64::MAX),
                1_000,
            )
            .unwrap()
        })
        .collect();
        rank(&mut rows);
        let names: Vec<_> = rows
            .iter()
            .map(|r| r["maker"]["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["halden", "testnet", "kestrel"]);
    }

    #[test]
    fn addswapmaker_refuses_plain_http() {
        assert_eq!(
            check_url(" https://maker.example/ ").unwrap(),
            "https://maker.example"
        );
        assert_eq!(
            check_url("http://127.0.0.1:8123").unwrap(),
            "http://127.0.0.1:8123"
        );
        assert!(check_url("http://localhost/").is_ok());
        assert!(check_url("http://[::1]:9/").is_ok());
        for bad in [
            "http://maker.example",
            "http://127.0.0.1.evil.example",
            "http://localhost.evil.example:80",
            "ftp://maker.example",
            "maker.example",
            "https://",
            "https://a b",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pinned_maker_takes_only_its_own_key() {
        let a = ltr_crypto::mldsa::SecretKey::from_seed(&[1; 32]).public_key();
        let b = ltr_crypto::mldsa::SecretKey::from_seed(&[2; 32]).public_key();
        let m = Maker {
            key_hash: Some(hex::encode(key_hash(&a))),
            ..maker("p")
        };
        assert!(m.is_identity(&a));
        assert!(!m.is_identity(&b));
        assert!(maker("unpinned").is_identity(&b));
    }

    #[test]
    fn a_ltr_funding_is_about_one_key_and_one_signature() {
        let v = ltr_funding_vsize();
        assert!((1_300..2_000).contains(&v), "{v}");
        assert!(btc_claim_fee(FeeRate(1_000)) > 100);
    }
}
