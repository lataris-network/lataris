//! An Esplora REST client (Blockstream's and mempool.space's API).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::btc::fees::FeeRate;
use crate::btc::proof::MerkleProof;
use crate::btc::quorum::LIST_TIME;
use crate::btc::source::{BitcoinSource, ScriptUtxo, TxStatus};
use crate::btc::tx::{OutPoint, Tx, txid_from_hex, txid_to_hex};
use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::http::{Http, Request};
use crate::net::BtcNetwork;

/// An Esplora server.
pub struct Esplora {
    name: String,
    base: String,
    network: BtcNetwork,
    http: Arc<dyn Http>,
    /// How long the pages of one address's history may take ([`LIST_TIME`], except in tests).
    list_time: Duration,
}

impl Esplora {
    /// A client for the API at `base` (for example `https://blockstream.info/signet/api`).
    pub fn new(base: &str, network: BtcNetwork, http: Arc<dyn Http>) -> Self {
        let base = base.trim_end_matches('/').to_string();
        Self {
            name: format!("esplora {base}"),
            base,
            network,
            http,
            list_time: LIST_TIME,
        }
    }
}

impl Esplora {
    fn get(&self, path: &str) -> Result<(u16, Vec<u8>)> {
        let url = format!("{}{path}", self.base);
        let r = self
            .http
            .send(&Request::get(&url))
            .map_err(|e| e.told(|why| self.err(why)))?;
        Ok((r.status, r.body))
    }

    fn get_ok(&self, path: &str) -> Result<Vec<u8>> {
        match self.get(path)? {
            (200..=299, body) => Ok(body),
            (status, body) => Err(self.err(&format!(
                "{path}: status {status}: {}",
                String::from_utf8_lossy(body.get(..200).unwrap_or(&body))
            ))),
        }
    }

    /// `None` on 404 (or 400, which Esplora gives for an unconfirmed transaction's proof).
    fn get_opt(&self, path: &str) -> Result<Option<Vec<u8>>> {
        match self.get(path)? {
            (200..=299, body) => Ok(Some(body)),
            (400 | 404, _) => Ok(None),
            (status, _) => Err(self.err(&format!("{path}: status {status}"))),
        }
    }

    fn json<T: serde::de::DeserializeOwned>(&self, body: &[u8]) -> Result<T> {
        serde_json::from_slice(body).map_err(|e| self.err(&format!("bad JSON: {e}")))
    }

    fn text(&self, body: &[u8]) -> Result<String> {
        String::from_utf8(body.to_vec())
            .map(|s| s.trim().to_string())
            .map_err(|_| self.err("not text"))
    }

    fn err(&self, detail: &str) -> SwapError {
        SwapError::Source {
            source_name: self.name.clone(),
            detail: detail.to_string(),
        }
    }

    fn address(&self, script_pubkey: &[u8]) -> Result<String> {
        crate::btc::address::from_script(script_pubkey, self.network)
    }
}

#[derive(serde::Deserialize)]
struct BlockJson {
    height: u64,
    timestamp: u64,
    mediantime: u64,
}

#[derive(serde::Deserialize)]
struct StatusJson {
    confirmed: bool,
    block_height: Option<u64>,
    block_hash: Option<String>,
}

#[derive(serde::Deserialize)]
struct ProofJson {
    block_height: u64,
    merkle: Vec<String>,
    pos: u32,
}

#[derive(serde::Deserialize)]
struct UtxoJson {
    txid: String,
    vout: u32,
    value: u64,
    status: StatusJson,
}

#[derive(serde::Deserialize)]
struct TxidJson {
    txid: String,
    status: Option<StatusJson>,
}

#[derive(serde::Deserialize)]
struct OutspendJson {
    spent: bool,
    txid: Option<String>,
}

/// Esplora pages a script's confirmed history 25 at a time.
const PAGE: usize = 25;
/// Most pages read (2,500 transactions: far more than a swap address has).
const MAX_PAGES: usize = 100;

impl BitcoinSource for Esplora {
    fn name(&self) -> &str {
        &self.name
    }

    fn tip(&self) -> Result<ChainTip> {
        let hash_hex = self.text(&self.get_ok("/blocks/tip/hash")?)?;
        let hash = txid_from_hex(&hash_hex)?;
        let b: BlockJson = self.json(&self.get_ok(&format!("/block/{hash_hex}"))?)?;
        Ok(ChainTip {
            height: b.height,
            hash,
            time: b.timestamp,
            mtp: b.mediantime,
        })
    }

    fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
        txid_from_hex(&self.text(&self.get_ok(&format!("/block-height/{height}"))?)?)
    }

    fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
        let hex_str = self.text(&self.get_ok(&format!("/block/{}/header", txid_to_hex(hash)))?)?;
        let mut out = [0u8; 80];
        hex::decode_to_slice(hex_str, &mut out).map_err(|_| self.err("bad header"))?;
        Ok(out)
    }

    fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
        let Some(body) = self.get_opt(&format!("/tx/{}/hex", txid_to_hex(txid)))? else {
            return Ok(None);
        };
        let bytes = hex::decode(self.text(&body)?).map_err(|_| self.err("bad hex"))?;
        let tx = Tx::deserialize(&bytes)?;
        if &tx.txid() != txid {
            return Err(SwapError::Disagree(format!(
                "{} served another transaction for {}",
                self.name,
                txid_to_hex(txid)
            )));
        }
        Ok(Some(tx))
    }

    fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<TxStatus>> {
        let Some(body) = self.get_opt(&format!("/tx/{}/status", txid_to_hex(txid)))? else {
            return Ok(None);
        };
        let s: StatusJson = self.json(&body)?;
        Ok(Some(TxStatus {
            confirmed: s.confirmed,
            block_height: s.block_height,
            block_hash: s.block_hash.as_deref().map(txid_from_hex).transpose()?,
        }))
    }

    fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<MerkleProof>> {
        let Some(body) = self.get_opt(&format!("/tx/{}/merkle-proof", txid_to_hex(txid)))? else {
            return Ok(None);
        };
        let p: ProofJson = self.json(&body)?;
        Ok(Some(MerkleProof {
            block_height: p.block_height,
            pos: p.pos,
            merkle: p
                .merkle
                .iter()
                .map(|h| txid_from_hex(h))
                .collect::<Result<_>>()?,
        }))
    }

    fn script_utxos(&self, script_pubkey: &[u8], _since: u64) -> Result<Vec<ScriptUtxo>> {
        let list: Vec<UtxoJson> =
            self.json(&self.get_ok(&format!("/address/{}/utxo", self.address(script_pubkey)?))?)?;
        list.into_iter()
            .map(|u| {
                Ok(ScriptUtxo {
                    outpoint: OutPoint {
                        txid: txid_from_hex(&u.txid)?,
                        vout: u.vout,
                    },
                    value: u.value,
                    height: if u.status.confirmed {
                        u.status.block_height
                    } else {
                        None
                    },
                })
            })
            .collect()
    }

    fn script_history(&self, script_pubkey: &[u8], _since: u64) -> Result<Vec<[u8; 32]>> {
        let started = Instant::now();
        let addr = self.address(script_pubkey)?;
        let first: Vec<TxidJson> = self.json(&self.get_ok(&format!("/address/{addr}/txs"))?)?;
        let mut out: Vec<[u8; 32]> = Vec::new();
        let mut confirmed = 0usize;
        let mut last = None;
        for t in &first {
            out.push(txid_from_hex(&t.txid)?);
            if t.status.as_ref().is_some_and(|s| s.confirmed) {
                confirmed = confirmed.saturating_add(1);
                last = Some(t.txid.clone());
            }
        }
        // More confirmed history pages while a page comes back full.
        let mut pages = 0;
        while confirmed == PAGE && pages < MAX_PAGES {
            let Some(after) = last.take() else { break };
            if started.elapsed() >= self.list_time {
                return Err(self.err("an address's history takes too long to read"));
            }
            let page: Vec<TxidJson> =
                self.json(&self.get_ok(&format!("/address/{addr}/txs/chain/{after}"))?)?;
            confirmed = page.len();
            for t in &page {
                out.push(txid_from_hex(&t.txid)?);
                last = Some(t.txid.clone());
            }
            pages += 1;
        }
        out.dedup();
        Ok(out)
    }

    fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
        let body = self.get_ok(&format!(
            "/tx/{}/outspend/{}",
            outpoint.txid_hex(),
            outpoint.vout
        ))?;
        let o: OutspendJson = self.json(&body)?;
        if !o.spent {
            return Ok(None);
        }
        o.txid.as_deref().map(txid_from_hex).transpose()
    }

    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        let url = format!("{}/tx", self.base);
        let body = hex::encode(tx.serialize());
        let r = self
            .http
            .send(&Request::post(&url, body.as_bytes(), "text/plain"))
            .map_err(|e| e.told(|why| self.err(why)))?;
        let text = String::from_utf8_lossy(&r.body).to_string();
        if (200..300).contains(&r.status) {
            return Ok(tx.txid());
        }
        // Esplora relays bitcoind's errors; a transaction it already has is not a failure.
        if text.contains("already in block chain")
            || text.contains("txn-already-known")
            || text.contains("txn-already-in-mempool")
        {
            return Ok(tx.txid());
        }
        Err(self.err(&format!("broadcast: status {}: {text}", r.status)))
    }

    fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate> {
        let map: std::collections::BTreeMap<String, serde_json::Number> =
            self.json(&self.get_ok("/fee-estimates")?)?;
        let mut by_target: Vec<(u16, &serde_json::Number)> = map
            .iter()
            .filter_map(|(k, v)| k.parse::<u16>().ok().map(|t| (t, v)))
            .collect();
        by_target.sort_unstable_by_key(|(t, _)| *t);
        let (_, n) = by_target
            .iter()
            .find(|(t, _)| *t >= target_blocks)
            .or_else(|| by_target.last())
            .ok_or_else(|| self.err("no fee estimates"))?;
        crate::btc::fees::parse_sat_per_vb(&n.to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::btc::tx::{TxIn, TxOut, txid_to_hex};
    use crate::testutil::CannedHttp;

    const B: &str = "http://127.0.0.1:3002";
    const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000abc";

    fn client() -> (Arc<CannedHttp>, Esplora) {
        let http = Arc::new(CannedHttp::default());
        (
            http.clone(),
            Esplora::new(&format!("{B}/"), BtcNetwork::Regtest, http),
        )
    }

    fn sample_tx() -> Tx {
        Tx {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: [1; 32],
                    vout: 0,
                },
                script_sig: vec![],
                sequence: 0xFFFF_FFFD,
                witness: vec![vec![1, 2]].into(),
            }],
            outputs: vec![TxOut {
                value: 1_000,
                script_pubkey: vec![
                    0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
                    20,
                ],
            }],
            lock_time: 0,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one recorded answer per endpoint
    fn parses_recorded_responses() {
        let (http, e) = client();
        http.on("GET", &format!("{B}/blocks/tip/hash"), 200, HASH);
        http.on(
            "GET",
            &format!("{B}/block/{HASH}"),
            200,
            r#"{"id":"0000000000000000000000000000000000000000000000000000000000000abc","height":812,"version":536870912,"timestamp":1800000500,"mediantime":1800000100,"bits":545259519,"nonce":1,"tx_count":1}"#,
        );
        let tip = e.tip().unwrap();
        assert_eq!(
            (tip.height, tip.time, tip.mtp),
            (812, 1_800_000_500, 1_800_000_100)
        );
        assert_eq!(txid_to_hex(&tip.hash), HASH);

        let tx = sample_tx();
        let id = tx.txid_hex();
        http.on(
            "GET",
            &format!("{B}/tx/{id}/hex"),
            200,
            &hex::encode(tx.serialize()),
        );
        assert_eq!(e.tx(&tx.txid()).unwrap(), Some(tx.clone()));
        http.on(
            "GET",
            &format!("{B}/tx/{}/hex", "00".repeat(32)),
            404,
            "Transaction not found",
        );
        assert_eq!(e.tx(&[0; 32]).unwrap(), None);

        http.on(
            "GET",
            &format!("{B}/tx/{id}/status"),
            200,
            &format!(
                r#"{{"confirmed":true,"block_height":800,"block_hash":"{HASH}","block_time":1}}"#
            ),
        );
        let st = e.tx_status(&tx.txid()).unwrap().unwrap();
        assert!(st.confirmed);
        assert_eq!(st.block_height, Some(800));

        http.on(
            "GET",
            &format!("{B}/tx/{id}/merkle-proof"),
            200,
            &format!(r#"{{"block_height":800,"merkle":["{HASH}"],"pos":1}}"#),
        );
        let p = e.merkle_proof(&tx.txid()).unwrap().unwrap();
        assert_eq!((p.block_height, p.pos), (800, 1));
        assert_eq!(
            txid_to_hex(&p.merkle[0]),
            HASH,
            "merkle hashes come in display order"
        );

        let script = hex::decode("0014751e76e8199196d454941c45d1b3a323f1433bd6").unwrap();
        let addr = crate::btc::address::from_script(&script, BtcNetwork::Regtest).unwrap();
        http.on(
            "GET",
            &format!("{B}/address/{addr}/utxo"),
            200,
            &format!(r#"[{{"txid":"{id}","vout":0,"value":1000,"status":{{"confirmed":false}}}},{{"txid":"{HASH}","vout":3,"value":5,"status":{{"confirmed":true,"block_height":7}}}}]"#),
        );
        let u = e.script_utxos(&script, 0).unwrap();
        assert_eq!(u.len(), 2);
        assert_eq!(u[0].height, None);
        assert_eq!(u[1].height, Some(7));
        assert_eq!(u[1].outpoint.vout, 3);

        http.on(
            "GET",
            &format!("{B}/address/{addr}/txs"),
            200,
            &format!(r#"[{{"txid":"{id}"}},{{"txid":"{HASH}"}}]"#),
        );
        assert_eq!(e.script_history(&script, 0).unwrap().len(), 2);

        http.on(
            "GET",
            &format!("{B}/tx/{id}/outspend/0"),
            200,
            &format!(r#"{{"spent":true,"txid":"{HASH}","vin":0}}"#),
        );
        let op = OutPoint {
            txid: tx.txid(),
            vout: 0,
        };
        assert_eq!(txid_to_hex(&e.outspend(&op).unwrap().unwrap()), HASH);
        http.on(
            "GET",
            &format!("{B}/tx/{id}/outspend/1"),
            200,
            r#"{"spent":false}"#,
        );
        assert_eq!(e.outspend(&OutPoint { vout: 1, ..op }).unwrap(), None);

        http.on("POST", &format!("{B}/tx"), 200, &id);
        assert_eq!(e.broadcast(&tx).unwrap(), tx.txid());
        assert_eq!(
            http.posted.lock().unwrap()[0].1,
            hex::encode(tx.serialize()).into_bytes()
        );

        http.on(
            "GET",
            &format!("{B}/fee-estimates"),
            200,
            r#"{"1":87.882,"2":20.5,"6":3}"#,
        );
        assert_eq!(e.fee_estimate(1).unwrap(), FeeRate(87_882));
        assert_eq!(
            e.fee_estimate(4).unwrap(),
            FeeRate(3_000),
            "the next target up"
        );
    }

    #[test]
    fn a_tx_with_another_id_is_refused() {
        let (http, e) = client();
        let tx = sample_tx();
        http.on(
            "GET",
            &format!("{B}/tx/{}/hex", "11".repeat(32)),
            200,
            &hex::encode(tx.serialize()),
        );
        assert!(e.tx(&[0x11; 32]).is_err());
    }

    #[test]
    fn server_errors_are_errors() {
        let (http, e) = client();
        http.on("GET", &format!("{B}/blocks/tip/hash"), 503, "busy");
        assert!(e.tip().is_err());
        http.on(
            "POST",
            &format!("{B}/tx"),
            400,
            "sendrawtransaction RPC error: bad-txns",
        );
        assert!(e.broadcast(&sample_tx()).is_err());
    }

    /// A server that always has one more full page is given up after the time a list may take.
    #[test]
    fn a_history_without_an_end_is_given_up() {
        let (http, mut e) = client();
        let script = sample_tx().outputs[0].script_pubkey.clone();
        let addr = e.address(&script).unwrap();
        let one = format!(r#"{{"txid":"{HASH}","status":{{"confirmed":true}}}}"#);
        let page = format!("[{}]", vec![one; PAGE].join(","));
        http.on("GET", &format!("{B}/address/{addr}/txs"), 200, &page);
        let next = format!("{B}/address/{addr}/txs/chain/{HASH}");
        http.on("GET", &next, 200, &page);
        assert!(e.script_history(&script, 0).is_ok(), "in time");
        e.list_time = Duration::ZERO;
        assert!(e.script_history(&script, 0).is_err());
    }
}
