//! RandomX-LTR for mining ([POW-3], ADR 0022): the dataset (fast mode) or cache (light mode) of the current key, and
//! one virtual machine per worker.
//!
//! - **Fast mode** builds the 2,080 MiB dataset on every thread (some seconds) and hashes in about a millisecond.
//! - **Light mode** keeps only the 256 MiB cache and hashes in about 15 ms: for machines without the memory.
//! - **Auto** picks fast when the machine has 3 GiB available (Linux: `MemAvailable`), or elsewhere when the
//!   dataset can be allocated; light otherwise.
//!
//! One key at a time: when the key changes (every epoch, [POW-2]), workers drop their machines and the first to
//! ask builds the new key's dataset once the old one is free, so memory never holds two datasets.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ltr_primitives::BlockHash;
use ltr_randomx::{Cache, Dataset, FastVm, LightVm, Options};

/// Header length.
pub const HEADER_LEN: usize = 120;
/// Memory fast mode wants available before Auto picks it.
pub const FAST_MODE_MIN_AVAILABLE: u64 = 3 << 30;

/// How the miner hashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The dataset (about 2.1 GB of memory, fast).
    Fast,
    /// The cache only (256 MB, about 8 to 15 times slower).
    Light,
    /// Fast when the memory is there, light otherwise.
    Auto,
}

impl std::str::FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "fast" => Ok(Self::Fast),
            "light" => Ok(Self::Light),
            "auto" => Ok(Self::Auto),
            _ => Err(format!("unknown mode '{s}' (expected fast, light or auto)")),
        }
    }
}

/// Memory available to new allocations, where the system says (Linux `MemAvailable`).
pub fn available_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

/// Whether the machine has the memory that Auto wants for fast mode. Where the system does not say, building the dataset
/// shows it.
pub(crate) fn has_room(available: Option<u64>) -> bool {
    available.is_none_or(|m| m >= FAST_MODE_MIN_AVAILABLE)
}

/// What a key's preparation holds.
enum Kind {
    Fast(Arc<Dataset>),
    Light(Arc<Cache>),
}

/// One key, prepared for hashing.
pub struct Prepared {
    /// The key ([POW-2]).
    pub seed: BlockHash,
    kind: Kind,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prepared")
            .field("seed", &self.seed)
            .field("fast", &self.is_fast())
            .finish_non_exhaustive()
    }
}

impl Prepared {
    /// Build `seed`'s cache and, in fast mode, its dataset on `threads` threads.
    pub fn build(
        seed: BlockHash,
        mode: Mode,
        threads: usize,
        large_pages: bool,
    ) -> Result<Self, String> {
        let opts = Options {
            large_pages,
            ..Options::default()
        };
        let started = Instant::now();
        let cache = Cache::new(seed.0.as_bytes(), &opts).map_err(|e| e.to_string())?;
        let fast = match mode {
            Mode::Fast => true,
            Mode::Light => false,
            Mode::Auto => has_room(available_memory()),
        };
        let kind = if fast {
            match Dataset::build(&cache, threads, &opts) {
                Ok(d) => Kind::Fast(Arc::new(d)),
                Err(e) if mode == Mode::Auto => {
                    tracing::info!(error = %e, "no memory for the dataset: mining in light mode");
                    Kind::Light(Arc::new(cache))
                }
                Err(e) => return Err(e.to_string()),
            }
        } else {
            Kind::Light(Arc::new(cache))
        };
        let p = Self { seed, kind };
        tracing::info!(
            key = %seed,
            mode = if p.is_fast() { "fast" } else { "light" },
            seconds = started.elapsed().as_secs(),
            "RandomX ready"
        );
        Ok(p)
    }

    /// Light mode on `cache`, a cache made elsewhere for `seed` (the process's verification engine's, so one cache
    /// serves both). Refused when the cache was made from another key.
    pub fn light_from(seed: BlockHash, cache: Arc<Cache>) -> Result<Self, String> {
        if cache.key() != seed.0.as_bytes() {
            return Err(format!(
                "the cache given for {seed} was made from another key"
            ));
        }
        Ok(Self {
            seed,
            kind: Kind::Light(cache),
        })
    }

    /// Whether it holds the dataset.
    pub fn is_fast(&self) -> bool {
        matches!(self.kind, Kind::Fast(_))
    }

    /// A virtual machine for one worker.
    pub fn vm(&self, large_pages: bool) -> Result<Vm, String> {
        let opts = Options {
            large_pages,
            ..Options::default()
        };
        match &self.kind {
            Kind::Fast(d) => FastVm::new(Arc::clone(d), &opts)
                .map(Vm::Fast)
                .map_err(|e| e.to_string()),
            Kind::Light(c) => LightVm::new(Arc::clone(c), &opts)
                .map(Vm::Light)
                .map_err(|e| e.to_string()),
        }
    }
}

/// A worker's virtual machine.
pub enum Vm {
    /// Fast mode.
    Fast(FastVm),
    /// Light mode.
    Light(LightVm),
}

impl Vm {
    /// Whether it runs the JIT.
    pub fn jit(&self) -> bool {
        match self {
            Self::Fast(v) => v.jit(),
            Self::Light(v) => v.jit(),
        }
    }

    /// One hash.
    pub fn hash(&mut self, input: &[u8]) -> Result<[u8; 32], String> {
        match self {
            Self::Fast(v) => v.hash(input),
            Self::Light(v) => v.hash(input),
        }
        .map_err(|e| e.to_string())
    }

    /// Start a pipeline.
    pub fn hash_first(&mut self, input: &[u8]) -> Result<(), String> {
        match self {
            Self::Fast(v) => v.hash_first(input),
            Self::Light(v) => v.hash_first(input),
        }
        .map_err(|e| e.to_string())
    }

    /// The previous input's hash, starting on `next`.
    pub fn hash_next(&mut self, next: &[u8]) -> Result<[u8; 32], String> {
        match self {
            Self::Fast(v) => v.hash_next(next),
            Self::Light(v) => v.hash_next(next),
        }
        .map_err(|e| e.to_string())
    }

    /// The previous input's hash, ending the pipeline.
    pub fn hash_last(&mut self) -> Result<[u8; 32], String> {
        match self {
            Self::Fast(v) => v.hash_last(),
            Self::Light(v) => v.hash_last(),
        }
        .map_err(|e| e.to_string())
    }
}

/// The current key's preparation, shared by the workers.
pub struct Preparer {
    mode: Mode,
    threads: usize,
    large_pages: bool,
    current: Mutex<Option<Arc<Prepared>>>,
    building: Mutex<()>,
}

impl std::fmt::Debug for Preparer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preparer")
            .field("mode", &self.mode)
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

impl Preparer {
    /// Nothing prepared yet; datasets are built on `threads` threads.
    pub fn new(mode: Mode, threads: usize, large_pages: bool) -> Self {
        Self {
            mode,
            threads: threads.max(1),
            large_pages,
            current: Mutex::new(None),
            building: Mutex::new(()),
        }
    }

    /// Whether workers should ask for large pages for their machines.
    pub fn large_pages(&self) -> bool {
        self.large_pages
    }

    /// The preparation for `seed`, if it is there now.
    pub fn held(&self, seed: &BlockHash) -> Option<Arc<Prepared>> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|p| p.seed == *seed)
            .cloned()
    }

    /// Let go of the preparation held (a stopped run gives its dataset back): the workers' copies keep it until they
    /// drop theirs, and the next [`Preparer::get`] builds again.
    pub fn release(&self) {
        let held = self
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(held);
    }

    /// The preparation for `seed`, building it if needed. A caller must not hold another key's preparation while
    /// it waits here: the old dataset is freed (once every worker has dropped it, at most a few seconds) before the
    /// new one is built.
    pub fn get(&self, seed: &BlockHash) -> Result<Arc<Prepared>, String> {
        if let Some(p) = self.held(seed) {
            return Ok(p);
        }
        let _build = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = self.held(seed) {
            return Ok(p);
        }
        self.free_old();
        let p = Arc::new(Prepared::build(
            *seed,
            self.mode,
            self.threads,
            self.large_pages,
        )?);
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&p));
        Ok(p)
    }

    /// Free another key's preparation than `seed`'s, as [`Preparer::get`] does before it builds one: what memory there is
    /// for a dataset shows only then.
    #[cfg(feature = "cli")]
    pub(crate) fn make_room_for(&self, seed: &BlockHash) {
        let _build = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        if self.held(seed).is_none() {
            self.free_old();
        }
    }

    /// Let go of the preparation held, and wait until every worker has dropped its copy, some seconds at most.
    fn free_old(&self) {
        let old = self
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(old) = old {
            let since = Instant::now();
            while Arc::strong_count(&old) > 1 && since.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(old);
        }
    }
}
