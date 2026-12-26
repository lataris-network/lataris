//! RandomX for the mining threads and for the share-chain node beside them, which checks every share of the pool: one
//! copy of what is large.
//!
//! - **Fast mode.** The node hashes with the miner's own dataset, on a virtual machine of its own (2 MiB). Only for
//!   another key, a share of the epoch before or a chain it loads (docs/design/p2pool.md §8.6), and for the second opinion
//!   on a share that fails, it makes a cache of 256 MiB, dropped when nobody has used it for [`IDLE`].
//! - **Light mode.** Both use the same cache.
//!
//! - **Auto** decides anew with every key, when the dataset of the one before is gone.
//!
//! When the key changes, the node's machine leaves the old dataset before the miner frees it, so that there are never
//! two.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ltr_consensus::pow::{PowError, PowHasher};
use ltr_crypto::Hash256;
use ltr_primitives::{BlockHash, HEADER_SIZE};
use ltr_randomx::RandomxEngine;

use crate::hasher::{Mode, Prepared, Preparer, Vm, available_memory, has_room};

/// How long a cache is kept that nobody uses, and how often such are looked for.
const IDLE: Duration = Duration::from_mins(5);
const TIDY: Duration = Duration::from_mins(1);
/// Caches at once: the present key's and another's.
const CACHES: usize = 2;

#[derive(Default)]
struct State {
    /// The key the miner hashes with, or is preparing.
    mining: Option<BlockHash>,
    /// The node's machine on the miner's dataset for that key.
    machine: Option<Vm>,
    /// The keys the node needs.
    pinned: Vec<BlockHash>,
    /// Whether the miner hashes with a dataset under that key, once that is decided.
    fast: Option<bool>,
}

/// See the module's description.
pub struct SharedRandomx {
    mode: Mode,
    datasets: Preparer,
    caches: RandomxEngine,
    state: Mutex<State>,
    /// Held by the thread that decides how to hash under a new key.
    deciding: Mutex<()>,
    /// The memory there is for a dataset, if the system says.
    available: fn() -> Option<u64>,
    /// [`IDLE`], and when unused caches were looked for last.
    idle: Duration,
    tidied: Mutex<Instant>,
}

impl std::fmt::Debug for SharedRandomx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedRandomx")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl SharedRandomx {
    /// Nothing prepared yet. Datasets are built on `threads` threads.
    pub fn new(mode: Mode, threads: usize, large_pages: bool) -> Self {
        Self {
            mode,
            datasets: Preparer::new(Mode::Fast, threads, large_pages),
            caches: RandomxEngine::new(CACHES),
            state: Mutex::default(),
            deciding: Mutex::default(),
            available: available_memory,
            idle: IDLE,
            tidied: Mutex::new(Instant::now()),
        }
    }

    /// To be called every few seconds: drops the caches that nobody has used for five minutes. Whether the mining threads
    /// hash in fast mode, and whether that was for the miner to decide; `None` before it is decided.
    pub fn look(&self, now: Instant) -> Option<(bool, bool)> {
        let mut tidied = self.tidied.lock().unwrap_or_else(PoisonError::into_inner);
        if now.saturating_duration_since(*tidied) >= TIDY {
            *tidied = now;
            self.tidy(self.idle);
        }
        drop(tidied);
        self.state().fast.map(|f| (f, self.mode == Mode::Auto))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether mining threads should ask for large pages for their machines.
    pub fn large_pages(&self) -> bool {
        self.datasets.large_pages()
    }

    /// What a mining thread hashes with under `seed`. It must have let go of any other key's before, as with
    /// [`Preparer::get`]. An error may pass by itself: a cache for another key may have been made moments ago.
    pub fn get(&self, seed: &BlockHash) -> Result<Arc<Prepared>, String> {
        {
            let mut st = self.state();
            if st.mining != Some(*seed) {
                st.mining = Some(*seed);
                st.machine = None;
                st.fast = None;
                self.pin_with(&st);
            }
        }
        if self.decide(seed) {
            match self.datasets.get(seed) {
                Err(e) if self.mode == Mode::Auto => {
                    tracing::info!(error = %e, "no memory for the dataset: mining in light mode");
                    self.state().fast = Some(false);
                }
                done => return done,
            }
        }
        let cache = self.caches.cache(seed).map_err(|e| e.to_string())?;
        Prepared::light_from(*seed, cache).map(Arc::new)
    }

    /// Whether to hash with a dataset under `seed`.
    fn decide(&self, seed: &BlockHash) -> bool {
        let _one = self.deciding.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(fast) = self.state().fast {
            return fast;
        }
        let fast = match self.mode {
            Mode::Fast => true,
            Mode::Light => false,
            Mode::Auto => {
                // Not with the state held: the node goes on hashing meanwhile.
                self.datasets.make_room_for(seed);
                has_room((self.available)())
            }
        };
        self.state().fast = Some(fast);
        fast
    }

    fn pin_with(&self, st: &State) {
        let mut keys = st.pinned.clone();
        keys.extend(st.mining.filter(|k| !st.pinned.contains(k)));
        self.caches.pin(&keys);
    }

    /// The hash with the miner's dataset, if it has one for `seed`.
    fn on_dataset(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Option<Hash256> {
        let mut st = self.state();
        if st.mining != Some(*seed) {
            return None;
        }
        if st.machine.is_none() {
            let made = self.datasets.held(seed)?.vm(self.large_pages());
            st.machine = Some(made.ok()?);
        }
        let hash = st.machine.as_mut()?.hash(header).ok()?;
        Some(Hash256::from_bytes(hash))
    }

    /// Drop the caches nobody has used for `idle`.
    fn tidy(&self, idle: Duration) {
        let st = self.state();
        if let (Some(seed), Some(false)) = (st.mining, st.fast) {
            // The miner's, also when no share has come for a while: made again, there would be two.
            let _ = self.caches.cache(&seed);
        }
        drop(st);
        self.caches.release_idle(idle);
    }

    /// The caches held now beside a dataset, or in its place.
    pub fn caches(&self) -> usize {
        self.caches.cache_count()
    }
}

impl PowHasher for SharedRandomx {
    fn name(&self) -> &'static str {
        self.caches.name()
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        self.on_dataset(seed, header)
            .map_or_else(|| self.caches.hash(seed, header), Ok)
    }

    fn hash_reference(
        &self,
        seed: &BlockHash,
        header: &[u8; HEADER_SIZE],
    ) -> Result<Hash256, PowError> {
        self.caches.hash_reference(seed, header)
    }

    fn report_mismatch(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) {
        self.caches.report_mismatch(seed, header);
    }

    fn pin(&self, keys: &[BlockHash]) {
        let mut st = self.state();
        st.pinned = keys.to_vec();
        self.pin_with(&st);
    }

    fn fast_path_jit(&self) -> Option<bool> {
        let machine = self.state().machine.as_ref().map(Vm::jit);
        machine.or_else(|| self.caches.fast_path_jit())
    }

    fn has_key(&self, seed: &BlockHash) -> bool {
        self.datasets.held(seed).is_some() || self.caches.has_key(seed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn key(i: u8) -> BlockHash {
        BlockHash(Hash256::from_bytes([i; 32]))
    }

    #[test]
    fn in_light_mode_the_miner_and_the_node_hash_with_one_cache() {
        let header = [7; HEADER_SIZE];
        let all = SharedRandomx::new(Mode::Light, 1, false);
        let mut miner = all.get(&key(1)).unwrap().vm(false).unwrap();
        let hash = miner.hash(&header).unwrap();
        assert_eq!(all.hash(&key(1), &header), Ok(Hash256::from_bytes(hash)));
        assert_eq!(all.caches(), 1);
        // The next key, although the node has not heard of it, and one just made: it is the miner's.
        all.pin(&[key(1)]);
        all.hash(&key(2), &header).unwrap();
        all.get(&key(3)).unwrap();
        assert_eq!(all.caches(), 2);
        // The node's goes when nobody uses it; the miner's stays, whether or not the node does.
        let idle = Duration::from_secs(1);
        loop {
            std::thread::sleep(idle);
            let began = Instant::now();
            all.tidy(idle);
            if began.elapsed() < idle {
                break;
            }
            // This machine is so slow that the miner's was idle too. Again.
            all.get(&key(3)).unwrap();
        }
        assert_eq!(all.caches(), 1);
        assert!(all.has_key(&key(3)));
    }

    #[test]
    fn the_node_hashes_with_what_the_miner_has_under_every_key_and_what_nobody_uses_goes() {
        let header = [7; HEADER_SIZE];
        let mut all = SharedRandomx::new(Mode::Fast, 1, false);
        // A cache stands for the dataset here too.
        all.datasets = Preparer::new(Mode::Light, 1, false);
        all.idle = Duration::ZERO;
        let hash = |k: &BlockHash| {
            let hash = ltr_randomx::hash_once(k.0.as_bytes(), &header, true).unwrap();
            Ok(Hash256::from_bytes(hash))
        };
        for k in [key(1), key(2)] {
            drop(all.get(&k).unwrap());
            assert_eq!(all.hash(&k, &header), hash(&k));
            assert_eq!(all.caches(), 0, "it has made one of its own");
        }
        // One for the key before is there for a while.
        all.hash(&key(1), &header).unwrap();
        let began = *all.tidied.lock().unwrap();
        for (secs, caches) in [(59, 1), (60, 0)] {
            assert_eq!(
                all.look(began + Duration::from_secs(secs)),
                Some((true, false))
            );
            assert_eq!(all.caches(), caches, "after {secs} s");
        }
    }

    #[test]
    fn auto_decides_with_every_key_and_without_the_memory_of_the_one_before() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static AVAILABLE: AtomicU64 = AtomicU64::new(0);
        let mut all = SharedRandomx::new(Mode::Auto, 1, false);
        // What stands for datasets here are caches, a quarter of a gigabyte each.
        all.datasets = Preparer::new(Mode::Light, 1, false);
        all.available = || Some(AVAILABLE.load(Relaxed));
        let uses_dataset = |all: &SharedRandomx, k: u8| {
            let prepared = all.get(&key(k)).unwrap();
            let held = all.datasets.held(&key(k));
            let mode = all.look(Instant::now());
            assert_eq!(mode, Some((held.is_some(), true)));
            held.is_some_and(|h| Arc::ptr_eq(&h, &prepared))
        };
        assert_eq!(all.look(Instant::now()), None);
        AVAILABLE.store(3 << 30, Relaxed);
        assert!(uses_dataset(&all, 1));
        // Another program took the memory: it stays in fast mode until the key changes.
        AVAILABLE.store((3 << 30) - 1, Relaxed);
        assert!(uses_dataset(&all, 1));
        assert!(!uses_dataset(&all, 2));
        assert!(all.datasets.held(&key(1)).is_none(), "it was in the way");
        // And the other way round.
        AVAILABLE.store(4 << 30, Relaxed);
        assert!(!uses_dataset(&all, 2));
        assert!(uses_dataset(&all, 3));
    }

    #[test]
    #[ignore = "builds the dataset twice: 2.4 GB of memory"]
    fn in_fast_mode_the_node_hashes_with_the_miners_dataset_and_makes_no_cache_for_its_key() {
        let header = [7; HEADER_SIZE];
        let threads = std::thread::available_parallelism().unwrap().get();
        let all = SharedRandomx::new(Mode::Fast, threads, false);
        for k in [key(1), key(2)] {
            // The node's machine on the first dataset does not keep it from being freed.
            let began = Instant::now();
            let prepared = all.get(&k).unwrap();
            println!("ready after {} ms", began.elapsed().as_millis());
            assert!(prepared.is_fast() && all.has_key(&k));
            let hash = prepared.vm(false).unwrap().hash(&header).unwrap();
            assert_eq!(all.hash(&k, &header), Ok(Hash256::from_bytes(hash)));
            assert_eq!(all.caches(), 0);
        }
        // Another key's share, and the second opinion.
        let light = RandomxEngine::new(1);
        let other = light.hash(&key(1), &header).unwrap();
        assert_eq!(all.hash(&key(1), &header), Ok(other));
        assert_eq!(all.caches(), 1);
        let again = all.hash_reference(&key(2), &header).unwrap();
        assert_eq!(all.hash(&key(2), &header), Ok(again));
    }
}
