//! What the method bodies need of whoever runs them: the wallet service natively
//! (`ltr-walletd`'s `Service`), the worker's host in a browser.

#[cfg(feature = "native")]
use std::path::{Path, PathBuf};
#[cfg(feature = "native")]
use std::sync::MutexGuard;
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
    /// Whether the node stood at the network's tip when the last successful sync began, or why it
    /// did not ([`NodeApi::at_network_tip`]); `None` until one has, and where nobody asks.
    pub at_network_tip: Option<Result<(), String>>,
}

/// Who made an unlock: kept by the wallet with its secrets ([`Wallet::unlock_as`]).
pub use ltr_wallet::UnlockOrigin;

/// Whoever runs the methods.
pub trait Host: Send + Sync {
    /// The network.
    fn network(&self) -> Network;
    /// The network's parameters: this release's. Only a test's host gives others (a private test
    /// network).
    fn params(&self) -> &'static ltr_consensus::Params {
        ltr_consensus::params(self.network())
    }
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
    /// Record an unlock ending at `deadline` (`None`: until locked). Called with the wallet's
    /// lock held, right after the unlock; who made it the wallet keeps itself
    /// ([`Wallet::unlock_origin`]).
    fn note_unlock(&self, deadline: Option<Instant>);
    /// Record that the wallet was locked (or is about to be unlocked again).
    fn note_lock(&self);
    /// Forget the wallet's synced blocks so the chain is scanned again; with `gap`, first widen
    /// the address window ([WAL-5]). Returns the window kept. With `own`, only while the wallet
    /// is unlocked by `own` (a browser session's rescan), checked under the same lock as the
    /// rescan.
    fn rescan(
        &self,
        w: &Mutex<Wallet>,
        gap: Option<u32>,
        own: Option<&UnlockOrigin>,
    ) -> Result<u32, WalletError>;
    /// Run `change` on `w`, under its lock: one after which the wallet may scan the chain again (later
    /// keys of a shared wallet, a vault's recovery sheet). As after a [`Host::rescan`], the wallet is
    /// not taken for synced until the next sync ends, and that sync is asked for.
    fn change_watched(&self, w: &Mutex<Wallet>, change: &mut dyn FnMut(&mut Wallet));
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
    /// Held from the check that no wallet is loaded to the new wallet's install, so two
    /// creations at once never both make one (finding W-2), and while a wallet is taken away. Taken
    /// before the lock of [`Host::passwords`], which an install takes too: never while a password is
    /// checked.
    #[cfg(feature = "native")]
    fn create_lock(&self) -> &Mutex<()>;
    /// Run `take`, which closes the loaded wallet, on it as the last sync left it, at the node's tip;
    /// then no wallet is loaded. After `take`'s refusal, or where the wallet is not at the tip
    /// (`wallet_not_synced`), it stays. `creating`: [`Host::create_lock`], held.
    #[cfg(feature = "native")]
    fn uninstall(
        &self,
        creating: &MutexGuard<'_, ()>,
        take: TakeWallet<'_>,
    ) -> Result<PathBuf, WalletError>;
}

/// What [`Host::uninstall`] runs on the wallet: it moves the wallet's files out of the way and returns
/// where they are.
#[cfg(feature = "native")]
pub type TakeWallet<'a> = &'a mut dyn FnMut(&mut Wallet) -> Result<PathBuf, WalletError>;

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
        fn create_lock(&self) -> &::std::sync::Mutex<()> {
            static NO_CREATION: ::std::sync::Mutex<()> = ::std::sync::Mutex::new(());
            &NO_CREATION
        }
        fn uninstall(
            &self,
            _: &::std::sync::MutexGuard<'_, ()>,
            _: $crate::host::TakeWallet<'_>,
        ) -> ::std::result::Result<::std::path::PathBuf, $crate::host::HostError> {
            ::std::result::Result::Err($crate::host::HostError::Invalid(
                "this wallet has no wallet directory".into(),
            ))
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
/// The error of [`Host::uninstall`], for [`no_wallet_directory`].
pub type HostError = WalletError;
