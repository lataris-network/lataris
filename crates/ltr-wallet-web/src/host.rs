//! What the shared method bodies (`ltr-wallet-api`) need, in a browser: a [`WebHost`] that holds
//! the one vault's wallet, and a [`ServiceNode`] that answers from what the wallet service last
//! said (the tip and the fee rates the host fetched). The node never sends anything itself: the
//! worker broadcasts a finalized transaction through the service and then records it
//! ([`crate::VaultCore::record_broadcast`]), so a refusal reaches the person who sent it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ltr_json::ClientError;
use ltr_primitives::{Block, BlockHash, Network, Transaction, Txid};
use ltr_wallet::clock::Instant;
use ltr_wallet::{ChainSource, Wallet, WalletError, WalletOptions};
use ltr_wallet_api::attempts::PasswordGuard;
use ltr_wallet_api::{HeaderInfo, Host, NodeApi, SyncStatus, UnlockOrigin};

use crate::service::{Fees, Tip};

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The wallet service as the methods see it: the last tip and fee rates the host gave.
#[derive(Default)]
pub struct ServiceNode {
    network: Option<Network>,
    tip: Mutex<Option<Tip>>,
    fees: Mutex<Option<Fees>>,
}

/// The service's word for "not asked here": the browser has no block, mempool or header reads.
const NOT_HERE: &str = "not available in the browser wallet";

impl ServiceNode {
    fn new(network: Network) -> Self {
        Self {
            network: Some(network),
            ..Self::default()
        }
    }

    /// The tip the service last answered with.
    pub fn tip(&self) -> Option<Tip> {
        locked(&self.tip).clone()
    }

    pub(crate) fn set_tip(&self, tip: Tip) {
        *locked(&self.tip) = Some(tip);
    }

    /// The fee rates the service last answered with.
    pub fn fees(&self) -> Option<Fees> {
        *locked(&self.fees)
    }

    pub(crate) fn set_fees(&self, fees: Fees) {
        *locked(&self.fees) = Some(fees);
    }
}

impl ChainSource for ServiceNode {
    fn tip_height(&self) -> Result<u32, String> {
        self.tip().map(|t| t.height).ok_or_else(|| NOT_HERE.into())
    }

    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.tip().filter(|t| t.height == height).map(|t| t.hash))
    }

    fn block(&self, _hash: &BlockHash) -> Result<Block, String> {
        Err(NOT_HERE.into())
    }

    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Err(NOT_HERE.into())
    }

    fn mempool_tx(&self, _txid: &Txid) -> Result<Option<Transaction>, String> {
        Err(NOT_HERE.into())
    }

    fn caught_up(&self) -> Result<bool, String> {
        Ok(self.tip().is_some_and(|t| t.caught_up))
    }
}

impl NodeApi for ServiceNode {
    fn url(&self) -> &'static str {
        "/api/wallet/v1"
    }

    fn network(&self) -> Result<Network, String> {
        self.network.ok_or_else(|| NOT_HERE.into())
    }

    fn broadcast(&self, _tx: &Transaction) -> Result<Txid, ClientError> {
        // The worker sends finalized transactions through the service itself.
        Err(ClientError::Connection(NOT_HERE.into()))
    }

    fn mempool_entry(&self, _txid: &Txid) -> Option<(u64, u64, bool)> {
        None
    }

    fn fee_rate(&self, target: u32) -> Option<u64> {
        self.fees().map(|f| f.for_target(target))
    }

    fn best_block_hash(&self) -> Result<BlockHash, String> {
        self.tip().map(|t| t.hash).ok_or_else(|| NOT_HERE.into())
    }

    fn header(&self, _hash: &BlockHash) -> Result<HeaderInfo, String> {
        Err(NOT_HERE.into())
    }

    fn follow_events(&self, _on_event: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        Err(NOT_HERE.into())
    }
}

/// The worker as the method bodies' host: one vault, one tab.
pub struct WebHost {
    network: Network,
    options: WalletOptions,
    wallet: Mutex<Option<Arc<Mutex<Wallet>>>>,
    node: ServiceNode,
    send_lock: Mutex<()>,
    passwords: PasswordGuard,
    unlocked: Mutex<bool>,
    status: Mutex<SyncStatus>,
    woken: Mutex<bool>,
}

impl WebHost {
    pub(crate) fn new(network: Network, options: WalletOptions) -> Self {
        Self {
            network,
            options,
            wallet: Mutex::new(None),
            node: ServiceNode::new(network),
            send_lock: Mutex::new(()),
            passwords: PasswordGuard::default(),
            unlocked: Mutex::new(false),
            status: Mutex::new(SyncStatus::default()),
            woken: Mutex::new(false),
        }
    }

    /// The service's view, as the methods read it.
    pub fn service(&self) -> &ServiceNode {
        &self.node
    }

    pub(crate) fn install(&self, w: Option<Wallet>) {
        *locked(&self.wallet) = w.map(|w| Arc::new(Mutex::new(w)));
        *locked(&self.unlocked) = false;
    }

    /// The vault's wallet, if one is open.
    pub(crate) fn with_wallet<T>(&self, f: impl FnOnce(&mut Wallet) -> T) -> Option<T> {
        let w = locked(&self.wallet).clone()?;
        let mut g = locked(&w);
        Some(f(&mut g))
    }

    pub(crate) fn set_status(&self, f: impl FnOnce(&mut SyncStatus)) {
        f(&mut locked(&self.status));
    }

    /// Whether a method asked for a sync since the last call (and clear it).
    pub(crate) fn take_woken(&self) -> bool {
        std::mem::take(&mut *locked(&self.woken))
    }
}

impl Host for WebHost {
    fn network(&self) -> Network {
        self.network
    }

    fn wallet(&self) -> Option<Arc<Mutex<Wallet>>> {
        locked(&self.wallet).clone()
    }

    fn node(&self) -> &dyn NodeApi {
        &self.node
    }

    fn options(&self) -> WalletOptions {
        self.options
    }

    fn status(&self) -> SyncStatus {
        locked(&self.status).clone()
    }

    fn wake(&self) {
        *locked(&self.woken) = true;
    }

    fn send_lock(&self) -> &Mutex<()> {
        &self.send_lock
    }

    fn passwords(&self) -> &PasswordGuard {
        &self.passwords
    }

    fn unlock_origin(&self) -> Option<UnlockOrigin> {
        locked(&self.unlocked).then_some(UnlockOrigin::Cli)
    }

    fn note_unlock(&self, _deadline: Option<Instant>) {
        *locked(&self.unlocked) = true;
    }

    fn note_lock(&self) {
        *locked(&self.unlocked) = false;
    }

    fn rescan(
        &self,
        _w: &Mutex<Wallet>,
        _gap: Option<u32>,
        _own: Option<&UnlockOrigin>,
    ) -> Result<u32, WalletError> {
        Err(WalletError::Invalid(NOT_HERE.into()))
    }

    fn change_watched(&self, w: &Mutex<Wallet>, change: &mut dyn FnMut(&mut Wallet)) {
        change(&mut locked(w));
        self.wake();
    }

    ltr_wallet_api::no_wallet_directory!();
}
