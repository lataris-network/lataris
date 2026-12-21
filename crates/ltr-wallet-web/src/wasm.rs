//! The worker's bindings (`src/vault/worker.ts` in `apps/wallet-web`): [`Core`] over
//! [`VaultCore`]. Secrets come in as UTF-8 bytes (the worker wipes its copy after the call; the
//! core's copy is wiped on drop), JSON as text, rows as one length-prefixed buffer.
//!
//! **Rows buffer** (both ways): for each row `u32 LE key length, key, u32 LE value length,
//! value`; a value length of `0xFFFF_FFFF` (and no value) deletes the row. [`Core::take_changes`]
//! puts the wallet file first: `u8` 1 and `u32 LE length, file`, or `u8` 0.
//!
//! **Errors** are `JsError`s whose message is `"<code>|<text>"`: the code is one of
//! [`crate::Code`] or a wallet RPC code (docs/WALLET.md).

use serde_json::Value;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

use crate::{CoreError, VaultCore};
use ltr_wallet::VaultImage;

const DELETE: u32 = u32::MAX;

fn err(e: &CoreError) -> JsError {
    JsError::new(&format!("{}|{}", e.code, e.message))
}

fn bad(what: &str) -> JsError {
    JsError::new(&format!("-8|{what}"))
}

/// UTF-8 bytes as a string that is wiped on drop.
fn text(bytes: &[u8]) -> Result<Zeroizing<String>, JsError> {
    String::from_utf8(bytes.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| bad("utf8"))
}

/// The sheets in `text`: one per line, blank lines skipped.
fn lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

fn json(s: &str) -> Result<Value, JsError> {
    serde_json::from_str(s).map_err(|_| bad("json"))
}

fn id16(id: &[u8]) -> Result<[u8; 16], JsError> {
    <[u8; 16]>::try_from(id).map_err(|_| bad("vault id"))
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(DELETE).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// A stored row: its key and its bytes.
type Row = (Vec<u8>, Vec<u8>);

/// Read the rows buffer.
fn rows(mut buf: &[u8]) -> Result<Vec<Row>, JsError> {
    let mut out = Vec::new();
    let take = |buf: &mut &[u8]| -> Result<Vec<u8>, JsError> {
        let (len, rest) = buf.split_first_chunk::<4>().ok_or_else(|| bad("rows"))?;
        let len = usize::try_from(u32::from_le_bytes(*len)).map_err(|_| bad("rows"))?;
        let (v, rest) = rest.split_at_checked(len).ok_or_else(|| bad("rows"))?;
        *buf = rest;
        Ok(v.to_vec())
    };
    while !buf.is_empty() {
        let k = take(&mut buf)?;
        let v = take(&mut buf)?;
        out.push((k, v));
    }
    Ok(out)
}

/// The browser vault's wallet, for one worker.
#[wasm_bindgen]
pub struct Core(VaultCore);

#[wasm_bindgen]
impl Core {
    /// A core with no vault open.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Core {
        Core(VaultCore::new())
    }

    /// This build's network: `devnet` (`regtest` only in the end-to-end tests' build).
    pub fn network(&self) -> String {
        self.0.network().to_owned()
    }

    /// The genesis block hash of this build's network (to compare with the service's tip).
    pub fn genesis(&self) -> String {
        ltr_wallet::genesis_hash(crate::NETWORK).to_string()
    }

    /// `none`, `closed`, `view` or `unlocked`.
    pub fn state(&self) -> String {
        self.0.state().to_owned()
    }

    /// 24 new words (UTF-8, space-separated), held until `create`.
    pub fn new_words(&mut self) -> Result<Vec<u8>, JsError> {
        Ok(self.0.new_words().map_err(|e| err(&e))?.as_bytes().to_vec())
    }

    /// The words being created, again.
    pub fn show_words(&self) -> Result<Vec<u8>, JsError> {
        Ok(self
            .0
            .show_words()
            .map_err(|e| err(&e))?
            .as_bytes()
            .to_vec())
    }

    /// The check's positions, 1-based.
    pub fn quiz(&mut self) -> Result<Vec<u32>, JsError> {
        Ok(self.0.quiz().map_err(|e| err(&e))?.to_vec())
    }

    /// The words at the check's positions (UTF-8, space-separated): right or not.
    pub fn confirm_words(&mut self, words: &[u8]) -> Result<bool, JsError> {
        let w = text(words)?;
        let list: Vec<&str> = w.split_whitespace().collect();
        self.0.confirm_words(&list).map_err(|e| err(&e))
    }

    /// The words being created as split recovery words: `count` sheets, any `threshold` of which
    /// restore them (UTF-8, one sheet per line).
    pub fn new_sheets(&self, threshold: u8, count: u8) -> Result<Vec<u8>, JsError> {
        let list = self.0.new_sheets(threshold, count).map_err(|e| err(&e))?;
        let mut out = Zeroizing::new(String::with_capacity(list.len() * 34 * 9));
        for (i, s) in list.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(s);
        }
        Ok(out.as_bytes().to_vec())
    }

    /// Whether the sheets (UTF-8, one per line) restore the words being created.
    pub fn confirm_sheets(&mut self, sheets: &[u8]) -> Result<bool, JsError> {
        let t = text(sheets)?;
        self.0.confirm_sheets(&lines(&t)).map_err(|e| err(&e))
    }

    /// `null` when the sheets (UTF-8, one per line) restore a wallet; else the refusal as JSON
    /// `{"code", "message", "data": {"reason", …}}`, the sheet and word at fault among its figures.
    pub fn sheets_problem(&self, sheets: &[u8]) -> Result<Option<String>, JsError> {
        let t = text(sheets)?;
        Ok(VaultCore::sheets_problem(&lines(&t)).map(|e| {
            serde_json::json!({ "code": e.code, "message": e.message, "data": e.data }).to_string()
        }))
    }

    /// Restore the sheets (UTF-8, one per line) as vault `id`, scanning.
    pub fn restore_sheets(
        &mut self,
        id: &[u8],
        sheets: &[u8],
        passphrase: &[u8],
        password: &[u8],
    ) -> Result<(), JsError> {
        let (s, pp, pw) = (text(sheets)?, text(passphrase)?, text(password)?);
        self.0
            .restore_sheets(id16(id)?, &lines(&s), &pp, &pw)
            .map_err(|e| err(&e))
    }

    /// Seal the checked words as vault `id`.
    pub fn create(&mut self, id: &[u8], password: &[u8], passphrase: &[u8]) -> Result<(), JsError> {
        let (pw, pp) = (text(password)?, text(passphrase)?);
        self.0.create(id16(id)?, &pw, &pp).map_err(|e| err(&e))
    }

    /// Restore `words` as vault `id`, scanning.
    pub fn restore(
        &mut self,
        id: &[u8],
        words: &[u8],
        passphrase: &[u8],
        password: &[u8],
    ) -> Result<(), JsError> {
        let (w, pp, pw) = (text(words)?, text(passphrase)?, text(password)?);
        self.0.restore(id16(id)?, &w, &pp, &pw).map_err(|e| err(&e))
    }

    /// Import wallet file `file` (its `password`) as vault `id` under `new_password`, scanning.
    pub fn import_file(
        &mut self,
        id: &[u8],
        file: &[u8],
        password: &[u8],
        new_password: &[u8],
    ) -> Result<(), JsError> {
        let (pw, npw) = (text(password)?, text(new_password)?);
        self.0
            .import(id16(id)?, file, &pw, &npw)
            .map_err(|e| err(&e))
    }

    /// Open stored vault `id` (its wallet file and rows buffer), sealed.
    pub fn open(&mut self, id: &[u8], ltw: &[u8], rows_buf: &[u8]) -> Result<(), JsError> {
        let image = VaultImage {
            id: id16(id)?,
            ltw: ltw.to_vec(),
            rows: rows(rows_buf)?,
        };
        self.0.open(image).map_err(|e| err(&e))
    }

    /// Unlock with `password`.
    pub fn unlock(&mut self, password: &[u8]) -> Result<(), JsError> {
        let pw = text(password)?;
        self.0.unlock(&pw).map_err(|e| err(&e))
    }

    /// Lock signing (`view`).
    pub fn lock_keys(&mut self) {
        self.0.lock_keys();
    }

    /// Close: drop everything read.
    pub fn close(&mut self) {
        self.0.close();
    }

    /// A new password.
    pub fn change_password(&mut self, old: &[u8], new: &[u8]) -> Result<(), JsError> {
        let (o, n) = (text(old)?, text(new)?);
        self.0.change_password(&o, &n).map_err(|e| err(&e))
    }

    /// Run a wallet method: `{"result": …}` or `{"error": {"code", "message"}}` as JSON text.
    pub fn call(&mut self, method: &str, params: &str) -> String {
        let out = json(params)
            .map_err(|_| CoreError {
                code: -32700,
                message: "params".into(),
                data: None,
            })
            .and_then(|p| self.0.call(method, &p));
        match out {
            Ok(v) => serde_json::json!({ "result": v }).to_string(),
            Err(e) => {
                let mut error = serde_json::json!({ "code": e.code, "message": e.message });
                if let (Some(data), Some(o)) = (e.data, error.as_object_mut()) {
                    o.insert("data".to_owned(), data);
                }
                serde_json::json!({ "error": error }).to_string()
            }
        }
    }

    /// The changes to store, as the rows buffer with the wallet file first.
    pub fn take_changes(&mut self) -> Vec<u8> {
        let ch = self.0.take_changes();
        let mut out = Vec::new();
        match &ch.ltw {
            Some(l) => {
                out.push(1);
                put(&mut out, l);
            }
            None => out.push(0),
        }
        for (k, v) in &ch.rows {
            put(&mut out, k);
            match v {
                Some(v) => put(&mut out, v),
                None => out.extend_from_slice(&DELETE.to_le_bytes()),
            }
        }
        out
    }

    /// The vault's epoch, while open.
    pub fn epoch(&self) -> Option<f64> {
        #[allow(clippy::cast_precision_loss)] // an epoch never nears 2^53
        self.0.epoch().map(|e| e as f64)
    }

    /// Whether the open vault's first address is the one `words` derive.
    pub fn first_address_matches(&self, words: &[u8], passphrase: &[u8]) -> Result<bool, JsError> {
        let (w, pp) = (text(words)?, text(passphrase)?);
        self.0.first_address_matches(&w, &pp).map_err(|e| err(&e))
    }

    /// Whether the open vault's first address is the one the sheets (UTF-8, one per line) derive.
    pub fn first_address_matches_sheets(
        &self,
        sheets: &[u8],
        passphrase: &[u8],
    ) -> Result<bool, JsError> {
        let (s, pp) = (text(sheets)?, text(passphrase)?);
        self.0
            .first_address_matches_sheets(&lines(&s), &pp)
            .map_err(|e| err(&e))
    }

    /// The words check (32 bytes) of the open, unlocked vault for the vault `id`, kept beside each
    /// vault: a replacing restore compares it with the old vault's.
    pub fn words_check(&self, id: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0
            .words_check(&id16(id)?)
            .map(|c| c.to_vec())
            .map_err(|e| err(&e))
    }

    /// `{"addresses": n, "last_used": k|null}` after a restore.
    pub fn restore_summary(&self) -> Result<String, JsError> {
        let (n, k) = self.0.restore_summary().map_err(|e| err(&e))?;
        Ok(serde_json::json!({ "addresses": n, "last_used": k }).to_string())
    }

    /// Take a `/tip` answer (JSON).
    pub fn set_tip(&mut self, tip: &str) -> Result<(), JsError> {
        self.0.set_tip(&json(tip)?).map_err(|e| err(&e))
    }

    /// Take a `/fees` answer (JSON).
    pub fn set_fees(&mut self, fees: &str) -> Result<(), JsError> {
        self.0.set_fees(&json(fees)?).map_err(|e| err(&e))
    }

    /// The next `/history` body (JSON), or none when the round is over. `now`: Unix seconds.
    pub fn sync_request(&mut self, now: f64) -> Result<Option<String>, JsError> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // seconds, ≥ 0
        let now = now.max(0.0) as u64;
        Ok(self
            .0
            .sync_request(now)
            .map_err(|e| err(&e))?
            .map(|v| v.to_string()))
    }

    /// Take a `/history` answer: the txids to fetch (JSON list).
    pub fn sync_apply_history(&mut self, reply: &str) -> Result<String, JsError> {
        let txids = self
            .0
            .sync_apply_history(&json(reply)?)
            .map_err(|e| err(&e))?;
        Ok(Value::from(txids).to_string())
    }

    /// Take a `/txs` answer: new keys (0: nothing more).
    pub fn sync_apply_txs(&mut self, reply: &str) -> Result<u32, JsError> {
        let n = self.0.sync_apply_txs(&json(reply)?).map_err(|e| err(&e))?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// Record a failed sync.
    pub fn sync_failed(&mut self, what: &str) {
        self.0.sync_failed(what);
    }

    /// Whether a method asked for a sync since the last call.
    pub fn take_woken(&self) -> bool {
        self.0.take_woken()
    }

    /// Finalize a signed PSLT without sending: `{"txid", "hex"}` (JSON).
    pub fn finalize(&mut self, pslt: &str) -> Result<String, JsError> {
        let (txid, hex) = self.0.finalize(pslt).map_err(|e| err(&e))?;
        Ok(serde_json::json!({ "txid": txid, "hex": hex }).to_string())
    }

    /// Record a transaction the service accepted.
    pub fn record_broadcast(&mut self, hex_tx: &str) -> Result<(), JsError> {
        self.0.record_broadcast(hex_tx).map_err(|e| err(&e))
    }
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

/// Present only in the end-to-end tests' build (`test-net`): the release check looks for this
/// export's name in the wasm and refuses the build when it is there.
#[cfg(feature = "test-net")]
#[wasm_bindgen]
pub fn ltr_test_net_build() -> bool {
    true
}

/// Present only in the main network's build (`main`): the release check requires this export's
/// name in main's wasm and refuses it in the testnet's.
#[cfg(feature = "main")]
#[wasm_bindgen]
pub fn ltr_main_build() -> bool {
    true
}
