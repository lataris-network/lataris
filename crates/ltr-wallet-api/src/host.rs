//! What the method bodies need of whoever runs them: the wallet service natively
//! (`ltr-walletd`'s `Service`), the worker's host in a browser.

#[cfg(feature = "native")]
use std::path::Path;
use std::sync::{Arc, Mutex};

use ltr_primitives::Network;
use ltr_wallet::clock::Instant;
use ltr_wallet::{Wallet, WalletError, WalletOptions};
use serde_json::Value;

use crate::attempts::PasswordGuard;
use crate::node::NodeApi;

/// What the sync last saw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    /// The node's tip height at the last successful contact: read when each sync starts (so a
    /// long catch-up shows how far it has to go), and the wallet's height after a sync that
    /// reached the tip.
    pub node_height: Option<u32>,
    /// The last sync error (cleared by a successful sync).
    pub error: Option<String>,
    /// When a sync last brought the wallet to the node's tip (Unix seconds); `None` until the
    /// first one since the service started.
    pub last_synced: Option<u64>,
}

/// Who unlocked the wallet last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlockOrigin {
    /// The command-line client (the cookie-authenticated API), or the only user of a host that
    /// has no other.
    Cli,
    /// The browser session with this id: only that session may sign with it; every other one
    /// sees the wallet locked.
    Web(String),
}

/// Whoever runs the methods.
pub trait Host: Send + Sync {
    /// The network.
    fn network(&self) -> Network;
    /// The loaded wallet.
    fn wallet(&self) -> Option<Arc<Mutex<Wallet>>>;
    /// The node the wallet follows.
    fn node(&self) -> &dyn NodeApi;
    /// Wallet tunables for a new wallet.
    fn options(&self) -> WalletOptions;
    /// What the sync last saw.
    fn status(&self) -> SyncStatus;
    /// Ask the sync to run now.
    fn wake(&self);
    /// Held from building a transaction to recording it, so two sends never pick the same coins.
    fn send_lock(&self) -> &Mutex<()>;
    /// The count of wrong passwords, and the wait it imposes: every method that checks the
    /// password goes through it.
    fn passwords(&self) -> &PasswordGuard;
    /// Who made the current unlock, if the wallet is unlocked.
    fn unlock_origin(&self) -> Option<UnlockOrigin>;
    /// Record an unlock by `origin` ending at `deadline` (`None`: until locked). Called with the
    /// wallet's lock held, right after the unlock.
    fn note_unlock(&self, origin: UnlockOrigin, deadline: Option<Instant>);
    /// Record that the wallet was locked (or is about to be unlocked again).
    fn note_lock(&self);
    /// Forget the wallet's synced blocks so the chain is scanned again; with `gap`, first widen
    /// the address window ([WAL-5]). Returns the window kept.
    fn rescan(&self, w: &Mutex<Wallet>, gap: Option<u32>) -> Result<u32, WalletError>;
    /// Invoice webhook delivery, for the health check (`None`: this host has none).
    fn webhook_info(&self) -> Option<Value> {
        None
    }
    /// Before handing out an address: wait (briefly) for a restore scan or rescan that only has
    /// the end of a sync left. A host whose sync is not concurrent has nothing to wait for.
    fn wait_for_restore_scan(&self, w: &Mutex<Wallet>) {
        let _ = w;
    }
    /// The swaps of this host's wallet (docs/SWAPS.md); `None` where swaps do not run.
    #[cfg(feature = "swap")]
    fn swaps(&self) -> Option<&crate::swap::SwapRuntime> {
        None
    }
    /// The wallet directory, where `createwallet` and its kin make a wallet.
    #[cfg(feature = "native")]
    fn dir(&self) -> &Path;
    /// Make `w` the loaded wallet (after create or restore) and start syncing it.
    #[cfg(feature = "native")]
    fn install(&self, w: Wallet);
}

/// Inside `impl Host for …` of a host that has no wallet directory (the browser wallet's worker):
/// the items the `native` feature adds to [`Host`], or nothing without it. A workspace build turns
/// `native` on for every crate (Cargo unifies features), so such a host compiles either way. Its
/// `dir` names a directory that does not exist and `install` drops the wallet: the methods that make
/// a wallet in a directory are never offered by such a host.
#[cfg(feature = "native")]
#[macro_export]
macro_rules! no_wallet_directory {
    () => {
        fn dir(&self) -> &::std::path::Path {
            ::std::path::Path::new("/nonexistent/lataris-no-wallet-directory")
        }
        fn install(&self, w: $crate::host::HostWallet) {
            drop(w);
        }
    };
}

/// Inside `impl Host for …` of a host that has no wallet directory: nothing, without `native`.
#[cfg(not(feature = "native"))]
#[macro_export]
macro_rules! no_wallet_directory {
    () => {};
}

/// The wallet type [`Host::install`] takes, for [`no_wallet_directory`].
pub type HostWallet = Wallet;
