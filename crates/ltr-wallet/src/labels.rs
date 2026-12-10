//! Label export and import in the JSON Lines format of BIP-329 (docs/WALLET.md, "Labels").
//!
//! One JSON object per line: `{"type": "addr" | "tx" | "output", "ref": …, "label": …}`, with
//! `ref` an address, a txid, or `<txid>:<vout>`. An `output` record may also carry
//! `"spendable": false`, which BIP-329 uses for a coin the wallet must not spend: this wallet's
//! frozen coins. Other BIP-329 types (`input`, `pubkey`, `xpub`) and unknown fields are skipped.

use std::str::FromStr;

use ltr_primitives::{ActiveVersions, Address, Network, OutPoint, Txid};
use serde_json::{Map, Value, json};

use crate::error::{Result, WalletError};
use crate::payreq::check_text;

/// The largest label file `importlabels` reads, in bytes.
pub const MAX_LABEL_FILE: usize = 1 << 20;
/// The most records one import may carry.
pub const MAX_LABEL_RECORDS: usize = 20_000;
/// The longest line, in bytes.
pub const MAX_LABEL_LINE: usize = 4_096;

/// What a label is attached to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LabelRef {
    /// An address (the wallet's own or a contact's).
    Addr(Address),
    /// A transaction.
    Tx(Txid),
    /// One output of a transaction.
    Output(OutPoint),
}

impl LabelRef {
    /// The BIP-329 `type`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Addr(_) => "addr",
            Self::Tx(_) => "tx",
            Self::Output(_) => "output",
        }
    }

    /// The BIP-329 `ref`.
    pub fn reference(&self) -> String {
        match self {
            Self::Addr(a) => a.to_string(),
            Self::Tx(t) => t.to_string(),
            Self::Output(o) => outpoint_string(o),
        }
    }

    /// Read a reference: an address valid for `network`, a txid, or `<txid>:<vout>`. Savings
    /// addresses are refused: [`Self::parse_active`] takes them where they are active.
    pub fn parse(text: &str, network: Network) -> Result<Self> {
        Self::parse_active(text, network, ActiveVersions::NONE)
    }

    /// [`Self::parse`], accepting the savings addresses `active` names (ADR 0020).
    pub fn parse_active(text: &str, network: Network, active: ActiveVersions) -> Result<Self> {
        let text = text.trim();
        if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return parse_txid(text).map(Self::Tx);
        }
        if text.contains(':') {
            return parse_outpoint(text).map(Self::Output);
        }
        Address::parse_for_active(text, network, active)
            .map(Self::Addr)
            .map_err(|e| {
                WalletError::Invalid(format!("{text}: not a {} address: {e}", network.name()))
            })
    }
}

/// `<txid>:<vout>`.
pub fn outpoint_string(o: &OutPoint) -> String {
    format!("{}:{}", o.txid, o.vout)
}

fn parse_txid(s: &str) -> Result<Txid> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(WalletError::Invalid(format!(
            "{s}: a txid is 64 hex digits"
        )));
    }
    Txid::from_str(&s.to_ascii_lowercase())
        .map_err(|_| WalletError::Invalid(format!("{s}: a txid is 64 hex digits")))
}

/// Read `<txid>:<vout>`.
pub fn parse_outpoint(s: &str) -> Result<OutPoint> {
    let (txid, vout) = s
        .split_once(':')
        .ok_or_else(|| WalletError::Invalid(format!("{s}: an output is <txid>:<vout>")))?;
    let ok = !vout.is_empty()
        && vout.len() <= 10
        && vout.bytes().all(|b| b.is_ascii_digit())
        && (vout == "0" || !vout.starts_with('0'));
    let vout: u32 =
        vout.parse().ok().filter(|_| ok).ok_or_else(|| {
            WalletError::Invalid(format!("{s}: the output number is not a number"))
        })?;
    Ok(OutPoint::new(parse_txid(txid)?, vout))
}

/// One record of a label file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelRecord {
    /// What it labels.
    pub target: LabelRef,
    /// The label (`None`: the record carries none; an empty label clears one).
    pub label: Option<String>,
    /// For an output: `Some(false)` freezes it, `Some(true)` unfreezes it.
    pub spendable: Option<bool>,
}

impl LabelRecord {
    /// One JSON line.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("type".into(), json!(self.target.kind()));
        m.insert("ref".into(), json!(self.target.reference()));
        if let Some(l) = &self.label {
            m.insert("label".into(), json!(l));
        }
        if let Some(s) = self.spendable {
            m.insert("spendable".into(), json!(s));
        }
        Value::Object(m)
    }
}

/// Records as JSON Lines (one per line, each line ending in `\n`).
pub fn to_jsonl(records: &[LabelRecord]) -> String {
    let mut out = String::new();
    for r in records {
        out.push_str(&r.to_json().to_string());
        out.push('\n');
    }
    out
}

/// A label file, read and checked as a whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelFile {
    /// The records this wallet uses, in file order.
    pub records: Vec<LabelRecord>,
    /// Records of BIP-329 types this wallet does not keep (`input`, `pubkey`, `xpub`, others).
    pub skipped: usize,
}

/// Read a label file for `network`. Any malformed line refuses the whole file (so nothing is
/// half imported), naming the line: not JSON, a missing `type` or `ref`, a reference of the
/// wrong kind or for another network, a label that is not text, too long, or carries control
/// or text-direction characters. Blank lines are ignored.
pub fn parse_jsonl(text: &str, network: Network) -> Result<LabelFile> {
    parse_jsonl_active(text, network, ActiveVersions::NONE)
}

/// [`parse_jsonl`], accepting labels of the savings addresses `active` names (ADR 0020), as
/// [`crate::Wallet::export_labels`] writes them where savings are active.
pub fn parse_jsonl_active(
    text: &str,
    network: Network,
    active: ActiveVersions,
) -> Result<LabelFile> {
    if text.len() > MAX_LABEL_FILE {
        return Err(WalletError::Invalid(format!(
            "the label file is larger than {MAX_LABEL_FILE} bytes"
        )));
    }
    let mut out = LabelFile::default();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        let at = |m: String| WalletError::Invalid(format!("line {n}: {m}"));
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_LABEL_LINE {
            return Err(at(format!("longer than {MAX_LABEL_LINE} bytes")));
        }
        let v: Value = serde_json::from_str(line).map_err(|_| at("not a JSON object".into()))?;
        let obj = v
            .as_object()
            .ok_or_else(|| at("not a JSON object".into()))?;
        let field = |k: &str| obj.get(k).filter(|v| !v.is_null());
        let kind = field("type")
            .and_then(Value::as_str)
            .ok_or_else(|| at("no \"type\"".into()))?;
        let reference = field("ref")
            .and_then(Value::as_str)
            .ok_or_else(|| at("no \"ref\"".into()))?;
        let target = match kind {
            "addr" => LabelRef::Addr(
                Address::parse_for_active(reference, network, active).map_err(|e| {
                    at(format!(
                        "{reference} is not a {} address: {e}",
                        network.name()
                    ))
                })?,
            ),
            "tx" => LabelRef::Tx(parse_txid(reference).map_err(|e| at(e.to_string()))?),
            "output" => LabelRef::Output(parse_outpoint(reference).map_err(|e| at(e.to_string()))?),
            _ => {
                out.skipped += 1;
                continue;
            }
        };
        let label = match field("label") {
            None => None,
            Some(Value::String(s)) => Some(
                check_text("label", s)
                    .map_err(|e| at(e.to_string()))?
                    .unwrap_or_default(),
            ),
            Some(_) => return Err(at("\"label\" is not text".into())),
        };
        // BIP-329 also allows `spendable` on other types; only an output's is kept.
        let spendable = match field("spendable") {
            None => None,
            Some(Value::Bool(b)) => matches!(target, LabelRef::Output(_)).then_some(*b),
            Some(_) => return Err(at("\"spendable\" is not true or false".into())),
        };
        if label.is_none() && spendable.is_none() {
            return Err(at("neither a label nor \"spendable\"".into()));
        }
        if out.records.len() >= MAX_LABEL_RECORDS {
            return Err(WalletError::Invalid(format!(
                "more than {MAX_LABEL_RECORDS} records"
            )));
        }
        out.records.push(LabelRecord {
            target,
            label,
            spendable,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_primitives::OutputLock;

    const NET: Network = Network::Regtest;

    fn addr(net: Network, b: u8) -> Address {
        let lock = OutputLock {
            version: ltr_primitives::lock::VERSION_P2PQH,
            program: vec![b; 32],
        };
        Address::from_lock(&lock, net).unwrap()
    }

    #[test]
    fn records_round_trip() {
        let txid = "ab".repeat(32);
        let records = vec![
            LabelRecord {
                target: LabelRef::Addr(addr(NET, 1)),
                label: Some("Rent".into()),
                spendable: None,
            },
            LabelRecord {
                target: LabelRef::Tx(parse_txid(&txid).unwrap()),
                label: Some("Bike \"repair\"".into()),
                spendable: None,
            },
            LabelRecord {
                target: LabelRef::Output(parse_outpoint(&format!("{txid}:3")).unwrap()),
                label: Some("Change".into()),
                spendable: Some(false),
            },
        ];
        let text = to_jsonl(&records);
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains(&format!("\"ref\":\"{txid}:3\"")), "{text}");
        let back = parse_jsonl(&text, NET).unwrap();
        assert_eq!(back.records, records);
        assert_eq!(back.skipped, 0);
    }

    #[test]
    fn other_types_are_skipped_and_bad_lines_refused() {
        let txid = "cd".repeat(32);
        let ok = format!(
            "\n{{\"type\":\"xpub\",\"ref\":\"x\",\"label\":\"k\"}}\n{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"a\",\"origin\":\"wpkh\"}}\n"
        );
        let f = parse_jsonl(&ok, NET).unwrap();
        assert_eq!((f.records.len(), f.skipped), (1, 1));
        let main = addr(Network::Main, 2).to_string();
        let cases = [
            ("not json".to_owned(), "line 4: not a JSON object"),
            ("[1]".to_owned(), "not a JSON object"),
            ("{\"ref\":\"x\",\"label\":\"a\"}".to_owned(), "no \"type\""),
            ("{\"type\":\"tx\",\"label\":\"a\"}".to_owned(), "no \"ref\""),
            (
                format!("{{\"type\":\"addr\",\"ref\":\"{main}\",\"label\":\"a\"}}"),
                "not a regtest address",
            ),
            (
                "{\"type\":\"tx\",\"ref\":\"abc\",\"label\":\"a\"}".to_owned(),
                "64 hex",
            ),
            (
                format!("{{\"type\":\"output\",\"ref\":\"{txid}:01\",\"label\":\"a\"}}"),
                "not a number",
            ),
            (
                format!("{{\"type\":\"output\",\"ref\":\"{txid}\",\"label\":\"a\"}}"),
                "<txid>:<vout>",
            ),
            (
                format!("{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":5}}"),
                "not text",
            ),
            (
                format!(
                    "{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"{}\"}}",
                    "x".repeat(257)
                ),
                "longer than 256",
            ),
            (
                format!("{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"a\\u202eb\"}}"),
                "text-direction",
            ),
            (
                format!("{{\"type\":\"tx\",\"ref\":\"{txid}\"}}"),
                "neither a label",
            ),
            (
                format!("{{\"type\":\"output\",\"ref\":\"{txid}:0\",\"spendable\":\"no\"}}"),
                "not true or false",
            ),
        ];
        for (line, want) in cases {
            let text = format!("{ok}{line}\n");
            let e = parse_jsonl(&text, NET).unwrap_err().to_string();
            assert!(e.contains(want), "{line}: {e}");
            assert!(e.starts_with("line "), "{e}");
        }
        // Exactly at the limits is accepted.
        let label = "y".repeat(256);
        assert!(
            parse_jsonl(
                &format!("{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"{label}\"}}"),
                NET
            )
            .is_ok()
        );
        assert!(parse_jsonl(&"\n".repeat(MAX_LABEL_FILE + 1), NET).is_err());
        let long = format!(
            "{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"a\",\"x\":\"{}\"}}",
            "z".repeat(MAX_LABEL_LINE)
        );
        assert!(
            parse_jsonl(&long, NET)
                .unwrap_err()
                .to_string()
                .contains("longer than 4096")
        );
    }

    #[test]
    fn references_parse_by_shape() {
        let txid = "0f".repeat(32);
        assert!(matches!(
            LabelRef::parse(&txid, NET).unwrap(),
            LabelRef::Tx(_)
        ));
        assert!(
            matches!(LabelRef::parse(&format!("{txid}:0"), NET).unwrap(), LabelRef::Output(o) if o.vout == 0)
        );
        assert!(matches!(
            LabelRef::parse(&addr(NET, 3).to_string(), NET).unwrap(),
            LabelRef::Addr(_)
        ));
        assert!(LabelRef::parse(&addr(Network::Main, 3).to_string(), NET).is_err());
        assert!(parse_outpoint(&format!("{txid}:4294967296")).is_err());
        assert_eq!(
            parse_outpoint(&format!("{txid}:4294967295")).unwrap().vout,
            u32::MAX
        );
    }
}
