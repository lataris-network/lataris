//! The calls into the vendored RandomX (through `shim.cpp`) and the owning handles around them. This is the one
//! module of the crate that holds `unsafe` code; every unsafe block says why it is sound.
//!
//! Ownership: a [`Cache`] owns its `randomx_cache`, a [`Dataset`] its `randomx_dataset`, and each virtual machine its
//! `randomx_vm`. A virtual machine keeps an `Arc` of the cache or dataset it reads, so that memory outlives it. Caches
//! and datasets are only read once built, which is what lets one be shared by many threads; a virtual machine is
//! used by one thread at a time (`Send`, not `Sync`).

use std::ffi::c_void;
use std::marker::{PhantomData, PhantomPinned};
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};

use crate::{Error, Options};

/// The opaque `randomx_cache`.
#[repr(C)]
struct RxCache {
    _private: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

/// The opaque `randomx_dataset`.
#[repr(C)]
struct RxDataset {
    _private: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

/// The opaque `randomx_vm`.
#[repr(C)]
struct RxVm {
    _private: [u8; 0],
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

// SAFETY: these are the functions of shim.cpp, declared with the exact C types used there (`unsigned` = u32,
// `size_t` = usize, `unsigned long` = `std::ffi::c_ulong`, `int` = i32). None of them unwinds (each is noexcept and
// catches every exception).
unsafe extern "C" {
    fn ltr_rx_recommended_flags() -> u32;
    fn ltr_rx_jit_probe() -> i32;
    fn ltr_rx_alloc_cache(flags: u32) -> *mut RxCache;
    fn ltr_rx_init_cache(cache: *mut RxCache, key: *const c_void, key_len: usize) -> i32;
    fn ltr_rx_release_cache(cache: *mut RxCache);
    fn ltr_rx_alloc_dataset(flags: u32) -> *mut RxDataset;
    fn ltr_rx_dataset_item_count() -> std::ffi::c_ulong;
    fn ltr_rx_init_dataset(
        dataset: *mut RxDataset,
        cache: *mut RxCache,
        start: std::ffi::c_ulong,
        count: std::ffi::c_ulong,
    ) -> i32;
    fn ltr_rx_release_dataset(dataset: *mut RxDataset);
    fn ltr_rx_create_vm(flags: u32, cache: *mut RxCache, dataset: *mut RxDataset) -> *mut RxVm;
    fn ltr_rx_vm_set_cache(vm: *mut RxVm, cache: *mut RxCache) -> i32;
    fn ltr_rx_destroy_vm(vm: *mut RxVm);
    fn ltr_rx_hash(vm: *mut RxVm, input: *const c_void, len: usize, out: *mut c_void) -> i32;
    fn ltr_rx_hash_first(vm: *mut RxVm, input: *const c_void, len: usize) -> i32;
    fn ltr_rx_hash_next(vm: *mut RxVm, next: *const c_void, len: usize, out: *mut c_void) -> i32;
    fn ltr_rx_hash_last(vm: *mut RxVm, out: *mut c_void) -> i32;
}

/// `randomx_flags` (randomx.h).
pub(crate) mod flags {
    pub(crate) const LARGE_PAGES: u32 = 1;
    pub(crate) const HARD_AES: u32 = 2;
    pub(crate) const FULL_MEM: u32 = 4;
    pub(crate) const JIT: u32 = 8;
    pub(crate) const SECURE: u32 = 16;
    pub(crate) const ARGON2: u32 = 32 | 64;
    pub(crate) const V2: u32 = 128;
}

/// `randomx_flags` bits of the Argon2 variants (randomx.h).
const ARGON2_SSSE3: u32 = 32;
const ARGON2_AVX2: u32 = 64;

/// What this CPU and build offer: hardware AES, the JIT, the fast Argon2 variants (`randomx_get_flags`), the Argon2
/// variants kept only where the standard library also finds them usable ([`keep_usable_argon2`]).
pub(crate) fn recommended() -> u32 {
    static FLAGS: OnceLock<u32> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        // SAFETY: takes no arguments and only reads CPUID or the system's hardware capabilities.
        let upstream = unsafe { ltr_rx_recommended_flags() };
        keep_usable_argon2(upstream, os_avx2(), os_ssse3())
    })
}

/// Upstream picks AVX2 and SSSE3 Argon2 from CPUID alone, without asking whether the operating system saves the AVX
/// registers (some virtual machines report AVX2 in CPUID and hide its state): a cache build there would die on an
/// illegal instruction. Each variant is kept only when the standard library's detection (which checks XGETBV for AVX)
/// agrees. Every variant computes the same Argon2d, so hashes do not change.
fn keep_usable_argon2(flags: u32, avx2: bool, ssse3: bool) -> u32 {
    let mut f = flags;
    if !avx2 {
        f &= !ARGON2_AVX2;
    }
    if !ssse3 {
        f &= !ARGON2_SSSE3;
    }
    f
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn os_avx2() -> bool {
    std::is_x86_feature_detected!("avx2")
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn os_ssse3() -> bool {
    std::is_x86_feature_detected!("ssse3")
}

/// Off x86 upstream never picks these variants; nothing to clear.
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
const fn os_avx2() -> bool {
    false
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
const fn os_ssse3() -> bool {
    false
}

/// Whether the JIT can run here: compiled for this architecture, and executable memory allowed.
pub(crate) fn jit_usable() -> bool {
    static USABLE: OnceLock<bool> = OnceLock::new();
    *USABLE.get_or_init(|| {
        // SAFETY: maps, protects and unmaps one page of its own; touches nothing else.
        recommended() & flags::JIT != 0 && unsafe { ltr_rx_jit_probe() } == 1
    })
}

/// What the first light-mode machine made with the JIT asked for turned out to be (unset until one is made).
static LIGHT_VM_JIT: OnceLock<bool> = OnceLock::new();

/// Whether the first light-mode machine this process made with the JIT asked for runs the JIT (`None`: none made yet).
/// The probe ([`jit_usable`]) only says the JIT may be tried: on macOS, for one, a hardened program without the JIT
/// entitlement passes it and still gets the interpreter when the machine is made.
pub(crate) fn light_vm_jit() -> Option<bool> {
    LIGHT_VM_JIT.get().copied()
}

fn want_jit(opts: Options) -> bool {
    opts.jit && jit_usable()
}

fn cache_flags(jit: bool, large: bool) -> u32 {
    let mut f = recommended() & flags::ARGON2;
    if jit {
        f |= flags::JIT;
    }
    if large {
        f |= flags::LARGE_PAGES;
    }
    f
}

fn vm_flags(opts: Options, jit: bool, large: bool, full: bool) -> u32 {
    let mut f = flags::V2;
    if opts.hard_aes {
        f |= recommended() & flags::HARD_AES;
    }
    if jit {
        f |= flags::JIT | flags::SECURE;
    }
    if large {
        f |= flags::LARGE_PAGES;
    }
    if full {
        f |= flags::FULL_MEM;
    }
    f
}

/// The modes to try, best first: large pages only when asked for, then without; the JIT only when asked for and
/// usable, then the interpreter.
fn attempts(opts: Options) -> Vec<(bool, bool)> {
    let mut out = Vec::with_capacity(4);
    for jit in [true, false] {
        if jit && !want_jit(opts) {
            continue;
        }
        for large in [true, false] {
            if large && !opts.large_pages {
                continue;
            }
            out.push((jit, large));
        }
    }
    out
}

/// A RandomX cache: 256 MiB filled by Argon2d from a key, read by light-mode virtual machines and used to build a
/// dataset. Read-only once made, so one cache serves many threads.
pub struct Cache {
    ptr: NonNull<RxCache>,
    key: Vec<u8>,
    jit: bool,
    large_pages: bool,
}

// SAFETY: a `randomx_cache` is a heap object with no thread affinity; after `Cache::new` returns nothing writes to it
// (virtual machines and dataset builds only read it), so sending it to or sharing it with other threads is sound.
unsafe impl Send for Cache {}
// SAFETY: see `Send`; every method taking `&self` only reads.
unsafe impl Sync for Cache {}

impl Cache {
    /// Allocate a cache and fill it from `key` (about a second on a desktop). Falls back from large pages to normal
    /// ones and from the JIT to the interpreter when the first choice cannot be allocated.
    pub fn new(key: &[u8], opts: &Options) -> Result<Self, Error> {
        for (jit, large) in attempts(*opts) {
            // SAFETY: the shim returns a valid cache or null; flags are a valid combination for allocation.
            let raw = unsafe { ltr_rx_alloc_cache(cache_flags(jit, large)) };
            let Some(ptr) = NonNull::new(raw) else {
                continue;
            };
            let cache = Self {
                ptr,
                key: key.to_vec(),
                jit,
                large_pages: large,
            };
            // SAFETY: `ptr` is the cache just allocated and owned by `cache`; `key` is valid for `key.len()` bytes.
            let status =
                unsafe { ltr_rx_init_cache(cache.ptr.as_ptr(), key.as_ptr().cast(), key.len()) };
            if status != 0 {
                return Err(Error::Failed("initialising the cache"));
            }
            return Ok(cache);
        }
        Err(Error::Alloc("a 256 MiB cache"))
    }

    /// The key it was filled from.
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Whether it carries JIT-compiled dataset code.
    pub fn jit(&self) -> bool {
        self.jit
    }

    /// Whether it sits in large pages.
    pub fn large_pages(&self) -> bool {
        self.large_pages
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        // SAFETY: the cache is owned by `self` and nothing else refers to it any more: every virtual machine that
        // read it held an `Arc<Cache>`, so they are gone too.
        unsafe { ltr_rx_release_cache(self.ptr.as_ptr()) }
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("jit", &self.jit)
            .field("large_pages", &self.large_pages)
            .finish_non_exhaustive()
    }
}

/// A RandomX dataset: 2,080 MiB built from a cache, read by fast-mode virtual machines. Read-only once built.
pub struct Dataset {
    ptr: NonNull<RxDataset>,
    key: Vec<u8>,
    large_pages: bool,
}

// SAFETY: as for `Cache`: no thread affinity, and nothing writes to it after `Dataset::build` returns.
unsafe impl Send for Dataset {}
// SAFETY: see `Send`.
unsafe impl Sync for Dataset {}

/// A raw pointer that may cross into the build threads; each thread writes its own range of items.
struct SendPtr<T>(*mut T);
impl<T> Clone for SendPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SendPtr<T> {}
// SAFETY: used only inside `Dataset::build`, whose threads touch disjoint item ranges of one dataset and only read
// the cache, while the owner waits for them in a scope.
unsafe impl<T> Send for SendPtr<T> {}

impl Dataset {
    /// Allocate a dataset and build it from `cache` on `threads` threads (tens of seconds on one thread, a few on
    /// eight).
    pub fn build(cache: &Cache, threads: usize, opts: &Options) -> Result<Self, Error> {
        let mut raw = std::ptr::null_mut();
        let mut large_pages = false;
        for large in [true, false] {
            if large && !opts.large_pages {
                continue;
            }
            let f = if large { flags::LARGE_PAGES } else { 0 };
            // SAFETY: the shim returns a valid dataset or null.
            raw = unsafe { ltr_rx_alloc_dataset(f) };
            if !raw.is_null() {
                large_pages = large;
                break;
            }
        }
        let ptr = NonNull::new(raw).ok_or(Error::Alloc("a 2,080 MiB dataset"))?;
        let dataset = Self {
            ptr,
            key: cache.key.clone(),
            large_pages,
        };
        #[allow(clippy::useless_conversion)] // `c_ulong` is 32 bits on Windows
        // SAFETY: takes no arguments.
        let items = u64::from(unsafe { ltr_rx_dataset_item_count() });
        let threads = u64::try_from(threads.clamp(1, 256)).unwrap_or(1);
        let per = items.div_ceil(threads);
        let ds = SendPtr(dataset.ptr.as_ptr());
        let cp = SendPtr(cache.ptr.as_ptr());
        let failed = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let start = t * per;
                    let count = per.min(items.saturating_sub(start));
                    s.spawn(move || {
                        let (ds, cp) = (ds, cp);
                        if count == 0 {
                            return true;
                        }
                        // `unsigned long` is 32 bits on Windows: the item count (34,078,719) fits.
                        let (Some(start), Some(count)) = (
                            std::ffi::c_ulong::try_from(start).ok(),
                            std::ffi::c_ulong::try_from(count).ok(),
                        ) else {
                            return false;
                        };
                        // SAFETY: both pointers are alive for the whole scope (owned by `dataset` and the borrowed
                        // `cache`); this thread writes items `start..start + count` only, which no other thread
                        // touches, and reads the cache, which nothing writes.
                        unsafe { ltr_rx_init_dataset(ds.0, cp.0, start, count) == 0 }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or(false))
                .any(|ok| !ok)
        });
        if failed {
            return Err(Error::Failed("building the dataset"));
        }
        Ok(dataset)
    }

    /// The key of the cache it was built from.
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Whether it sits in large pages.
    pub fn large_pages(&self) -> bool {
        self.large_pages
    }
}

impl Drop for Dataset {
    fn drop(&mut self) {
        // SAFETY: owned by `self`; every fast virtual machine that read it held an `Arc<Dataset>` and is gone.
        unsafe { ltr_rx_release_dataset(self.ptr.as_ptr()) }
    }
}

impl std::fmt::Debug for Dataset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dataset")
            .field("large_pages", &self.large_pages)
            .finish_non_exhaustive()
    }
}

/// One `randomx_vm`, owned, with the pipelining state the Rust side keeps so `hash_next` and `hash_last` are never
/// called without `hash_first`.
struct RawVm {
    ptr: NonNull<RxVm>,
    jit: bool,
    pipelined: bool,
}

// SAFETY: a `randomx_vm` has no thread affinity (its memory is its own heap allocations); `&mut self` methods give one
// thread at a time access, so moving it to another thread is sound. It is deliberately not `Sync`.
unsafe impl Send for RawVm {}

impl RawVm {
    fn create(
        opts: &Options,
        full: bool,
        cache: *mut RxCache,
        dataset: *mut RxDataset,
    ) -> Result<Self, Error> {
        for (jit, large) in attempts(*opts) {
            // SAFETY: `cache` (light) or `dataset` (full) is valid and initialised, kept alive by the caller's Arc for
            // as long as the VM; the flags match what was given.
            let raw =
                unsafe { ltr_rx_create_vm(vm_flags(*opts, jit, large, full), cache, dataset) };
            if let Some(ptr) = NonNull::new(raw) {
                return Ok(Self {
                    ptr,
                    jit,
                    pipelined: false,
                });
            }
        }
        Err(Error::Alloc("a virtual machine"))
    }

    fn hash(&mut self, input: &[u8]) -> Result<[u8; 32], Error> {
        let mut out = [0u8; 32];
        // SAFETY: the VM is owned and initialised; `input` is valid for `input.len()` bytes; `out` has the 32 bytes
        // RandomX writes.
        let status = unsafe {
            ltr_rx_hash(
                self.ptr.as_ptr(),
                input.as_ptr().cast(),
                input.len(),
                out.as_mut_ptr().cast(),
            )
        };
        self.pipelined = false;
        if status == 0 {
            Ok(out)
        } else {
            Err(Error::Failed("hashing"))
        }
    }

    fn hash_first(&mut self, input: &[u8]) -> Result<(), Error> {
        // SAFETY: as in `hash`.
        let status =
            unsafe { ltr_rx_hash_first(self.ptr.as_ptr(), input.as_ptr().cast(), input.len()) };
        self.pipelined = status == 0;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::Failed("hashing"))
        }
    }

    fn hash_next(&mut self, next: &[u8]) -> Result<[u8; 32], Error> {
        if !self.pipelined {
            return Err(Error::Failed("hash_next without hash_first"));
        }
        let mut out = [0u8; 32];
        // SAFETY: as in `hash`; `hash_first` ran on this VM, so its pipeline state is set.
        let status = unsafe {
            ltr_rx_hash_next(
                self.ptr.as_ptr(),
                next.as_ptr().cast(),
                next.len(),
                out.as_mut_ptr().cast(),
            )
        };
        if status == 0 {
            Ok(out)
        } else {
            self.pipelined = false;
            Err(Error::Failed("hashing"))
        }
    }

    fn hash_last(&mut self) -> Result<[u8; 32], Error> {
        if !self.pipelined {
            return Err(Error::Failed("hash_last without hash_first"));
        }
        let mut out = [0u8; 32];
        // SAFETY: as in `hash_next`.
        let status = unsafe { ltr_rx_hash_last(self.ptr.as_ptr(), out.as_mut_ptr().cast()) };
        self.pipelined = false;
        if status == 0 {
            Ok(out)
        } else {
            Err(Error::Failed("hashing"))
        }
    }
}

impl Drop for RawVm {
    fn drop(&mut self) {
        // SAFETY: owned by `self` and not used after this.
        unsafe { ltr_rx_destroy_vm(self.ptr.as_ptr()) }
    }
}

/// A light-mode virtual machine: hashes with a [`Cache`] (about 15 ms a hash on a desktop with the JIT), for
/// verifying.
pub struct LightVm {
    vm: RawVm,
    cache: Arc<Cache>,
}

impl LightVm {
    /// A virtual machine reading `cache`.
    pub fn new(cache: Arc<Cache>, opts: &Options) -> Result<Self, Error> {
        let vm = RawVm::create(opts, false, cache.ptr.as_ptr(), std::ptr::null_mut())?;
        if opts.jit {
            let _ = LIGHT_VM_JIT.set(vm.jit);
        }
        Ok(Self { vm, cache })
    }

    /// Read `cache` from now on (cheap; the node moves pooled machines between caches this way).
    pub fn set_cache(&mut self, cache: Arc<Cache>) -> Result<(), Error> {
        if Arc::ptr_eq(&self.cache, &cache) {
            return Ok(());
        }
        // SAFETY: both are owned and initialised; the new cache's Arc is stored below, keeping it alive as long as the
        // VM reads it, and the old one is released only after the VM stops reading it.
        let status = unsafe { ltr_rx_vm_set_cache(self.vm.ptr.as_ptr(), cache.ptr.as_ptr()) };
        if status != 0 {
            return Err(Error::Failed("switching the cache"));
        }
        self.cache = cache;
        self.vm.pipelined = false;
        Ok(())
    }

    /// The key of the cache it reads.
    pub fn cache_key(&self) -> &[u8] {
        self.cache.key()
    }

    /// The cache it reads.
    pub fn cache(&self) -> &Arc<Cache> {
        &self.cache
    }

    /// Whether it runs JIT-compiled programs.
    pub fn jit(&self) -> bool {
        self.vm.jit
    }

    /// RandomX-LTR of `input` under the cache's key.
    pub fn hash(&mut self, input: &[u8]) -> Result<[u8; 32], Error> {
        self.vm.hash(input)
    }

    /// Start a pipeline with `input`; [`Self::hash_next`] then returns its hash.
    pub fn hash_first(&mut self, input: &[u8]) -> Result<(), Error> {
        self.vm.hash_first(input)
    }

    /// The hash of the previous input, while starting on `next`.
    pub fn hash_next(&mut self, next: &[u8]) -> Result<[u8; 32], Error> {
        self.vm.hash_next(next)
    }

    /// The hash of the previous input, ending the pipeline.
    pub fn hash_last(&mut self) -> Result<[u8; 32], Error> {
        self.vm.hash_last()
    }
}

/// A fast-mode virtual machine: hashes with a [`Dataset`] (a few milliseconds a hash), for mining.
pub struct FastVm {
    vm: RawVm,
    dataset: Arc<Dataset>,
}

impl FastVm {
    /// A virtual machine reading `dataset`.
    pub fn new(dataset: Arc<Dataset>, opts: &Options) -> Result<Self, Error> {
        let vm = RawVm::create(opts, true, std::ptr::null_mut(), dataset.ptr.as_ptr())?;
        Ok(Self { vm, dataset })
    }

    /// The key of the dataset it reads.
    pub fn key(&self) -> &[u8] {
        self.dataset.key()
    }

    /// Whether it runs JIT-compiled programs.
    pub fn jit(&self) -> bool {
        self.vm.jit
    }

    /// RandomX-LTR of `input` under the dataset's key.
    pub fn hash(&mut self, input: &[u8]) -> Result<[u8; 32], Error> {
        self.vm.hash(input)
    }

    /// Start a pipeline with `input`; [`Self::hash_next`] then returns its hash.
    pub fn hash_first(&mut self, input: &[u8]) -> Result<(), Error> {
        self.vm.hash_first(input)
    }

    /// The hash of the previous input, while starting on `next`.
    pub fn hash_next(&mut self, next: &[u8]) -> Result<[u8; 32], Error> {
        self.vm.hash_next(next)
    }

    /// The hash of the previous input, ending the pipeline.
    pub fn hash_last(&mut self) -> Result<[u8; 32], Error> {
        self.vm.hash_last()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argon2_variant_the_system_cannot_run_is_never_chosen() {
        let both = flags::HARD_AES | flags::JIT | ARGON2_SSSE3 | ARGON2_AVX2;
        assert_eq!(keep_usable_argon2(both, true, true), both);
        assert_eq!(
            keep_usable_argon2(both, false, true),
            flags::HARD_AES | flags::JIT | ARGON2_SSSE3,
            "AVX2 in CPUID, its state hidden by the system"
        );
        assert_eq!(
            keep_usable_argon2(both, false, false),
            flags::HARD_AES | flags::JIT
        );
        // On this machine: what the library detects is what is offered.
        let f = recommended();
        if !os_avx2() {
            assert_eq!(f & ARGON2_AVX2, 0);
        }
        if !os_ssse3() {
            assert_eq!(f & ARGON2_SSSE3, 0);
        }
    }
}
