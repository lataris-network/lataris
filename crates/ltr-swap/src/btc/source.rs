//! A source of Bitcoin chain data: an Esplora server or the user's own `bitcoind` (design §6).

use crate::btc::fees::FeeRate;
use crate::btc::proof::MerkleProof;
use crate::btc::tx::{OutPoint, Tx};
use crate::chain::ChainTip;
use crate::error::Result;

/// Where a transaction stands, as one source sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxStatus {
    /// In a block.
    pub confirmed: bool,
    /// The block's height.
    pub block_height: Option<u64>,
    /// The block's hash (internal byte order).
    pub block_hash: Option<[u8; 32]>,
}

/// An unspent output paying a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptUtxo {
    /// The output.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: u64,
    /// The height of its block (`None`: in the mempool).
    pub height: Option<u64>,
}

/// One source of Bitcoin chain data.
pub trait BitcoinSource: Send + Sync {
    /// A name for messages ("esplora https://…", "bitcoind").
    fn name(&self) -> &str;
    /// The tip.
    fn tip(&self) -> Result<ChainTip>;
    /// The hash of the block at `height`.
    fn block_hash(&self, height: u64) -> Result<[u8; 32]>;
    /// The header of block `hash`.
    fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]>;
    /// A transaction, confirmed or in the mempool (`None`: unknown).
    fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>>;
    /// A transaction's status (`None`: unknown).
    fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<TxStatus>>;
    /// The Merkle proof of a confirmed transaction (`None`: unknown or unconfirmed).
    fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<MerkleProof>>;
    /// Unspent outputs paying `script_pubkey` (a segwit script), with the mempool's. Of blocks whose median
    /// time past is before `since` none need be shown: a source that reads block by block starts there.
    fn script_utxos(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<ScriptUtxo>>;
    /// Every transaction touching `script_pubkey`, with the mempool's, the newest first; `since` as for
    /// [`Self::script_utxos`].
    fn script_history(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<[u8; 32]>>;
    /// Whether it has every block it knows of: an own node may still be catching up, and what it does
    /// not show then is not "never there". A public server is taken to be at its tip.
    fn at_tip(&self) -> Result<bool> {
        Ok(true)
    }
    /// The transaction spending `outpoint`, in the mempool or on chain.
    fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>>;
    /// Send a transaction; one the source already has is not an error.
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]>;
    /// The fee rate to confirm within `target_blocks`.
    fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate>;
}
