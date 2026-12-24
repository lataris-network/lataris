//! The engine against the in-memory chains: both directions, each party offline at each step,
//! a crash between persisting and broadcasting, the refund watchdog's fee bumps.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ltr_crypto::mldsa::PublicKey;
use ltr_primitives::Network;

use crate::btc::build::{DepositUtxo, SEQ_RBF, TX_VERSION};
use crate::btc::fees::FeeRate;
use crate::btc::quorum::BtcQuorum;
use crate::btc::script::{p2wpkh, p2wpkh_script_code};
use crate::btc::sighash::bip143_all;
use crate::btc::sign::sign_low_s;
use crate::btc::sim::{SimBitcoin, SimSource};
use crate::btc::source::BitcoinSource;
use crate::btc::tx::{Tx, TxIn, TxOut};
use crate::clock::{Clock, ManualClock};
use crate::engine::{BtcFunder, Engine, EngineParts};
use crate::error::{Result, SwapError};
use crate::keys::{BtcKey, SwapKeys};
use crate::lataris::sim::SimLataris;
use crate::lataris::{LatarisChain, SpecTreeRules};
use crate::net::{BtcNetwork, SwapNetworks};
use crate::protocol::{
    AbortRequest, AbortResponse, AcceptRequest, InfoResponse, MakerApi, QuoteRequest,
    StatusResponse,
};
use crate::record::State;
use crate::store::{MemStore, SwapStore};
use crate::terms::{Direction, Signed};

const T0: u64 = 1_800_000_000;

trait GetSync {
    fn get_sync(&self, id: &[u8; 16]) -> crate::record::SwapRecord;
}

impl GetSync for MemStore {
    fn get_sync(&self, id: &[u8; 16]) -> crate::record::SwapRecord {
        self.get(id).unwrap().unwrap()
    }
}
const NETS: SwapNetworks = SwapNetworks {
    lataris: Network::Regtest,
    bitcoin: BtcNetwork::Regtest,
};
/// The taker sells 100,000 sats or 1,000,000 LTR units; the maker gives the other.
const SATS: u64 = 100_000;
const LTR: u64 = 1_000_000;

/// A source whose broadcasts fail while `down` is set (an app that crashed after persisting), and
/// whose reads of scripts fail while `blind` is set (a server that does not answer).
struct Flaky {
    inner: SimSource,
    down: Arc<AtomicBool>,
    blind: Arc<AtomicBool>,
}

impl Flaky {
    fn read<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.blind.load(Ordering::SeqCst) {
            return Err(SwapError::Http("no answer".into()));
        }
        f()
    }
}

impl BitcoinSource for Flaky {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn tip(&self) -> Result<crate::chain::ChainTip> {
        self.inner.tip()
    }
    fn block_hash(&self, h: u64) -> Result<[u8; 32]> {
        self.inner.block_hash(h)
    }
    fn header(&self, h: &[u8; 32]) -> Result<[u8; 80]> {
        self.inner.header(h)
    }
    fn tx(&self, t: &[u8; 32]) -> Result<Option<Tx>> {
        self.inner.tx(t)
    }
    fn tx_status(&self, t: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
        self.inner.tx_status(t)
    }
    fn merkle_proof(&self, t: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
        self.inner.merkle_proof(t)
    }
    fn script_utxos(&self, s: &[u8]) -> Result<Vec<crate::btc::source::ScriptUtxo>> {
        self.read(|| self.inner.script_utxos(s))
    }
    fn script_history(&self, s: &[u8]) -> Result<Vec<[u8; 32]>> {
        self.read(|| self.inner.script_history(s))
    }
    fn outspend(&self, o: &crate::btc::tx::OutPoint) -> Result<Option<[u8; 32]>> {
        self.inner.outspend(o)
    }
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        if self.down.load(Ordering::SeqCst) {
            return Err(SwapError::Http("down".into()));
        }
        self.inner.broadcast(tx)
    }
    fn fee_estimate(&self, t: u16) -> Result<FeeRate> {
        self.inner.fee_estimate(t)
    }
}

/// The maker's Bitcoin wallet in the tests: one P2WPKH key with faucet coins.
struct SimFunder {
    key: BtcKey,
    source: SimSource,
}

impl BtcFunder for SimFunder {
    fn fund(&self, script_pubkey: &[u8], amount: u64, rate: FeeRate) -> Result<Tx> {
        let mine = p2wpkh(self.key.public());
        let utxos: Vec<DepositUtxo> = self
            .source
            .script_utxos(&mine)?
            .into_iter()
            .map(|u| DepositUtxo {
                outpoint: u.outpoint,
                value: u.value,
            })
            .collect();
        let total: u64 = utxos.iter().map(|u| u.value).sum();
        let fee = rate
            .fee_for(200 + 70 * u64::try_from(utxos.len()).unwrap())
            .unwrap();
        let mut tx = Tx {
            version: TX_VERSION,
            inputs: utxos
                .iter()
                .map(|u| TxIn {
                    prevout: u.outpoint,
                    script_sig: vec![],
                    sequence: SEQ_RBF,
                    witness: vec![],
                })
                .collect(),
            outputs: vec![
                TxOut {
                    value: amount,
                    script_pubkey: script_pubkey.to_vec(),
                },
                TxOut {
                    value: total - amount - fee,
                    script_pubkey: mine,
                },
            ],
            lock_time: 0,
        };
        for (i, u) in utxos.iter().enumerate() {
            let d = bip143_all(&tx, i, &p2wpkh_script_code(self.key.public()), u.value)?;
            tx.inputs[i].witness = vec![
                sign_low_s(self.key.secret(), &d),
                self.key.public().to_vec(),
            ];
        }
        Ok(tx)
    }
}

/// The maker in-process, at a fixed rate.
struct LocalMaker {
    engine: Arc<Engine>,
}

impl MakerApi for LocalMaker {
    fn info(&self) -> Result<InfoResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn quote(&self, req: &QuoteRequest) -> Result<Signed> {
        let c2 = match req.direction {
            Direction::SellBtcForLtr => LTR,
            Direction::SellLtrForBtc => SATS,
        };
        self.engine
            .maker_quote(req.direction, req.amount_c1, c2, 60)
    }
    fn accept(&self, req: &AcceptRequest) -> Result<Signed> {
        self.engine.maker_accept(req)
    }
    fn status(&self, id: &[u8; 16]) -> Result<StatusResponse> {
        self.engine.maker_status(id)
    }
    fn abort(&self, req: &AbortRequest) -> Result<AbortResponse> {
        self.engine.maker_cosign_abort(req)
    }
}

struct World {
    btc: SimBitcoin,
    ltr: SimLataris,
    clock: Arc<ManualClock>,
    taker: Arc<Engine>,
    maker: Arc<Engine>,
    api: LocalMaker,
    maker_pk: PublicKey,
    taker_store: Arc<MemStore>,
    down: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    taker_keys_seed: [u8; 64],
    nets: SwapNetworks,
    /// The maker's Bitcoin sources do not answer while set.
    maker_blind: Arc<AtomicBool>,
}

fn engine(
    seed: [u8; 64],
    store: Arc<MemStore>,
    btc: &SimBitcoin,
    down: &Arc<AtomicBool>,
    ltr: &SimLataris,
    wallet: &str,
    clock: &Arc<ManualClock>,
) -> Engine {
    engine_on(NETS, seed, store, btc, down, ltr, wallet, clock)
}

#[allow(clippy::too_many_arguments)]
fn engine_on(
    nets: SwapNetworks,
    seed: [u8; 64],
    store: Arc<MemStore>,
    btc: &SimBitcoin,
    down: &Arc<AtomicBool>,
    ltr: &SimLataris,
    wallet: &str,
    clock: &Arc<ManualClock>,
) -> Engine {
    engine_blind(
        nets,
        seed,
        store,
        btc,
        (down, &Arc::default()),
        ltr,
        wallet,
        clock,
    )
}

#[allow(clippy::too_many_arguments)]
fn engine_blind(
    nets: SwapNetworks,
    seed: [u8; 64],
    store: Arc<MemStore>,
    btc: &SimBitcoin,
    (down, blind): (&Arc<AtomicBool>, &Arc<AtomicBool>),
    ltr: &SimLataris,
    wallet: &str,
    clock: &Arc<ManualClock>,
) -> Engine {
    let sources: Vec<Arc<dyn BitcoinSource>> = vec![
        Arc::new(Flaky {
            inner: btc.source("a"),
            down: down.clone(),
            blind: blind.clone(),
        }),
        Arc::new(Flaky {
            inner: btc.source("b"),
            down: down.clone(),
            blind: blind.clone(),
        }),
    ];
    // The in-memory chain's headers carry regtest work, also under main's timings.
    let quorum = BtcQuorum::new(sources, nets.bitcoin)
        .unwrap()
        .with_sim_work();
    let e = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&seed, nets).unwrap(),
        store,
        btc: Arc::new(quorum),
        ltr: Arc::new(ltr.wallet(wallet)),
        rules: Arc::new(SpecTreeRules),
        clock: clock.clone(),
    })
    .unwrap();
    // Main's timings are tested with new swaps allowed there (the release refuses them).
    if nets.lataris == Network::Main {
        e.opened_on_main()
    } else {
        e
    }
}

fn world() -> World {
    world_with(|f| Arc::new(f))
}

/// A world whose maker funds its Bitcoin lock through `wrap(SimFunder)`.
fn world_with(wrap: impl FnOnce(SimFunder) -> Arc<dyn BtcFunder>) -> World {
    world_on(NETS, 30, wrap)
}

/// A world on `nets` whose Lataris blocks are `ltr_spacing` seconds apart.
fn world_on(
    nets: SwapNetworks,
    ltr_spacing: u64,
    wrap: impl FnOnce(SimFunder) -> Arc<dyn BtcFunder>,
) -> World {
    let genesis = *ltr_wallet::genesis_hash(nets.lataris).as_bytes();
    let btc = SimBitcoin::new(T0 - 12 * 600).unwrap();
    btc.mine(12).unwrap();
    let ltr = SimLataris::new(genesis, T0 - 12 * ltr_spacing, ltr_spacing);
    ltr.mine(12).unwrap();
    ltr.credit("taker", 10 * LTR).unwrap();
    ltr.credit("maker", 10 * LTR).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 60));
    let down = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let taker_store = Arc::new(MemStore::default());
    let taker_seed = [1u8; 64];
    let taker = engine_on(
        nets,
        taker_seed,
        taker_store.clone(),
        &btc,
        &down,
        &ltr,
        "taker",
        &clock,
    );
    let maker_keys = SwapKeys::from_seed(&[2u8; 64], nets).unwrap();
    let funder_key = maker_keys.deposit_key(1_000).unwrap();
    btc.fund(&p2wpkh(funder_key.public()), 10 * SATS).unwrap();
    btc.mine(1).unwrap();
    let p = paused.clone();
    let maker_blind = Arc::new(AtomicBool::new(false));
    let maker = engine_blind(
        nets,
        [2u8; 64],
        Arc::new(MemStore::default()),
        &btc,
        (&Arc::new(AtomicBool::new(false)), &maker_blind),
        &ltr,
        "maker",
        &clock,
    )
    .with_funder(wrap(SimFunder {
        key: funder_key,
        source: btc.source("funder"),
    }))
    .with_pause(Arc::new(move || p.load(Ordering::SeqCst)));
    let maker = Arc::new(maker);
    let maker_pk = maker.maker_identity().unwrap();
    World {
        api: LocalMaker {
            engine: maker.clone(),
        },
        btc,
        ltr,
        clock,
        taker: Arc::new(taker),
        maker,
        maker_pk,
        taker_store,
        down,
        paused,
        taker_keys_seed: taker_seed,
        nets,
        maker_blind,
    }
}

impl World {
    /// Both chains move on by `secs` with one block each; the clock follows.
    fn advance(&self, secs: u64) {
        self.clock.advance(secs);
        let now = self.clock.now();
        self.btc.set_time(now).unwrap();
        self.btc.mine(1).unwrap();
        self.ltr.set_time(now).unwrap();
        self.ltr.mine(1).unwrap();
    }

    /// Both chains' MTP pass `t`; the clock follows.
    fn pass(&self, t: u64) {
        self.btc.mine_until_mtp_above(t).unwrap();
        self.ltr.mine_until_mtp_above(t).unwrap();
        let tip = self
            .btc
            .source("x")
            .tip()
            .unwrap()
            .time
            .max(self.ltr.tip().unwrap().time);
        self.clock.set(tip + 1);
    }

    fn accept(&self, direction: Direction, amount_c1: u64) -> [u8; 16] {
        let quote = self
            .api
            .quote(&QuoteRequest {
                direction,
                amount_c1,
            })
            .unwrap();
        self.taker
            .taker_accept(&self.api, &self.maker_pk, &quote, None)
            .unwrap()
    }

    fn deposit(&self, id: &[u8; 16], value: u64) {
        let rec = self.taker_store.get_sync(id);
        let k = SwapKeys::from_seed(&self.taker_keys_seed, self.nets)
            .unwrap()
            .deposit_key(rec.n)
            .unwrap();
        self.btc.fund(&p2wpkh(k.public()), value).unwrap();
        self.btc.mine(1).unwrap();
    }

    fn taker_state(&self, id: &[u8; 16]) -> State {
        self.taker.step(id).unwrap()
    }

    fn maker_state(&self, id: &[u8; 16]) -> State {
        self.maker.step(id).unwrap()
    }

    fn terms(&self, id: &[u8; 16]) -> crate::terms::Terms {
        self.taker_store.get_sync(id).terms().unwrap()
    }
}

#[test]
fn taker_happy_path_sell_btc() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    assert_eq!(w.taker_state(&id), State::Accepted, "no deposit yet");
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(
        w.maker_state(&id),
        State::Locked,
        "the maker locks LTR after K"
    );
    w.ltr.mine(1).unwrap();
    assert_eq!(
        w.taker_state(&id),
        State::Claiming,
        "the taker claims LTR, revealing x"
    );
    assert_eq!(
        w.maker_state(&id),
        State::Claiming,
        "the maker reads x from Lataris and claims BTC"
    );
    w.ltr.mine(1).unwrap();
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Done);
    assert_eq!(w.maker_state(&id), State::Done);
    let taker_ltr = w.ltr.balance("taker").unwrap();
    assert!(taker_ltr > 10 * LTR + LTR - 20_000, "{taker_ltr}");
    let maker_keys = SwapKeys::from_seed(&[2u8; 64], NETS).unwrap();
    let maker_n = w.maker.store().get(&id).unwrap().unwrap().n;
    let maker_btc = w
        .btc
        .confirmed_balance(&p2wpkh(maker_keys.deposit_key(maker_n).unwrap().public()))
        .unwrap();
    assert!(maker_btc > SATS - 5_000 && maker_btc < SATS, "{maker_btc}");
}

#[test]
fn taker_happy_path_sell_ltr() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(
        w.taker_state(&id),
        State::Locked,
        "the taker funds LTR from its wallet"
    );
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked, "the maker locks BTC");
    w.btc.mine(1).unwrap();
    assert_eq!(
        w.taker_state(&id),
        State::Claiming,
        "the taker claims BTC, revealing x"
    );
    assert_eq!(
        w.maker_state(&id),
        State::Claiming,
        "the maker reads x from the mempool"
    );
    w.btc.mine(1).unwrap();
    w.ltr.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Done);
    assert_eq!(w.maker_state(&id), State::Done);
    let rec = w.taker_store.get_sync(&id);
    let got = w.btc.confirmed_balance(&rec.payout.btc_script).unwrap();
    assert!(got > SATS - 5_000 && got < SATS, "{got}");
    // The memo went into the Lataris lock.
    assert_eq!(w.ltr.wallet("taker").carriers().unwrap().len(), 1);
}

#[test]
fn maker_never_locks_taker_refunds_at_t1() {
    for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        let w = world();
        let amount = if direction == Direction::SellBtcForLtr {
            SATS
        } else {
            LTR
        };
        let id = w.accept(direction, amount);
        if direction == Direction::SellBtcForLtr {
            w.deposit(&id, 150_000);
        }
        assert_eq!(w.taker_state(&id), State::Locked);
        w.btc.mine(1).unwrap();
        w.ltr.mine(1).unwrap();
        // The maker is offline; time passes to just before T1: nothing happens.
        let t1 = w.terms(&id).t1;
        w.clock.set(t1 - 3_600);
        assert_eq!(w.taker_state(&id), State::Locked);
        w.pass(t1);
        assert_eq!(w.taker_state(&id), State::Refunding, "{direction:?}");
        w.btc.mine(1).unwrap();
        w.ltr.mine(1).unwrap();
        assert_eq!(w.taker_state(&id), State::Refunded, "{direction:?}");
        // The maker comes back after lock_by: it never locks.
        assert_eq!(w.maker_state(&id), State::Abandoned, "{direction:?}");
    }
}

#[test]
fn taker_offline_back_before_window_claims() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    // Away 2 hours (D2 4 h, R 1 h): back in time to claim.
    w.advance(7_200);
    assert_eq!(w.taker_state(&id), State::Claiming);
}

#[test]
fn taker_offline_back_late_refunds_and_maker_refunds() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    let t = w.terms(&id);
    // Back after T2 − R: never reveals.
    w.ltr.mine_until_mtp_above(t.t2 - 3_000).unwrap();
    w.clock.set(w.ltr.tip().unwrap().time + 1);
    w.btc.set_time(w.clock.now()).unwrap();
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::RefundPending);
    // The maker refunds LTR at T2.
    w.pass(t.t2);
    assert_eq!(w.maker_state(&id), State::Refunding);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Refunded);
    // The taker refunds BTC at T1.
    w.pass(t.t1);
    assert_eq!(w.taker_state(&id), State::Refunding);
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Refunded);
}

#[test]
fn maker_offline_after_reveal_claims_when_back() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Claiming);
    w.btc.mine(3).unwrap();
    assert_eq!(w.taker_state(&id), State::Done);
    // The maker was away while x went on chain; back before T1 it reads x from the chain.
    w.advance(3_600);
    assert_eq!(w.maker_state(&id), State::Claiming);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Done);
}

#[test]
fn crash_after_persist_rebroadcasts_same_tx() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    w.down.store(true, Ordering::SeqCst);
    assert_eq!(
        w.taker_state(&id),
        State::Locked,
        "persisted even though the send failed"
    );
    let lock = w.taker_store.get_sync(&id).own_lock.unwrap();
    assert_eq!(w.btc.mempool().unwrap().len(), 0);
    w.down.store(false, Ordering::SeqCst);
    // A new engine on the same store (the app restarted).
    let again = engine(
        w.taker_keys_seed,
        w.taker_store.clone(),
        &w.btc,
        &w.down,
        &w.ltr,
        "taker",
        &w.clock,
    );
    assert_eq!(again.step(&id).unwrap(), State::Locked);
    assert_eq!(
        w.btc.mempool().unwrap(),
        vec![lock.txid().unwrap()],
        "the same transaction"
    );
    assert_eq!(w.taker_store.get_sync(&id).own_lock.unwrap(), lock);
}

#[test]
fn never_spends_unattached_deposit() {
    let w = world();
    // Someone pays index 1 of this wallet's deposit chain; no swap uses index 1.
    let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
    let stranger = p2wpkh(keys.deposit_key(1).unwrap().public());
    w.btc.fund(&stranger, 500_000).unwrap();
    w.btc.mine(1).unwrap();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    assert_eq!(w.taker_store.get_sync(&id).n, 0);
    assert_eq!(
        w.taker_state(&id),
        State::Accepted,
        "a deposit at another index is not this swap's"
    );
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.btc.confirmed_balance(&stranger).unwrap(), 500_000);
}

#[test]
fn i2_failure_declines() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    // Lataris' MTP jumps 3 hours (a stalled chain resumes): T2 − MTP2 < R + 30 min.
    let t = w.terms(&id);
    w.ltr.mine_until_mtp_above(t.t2 - 5_000).unwrap();
    assert_eq!(w.maker_state(&id), State::Abandoned);
}

#[test]
fn kill_switch_blocks_new_locks() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    w.paused.store(true, Ordering::SeqCst);
    assert!(
        w.api
            .quote(&QuoteRequest {
                direction: Direction::SellLtrForBtc,
                amount_c1: LTR
            })
            .is_err()
    );
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(
        w.maker_state(&id),
        State::Abandoned,
        "no new lock while paused"
    );
    // The taker gets its LTR back early through the joint leaf.
    assert_eq!(
        w.taker_state(&id),
        State::Locked,
        "the taker sees its lock on chain"
    );
    assert_eq!(w.taker.taker_abort(&id, &w.api).unwrap(), State::Refunding);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Refunded);
    assert!(
        w.maker
            .maker_cosign_abort(&AbortRequest {
                swap_id: hex::encode(id),
                prepared: crate::lataris::PreparedSpend {
                    plan: crate::lataris::LeafSpendPlan {
                        outpoint: crate::lataris::LtrOutPoint {
                            txid: [0; 32],
                            vout: 0
                        },
                        value: 0,
                        leaf: vec![],
                        path: vec![],
                        preimage: None,
                        lock_time: 0,
                        dest: String::new(),
                        fee: 0,
                    },
                    message: [0; 32],
                    unsigned: vec![],
                },
            })
            .is_err()
    );
}

#[test]
fn stale_tip_refuses_quotes() {
    let w = world();
    w.clock.advance(3_600);
    assert!(
        w.api
            .quote(&QuoteRequest {
                direction: Direction::SellBtcForLtr,
                amount_c1: SATS
            })
            .is_err()
    );
}

#[test]
fn locked_wallet_sends_the_top_rung_then_unlocked_bumps_rbf_and_cpfp() {
    let w = world();
    w.btc.set_fee_rate(FeeRate(5_000)).unwrap();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    let t1 = w.terms(&id).t1;
    w.pass(t1);
    // Unlocked: a refund at the current estimate.
    assert_eq!(w.taker_state(&id), State::Refunding);
    let first = w.taker_store.get_sync(&id).refund.unwrap();
    // Fees spike; blocks pass without it: RBF to twice the fee.
    w.btc.mine_empty(2).unwrap();
    assert_eq!(w.taker_state(&id), State::Refunding);
    let second = w.taker_store.get_sync(&id).refund.unwrap();
    assert_ne!(first.txid().unwrap(), second.txid().unwrap());
    assert_eq!(
        w.btc.mempool().unwrap(),
        vec![second.txid().unwrap()],
        "the bump replaced the first"
    );
    // Keep bumping until the cap, then a CPFP child.
    for _ in 0..8 {
        w.btc.mine_empty(2).unwrap();
        w.taker_state(&id);
    }
    let rec = w.taker_store.get_sync(&id);
    assert!(rec.cpfp.is_some(), "a child pays for the stuck refund");
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Refunded);

    // Locked: the highest pre-signed rung.
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    w.taker.set_locked(true);
    w.pass(w.terms(&id).t1);
    assert_eq!(w.taker_state(&id), State::Refunding);
    let rec = w.taker_store.get_sync(&id);
    assert_eq!(rec.refund.as_ref(), rec.refund_ladder.last());
    assert_eq!(rec.refund_ladder.len(), 4);
}

#[test]
fn wrong_amount_lock_is_ignored() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    let t = w.terms(&id);
    // Someone pays the HTLC one satoshi short: not the maker's lock.
    w.btc.fund(&t.btc_script_pubkey, SATS - 1).unwrap();
    w.btc.mine(2).unwrap();
    assert_eq!(
        w.taker_state(&id),
        State::Locked,
        "never reveals against a short lock"
    );
}

fn amount_for(direction: Direction) -> u64 {
    if direction == Direction::SellBtcForLtr {
        SATS
    } else {
        LTR
    }
}

/// A new engine with an empty store and the same words: the device was wiped.
fn wiped(w: &World) -> (Engine, Arc<MemStore>) {
    let store = Arc::new(MemStore::default());
    (
        engine(
            w.taker_keys_seed,
            store.clone(),
            &w.btc,
            &w.down,
            &w.ltr,
            "taker",
            &w.clock,
        ),
        store,
    )
}

#[test]
fn wipe_and_restore_while_maker_locked_finishes() {
    for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        let w = world();
        let id = w.accept(direction, amount_for(direction));
        if direction == Direction::SellBtcForLtr {
            w.deposit(&id, 150_000);
        }
        assert_eq!(w.taker_state(&id), State::Locked);
        w.btc.mine(1).unwrap();
        w.ltr.mine(1).unwrap();
        assert_eq!(w.maker_state(&id), State::Locked);
        w.btc.mine(1).unwrap();
        w.ltr.mine(1).unwrap();
        let (fresh, store) = wiped(&w);
        let report = fresh.restore(crate::engine::restore::GAP).unwrap();
        assert_eq!(report.restored.len(), 1, "{direction:?}");
        let rid = report.restored[0];
        assert!(store.get_sync(&rid).restored);
        assert_eq!(
            fresh.step(&rid).unwrap(),
            State::Claiming,
            "{direction:?}: the restored swap claims"
        );
        assert_eq!(
            w.maker_state(&id),
            State::Claiming,
            "{direction:?}: the maker reads x"
        );
        w.btc.mine(1).unwrap();
        w.ltr.mine(1).unwrap();
        assert_eq!(fresh.step(&rid).unwrap(), State::Done, "{direction:?}");
        assert_eq!(w.maker_state(&id), State::Done, "{direction:?}");
        // A second restore finds the record and rebuilds nothing.
        assert_eq!(
            fresh
                .restore(crate::engine::restore::GAP)
                .unwrap()
                .restored
                .len(),
            0
        );
    }
}

#[test]
fn wipe_and_restore_when_funded_refunds_and_after_claim_is_done() {
    // Funded, the maker never locks: the restored swap refunds at T1.
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    let t1 = w.terms(&id).t1;
    let (fresh, store) = wiped(&w);
    let rid = fresh.restore(crate::engine::restore::GAP).unwrap().restored[0];
    assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
    w.pass(t1);
    assert_eq!(fresh.step(&rid).unwrap(), State::Refunding);
    w.btc.mine(1).unwrap();
    assert_eq!(fresh.step(&rid).unwrap(), State::Refunded);
    let n = store.get_sync(&rid).n;
    assert!(
        store.next_index().unwrap() > n,
        "the counter moved past the restored index"
    );

    // Completed before the wipe: the restored swap sees x on chain and is done.
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Claiming);
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Done);
    let (fresh, _) = wiped(&w);
    let rid = fresh.restore(crate::engine::restore::GAP).unwrap().restored[0];
    assert_eq!(fresh.step(&rid).unwrap(), State::Done);
}

#[test]
fn bogus_memo_ignored_and_unattached_deposit_listed() {
    let w = world();
    let keys = SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap();
    let deposit = p2wpkh(keys.deposit_key(0).unwrap().public());
    // A stranger pays index 0 with a memo-shaped OP_RETURN that rebuilds nothing.
    let payer = BtcKey::new(k256::SecretKey::from_slice(&[9; 32]).unwrap());
    let op = w.btc.fund(&p2wpkh(payer.public()), 100_000).unwrap();
    w.btc.mine(1).unwrap();
    let mut memo = [0x55u8; 78];
    memo[0] = 0x01;
    let mut tx = Tx {
        version: TX_VERSION,
        inputs: vec![TxIn {
            prevout: op,
            script_sig: vec![],
            sequence: SEQ_RBF,
            witness: vec![],
        }],
        outputs: vec![
            TxOut {
                value: 90_000,
                script_pubkey: deposit.clone(),
            },
            TxOut {
                value: 0,
                script_pubkey: crate::btc::script::op_return(&memo),
            },
        ],
        lock_time: 0,
    };
    let d = bip143_all(&tx, 0, &p2wpkh_script_code(payer.public()), 100_000).unwrap();
    tx.inputs[0].witness = vec![sign_low_s(payer.secret(), &d), payer.public().to_vec()];
    w.btc.source("x").broadcast(&tx).unwrap();
    w.btc.mine(1).unwrap();
    let report = w.taker.restore(crate::engine::restore::GAP).unwrap();
    assert_eq!(report.restored.len(), 0);
    assert_eq!(report.deposits.len(), 1);
    assert_eq!(
        (
            report.deposits[0].n,
            report.deposits[0].value,
            report.deposits[0].attached
        ),
        (0, 90_000, false)
    );
}

/// The maker's wallet takes its time building the lock: it waits (at most two seconds) until an
/// abort has been co-signed, the widest window a racing taker could hope for.
struct SlowFunder {
    inner: SimFunder,
    funding: Arc<AtomicBool>,
    cosigned: Arc<AtomicBool>,
}

impl BtcFunder for SlowFunder {
    fn fund(&self, script_pubkey: &[u8], amount: u64, rate: FeeRate) -> Result<Tx> {
        self.funding.store(true, Ordering::SeqCst);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !self.cosigned.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.inner.fund(script_pubkey, amount, rate)
    }
}

/// A maker API that keeps the abort request the taker sends and answers nothing.
#[derive(Default)]
struct CaptureAbort(std::sync::Mutex<Option<AbortRequest>>);

impl MakerApi for CaptureAbort {
    fn info(&self) -> Result<InfoResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn quote(&self, _: &QuoteRequest) -> Result<Signed> {
        Err(SwapError::Http("not used".into()))
    }
    fn accept(&self, _: &AcceptRequest) -> Result<Signed> {
        Err(SwapError::Http("not used".into()))
    }
    fn status(&self, _: &[u8; 16]) -> Result<StatusResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn abort(&self, req: &AbortRequest) -> Result<AbortResponse> {
        *self.0.lock().unwrap() = Some(req.clone());
        Err(SwapError::Http("captured".into()))
    }
}

/// Whether a transaction in the Bitcoin mempool or chain pays `script_pubkey`.
fn btc_lock_sent(w: &World, script_pubkey: &[u8]) -> bool {
    let src = w.btc.source("check");
    w.btc.mempool().unwrap().iter().any(|t| {
        src.tx(t)
            .unwrap()
            .is_some_and(|tx| tx.outputs.iter().any(|o| o.script_pubkey == script_pubkey))
    }) || !src.script_history(script_pubkey).unwrap().is_empty()
}

#[test]
fn abort_flood_while_the_maker_funds_never_gets_both() {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};
    let funding = Arc::new(AtomicBool::new(false));
    let cosigned = Arc::new(AtomicBool::new(false));
    let (f, c) = (funding.clone(), cosigned.clone());
    let w = world_with(move |inner| {
        Arc::new(SlowFunder {
            inner,
            funding: f,
            cosigned: c,
        })
    });
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Locked, "the taker sees its lock");
    // The abort request an honest taker would send, which the attacker replays.
    let capture = CaptureAbort::default();
    assert!(w.taker.taker_abort(&id, &capture).is_err());
    let req = capture.0.lock().unwrap().clone().unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    let done = Arc::new(AtomicBool::new(false));
    let stepper = {
        let (maker, done) = (w.maker.clone(), done.clone());
        std::thread::spawn(move || {
            let r = maker.step(&id);
            done.store(true, Ordering::SeqCst);
            r
        })
    };
    while !funding.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the maker never started funding");
        std::thread::sleep(Duration::from_millis(1));
    }
    let signed = Arc::new(AtomicUsize::new(0));
    let floods: Vec<_> = (0..8)
        .map(|_| {
            let (maker, req, signed, cosigned, done) = (
                w.maker.clone(),
                req.clone(),
                signed.clone(),
                cosigned.clone(),
                done.clone(),
            );
            std::thread::spawn(move || {
                let mut after = 0;
                while after < 20 && Instant::now() < deadline {
                    if maker.maker_cosign_abort(&req).is_ok() {
                        signed.fetch_add(1, Ordering::SeqCst);
                        cosigned.store(true, Ordering::SeqCst);
                    }
                    if done.load(Ordering::SeqCst) {
                        after += 1;
                    }
                }
            })
        })
        .collect();
    let stepped = stepper.join().unwrap();
    for t in floods {
        t.join().unwrap();
    }
    assert!(Instant::now() < deadline, "the race did not finish in time");
    let terms = w.terms(&id);
    let lock_sent = btc_lock_sent(&w, &terms.btc_script_pubkey);
    let signed = signed.load(Ordering::SeqCst);
    assert!(
        signed == 0 || !lock_sent,
        "the maker co-signed {signed} aborts and also broadcast its Bitcoin lock ({stepped:?})"
    );
    let state = w.maker.store().get(&id).unwrap().unwrap().state;
    if lock_sent {
        assert_eq!(state, State::Locked);
    } else {
        assert_eq!(state, State::Abandoned);
    }
}

/// A maker that bends the terms it signs (with its own key, so they verify).
struct BentMaker {
    engine: Arc<Engine>,
    bend: Bend,
}

impl MakerApi for BentMaker {
    fn info(&self) -> Result<InfoResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn quote(&self, req: &QuoteRequest) -> Result<Signed> {
        LocalMaker {
            engine: self.engine.clone(),
        }
        .quote(req)
    }
    fn accept(&self, req: &AcceptRequest) -> Result<Signed> {
        let signed = self.engine.maker_accept(req)?;
        let mut t = crate::terms::Terms::decode(&signed.bytes)?;
        (self.bend)(&mut t);
        t.seal_locks(&SpecTreeRules)?;
        let identity = SwapKeys::from_seed(&[2u8; 64], NETS)?.maker_identity()?;
        Signed::sign(&identity, &self.engine.genesis(), t.encode())
    }
    fn status(&self, id: &[u8; 16]) -> Result<StatusResponse> {
        self.engine.maker_status(id)
    }
    fn abort(&self, req: &AbortRequest) -> Result<AbortResponse> {
        self.engine.maker_cosign_abort(req)
    }
}

/// How a [`BentMaker`] bends terms.
type Bend = fn(&mut crate::terms::Terms);

#[test]
fn taker_refuses_terms_beyond_the_designs_bounds() {
    let cases: [(&str, Bend); 6] = [
        ("T1 in 2106", |t| t.t1 = u64::from(u32::MAX)),
        ("T1 a day late", |t| t.t1 += 86_400),
        ("T2 a week late", |t| t.t2 += 7 * 86_400),
        ("K on C2 raised", |t| t.confirmations_c2 = 1_000),
        ("K on C1 raised", |t| t.confirmations_c1 = 1_000),
        ("lock_by a day after fund_by", |t| {
            t.lock_by = t.fund_by + 86_400;
        }),
    ];
    for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        for (what, bend) in cases {
            let w = world();
            let api = BentMaker {
                engine: w.maker.clone(),
                bend,
            };
            let quote = api
                .quote(&QuoteRequest {
                    direction,
                    amount_c1: amount_for(direction),
                })
                .unwrap();
            let r = w.taker.taker_accept(&api, &w.maker_pk, &quote, None);
            assert!(
                matches!(r, Err(SwapError::Refused(_))),
                "{what}, {direction:?}: {r:?}"
            );
        }
        // Terms inside the bounds (a minute of slack on T1) are taken.
        let w = world();
        let api = BentMaker {
            engine: w.maker.clone(),
            bend: |t| t.t1 += 60,
        };
        let quote = api
            .quote(&QuoteRequest {
                direction,
                amount_c1: amount_for(direction),
            })
            .unwrap();
        assert!(
            w.taker
                .taker_accept(&api, &w.maker_pk, &quote, None)
                .is_ok()
        );
    }
}

/// A taker engine reading Bitcoin through one honest source and one that claims `rate`.
fn taker_with_fee_liar(w: &World, rate: FeeRate) -> (Engine, Arc<MemStore>) {
    use crate::btc::sim::Lie;
    let store = Arc::new(MemStore::default());
    let sources: Vec<Arc<dyn BitcoinSource>> = vec![
        Arc::new(w.btc.source("a")),
        Arc::new(w.btc.lying_source("b", Lie::Fee(rate))),
    ];
    let e = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap(),
        store: store.clone(),
        btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap()),
        ltr: Arc::new(w.ltr.wallet("taker")),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap();
    (e, store)
}

/// The fee the taker's funding transaction pays from a single deposit of `deposit`.
fn funding_fee(store: &MemStore, id: &[u8; 16], deposit: u64) -> Option<u64> {
    let tx = store.get_sync(id).own_lock?.as_bitcoin().unwrap();
    let out: u64 = tx.outputs.iter().map(|o| o.value).sum();
    Some(deposit - out)
}

#[test]
fn a_lying_fee_source_cannot_burn_the_deposit() {
    let w = world();
    // 3,500 sat/vB: about 875,000 sats for the funding transaction.
    let (taker, store) = taker_with_fee_liar(&w, FeeRate(3_500_000));
    let quote = w
        .api
        .quote(&QuoteRequest {
            direction: Direction::SellBtcForLtr,
            amount_c1: SATS,
        })
        .unwrap();
    let id = taker
        .taker_accept(&w.api, &w.maker_pk, &quote, None)
        .unwrap();
    let n = store.get_sync(&id).n;
    let key = SwapKeys::from_seed(&w.taker_keys_seed, NETS)
        .unwrap()
        .deposit_key(n)
        .unwrap();
    w.btc.fund(&p2wpkh(key.public()), 1_000_000).unwrap();
    w.btc.mine(1).unwrap();
    assert_eq!(taker.step(&id).unwrap(), State::Locked);
    let fee = funding_fee(&store, &id, 1_000_000).unwrap();
    assert!(
        fee <= 2_000,
        "the honest estimate (2 sat/vB), not the lie: {fee}"
    );
}

#[test]
fn funding_refuses_a_fee_out_of_proportion_to_the_amount() {
    let w = world();
    // Both sources agree on 400 sat/vB (under the ceiling): about 100,000 sats of fee for a
    // 100,000-sat swap. Not funded; the swap waits for a sane rate.
    w.btc.set_fee_rate(FeeRate(400_000)).unwrap();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 1_000_000);
    assert_eq!(w.taker_state(&id), State::Accepted);
    assert!(w.taker_store.get_sync(&id).own_lock.is_none());
    assert_ne!(w.taker_store.get_sync(&id).attention, Vec::<String>::new());
    w.btc.set_fee_rate(FeeRate(2_000)).unwrap();
    assert_eq!(w.taker_state(&id), State::Locked);
    let fee = funding_fee(&w.taker_store, &id, 1_000_000).unwrap();
    assert!(fee <= SATS / 10, "{fee}");
}

#[test]
fn a_restored_swap_never_reveals_x_for_a_dust_lock() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    // The maker never locks; someone pays 1,000 sats to the swap's HTLC.
    let t = w.terms(&id);
    w.btc.fund(&t.btc_script_pubkey, 1_000).unwrap();
    w.btc.mine(2).unwrap();
    let (fresh, store) = wiped(&w);
    let rid = fresh.restore(crate::engine::restore::GAP).unwrap().restored[0];
    for _ in 0..3 {
        assert_eq!(fresh.step(&rid).unwrap(), State::Locked);
        w.btc.mine(1).unwrap();
    }
    assert!(store.get_sync(&rid).claim.is_none(), "x never leaves");
}

#[test]
fn the_testnet_quotes_from_genesis() {
    // Policy trees are active from genesis on every network (SPEC §6.1), so a maker on the public
    // testnet quotes at once; where they were not active a tree lock would be anyone-can-spend and
    // `trees_active` would refuse.
    let nets = SwapNetworks {
        lataris: Network::Devnet,
        bitcoin: BtcNetwork::Signet,
    };
    let genesis = *ltr_wallet::genesis_hash(Network::Devnet).as_bytes();
    let btc = SimBitcoin::new(T0 - 12 * 600).unwrap();
    btc.mine(12).unwrap();
    let ltr = SimLataris::new(genesis, T0 - 12 * 30, 30);
    ltr.mine(12).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 60));
    let sources: Vec<Arc<dyn BitcoinSource>> =
        vec![Arc::new(btc.source("a")), Arc::new(btc.source("b"))];
    let maker = Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&[2u8; 64], nets).unwrap(),
        store: Arc::new(MemStore::default()),
        btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Signet).unwrap()),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock,
    })
    .unwrap();
    let r = maker.maker_quote(Direction::SellLtrForBtc, LTR, SATS, 60);
    assert!(r.is_ok(), "{:?}", r.map(|_| ()));
}

// ---------------------------------------------------------------------------------------------
// Fees of the Lataris side (`lataris::bump`).
// ---------------------------------------------------------------------------------------------

use crate::lataris::bump::{BumpAction, LtrBump, LtrTxKind};

fn ltr_bumps(store: &MemStore, id: &[u8; 16]) -> Vec<LtrBump> {
    store.get_sync(id).ltr_fees.bumps
}

fn actions(b: &[LtrBump]) -> Vec<(LtrTxKind, BumpAction)> {
    b.iter().map(|b| (b.kind, b.action)).collect()
}

/// Step the taker after each of up to `blocks` blocks `secs` apart until it reaches `want`.
fn taker_until(w: &World, id: &[u8; 16], secs: u64, blocks: u32, want: State) -> State {
    let mut state = w.taker_state(id);
    for _ in 0..blocks {
        if state == want {
            break;
        }
        w.advance(secs);
        state = w.taker_state(id);
    }
    state
}

/// A claim of the maker's LTR priced before a fee spike is sent again, then replaced at a higher
/// fee, and confirms well before T2, when the maker's refund (and so both coins for the maker)
/// would open.
#[test]
fn a_stuck_ltr_claim_is_replaced_and_confirms_before_t2() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Claiming);
    // A fee spike: miners take nothing under 3 units per byte, and the wallets' rate follows.
    w.ltr.set_mining_floor(3).unwrap();
    w.ltr.set_fee_rate(3).unwrap();
    let t2 = w.terms(&id).t2;
    assert_eq!(taker_until(&w, &id, 600, 40, State::Done), State::Done);
    assert!(w.ltr.tip().unwrap().mtp < t2, "confirmed before T2");
    let rec = w.taker_store.get_sync(&id);
    let b = &rec.ltr_fees.bumps;
    assert_eq!(
        actions(b),
        vec![
            (LtrTxKind::Claim, BumpAction::Rebroadcast),
            (LtrTxKind::Claim, BumpAction::Replaced)
        ]
    );
    assert!(b[1].fee >= 2 * b[1].fee_before, "{:?}", b[1]);
    assert_eq!(b[1].from_wallet, 0, "paid from the claimed coins");
    assert_eq!(b[1].replaces, Some(b[0].txid));
    assert_eq!(rec.claim.unwrap().txid().unwrap(), b[1].txid);
    // The maker reads x from the replacement and claims its Bitcoin.
    assert_eq!(w.maker_state(&id), State::Claiming);
}

/// The taker's LTR refund at T1, stuck in a fee spike while the wallet is locked: the swap's own
/// key (kept for open swaps) signs the replacement, which confirms before T1 + R.
#[test]
fn a_stuck_ltr_refund_is_replaced_while_locked_and_confirms_before_t1_plus_r() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    w.taker.set_locked(true);
    w.ltr.set_mining_floor(3).unwrap();
    let t1 = w.terms(&id).t1;
    w.pass(t1);
    assert_eq!(w.taker_state(&id), State::Refunding);
    w.ltr.set_fee_rate(3).unwrap();
    assert_eq!(
        taker_until(&w, &id, 600, 60, State::Refunded),
        State::Refunded
    );
    let r = crate::timeouts::Timeouts::LTR_TO_BTC.r;
    assert!(w.ltr.tip().unwrap().mtp < t1 + r, "confirmed before T1 + R");
    assert_eq!(
        actions(&ltr_bumps(&w.taker_store, &id)),
        vec![
            (LtrTxKind::Refund, BumpAction::Rebroadcast),
            (LtrTxKind::Refund, BumpAction::Replaced)
        ]
    );
}

/// Under a floor no fee within the cap reaches, the refund is replaced at twice the fee each time
/// up to the cap (10 % of the amount here), noted once at the cap, and never raised past it.
#[test]
fn replacements_stop_at_the_cap() {
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    w.ltr.set_mining_floor(1_000).unwrap();
    let t1 = w.terms(&id).t1;
    w.pass(t1);
    assert_eq!(w.taker_state(&id), State::Refunding);
    assert_eq!(
        taker_until(&w, &id, 600, 80, State::Refunded),
        State::Refunding
    );
    let b = ltr_bumps(&w.taker_store, &id);
    let cap = LTR / 10;
    let fees: Vec<u64> = b
        .iter()
        .filter(|b| b.action == BumpAction::Replaced)
        .map(|b| b.fee)
        .collect();
    assert!(fees.len() >= 4, "{fees:?}");
    assert!(fees.windows(2).all(|f| f[1] > f[0]), "{fees:?}");
    assert_eq!(fees.last(), Some(&cap), "{fees:?}");
    assert!(fees.iter().all(|f| *f <= cap));
    let at_cap = b
        .iter()
        .position(|b| b.action == BumpAction::AtCap)
        .unwrap();
    assert!(
        b[at_cap + 1..]
            .iter()
            .all(|b| b.action != BumpAction::Replaced),
        "nothing after the cap"
    );
    assert_eq!(
        b.iter().filter(|b| b.action == BumpAction::AtCap).count(),
        1
    );
}

/// Claims and locks that confirm are never touched, however late the next step comes.
#[test]
fn nothing_is_bumped_once_it_confirms() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    assert_eq!(w.maker_state(&id), State::Locked);
    w.ltr.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Claiming);
    assert_eq!(w.maker_state(&id), State::Claiming);
    w.ltr.mine(6).unwrap();
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Done);
    assert_eq!(w.maker_state(&id), State::Done);
    assert_eq!(ltr_bumps(&w.taker_store, &id), Vec::<LtrBump>::new());
    assert_eq!(
        w.maker.store().get(&id).unwrap().unwrap().ltr_fees.bumps,
        Vec::<LtrBump>::new()
    );
    // The taker's lock of the other direction too.
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.mine(6).unwrap();
    assert_eq!(w.taker_state(&id), State::Locked);
    assert_eq!(ltr_bumps(&w.taker_store, &id), Vec::<LtrBump>::new());
}

/// The taker's LTR lock, stuck in a fee spike: while the wallet is locked it is only sent again;
/// unlocked, a child from its change pays for both, within the budget and in the record, and the
/// maker locks before `lock_by`.
#[test]
fn a_stuck_lock_gets_a_child_from_its_change_once_unlocked() {
    let w = world();
    w.ltr.set_mining_floor(3).unwrap();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.ltr.set_fee_rate(3).unwrap();
    w.taker.set_locked(true);
    for _ in 0..24 {
        w.advance(60);
        assert_eq!(w.taker_state(&id), State::Locked);
    }
    assert_eq!(
        actions(&ltr_bumps(&w.taker_store, &id)),
        vec![(LtrTxKind::Lock, BumpAction::Rebroadcast)],
        "locked: no child from the wallet's coins"
    );
    w.taker.set_locked(false);
    assert_eq!(w.taker_state(&id), State::Locked);
    let b = ltr_bumps(&w.taker_store, &id);
    let child = b.last().unwrap();
    assert_eq!(child.action, BumpAction::Child);
    let parent = crate::lataris::sim::FUND_FEE;
    let size = crate::lataris::sim::FUND_VSIZE + crate::lataris::sim::CHILD_VSIZE;
    assert_eq!(child.from_wallet, 3 * size - parent);
    assert!(child.from_wallet <= LTR / 100, "within 1 % of the amount");
    assert_eq!(child.fee, 3 * size);
    w.advance(60);
    assert_eq!(w.taker_state(&id), State::Locked);
    assert_eq!(w.maker_state(&id), State::Locked, "the maker locks BTC");
    assert!(w.clock.now() < w.terms(&id).lock_by);
}

// ---------------------------------------------------------------------------------------------
// New swaps on the main network stay refused (S-1, step A); main's timings are proven below
// with engines opened for the test.
// ---------------------------------------------------------------------------------------------

/// A maker API that only counts acceptances.
struct CountingMaker {
    accepts: std::sync::atomic::AtomicUsize,
}

impl MakerApi for CountingMaker {
    fn info(&self) -> Result<InfoResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn quote(&self, _: &QuoteRequest) -> Result<Signed> {
        Err(SwapError::Http("not used".into()))
    }
    fn accept(&self, _: &AcceptRequest) -> Result<Signed> {
        self.accepts.fetch_add(1, Ordering::SeqCst);
        Err(SwapError::Http("not used".into()))
    }
    fn status(&self, _: &[u8; 16]) -> Result<StatusResponse> {
        Err(SwapError::Http("not used".into()))
    }
    fn abort(&self, _: &AbortRequest) -> Result<AbortResponse> {
        Err(SwapError::Http("not used".into()))
    }
}

#[test]
fn bitcoin_on_main_is_refused_before_anyone_accepts() {
    let nets = SwapNetworks {
        lataris: Network::Main,
        bitcoin: BtcNetwork::Main,
    };
    let genesis = *ltr_wallet::genesis_hash(Network::Main).as_bytes();
    let btc = SimBitcoin::new(T0 - 12 * 600).unwrap();
    btc.mine(12).unwrap();
    let ltr = SimLataris::new(genesis, T0 - 12 * 60, 60);
    ltr.mine(12).unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 60));
    let engine = |seed: [u8; 64], wallet: &str| {
        let sources: Vec<Arc<dyn BitcoinSource>> =
            vec![Arc::new(btc.source("a")), Arc::new(btc.source("b"))];
        Engine::new(EngineParts {
            keys: SwapKeys::from_seed(&seed, nets).unwrap(),
            store: Arc::new(MemStore::default()),
            btc: Arc::new(BtcQuorum::new(sources, BtcNetwork::Main).unwrap()),
            ltr: Arc::new(ltr.wallet(wallet)),
            rules: Arc::new(SpecTreeRules),
            clock: clock.clone(),
        })
        .unwrap()
    };
    let maker = engine([2u8; 64], "maker");
    let taker = engine([1u8; 64], "taker");
    let closed = |r: Result<Signed>| match r {
        Err(SwapError::Refused(why)) => assert!(why.contains("main network"), "{why}"),
        other => panic!("not refused: {:?}", other.map(|_| ())),
    };
    for d in [Direction::SellLtrForBtc, Direction::SellBtcForLtr] {
        closed(maker.maker_quote(d, LTR, SATS, 60));
        // A quote signed by hand: the maker refuses its acceptance, and the taker refuses it before
        // it asks the maker to accept.
        let tip = |t: u64| crate::chain::ChainTip {
            height: 12,
            hash: [0; 32],
            time: t,
            mtp: t - 300,
        };
        let q = crate::terms::Quote {
            quote_id: [7; 16],
            networks: nets,
            direction: d,
            amount_c1: SATS,
            amount_c2: LTR,
            expires: T0 + 120,
            lataris_tip: tip(T0),
            bitcoin_tip: tip(T0),
        };
        let id = SwapKeys::from_seed(&[2u8; 64], nets)
            .unwrap()
            .maker_identity()
            .unwrap();
        let quote = Signed::sign(&id, &genesis, q.encode()).unwrap();
        let req = AcceptRequest {
            quote: quote.clone(),
            hash_lock: hex::encode([3u8; 32]),
            taker_ltr_pk: hex::encode(
                SwapKeys::from_seed(&[1u8; 64], nets)
                    .unwrap()
                    .lataris_key(0)
                    .unwrap()
                    .public_key()
                    .as_bytes(),
            ),
            taker_btc_pk: hex::encode(
                SwapKeys::from_seed(&[1u8; 64], nets)
                    .unwrap()
                    .htlc_key(0)
                    .unwrap()
                    .public(),
            ),
        };
        closed(maker.maker_accept(&req));
        assert!(maker.store().list().unwrap().is_empty(), "nothing stored");
        let api = CountingMaker {
            accepts: std::sync::atomic::AtomicUsize::new(0),
        };
        match taker.taker_accept(&api, &id.public_key(), &quote, None) {
            Err(SwapError::Refused(why)) => assert!(why.contains("main network"), "{why}"),
            other => panic!("not refused: {other:?}"),
        }
        assert_eq!(
            api.accepts.load(Ordering::SeqCst),
            0,
            "the maker was never asked"
        );
        assert!(taker.store().list().unwrap().is_empty(), "nothing stored");
    }
}

// ---------------------------------------------------------------------------------------------
// Main's timings on the in-memory chains (S-1): 60 Lataris blocks a minute apart, 6 Bitcoin
// blocks ten minutes apart, and the main schedule's deadlines and timeouts.
// ---------------------------------------------------------------------------------------------

const MAIN: SwapNetworks = SwapNetworks {
    lataris: Network::Main,
    bitcoin: BtcNetwork::Main,
};

/// A clock that runs a minute at a time, both chains mining at their own pace.
struct MainRun {
    next_ltr: u64,
    next_btc: u64,
    ltr_every: u64,
    btc_every: u64,
}

impl MainRun {
    /// Blocks every `ltr_every` and `btc_every` seconds from now.
    fn new(w: &World, ltr_every: u64, btc_every: u64) -> Self {
        let now = w.clock.now();
        Self {
            next_ltr: now + ltr_every,
            next_btc: now + btc_every,
            ltr_every,
            btc_every,
        }
    }

    /// One minute: the clock, the blocks due, then both sides step `id`.
    fn minute(&mut self, w: &World, id: &[u8; 16]) -> (State, State) {
        w.clock.advance(60);
        let now = w.clock.now();
        while self.next_ltr <= now {
            w.ltr.set_time(self.next_ltr).unwrap();
            w.ltr.mine(1).unwrap();
            self.next_ltr += self.ltr_every;
        }
        while self.next_btc <= now {
            w.btc.set_time(self.next_btc).unwrap();
            w.btc.mine(1).unwrap();
            self.next_btc += self.btc_every;
        }
        (w.taker_state(id), w.maker_state(id))
    }

    /// Minutes until both sides are final (at most `hours`); the states then and the minute.
    fn until_final(&mut self, w: &World, id: &[u8; 16], hours: u64) -> (State, State, u64) {
        for m in 1..=hours * 60 {
            let (t, k) = self.minute(w, id);
            if t.is_final() && k.is_final() {
                return (t, k, m);
            }
        }
        let (t, k) = (w.taker_state(id), w.maker_state(id));
        (t, k, hours * 60)
    }
}

/// When the maker's record says it locked, in minutes after acceptance.
fn maker_locked_at(w: &World, id: &[u8; 16], accepted: u64) -> Option<u64> {
    let rec = w.maker.store().get(id).unwrap().unwrap();
    rec.log
        .iter()
        .find(|l| l.event.starts_with("Locked"))
        .map(|l| (l.time - accepted) / 60)
}

fn main_world() -> World {
    world_on(MAIN, 60, |f| Arc::new(f))
}

#[test]
fn main_timings_sell_ltr_both_sides_done() {
    let w = main_world();
    let accepted = w.clock.now();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    let t = w.terms(&id);
    assert_eq!((t.confirmations_c1, t.confirmations_c2), (60, 6));
    assert_eq!(t.lock_by - accepted, 15_000, "the main schedule's lock_by");
    assert_eq!(w.taker_state(&id), State::Locked, "the taker funds at once");
    let mut run = MainRun::new(&w, 60, 600);
    let (taker, maker, minutes) = run.until_final(&w, &id, 6);
    assert_eq!(
        (taker, maker),
        (State::Done, State::Done),
        "after {minutes} min"
    );
    let at = maker_locked_at(&w, &id, accepted).unwrap();
    assert!(
        (60..=70).contains(&at),
        "the maker locks after 60 blocks: {at} min"
    );
    let rec = w.taker_store.get_sync(&id);
    let got = w.btc.confirmed_balance(&rec.payout.btc_script).unwrap();
    assert!(got > SATS - 5_000 && got < SATS, "{got}");
}

#[test]
fn main_timings_sell_btc_both_sides_done() {
    let w = main_world();
    let accepted = w.clock.now();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    let t = w.terms(&id);
    assert_eq!((t.confirmations_c1, t.confirmations_c2), (6, 60));
    assert_eq!(t.fund_by - accepted, 7_200, "two hours for the deposit");
    let mut run = MainRun::new(&w, 60, 600);
    // The user sends the deposit 15 minutes in; it waits in the mempool for the next block.
    for _ in 0..15 {
        assert_eq!(run.minute(&w, &id).0, State::Accepted);
    }
    let rec = w.taker_store.get_sync(&id);
    let deposit = SwapKeys::from_seed(&w.taker_keys_seed, MAIN)
        .unwrap()
        .deposit_key(rec.n)
        .unwrap();
    w.btc.fund(&p2wpkh(deposit.public()), 150_000).unwrap();
    let (taker, maker, minutes) = run.until_final(&w, &id, 8);
    assert_eq!(
        (taker, maker),
        (State::Done, State::Done),
        "after {minutes} min"
    );
    let at = maker_locked_at(&w, &id, accepted).unwrap();
    assert!(at < (t.lock_by - accepted) / 60, "locked at {at} min");
    assert!(w.ltr.balance("taker").unwrap() > 10 * LTR + LTR - 20_000);
}

#[test]
fn main_timings_slow_lataris_the_maker_locks_late_and_both_finish() {
    // Lataris blocks 3.5 times slower: 60 confirmations take 3 h 30 min, inside the 4 h 10 min to
    // lock; the swap still completes with every margin.
    let w = main_world();
    let accepted = w.clock.now();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    let mut run = MainRun::new(&w, 210, 600);
    let (taker, maker, minutes) = run.until_final(&w, &id, 8);
    assert_eq!(
        (taker, maker),
        (State::Done, State::Done),
        "after {minutes} min"
    );
    let at = maker_locked_at(&w, &id, accepted).unwrap();
    assert!(at >= 200, "locked late: {at} min");
}

#[test]
fn main_timings_too_slow_lataris_the_maker_never_locks_and_the_taker_refunds() {
    // Lataris blocks five times slower: 60 confirmations take 5 h, after lock_by (4 h 10 min). The
    // maker gives up without locking; the taker's LTR come back at T1.
    let w = main_world();
    let before = w.ltr.balance("taker").unwrap();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    let mut run = MainRun::new(&w, 300, 600);
    // T1, then 60 confirmations of the refund at five minutes a block (5 h).
    let (taker, maker, minutes) = run.until_final(&w, &id, 30);
    assert_eq!(
        (taker, maker),
        (State::Refunded, State::Abandoned),
        "after {minutes} min"
    );
    assert!(
        w.maker
            .store()
            .get(&id)
            .unwrap()
            .unwrap()
            .own_lock
            .is_none()
    );
    let after = w.ltr.balance("taker").unwrap();
    assert!(
        after > before - 20_000,
        "{before} → {after}: the lock came back, less fees"
    );
}

/// A refund is final only at the depth a claim needs (60 Lataris blocks on main): a shallower
/// reorganisation could put the counterparty's late claim in its place, which reveals x. Until
/// then the swap stays in `Refunding`, where the maker's step keeps reading x.
#[test]
fn main_timings_a_refund_is_final_only_at_the_claims_depth() {
    let w = main_world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    // Lataris too slow for the maker to lock: the taker refunds its LTR at T1.
    let mut run = MainRun::new(&w, 300, 600);
    let mut minutes = 0;
    while run.minute(&w, &id).0 != State::Refunding {
        minutes += 1;
        assert!(minutes < 30 * 60, "no refund sent");
    }
    let sent = w.ltr.tip().unwrap().height;
    loop {
        let (taker, _) = run.minute(&w, &id);
        let depth = w.ltr.tip().unwrap().height - sent;
        if taker == State::Refunded {
            assert!(
                (60..=62).contains(&depth),
                "final {depth} blocks after the refund was sent"
            );
            break;
        }
        assert_eq!(taker, State::Refunding);
        assert!(depth <= 62, "never final");
    }
}

#[test]
fn main_timings_slow_bitcoin_the_maker_never_locks_and_the_taker_refunds() {
    // Bitcoin blocks an hour apart: the taker's lock is 6 deep after lock_by (6 h). The maker gives
    // up without locking; the taker's BTC come back to the deposit address at T1.
    let w = main_world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    let rec = w.taker_store.get_sync(&id);
    let deposit = p2wpkh(
        SwapKeys::from_seed(&w.taker_keys_seed, MAIN)
            .unwrap()
            .deposit_key(rec.n)
            .unwrap()
            .public(),
    );
    w.btc.fund(&deposit, 150_000).unwrap();
    let mut run = MainRun::new(&w, 60, 3_600);
    let (taker, maker, minutes) = run.until_final(&w, &id, 30);
    assert_eq!(
        (taker, maker),
        (State::Refunded, State::Abandoned),
        "after {minutes} min"
    );
    assert!(
        w.maker
            .store()
            .get(&id)
            .unwrap()
            .unwrap()
            .own_lock
            .is_none()
    );
    let back = w.btc.confirmed_balance(&deposit).unwrap();
    assert!(back > 150_000 - 10_000, "{back}");
}

// ---------------------------------------------------------------------------------------------
// Unpaid acceptances (S-3).
// ---------------------------------------------------------------------------------------------

#[test]
fn an_unpaid_acceptance_is_dropped_shortly_after_fund_by() {
    for d in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        let w = world();
        let id = w.accept(d, amount_for(d));
        let t = w.terms(&id);
        // Nothing funded: held until fund_by and its grace, then dropped well before lock_by.
        w.clock.set(t.fund_by + crate::engine::FUND_GRACE);
        assert_eq!(
            w.maker_state(&id),
            State::Accepted,
            "{d:?}: within the grace"
        );
        w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 1);
        assert!(w.clock.now() < t.lock_by);
        assert_eq!(w.maker_state(&id), State::Abandoned, "{d:?}: dropped");
    }
}

#[test]
fn an_acceptance_only_prepared_takes_no_key() {
    let w = world();
    let quote = w
        .maker
        .maker_quote(Direction::SellBtcForLtr, SATS, LTR, 60)
        .unwrap();
    let taker = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
    let req = AcceptRequest {
        quote,
        hash_lock: hex::encode([9u8; 32]),
        taker_ltr_pk: hex::encode(taker.lataris_key(0).unwrap().public_key().as_bytes()),
        taker_btc_pk: hex::encode(taker.htlc_key(0).unwrap().public()),
    };
    // Prepared and then refused by the maker's limits, three times.
    for _ in 0..3 {
        w.maker.maker_prepare(&req).unwrap();
    }
    let prepared = w.maker.maker_prepare(&req).unwrap();
    let again = w.maker.maker_prepare(&req).unwrap();
    w.maker.maker_commit(prepared).unwrap();
    assert!(w.maker.maker_commit(again).is_err(), "accepted already");
    let all = w.maker.store().list().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].n, 0, "the first key index is the first swap's");
}

#[test]
fn a_lock_in_the_mempool_or_a_silent_source_keeps_the_acceptance() {
    // The taker's Lataris lock is sent but not mined: the maker waits for it.
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    assert_eq!(w.taker_state(&id), State::Locked);
    let t = w.terms(&id);
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_eq!(w.maker_state(&id), State::Accepted, "a lock in the mempool");
    // The Bitcoin sources do not answer: silence is not "nothing visible".
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    let t = w.terms(&id);
    w.maker_blind.store(true, Ordering::SeqCst);
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_eq!(w.maker_state(&id), State::Accepted, "sources silent");
    let rec = w.maker.store().get(&id).unwrap().unwrap();
    assert!(!rec.attention.is_empty(), "the record says why it waits");
    w.maker_blind.store(false, Ordering::SeqCst);
    assert_eq!(
        w.maker_state(&id),
        State::Abandoned,
        "they answer: nothing there"
    );
}

#[test]
fn dust_at_the_lock_does_not_keep_an_unpaid_acceptance() {
    // Somebody pays a few coins to the lock's address: not the taker's lock (another amount).
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    let t = w.terms(&id);
    w.btc.fund(&t.btc_script_pubkey, 1_000).unwrap();
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_eq!(w.maker_state(&id), State::Abandoned, "dust on Bitcoin");
    let w = world();
    let id = w.accept(Direction::SellLtrForBtc, LTR);
    let t = w.terms(&id);
    w.ltr.credit("someone", LTR).unwrap();
    let other = w.ltr.wallet("someone");
    let dust = other.build_fund_tree(&t.lataris_root, 1_000, None).unwrap();
    other.broadcast(&dust).unwrap();
    w.clock.set(t.fund_by + crate::engine::FUND_GRACE + 60);
    assert_eq!(w.maker_state(&id), State::Abandoned, "dust on Lataris");
}

// ---------------------------------------------------------------------------------------------
// The deposit address's coins (S-2, `sweepswapdeposit`).
// ---------------------------------------------------------------------------------------------

/// A Bitcoin address of the user's own, outside the swap.
fn elsewhere() -> (String, Vec<u8>) {
    let k = SwapKeys::from_seed(&[7u8; 64], NETS)
        .unwrap()
        .deposit_key(0)
        .unwrap();
    let script = p2wpkh(k.public());
    (
        crate::btc::address::from_script(&script, BtcNetwork::Regtest).unwrap(),
        script,
    )
}

fn holdings(w: &World, id: &[u8; 16]) -> crate::engine::sweep::DepositHoldings {
    w.taker
        .deposit_holdings(&w.taker_store.get_sync(id))
        .unwrap()
}

/// Sweep swap `id`'s deposit to [`elsewhere`] and mine it: what arrived.
fn sweep_all(w: &World, id: &[u8; 16]) -> u64 {
    let (to, script) = elsewhere();
    let before = w.btc.confirmed_balance(&script).unwrap();
    let s = w.taker.sweep_deposit(id, &to, None).unwrap();
    assert_eq!(s.not_sent, None);
    assert!(!s.again);
    assert!(s.fee > 0 && s.fee < 1_000, "{}", s.fee);
    w.btc.mine(1).unwrap();
    let got = w.btc.confirmed_balance(&script).unwrap() - before;
    assert_eq!(got, s.amount);
    got
}

#[test]
fn a_late_or_short_deposit_is_swept_to_zero() {
    for (late, value) in [(true, 150_000), (false, SATS / 2)] {
        let w = world();
        let id = w.accept(Direction::SellBtcForLtr, SATS);
        if !late {
            w.deposit(&id, value);
            assert_eq!(w.taker_state(&id), State::Accepted, "short: waits");
        }
        w.clock.set(w.terms(&id).fund_by + 1);
        assert_eq!(w.taker_state(&id), State::Abandoned);
        if late {
            w.deposit(&id, value);
        }
        let h = holdings(&w, &id);
        assert_eq!((h.total, h.sweepable), (value, value), "late {late}");
        let got = sweep_all(&w, &id);
        assert!(got > value - 1_000, "{got}");
        assert_eq!(holdings(&w, &id).total, 0, "late {late}");
        assert_eq!(w.taker_state(&id), State::Abandoned);
    }
}

#[test]
fn a_refund_and_the_funding_change_are_swept_to_zero() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    // Before funding the deposit is the swap's: refused.
    let (to, _) = elsewhere();
    let e = w
        .taker
        .sweep_deposit(&id, &to, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("funds its lock"), "{e}");
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    // The funding's change is free while the swap is open.
    let h = holdings(&w, &id);
    assert!(h.sweepable > 40_000 && h.sweepable == h.total, "{h:?}");
    sweep_all(&w, &id);
    assert_eq!(holdings(&w, &id).total, 0);
    // The maker never locks: the refund lands on the deposit address, then is swept.
    w.pass(w.terms(&id).t1);
    assert_eq!(w.taker_state(&id), State::Refunding);
    w.btc.mine(1).unwrap();
    assert_eq!(w.taker_state(&id), State::Refunded);
    let h = holdings(&w, &id);
    assert!(h.total > SATS - 5_000 && h.sweepable == h.total, "{h:?}");
    sweep_all(&w, &id);
    assert_eq!(holdings(&w, &id).total, 0);
}

#[test]
fn a_sweep_is_stored_before_it_is_sent_and_sent_again_after_a_stop() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.clock.set(w.terms(&id).fund_by + 1);
    assert_eq!(w.taker_state(&id), State::Abandoned);
    w.deposit(&id, 80_000);
    let (to, script) = elsewhere();
    // The broadcast fails (the app stops before it): the sweep is in the record all the same.
    w.down.store(true, Ordering::SeqCst);
    let first = w.taker.sweep_deposit(&id, &to, None).unwrap();
    assert!(first.not_sent.is_some());
    let stored = w.taker_store.get_sync(&id).sweeps;
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].txid().unwrap(),
        crate::btc::tx::txid_from_hex(&first.txid).unwrap()
    );
    // Back: the same transaction goes out, not a second one.
    w.down.store(false, Ordering::SeqCst);
    let again = w.taker.sweep_deposit(&id, &to, None).unwrap();
    assert!(again.again);
    assert_eq!(again.txid, first.txid);
    assert_eq!(w.taker_store.get_sync(&id).sweeps.len(), 1);
    // Called once more while it waits in the mempool: nothing more to move.
    let e = w
        .taker
        .sweep_deposit(&id, &to, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("nothing to move"), "{e}");
    w.btc.mine(1).unwrap();
    assert_eq!(w.btc.confirmed_balance(&script).unwrap(), first.amount);
    assert_eq!(holdings(&w, &id).total, 0);
}

#[test]
fn a_sweep_refuses_another_network_a_fee_out_of_proportion_and_dust() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.clock.set(w.terms(&id).fund_by + 1);
    assert_eq!(w.taker_state(&id), State::Abandoned);
    w.deposit(&id, 5_000);
    let main = crate::btc::address::from_script(&elsewhere().1, BtcNetwork::Main).unwrap();
    let e = w
        .taker
        .sweep_deposit(&id, &main, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a Bitcoin address of this network"), "{e}");
    let deposit = holdings(&w, &id).address;
    let e = w
        .taker
        .sweep_deposit(&id, &deposit, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("deposit address itself"), "{e}");
    let (to, _) = elsewhere();
    // 20 sat/vB on 5,000 sats: about 2,200 sats of fee, above 10 %.
    let e = w
        .taker
        .sweep_deposit(&id, &to, Some(FeeRate(20_000)))
        .unwrap_err()
        .to_string();
    assert!(e.contains("more than"), "{e}");
    let e = w
        .taker
        .sweep_deposit(&id, &to, Some(FeeRate(600_000)))
        .unwrap_err()
        .to_string();
    assert!(e.contains("above the most"), "{e}");
    // A deposit worth less than its own fee and the dust limit: nothing worth moving.
    w.advance(1);
    let id2 = w.accept(Direction::SellBtcForLtr, SATS);
    w.clock.set(w.terms(&id2).fund_by + 1);
    assert_eq!(w.taker_state(&id2), State::Abandoned);
    w.deposit(&id2, 300);
    let e = w
        .taker
        .sweep_deposit(&id2, &to, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("dust"), "{e}");
    assert!(
        w.taker_store.get_sync(&id2).sweeps.is_empty(),
        "nothing stored"
    );
}

/// The taker of `w` again, over `store`, reading Bitcoin through sources that list outputs spent
/// in their mempool as unspent (Bitcoin Core's `scantxoutset`), its broadcasts failing while
/// `down` is set.
fn taker_like_a_node(w: &World, store: Arc<MemStore>, down: &Arc<AtomicBool>) -> Engine {
    use crate::btc::sim::Lie;
    let src = |name: &str| -> Arc<dyn BitcoinSource> {
        Arc::new(Flaky {
            inner: w.btc.lying_source(name, Lie::MempoolSpendsUnseen),
            down: down.clone(),
            blind: Arc::default(),
        })
    };
    Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&w.taker_keys_seed, NETS).unwrap(),
        store,
        btc: Arc::new(BtcQuorum::new(vec![src("a"), src("b")], BtcNetwork::Regtest).unwrap()),
        ltr: Arc::new(w.ltr.wallet("taker")),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
}

#[test]
fn a_lock_stored_but_not_sent_keeps_its_deposit() {
    // The funding is stored, then its broadcast fails (the app stops): the deposit it spends stays
    // the swap's until the lock confirms; the next step sends that same lock.
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    w.down.store(true, Ordering::SeqCst);
    assert_eq!(w.taker_state(&id), State::Locked, "stored, not sent");
    assert_eq!(
        w.btc.mempool().unwrap(),
        Vec::<[u8; 32]>::new(),
        "nothing sent"
    );
    let (to, _) = elsewhere();
    let h = holdings(&w, &id);
    assert_eq!((h.total, h.sweepable), (150_000, 0), "{h:?}");
    assert_eq!(h.held, Some("swap_lock"));
    let e = w
        .taker
        .sweep_deposit(&id, &to, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("nothing to move"), "{e}");
    w.down.store(false, Ordering::SeqCst);
    assert_eq!(w.taker_state(&id), State::Locked);
    w.btc.mine(1).unwrap();
    // Confirmed: only the change is left, and it is free.
    let h = holdings(&w, &id);
    assert!(h.sweepable > 40_000 && h.sweepable == h.total, "{h:?}");
}

#[test]
fn a_source_that_lists_mempool_spends_as_unspent_cannot_free_the_locks_inputs() {
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    w.deposit(&id, 150_000);
    assert_eq!(w.taker_state(&id), State::Locked, "sent, in the mempool");
    let node = taker_like_a_node(&w, w.taker_store.clone(), &Arc::default());
    let h = node.deposit_holdings(&w.taker_store.get_sync(&id)).unwrap();
    assert_eq!(h.sweepable, 0, "the lock's input is not free: {h:?}");
    let (to, _) = elsewhere();
    let e = node.sweep_deposit(&id, &to, None).unwrap_err().to_string();
    assert!(e.contains("nothing to move"), "{e}");
}

#[test]
fn a_lock_that_can_never_confirm_frees_the_rest_of_the_deposit() {
    // The lock spent two deposits; one of them is spent elsewhere and confirmed (it can never
    // confirm now): the other comes free.
    let w = world();
    let id = w.accept(Direction::SellBtcForLtr, SATS);
    let rec = w.taker_store.get_sync(&id);
    let key = SwapKeys::from_seed(&w.taker_keys_seed, NETS)
        .unwrap()
        .deposit_key(rec.n)
        .unwrap();
    let script = p2wpkh(key.public());
    let a = w.btc.fund(&script, 60_000).unwrap();
    w.btc.fund(&script, 90_000).unwrap();
    w.btc.mine(1).unwrap();
    w.down.store(true, Ordering::SeqCst);
    assert_eq!(w.taker_state(&id), State::Locked, "stored, never sent");
    // Coin `a` is spent by something else (an earlier sweep of another wallet with the words).
    let (_, dest) = elsewhere();
    let (other, _) = crate::btc::build::sweep(
        &[DepositUtxo {
            outpoint: a,
            value: 60_000,
        }],
        &key,
        &dest,
        FeeRate(2_000),
    )
    .unwrap();
    w.btc.source("x").broadcast(&other).unwrap();
    w.btc.mine(1).unwrap();
    let h = holdings(&w, &id);
    assert_eq!((h.total, h.sweepable), (90_000, 90_000), "{h:?}");
}
