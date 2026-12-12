//! Proof of work in the app (docs/ANDROID.md, "Proof of work"): the RandomX-LTR engine the light client checks
//! headers with, and when its memory is given back.
//!
//! - **One engine per process**, installed before the light client starts ([`install`]): the RandomX reference
//!   implementation of `ltr-randomx` in light mode (a 256 MiB cache per key, 2 MiB per hashing thread), as every
//!   other program installs it, so the light client's window and samples (docs/LIGHT.md) are real RandomX-LTR. The
//!   JIT runs where the process may make memory executable, in RandomX's secure mode (a page is writable or
//!   executable, never both); otherwise the interpreter, with the same hashes.
//! - **Never two caches unless a key change needs it**: the engine drops a cache as soon as the light client no
//!   longer pins its key ([`RandomxEngine::holding_only_pinned`]).
//! - **Given back in the background**: [`BACKGROUND_RELEASE`] after the app leaves the screen (`MainActivity.onPause`
//!   without `onResume`, which call [`on_screen`] through `NativeBuild.onScreen`), the caches go, once per stay
//!   ([`Background`], [`Keeper`]). The light client builds one
//!   again when it next checks a header (it treats an engine that cannot hash now as "ask again in two seconds",
//!   never as a verdict), and a cache it builds while the app is still in the background is kept.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ltr_consensus::pow::PowHasher;
use ltr_randomx::RandomxEngine;

/// Caches at most: the current key's, and the next one's while a batch crosses a key change.
pub const MAX_CACHES: usize = 2;
/// How long the app stays in the background before its caches are given back. Short, because Android freezes a
/// cached app's process within seconds (and a frozen process gives nothing back), and long enough that a biometric
/// prompt or a glance at another app costs nothing.
pub const BACKGROUND_RELEASE: Duration = Duration::from_secs(5);

/// The process's engine, or why it could not be installed.
static ENGINE: OnceLock<Result<Arc<RandomxEngine>, String>> = OnceLock::new();
/// The process's keeper, for the activity's calls ([`on_screen`]).
static KEEPER: OnceLock<Arc<Keeper>> = OnceLock::new();

/// The activity came on the screen (`visible`) or left it (`MainActivity.onResume` / `onPause`). Nothing before the
/// keeper has started.
pub fn on_screen(visible: bool) {
    if let Some(k) = KEEPER.get() {
        if visible {
            k.resumed();
        } else {
            k.suspended();
        }
    }
}

/// Install the app's engine as the process's proof-of-work engine (once; later calls return the same one).
pub fn install() -> Result<Arc<RandomxEngine>, String> {
    ENGINE
        .get_or_init(|| {
            let engine = Arc::new(RandomxEngine::new(MAX_CACHES).holding_only_pinned());
            let shared: Arc<dyn PowHasher> = engine.clone();
            match ltr_consensus::pow::set_engine(shared) {
                Ok(()) => {
                    log::info!(
                        "proof of work: {} in light mode, {} (at most {MAX_CACHES} caches of 256 MiB, one unless a \
                         key change needs two)",
                        ltr_randomx::engine::NAME,
                        ltr_randomx::mode_summary()
                    );
                    Ok(engine)
                }
                Err(other) => Err(format!(
                    "another proof-of-work engine is installed: {other}"
                )),
            }
        })
        .clone()
}

/// When to give the caches back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Not now, and nothing to wait for (in the foreground, or already given back during this stay).
    Never,
    /// After this long, unless the app comes back first.
    In(Duration),
    /// Now.
    Now,
}

/// The app's stays in the background, and whether this one has given the caches back yet.
#[derive(Debug, Default)]
pub struct Background {
    since: Option<Instant>,
    released: bool,
}

impl Background {
    /// The app left the screen at `now` (a second pause keeps the first time).
    pub fn suspended(&mut self, now: Instant) {
        if self.since.is_none() {
            self.since = Some(now);
            self.released = false;
        }
    }

    /// The app is on the screen again.
    pub fn resumed(&mut self) {
        self.since = None;
        self.released = false;
    }

    /// Whether the caches go at `now`; [`Due::Now`] is answered once per stay.
    pub fn due(&mut self, now: Instant) -> Due {
        match self.since {
            Some(since) if !self.released => {
                let at = since + BACKGROUND_RELEASE;
                if now >= at {
                    self.released = true;
                    Due::Now
                } else {
                    Due::In(at - now)
                }
            }
            _ => Due::Never,
        }
    }
}

/// Gives the engine's caches back when [`Background`] says so, on a thread of its own.
pub struct Keeper {
    state: Mutex<Background>,
    wake: Condvar,
}

impl Keeper {
    /// Start keeping `engine`'s memory; the first keeper started is the one [`on_screen`] tells.
    pub fn start(engine: Arc<RandomxEngine>) -> std::io::Result<Arc<Self>> {
        let keeper = Arc::new(Self {
            state: Mutex::new(Background::default()),
            wake: Condvar::new(),
        });
        let k = Arc::clone(&keeper);
        std::thread::Builder::new()
            .name("pow-memory".into())
            .spawn(move || k.run(&engine))?;
        let _ = KEEPER.set(Arc::clone(&keeper));
        Ok(keeper)
    }

    fn lock(&self) -> MutexGuard<'_, Background> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The app left the screen.
    pub fn suspended(&self) {
        self.lock().suspended(Instant::now());
        self.wake.notify_all();
    }

    /// The app is on the screen again.
    pub fn resumed(&self) {
        self.lock().resumed();
        self.wake.notify_all();
    }

    fn run(&self, engine: &RandomxEngine) {
        let mut st = self.lock();
        loop {
            st = match st.due(Instant::now()) {
                Due::Now => {
                    drop(st);
                    let n = engine.release_idle(BACKGROUND_RELEASE);
                    log::info!("the app is in the background: {n} RandomX cache(s) given back");
                    self.lock()
                }
                Due::In(d) => {
                    self.wake
                        .wait_timeout(st, d)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                Due::Never => self.wake.wait(st).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ltr_consensus::ConsensusError;
    use ltr_light::HeaderError;
    use ltr_light::headers::{Branch, Connected, HeaderChain};
    use ltr_primitives::{BlockHeader, Network};

    #[test]
    fn nothing_is_released_in_the_foreground() {
        let mut b = Background::default();
        assert_eq!(b.due(Instant::now()), Due::Never);
    }

    #[test]
    fn the_caches_go_once_the_app_stays_in_the_background_long_enough() {
        let t0 = Instant::now();
        let mut b = Background::default();
        b.suspended(t0);
        assert_eq!(
            b.due(t0 + Duration::from_secs(4)),
            Due::In(Duration::from_secs(1))
        );
        assert_eq!(b.due(t0 + BACKGROUND_RELEASE), Due::Now);
        // Once per stay: a cache the light client builds again in the background is kept.
        assert_eq!(b.due(t0 + Duration::from_secs(60)), Due::Never);
        b.resumed();
        assert_eq!(b.due(t0 + Duration::from_secs(61)), Due::Never);
        // The next stay in the background counts afresh.
        let t1 = t0 + Duration::from_secs(70);
        b.suspended(t1);
        assert_eq!(b.due(t1 + BACKGROUND_RELEASE), Due::Now);
    }

    #[test]
    fn a_short_trip_out_of_the_app_releases_nothing() {
        // A biometric prompt, a permission dialog or a glance at another app.
        let t0 = Instant::now();
        let mut b = Background::default();
        b.suspended(t0);
        b.resumed();
        assert_eq!(b.due(t0 + Duration::from_secs(30)), Due::Never);
        // A second pause while already paused keeps the first time.
        b.suspended(t0);
        b.suspended(t0 + Duration::from_secs(3));
        assert_eq!(b.due(t0 + BACKGROUND_RELEASE), Due::Now);
    }

    /// A regtest header on genesis whose RandomX-LTR hash meets the target (`passes`) or misses it, found with the
    /// app's own engine.
    fn regtest_header(engine: &RandomxEngine, passes: bool) -> BlockHeader {
        let params = ltr_consensus::params(Network::Regtest);
        let genesis = &params.genesis.header;
        let mut h = BlockHeader {
            version: genesis.version,
            prev_hash: params.genesis_hash,
            merkle_root: ltr_crypto::Hash256::from_bytes([3; 32]),
            witness_root: ltr_crypto::Hash256::from_bytes([4; 32]),
            time: genesis.time + 60,
            bits: params.pow_limit_bits,
            nonce: 0,
        };
        // Blocks up to the first epoch are keyed by genesis ([POW-2]).
        for nonce in 0..64 {
            h.nonce = nonce;
            let ok =
                ltr_consensus::validation::check_pow_with(&h, &params.genesis_hash, params, engine)
                    .is_ok();
            if ok == passes {
                return h;
            }
        }
        panic!(
            "no regtest header found that {}",
            if passes { "passes" } else { "fails" }
        );
    }

    #[test]
    fn the_app_s_light_client_checks_real_randomx_headers() {
        // The regression this guards: an app without a proof-of-work engine accepts no header at all. Here the
        // app's own engine is installed as the app installs it, and the light client's header chain (the same code
        // the app syncs with) takes a real RandomX-LTR regtest header and refuses one that misses its target.
        let engine = install().unwrap();
        assert_eq!(ltr_consensus::pow::installed_name(), "RandomX-LTR");
        let good = regtest_header(&engine, true);
        let bad = regtest_header(&engine, false);
        let now = good.time + 60;
        let dir = tempfile::tempdir().unwrap();
        for d in ["a", "b"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        let mut chain = HeaderChain::open(&dir.path().join("a"), Network::Regtest).unwrap();
        let got = chain.connect(&[good], &mut Branch::default(), &[], now);
        assert!(
            matches!(got, Ok(Connected::Extended { from: 1, to: 1 })),
            "{got:?}"
        );
        let mut other = HeaderChain::open(&dir.path().join("b"), Network::Regtest).unwrap();
        let refused = other.connect(&[bad], &mut Branch::default(), &[], now);
        assert!(
            matches!(
                refused,
                Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
            ),
            "{refused:?}"
        );
        // A key change is the only time two caches are held; the chain pinned genesis only.
        assert_eq!(engine.cache_count(), 1);
    }

    #[test]
    fn the_activity_leaving_the_screen_gives_the_cache_back() {
        // MainActivity's onPause and onResume reach the keeper through `on_screen` (NativeBuild.onScreen). An engine
        // of this test's own, so the other tests' installed engine keeps its cache.
        let engine = Arc::new(RandomxEngine::new(1));
        let key = ltr_consensus::params(Network::Regtest).genesis_hash;
        engine.pin(&[key]);
        engine.hash(&key, &[0; 120]).unwrap();
        assert_eq!(engine.cache_count(), 1);
        Keeper::start(Arc::clone(&engine)).unwrap();
        on_screen(false);
        on_screen(true);
        std::thread::sleep(BACKGROUND_RELEASE + Duration::from_secs(1));
        assert_eq!(engine.cache_count(), 1, "back on the screen in time: kept");
        on_screen(false);
        let until = Instant::now() + BACKGROUND_RELEASE + Duration::from_secs(5);
        while engine.cache_count() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(engine.cache_count(), 0, "given back in the background");
        on_screen(true);
    }

    #[test]
    fn starting_the_wallet_installs_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let target = crate::node::Target {
            network: Network::Regtest,
            peers: Vec::new(),
        };
        let _running = crate::node::start(dir.path(), &target).unwrap();
        assert_eq!(ltr_consensus::pow::installed_name(), "RandomX-LTR");
    }
}
