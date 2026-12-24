//! The engine the programs install ([`ltr_consensus::pow::set_engine`]): RandomX-LTR in light mode for verifying,
//! with a small cache manager and pools of virtual machines.
//!
//! - **Caches.** At most `max_caches` (2 by default: 512 MiB; 1 for small machines). The chain pins the keys its
//!   active tip needs next ([`PowHasher::pin`]). Any other key ("foreign": a fork with other keys, headers made
//!   up by anyone) gets a cache at most once every [`FOREIGN_REBUILD`], in the place of a key that is not pinned. Where
//!   the pinned keys have no place to spare (every cache holds one, or none does any more), it gets one at most
//!   once every [`FOREIGN_OVER_PINNED`]: without that, a node with one cache could never follow a heavier chain that
//!   left its own just before a change of key. Otherwise the answer is [`PowError::Busy`], which the caller treats
//!   as "try later", never as a verdict.
//! - **Builds.** One cache is built at a time (about a second, 256 MiB each), outside the lock that hashing uses, so
//!   hashing under the keys already held goes on meanwhile.
//! - **Virtual machines.** Pooled, one per thread that is hashing at the moment (2 MiB each), re-pointed at the cache
//!   of the key asked for. The fast pool uses the JIT where it can; the reference pool is interpreter-only with
//!   software AES, for the second opinion consensus asks for when the fast path says a header misses its target.
//! - **Giving memory back** (a phone: docs/ANDROID.md). [`RandomxEngine::holding_only_pinned`] drops a cache as soon
//!   as its key is no longer pinned, so two caches are held only while a batch crosses a key change, and
//!   [`RandomxEngine::release_idle`] drops caches unused for a while (an app in the background). A dropped cache is
//!   built again the next time a pinned key needs it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ltr_consensus::pow::{PowError, PowHasher};
use ltr_crypto::Hash256;
use ltr_primitives::{BlockHash, HEADER_SIZE};

use crate::{Cache, LightVm, Options};

/// The name `getmininginfo` reports.
pub const NAME: &str = "RandomX-LTR";
/// The fewest seconds between two caches built for keys the chain did not pin.
pub const FOREIGN_REBUILD: Duration = Duration::from_secs(10);
/// The fewest seconds after a cache was built for a key the chain did not pin before another such key gets one at
/// the pinned keys' expense: in the place of one when every cache holds one, or while none does. The pinned key's
/// cache is built again when it is needed, so headers under keys of their sender's choice cost a node with one cache
/// at most two builds a minute.
pub const FOREIGN_OVER_PINNED: Duration = Duration::from_secs(60);
/// Caches kept by default: the current and the next (or previous) epoch's.
pub const DEFAULT_MAX_CACHES: usize = 2;

struct Slot {
    key: BlockHash,
    cache: Arc<Cache>,
    last_used: Instant,
}

#[derive(Default)]
struct State {
    slots: Vec<Slot>,
    pinned: Vec<BlockHash>,
    last_foreign_build: Option<Instant>,
    fast_vms: Vec<LightVm>,
    reference_vms: Vec<LightVm>,
}

/// RandomX-LTR for consensus checks ([POW-4]).
pub struct RandomxEngine {
    state: Mutex<State>,
    /// Held while a cache is being built: one build at a time.
    building: Mutex<()>,
    max_caches: usize,
    opts: Options,
    /// Drop a cache as soon as its key is no longer pinned ([`RandomxEngine::holding_only_pinned`]).
    only_pinned: bool,
    /// What the first fast-path machine turned out to be: 0 none made yet, 1 the JIT, 2 the interpreter.
    fast_jit: std::sync::atomic::AtomicU8,
}

impl std::fmt::Debug for RandomxEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RandomxEngine")
            .field("max_caches", &self.max_caches)
            .field("opts", &self.opts)
            .field("only_pinned", &self.only_pinned)
            .finish_non_exhaustive()
    }
}

impl RandomxEngine {
    /// An engine keeping at most `max_caches` caches (at least 1).
    pub fn new(max_caches: usize) -> Self {
        Self::with_options(max_caches, Options::default())
    }

    /// An engine with explicit options (tests force the interpreter this way).
    pub fn with_options(max_caches: usize, opts: Options) -> Self {
        Self {
            state: Mutex::new(State::default()),
            building: Mutex::new(()),
            max_caches: max_caches.max(1),
            opts,
            only_pinned: false,
            fast_jit: std::sync::atomic::AtomicU8::new(0),
        }
    }

    /// The same engine, keeping a cache only while its key is pinned: when [`PowHasher::pin`] names other keys,
    /// the caches of the keys it no longer names are dropped (with their machines). For a light client, whose every
    /// check pins its keys first, two caches are then held only while one batch crosses a key change.
    #[must_use]
    pub fn holding_only_pinned(mut self) -> Self {
        self.only_pinned = true;
        self
    }

    /// Drop every cache not used for `idle` or longer (`Duration::ZERO`: every cache), pinned or not, with the
    /// machines pointing at it, and return how many went. Hashing goes on: the next hash under a dropped key builds
    /// its cache again (about a second on a desktop). A cache in use by a hash at this moment is freed when that
    /// hash ends.
    pub fn release_idle(&self, idle: Duration) -> usize {
        let mut st = self.lock();
        let before = st.slots.len();
        let now = Instant::now();
        st.slots
            .retain(|s| idle > Duration::ZERO && now.saturating_duration_since(s.last_used) < idle);
        drop_unheld_vms(&mut st);
        before - st.slots.len()
    }

    /// Install a new engine as this program's ([`ltr_consensus::pow::set_engine`]) and log how it hashes.
    pub fn install(max_caches: usize) -> Result<(), &'static str> {
        let engine = Arc::new(Self::new(max_caches));
        tracing::info!(
            mode = %crate::mode_summary(),
            max_caches = engine.max_caches,
            "proof of work: {NAME} (the mode is confirmed when the first machine is made)"
        );
        ltr_consensus::pow::set_engine(engine)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Caches held now (for tests and `getmininginfo`).
    pub fn cache_count(&self) -> usize {
        self.lock().slots.len()
    }

    /// The keys whose caches are held, most recently used first.
    pub fn cached_keys(&self) -> Vec<BlockHash> {
        let st = self.lock();
        let mut slots: Vec<_> = st.slots.iter().map(|s| (s.last_used, s.key)).collect();
        slots.sort_by_key(|s| std::cmp::Reverse(s.0));
        slots.into_iter().map(|(_, k)| k).collect()
    }

    /// The cache of `key`, built if need be under the rules a hash under `key` follows (a key the chain has not
    /// pinned waits its turn: [`PowError::Busy`]), for a miner in the same process to hash with: one cache serves
    /// both. The engine may drop it from its slots later; the caller's `Arc` keeps it alive while it hashes.
    pub fn cache(&self, key: &BlockHash) -> Result<Arc<Cache>, PowError> {
        self.cache_for(key)
    }

    fn held(&self, key: &BlockHash) -> Option<Arc<Cache>> {
        let mut st = self.lock();
        let slot = st.slots.iter_mut().find(|s| s.key == *key)?;
        slot.last_used = Instant::now();
        Some(Arc::clone(&slot.cache))
    }

    /// The slot to free for `key`, `Ok(None)` when one is free, or why `key` must wait.
    fn plan(&self, st: &State, key: &BlockHash) -> Result<Option<usize>, PowError> {
        let pinned = st.pinned.contains(key);
        let waited = |least: Duration| st.last_foreign_build.is_none_or(|t| t.elapsed() >= least);
        if !pinned && !waited(FOREIGN_REBUILD) {
            return Err(PowError::Busy(
                "a cache for another key was built moments ago",
            ));
        }
        if st.slots.len() < self.max_caches {
            return Ok(None);
        }
        let held = st
            .slots
            .iter()
            .filter(|s| st.pinned.contains(&s.key))
            .count();
        let none_to_spare = !st.pinned.is_empty() && (held == 0 || held == st.slots.len());
        if !pinned && none_to_spare && !waited(FOREIGN_OVER_PINNED) {
            return Err(PowError::Busy("every cache holds a key the chain needs"));
        }
        // The least recently used slot whose key is not pinned, or, when every slot is pinned, the least recently
        // used of all (one cache, two pinned keys; or another key's turn).
        let victim = st
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| (st.pinned.contains(&s.key), s.last_used))
            .map(|(i, _)| i);
        Ok(victim)
    }

    fn cache_for(&self, key: &BlockHash) -> Result<Arc<Cache>, PowError> {
        if let Some(c) = self.held(key) {
            return Ok(c);
        }
        let _build = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        // Another thread may have built it while this one waited.
        if let Some(c) = self.held(key) {
            return Ok(c);
        }
        let pinned = {
            let st = self.lock();
            self.plan(&st, key)?;
            st.pinned.contains(key)
        };
        let started = Instant::now();
        let cache = Arc::new(
            Cache::new(key.0.as_bytes(), &self.opts)
                .map_err(|_| PowError::Unavailable("no memory for a 256 MiB RandomX cache"))?,
        );
        tracing::debug!(
            key = %key,
            pinned,
            ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "RandomX cache built"
        );
        let mut st = self.lock();
        // Plan again: pins may have changed during the build.
        let plan = self.plan(&st, key);
        if !pinned {
            st.last_foreign_build = Some(Instant::now());
        }
        let free = match plan {
            Ok(f) => f,
            Err(e) => {
                tracing::debug!(error = %e, "cache built for a key with no place any more; used once");
                return Ok(cache);
            }
        };
        if let Some(i) = free {
            let old = st.slots.swap_remove(i);
            // Machines pointing at the evicted cache are dropped so its memory goes now.
            st.fast_vms
                .retain(|vm| !Arc::ptr_eq(vm.cache(), &old.cache));
            st.reference_vms
                .retain(|vm| !Arc::ptr_eq(vm.cache(), &old.cache));
        }
        st.slots.push(Slot {
            key: *key,
            cache: Arc::clone(&cache),
            last_used: Instant::now(),
        });
        Ok(cache)
    }

    fn run(
        &self,
        seed: &BlockHash,
        header: &[u8; HEADER_SIZE],
        reference: bool,
    ) -> Result<Hash256, PowError> {
        let cache = self.cache_for(seed)?;
        let pooled = {
            let mut st = self.lock();
            if reference {
                st.reference_vms.pop()
            } else {
                st.fast_vms.pop()
            }
        };
        let opts = if reference {
            Options::reference()
        } else {
            self.opts
        };
        let mut vm = if let Some(mut vm) = pooled {
            vm.set_cache(Arc::clone(&cache))
                .map_err(|_| PowError::Unavailable("RandomX could not switch caches"))?;
            vm
        } else {
            let vm = LightVm::new(Arc::clone(&cache), &opts)
                .map_err(|_| PowError::Unavailable("no memory for a RandomX virtual machine"))?;
            if !reference {
                self.note_fast_vm(vm.jit());
            }
            vm
        };
        let out = vm.hash(header);
        {
            let mut st = self.lock();
            // Only machines on a cache still held go back to the pool.
            if st.slots.iter().any(|s| Arc::ptr_eq(&s.cache, vm.cache())) {
                if reference {
                    st.reference_vms.push(vm);
                } else {
                    st.fast_vms.push(vm);
                }
            }
        }
        out.map(Hash256::from_bytes)
            .map_err(|_| PowError::Unavailable("RandomX failed while hashing"))
    }
}

impl RandomxEngine {
    /// Remember what the first fast-path machine turned out to be.
    fn note_fast_vm(&self, jit: bool) {
        let mode = if jit { 1 } else { 2 };
        let first = self
            .fast_jit
            .compare_exchange(
                0,
                mode,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_ok();
        if !first {
            return;
        }
        if jit || !self.opts.jit {
            tracing::info!(mode = %crate::mode_summary(), "proof of work: {NAME} verifies with this mode");
        } else {
            tracing::warn!(
                mode = %crate::mode_summary(),
                "proof of work: {NAME} verifies with the interpreter: this process may not run the JIT (no executable \
                 memory allowed). Hashes are the same; checking a header takes about ten times as long \
                 (docs/KNOWN_ISSUES.md)"
            );
        }
    }
}

impl PowHasher for RandomxEngine {
    fn name(&self) -> &'static str {
        NAME
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        self.run(seed, header, false)
    }

    fn hash_reference(
        &self,
        seed: &BlockHash,
        header: &[u8; HEADER_SIZE],
    ) -> Result<Hash256, PowError> {
        self.run(seed, header, true)
    }

    fn report_mismatch(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) {
        tracing::error!(
            key = %seed,
            header = %hex_lower(header),
            mode = %crate::mode_summary(),
            "RandomX: the JIT and the interpreter disagree on this header; the interpreter decided. Please report \
             this with the line above (docs/KNOWN_ISSUES.md)"
        );
    }

    fn pin(&self, keys: &[BlockHash]) {
        let mut st = self.lock();
        st.pinned = keys.to_vec();
        if self.only_pinned {
            let pinned = st.pinned.clone();
            st.slots.retain(|s| pinned.contains(&s.key));
            drop_unheld_vms(&mut st);
        }
    }

    fn fast_path_jit(&self) -> Option<bool> {
        match self.fast_jit.load(std::sync::atomic::Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }

    fn has_key(&self, seed: &BlockHash) -> bool {
        self.lock().slots.iter().any(|s| s.key == *seed)
    }
}

/// Drop the pooled machines whose cache is no longer held, so its memory goes now.
fn drop_unheld_vms(st: &mut State) {
    let held: Vec<Arc<Cache>> = st.slots.iter().map(|s| Arc::clone(&s.cache)).collect();
    let keep = |vm: &LightVm| held.iter().any(|c| Arc::ptr_eq(c, vm.cache()));
    st.fast_vms.retain(keep);
    st.reference_vms.retain(keep);
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    #[test]
    fn a_key_the_chain_did_not_pin_takes_a_pinned_keys_place_at_most_once_a_minute() {
        // covers: [POW-2]
        let key = |i: u8| BlockHash(Hash256::from_bytes([i; 32]));
        let header = [0; HEADER_SIZE];
        let engine = RandomxEngine::new(1);
        engine.pin(&[key(1)]);
        engine.hash(&key(1), &header).expect("pinned");
        let last_foreign_build = |secs: u64| {
            let at = Instant::now().checked_sub(Duration::from_secs(secs));
            engine.lock().last_foreign_build = Some(at.expect("up for over a minute"));
        };
        last_foreign_build(50);
        assert_eq!(
            engine.hash(&key(2), &header),
            Err(PowError::Busy("every cache holds a key the chain needs"))
        );
        assert_eq!(engine.cached_keys(), vec![key(1)]);
        last_foreign_build(60);
        engine.hash(&key(2), &header).expect("its turn");
        assert_eq!(engine.cached_keys(), vec![key(2)]);
        // Nor does the next one come sooner because the chain's key has no cache at the moment.
        last_foreign_build(50);
        assert!(matches!(
            engine.hash(&key(3), &header),
            Err(PowError::Busy(_))
        ));
        assert_eq!(engine.cached_keys(), vec![key(2)]);
        // The chain's key takes its place back at once, and the next key waits again.
        engine.hash(&key(1), &header).expect("pinned");
        assert_eq!(engine.cached_keys(), vec![key(1)]);
        assert!(matches!(
            engine.hash(&key(3), &header),
            Err(PowError::Busy(_))
        ));
        assert_eq!(engine.cached_keys(), vec![key(1)]);
    }
}
