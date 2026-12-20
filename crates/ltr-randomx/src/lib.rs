//! RandomX-LTR, the proof of work of Lataris (SPEC [POW-4], ADR 0022): the RandomX reference implementation, version
//! 2, with the Lataris Argon2 salt `"LTR/RandomX/1"`, vendored and pinned (`VENDOR.md`) and built by `build.rs` with
//! explicit flags.
//!
//! - [`Cache`] (256 MiB, from a key) and [`LightVm`]: light mode, for verifying (about 15 ms a hash on a desktop).
//! - [`Dataset`] (2,080 MiB, from a cache) and [`FastVm`]: fast mode, for mining (a few milliseconds a hash).
//! - [`hash_once`]: one hash with a fresh cache, for vectors and tools.
//! - [`RandomxEngine`]: the consensus engine every program installs (`ltr_consensus::pow::set_engine`), with its
//!   cache manager and pools of virtual machines.
//!
//! Every virtual machine runs version 2 (`RANDOMX_FLAG_V2`). The JIT runs with `RANDOMX_FLAG_SECURE` (no page is ever
//! writable and executable at once) wherever this build has a JIT for the CPU and the system allows executable
//! memory; otherwise the interpreter, which gives the same hashes, slower.
//!
//! This is the second and last crate of the workspace allowed `unsafe` code (the first is `ltr-windows`): only the
//! module `sys` holds it, and every unsafe block there says why it is sound. C++ exceptions never reach Rust: the
//! shim (`src/shim.cpp`) catches them all.

pub mod engine;
#[allow(unsafe_code)]
mod sys;

pub use engine::RandomxEngine;
pub use sys::{Cache, Dataset, FastVm, LightVm};

/// How a cache, dataset or virtual machine is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Use the JIT compiler when this build and system allow it (the interpreter otherwise).
    pub jit: bool,
    /// Use the CPU's AES instructions when it has them (a software AES otherwise).
    pub hard_aes: bool,
    /// Try large pages first (falls back to normal pages quietly).
    pub large_pages: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            jit: true,
            hard_aes: true,
            large_pages: false,
        }
    }
}

impl Options {
    /// The slowest and most portable mode: interpreter and software AES. Its hashes are the same as every other
    /// mode's; the node uses it to decide when the JIT says a header fails its target.
    pub const fn reference() -> Self {
        Self {
            jit: false,
            hard_aes: false,
            large_pages: false,
        }
    }
}

/// Why RandomX could not do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Memory could not be allocated (or the mode is not supported here).
    #[error("RandomX could not allocate {0}")]
    Alloc(&'static str),
    /// The library failed while {0}.
    #[error("RandomX failed while {0}")]
    Failed(&'static str),
}

/// RandomX-LTR of `input` under `key`, with a cache made for this one call (about a second). For vectors and tools;
/// the node keeps its caches.
pub fn hash_once(key: &[u8], input: &[u8], jit: bool) -> Result<[u8; 32], Error> {
    let opts = if jit {
        Options::default()
    } else {
        Options::reference()
    };
    let cache = std::sync::Arc::new(Cache::new(key, &opts)?);
    LightVm::new(cache, &opts)?.hash(input)
}

/// What this build and CPU use, for logs and benchmarks: e.g. `"jit+aes+avx2"` or `"interpreter+aes"`.
///
/// "jit" or "interpreter" is what the first light-mode machine made in this process with the JIT asked for turned
/// out to be. Before one is made it is "interpreter" when the JIT cannot even be tried here, and "jit-unconfirmed"
/// when it can: a probe passing does not prove the machine will get the JIT (a hardened macOS program without the
/// JIT entitlement passes it and gets the interpreter). [`RandomxEngine`] logs the mode again once it has made its
/// first machine.
pub fn mode_summary() -> String {
    use sys::flags;
    let f = sys::recommended();
    let mut parts = vec![match sys::light_vm_jit() {
        Some(true) => "jit",
        None if sys::jit_usable() => "jit-unconfirmed",
        Some(false) | None => "interpreter",
    }];
    if f & flags::HARD_AES != 0 {
        parts.push("aes");
    }
    if f & 64 != 0 {
        parts.push("avx2");
    } else if f & 32 != 0 {
        parts.push("ssse3");
    }
    parts.join("+")
}

/// Whether the JIT may be tried in this process: compiled for this CPU, and the probe could make a page executable.
/// Not a promise: see [`mode_summary`] and [`jit_confirmed`].
pub fn jit_available() -> bool {
    sys::jit_usable()
}

/// Whether the first light-mode machine made in this process with the JIT asked for runs the JIT (`None`: none made
/// yet).
pub fn jit_confirmed() -> Option<bool> {
    sys::light_vm_jit()
}
