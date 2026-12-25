//! Consensus parameters and genesis blocks (SPEC §6.1, [GEN-1]).

use std::sync::OnceLock;

use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, Network, OutPoint, OutputLock, SEQUENCE_FINAL,
    Transaction, TxIn, TxOut, Witness,
};

use crate::pow::{U256, target_from_compact};

/// Main's genesis timestamp: 2026-12-14T15:14:30Z, the launch. Block 1 must be later ([BLK-7]) and at
/// most two hours ahead of a node's clock ([BLK-8]), so main's chain cannot start before then.
pub const MAIN_GENESIS_TIME: u64 = 1_797_261_270;
/// Main's genesis coinbase's data-carrier message: the launch headline (docs/GENESIS.md).
pub const MAIN_GENESIS_MESSAGE: &[u8] =
    b"Lataris genesis 2026-12-14: Bitcoin block 980153 100d9058aeed6072aea824c0514ba8d";
/// Whether main's genesis above is provisional: true until the launch ceremony
/// (`scripts/genesis_ceremony.sh --launch`, docs/GENESIS.md) sets the launch time and a message
/// quoting the latest Bitcoin block, and sets this false. A message known in advance lets blocks
/// after genesis be mined in advance (review F, M1), so a provisional genesis is not the launch:
/// the website shows main's start time only once this is false.
pub const MAIN_GENESIS_PROVISIONAL: bool = false;
/// The test networks' (devnet and regtest) genesis timestamp: 2026-12-05T00:00:00Z.
pub const TEST_GENESIS_TIME: u64 = 1_796_428_800;
/// The test networks' (devnet and regtest) genesis coinbase's data-carrier message.
pub const TEST_GENESIS_MESSAGE: &[u8] =
    b"Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256";

/// The time of `network`'s genesis block ([GEN-1], SPEC §6.1).
pub const fn genesis_time(network: Network) -> u64 {
    match network {
        Network::Main => MAIN_GENESIS_TIME,
        Network::Devnet | Network::Regtest => TEST_GENESIS_TIME,
    }
}

/// The message of `network`'s genesis coinbase ([GEN-1], SPEC §6.1).
pub const fn genesis_message(network: Network) -> &'static [u8] {
    match network {
        Network::Main => MAIN_GENESIS_MESSAGE,
        Network::Devnet | Network::Regtest => TEST_GENESIS_MESSAGE,
    }
}
/// The largest maximum block weight of any network ([BLK-4], ADR 0006): a transaction can never
/// weigh more than this, whatever the network.
pub const MAX_BLOCK_WEIGHT: u64 = 16_000_000;
/// Blocks in the median-time-past window ([BLK-7]).
pub const MTP_WINDOW: usize = 11;
/// How far a block's time may be ahead of local adjusted time ([BLK-8]).
pub const MAX_FUTURE_BLOCK_TIME: u64 = 2 * 60 * 60;

/// Consensus parameters of one network.
#[derive(Debug, Clone)]
pub struct Params {
    /// Which network.
    pub network: Network,
    /// Easiest allowed target.
    pub pow_limit: U256,
    /// `pow_limit` in compact form.
    pub pow_limit_bits: u32,
    /// Blocks per RandomX key ([POW-2]): the key changes every this many blocks.
    pub randomx_epoch: u32,
    /// Blocks between a key's block and the first block it keys ([POW-2]).
    pub randomx_lag: u32,
    /// Target seconds between blocks.
    pub target_spacing: u64,
    /// ASERT half-life in seconds.
    pub asert_half_life: u64,
    /// When true, every block uses `pow_limit_bits` (regtest).
    pub no_retarget: bool,
    /// The subsidy of the first era, in base units ([SUBSIDY-1]).
    pub initial_subsidy: u64,
    /// Blocks between halvings.
    pub halving_interval: u32,
    /// Coinbase maturity in blocks.
    pub coinbase_maturity: u32,
    /// Maximum block weight.
    pub max_block_weight: u64,
    /// The launch period ([SUBSIDY-1], [DIFF-1], ADR 0013): blocks 1 to this height pay no
    /// subsidy (0: no free period).
    pub launch_free_blocks: u32,
    /// ASERT half-life in seconds for blocks whose parent is below [`Self::launch_until`].
    pub launch_half_life: u64,
    /// The height where the launch half-life ends and ASERT re-anchors on that block, after
    /// which [`Self::asert_half_life`] applies (0: no launch period, anchored at block 1).
    pub launch_until: u32,
    /// The genesis block.
    pub genesis: Block,
    /// Hash of the genesis block.
    pub genesis_hash: BlockHash,
    /// Work a header chain needs before it is stored, whatever the tip, and that an unrequested
    /// block's chain needs before the block is stored ([P2P-19], [P2P-5], not consensus). Each
    /// network has its own; all are 0 at launch, a fresh chain having no work to require, and a
    /// release raises a network's to the work of a recent block once its chain has some.
    pub minimum_chain_work: U256,
    /// The first height at which output versions 0x03 (P2SLH) and 0x04 (hybrid) have their
    /// ADR 0016 meanings ([LOCK-6], [LOCK-7], [SIG-5]); `None`: never, they stay reserved
    /// ([LOCK-5]). Whether and when main activates them is not decided (ADR 0016); until then
    /// main and devnet are `None` and regtest activates them at genesis.
    pub slh_dsa_activation: Option<u32>,
    /// How many blocks after [`Self::slh_dsa_activation`] wallets wait before they offer, hand out or
    /// pay savings outputs ([WAL-12], not consensus): below the height such an output is
    /// anyone-can-spend, so one made just after it could be taken by a reorganisation that moves it
    /// below. The wait makes that reorganisation at least this deep. 0 where they are active from
    /// genesis, below which there is nothing.
    pub savings_wait: u32,
    /// The first height at which version 0x05 outputs with a 32-byte program are policy trees
    /// ([PT-TREE], ADR 0019); `None`: never, they stay reserved ([LOCK-5]). Every network activates
    /// them at genesis: swaps, inheritance and vault delays work from the first block.
    pub policy_tree_activation: Option<u32>,
    /// Light clients check the RandomX proof of work of every header among the last this many
    /// of each batch they receive (docs/LIGHT.md, not consensus).
    pub light_window: u32,
    /// The checkpoint this release gives light clients (docs/LIGHT.md, not consensus): headers up
    /// to it skip RandomX and every chain must pass through it. `None`: none yet.
    pub light_checkpoint: Option<LightCheckpoint>,
    /// UTXO snapshots this release trusts for `loadtxoutset` ([CHAIN-6], not consensus): a
    /// snapshot file is loaded only if its base block, height, coin count and hash are one of
    /// these. Empty on every network until a release adds a reviewed entry; tests inject their
    /// own on regtest.
    pub assume_utxo: Vec<AssumeUtxo>,
}

/// A UTXO snapshot a release trusts ([CHAIN-6]): the UTXO set after block `block_hash` at
/// `height` holds `coin_count` coins and hashes to `utxo_hash` (`gettxoutsetinfo`'s
/// `hash_serialized`, the SHA-256 of every coin as `outpoint ‖ coin` in outpoint order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssumeUtxo {
    /// Height of the base block.
    pub height: u32,
    /// Hash of the base block.
    pub block_hash: BlockHash,
    /// Hash of the UTXO set after the base block.
    pub utxo_hash: ltr_crypto::Hash256,
    /// Number of coins in it.
    pub coin_count: u64,
}

/// A light client's release checkpoint (docs/LIGHT.md): the block at `height` is `hash`, made at
/// `time`. Past [`LIGHT_CHECKPOINT_MAX_AGE`] a light client no longer relies on sampling alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightCheckpoint {
    /// Its height.
    pub height: u32,
    /// Its id.
    pub hash: BlockHash,
    /// Its time.
    pub time: u64,
}

/// How old a light checkpoint may be before light clients report "not verified enough": 180
/// days. A release renews it.
pub const LIGHT_CHECKPOINT_MAX_AGE: u64 = 180 * 86_400;

/// Which output meanings beyond the always-active ones a spend is checked against. They depend
/// on the height of the block ([`Params::witness_rules`]), which block connection, the mempool
/// (the next block), PSLT signing and the signature-cache key ([POL-10]) all pass down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WitnessRules {
    /// [LOCK-6], [LOCK-7], [SIG-5]: versions 0x03 and 0x04 are P2SLH and hybrid outputs rather
    /// than anyone-can-spend ([LOCK-5]).
    pub slh_dsa: bool,
    /// [PT-TREE]–[PT-SIG]: version 0x05 with a 32-byte program is a policy tree rather than
    /// anyone-can-spend ([LOCK-5]).
    pub policy_tree: bool,
}

impl WitnessRules {
    /// The rules every network applies from genesis: reserved versions are anyone-can-spend.
    pub const BASE: Self = Self {
        slh_dsa: false,
        policy_tree: false,
    };

    /// The rules as one byte, for the signature-cache key ([POL-10]): bit 0 [`Self::slh_dsa`],
    /// bit 1 [`Self::policy_tree`].
    pub fn bits(self) -> u8 {
        u8::from(self.slh_dsa) | (u8::from(self.policy_tree) << 1)
    }

    /// The rules of the network whose genesis hash is `genesis` **at height 0** (an unknown
    /// genesis gets [`Self::BASE`]): what an activation at genesis gives. For a block at a later
    /// height, use [`Params::witness_rules`]; consensus, the mempool and the signature cache do.
    pub fn for_genesis(genesis: BlockHash) -> Self {
        Network::ALL
            .iter()
            .map(|&n| params(n))
            .find(|p| p.genesis_hash == genesis)
            .map_or(Self::BASE, |p| p.witness_rules(0))
    }
}

struct NetDef {
    pow_limit_bits: u32,
    randomx_epoch: u32,
    randomx_lag: u32,
    genesis_bits: u32,
    genesis_nonce: u64,
    spacing: u64,
    half_life: u64,
    no_retarget: bool,
    initial_subsidy: u64,
    halving_interval: u32,
    coinbase_maturity: u32,
    max_block_weight: u64,
    launch_free_blocks: u32,
    launch_half_life: u64,
    launch_until: u32,
    slh_dsa_activation: Option<u32>,
    savings_wait: u32,
    policy_tree_activation: Option<u32>,
    light_window: u32,
    /// [`Params::minimum_chain_work`] as little-endian 64-bit limbs.
    minimum_chain_work: [u64; 4],
}

const COIN: u64 = ltr_primitives::COIN;

const fn def(network: Network) -> NetDef {
    match network {
        Network::Main => NetDef {
            // [POW-1], ADR 0022: about 2^16 RandomX hashes a block at the limit, a minute or so of one
            // laptop in fast mode.
            pow_limit_bits: 0x1F00_FFFF,
            // [POW-2]: a new key about every 2.8 days, announced about 2.1 hours ahead (ADR 0022).
            randomx_epoch: 4_096,
            randomx_lag: 128,
            genesis_bits: 0x1F00_FFFF,
            // [GEN-1]: genesis is exempt from proof of work, so it is not mined (ADR 0022).
            genesis_nonce: 0,
            // One-minute blocks (ADR 0011): a tenth of the subsidy, ten times the halving
            // interval, the same maturity time as ten-minute blocks. The weight is half of the
            // ten-minute equivalent: 48,000,000 WU an hour (ADR 0011 amendment 1).
            spacing: 60,
            half_life: 172_800,
            no_retarget: false,
            initial_subsidy: 5 * COIN,
            halving_interval: 2_100_000,
            coinbase_maturity: 1_000,
            max_block_weight: 800_000,
            // ADR 0013: three days without subsidy, and a one-hour half-life for 30 days, so
            // nobody mines cheap coins while the difficulty finds the real hash rate.
            launch_free_blocks: 4_320,
            launch_half_life: 3_600,
            launch_until: 43_200,
            // ADR 0016: activation at genesis or by a later soft fork is not decided; not active.
            slh_dsa_activation: None,
            // About a day of blocks after a height, if one is ever set.
            savings_wait: 1_440,
            // ADR 0019: the policy tree (swaps' hash and time locks) from genesis.
            policy_tree_activation: Some(0),
            // An hour of blocks (docs/LIGHT.md).
            light_window: 60,
            // [P2P-19], [P2P-5]: the chain work of block 2,500
            // (6b7edfa4a94a5c73cfcb1abdb362d57932fe793c2bae0f2b29088812454522e1), 818,247,582, summed from
            // every header's bits from genesis and equal to the public explorer's figure; 1,656 blocks
            // below the tip when it was set. 0 at launch.
            minimum_chain_work: [0x30c5_779e, 0, 0, 0],
        },
        Network::Devnet => NetDef {
            // [POW-1], ADR 0022: about 2^10 hashes a block at the limit, so any machine can mine it.
            pow_limit_bits: 0x1F3F_FFFF,
            // [POW-2]: a new key about every 17 hours at 30 s blocks, so the test network changes key daily.
            randomx_epoch: 2_048,
            randomx_lag: 64,
            // About 2^16 hashes: about 38-second blocks for one laptop mining at 1.7 kH/s, the rate measured on
            // the reference machine (docs/MINING.md), so ASERT starts near the testnet's rate at opening.
            genesis_bits: 0x1F00_FFFF,
            genesis_nonce: 0,
            spacing: 30,
            half_life: 1_800,
            no_retarget: false,
            // Main's schedule and weight; maturity stays 100 blocks and there is no launch
            // period, so the devnet check stays practical at 30 s blocks.
            initial_subsidy: 5 * COIN,
            halving_interval: 2_100_000,
            coinbase_maturity: 100,
            max_block_weight: 800_000,
            launch_free_blocks: 0,
            launch_half_life: 1_800,
            launch_until: 0,
            slh_dsa_activation: None,
            // About a day of 30-second blocks, as on main.
            savings_wait: 2_880,
            // ADR 0019: the policy tree from genesis, as on main (the testnet starts a new chain).
            policy_tree_activation: Some(0),
            // An hour of 30-second blocks.
            light_window: 120,
            // The public testnet starts from genesis at launch: raised in a release once its
            // chain has work worth requiring.
            minimum_chain_work: [0; 4],
        },
        Network::Regtest => NetDef {
            pow_limit_bits: 0x207F_FFFF,
            // [POW-2]: short, so tests cross key changes in a few dozen blocks.
            randomx_epoch: 64,
            randomx_lag: 8,
            genesis_bits: 0x207F_FFFF,
            genesis_nonce: 0,
            spacing: 600,
            half_life: 172_800,
            no_retarget: true,
            // Unchanged (ADR 0011): ten-minute blocks, a subsidy of 50 halving every 210,000
            // blocks, and maturity 100, so tests mine 101 blocks of 50.
            initial_subsidy: 50 * COIN,
            halving_interval: 210_000,
            coinbase_maturity: 100,
            max_block_weight: 16_000_000,
            launch_free_blocks: 0,
            launch_half_life: 172_800,
            launch_until: 0,
            // ADR 0016's outputs, active from genesis so they can be tested end to end.
            slh_dsa_activation: Some(0),
            savings_wait: 0,
            // ADR 0019's policy tree, active from genesis so swaps can be tested end to end.
            policy_tree_activation: Some(0),
            light_window: 6,
            // Regtest chains are made on demand; tests set their own through the chain config.
            minimum_chain_work: [0; 4],
        },
    }
}

/// The genesis coinbase. Its witness item is the network name, so every network's genesis
/// block (and so every network's sighash domain, [SIG-1]) is different; its only output carries
/// the network's genesis message.
pub fn genesis_coinbase(network: Network) -> Transaction {
    Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint::NULL,
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![network.name().as_bytes().to_vec()]),
        }],
        outputs: vec![TxOut {
            value: Amount::ZERO,
            lock: OutputLock::data(genesis_message(network))
                .unwrap_or_else(|| unreachable!("the genesis message fits a data carrier")),
        }],
        lock_time: 0,
    }
}

/// Build `network`'s genesis block with the given bits and nonce.
pub fn build_genesis(network: Network, bits: u32, nonce: u64) -> Block {
    let coinbase = genesis_coinbase(network);
    let root = coinbase.txid().0;
    let witness_root = coinbase.wtxid().0;
    Block {
        header: BlockHeader {
            version: 1,
            prev_hash: BlockHash::ZERO,
            merkle_root: root,
            witness_root,
            time: genesis_time(network),
            bits,
            nonce,
        },
        txs: vec![coinbase],
    }
}

fn build(network: Network) -> Params {
    let d = def(network);
    let pow_limit = target_from_compact(d.pow_limit_bits)
        .unwrap_or_else(|_| unreachable!("pow limits are valid compact targets"));
    let genesis = build_genesis(network, d.genesis_bits, d.genesis_nonce);
    let genesis_hash = genesis.hash();
    Params {
        network,
        pow_limit,
        pow_limit_bits: d.pow_limit_bits,
        randomx_epoch: d.randomx_epoch,
        randomx_lag: d.randomx_lag,
        target_spacing: d.spacing,
        asert_half_life: d.half_life,
        no_retarget: d.no_retarget,
        initial_subsidy: d.initial_subsidy,
        halving_interval: d.halving_interval,
        coinbase_maturity: d.coinbase_maturity,
        max_block_weight: d.max_block_weight,
        launch_free_blocks: d.launch_free_blocks,
        launch_half_life: d.launch_half_life,
        launch_until: d.launch_until,
        genesis,
        genesis_hash,
        minimum_chain_work: U256::from_limbs(d.minimum_chain_work),
        slh_dsa_activation: d.slh_dsa_activation,
        savings_wait: d.savings_wait,
        policy_tree_activation: d.policy_tree_activation,
        light_window: d.light_window,
        // No light checkpoint on any network yet: a release adds one once its chain is long
        // enough to need it (docs/LIGHT.md).
        light_checkpoint: None,
        // [CHAIN-6]: no trusted snapshot on any network yet. An entry is added only with a
        // release, from a UTXO set that independent fully validating nodes agree on.
        assume_utxo: Vec::new(),
    }
}

/// The parameters of `network`, built once.
pub fn params(network: Network) -> &'static Params {
    static MAIN: OnceLock<Params> = OnceLock::new();
    static DEVNET: OnceLock<Params> = OnceLock::new();
    static REGTEST: OnceLock<Params> = OnceLock::new();
    let cell = match network {
        Network::Main => &MAIN,
        Network::Devnet => &DEVNET,
        Network::Regtest => &REGTEST,
    };
    cell.get_or_init(|| build(network))
}

/// Block subsidy at `height` ([SUBSIDY-1]): `initial >> (height / halving_interval)`, and 0 once
/// the shift reaches 64.
pub fn subsidy(height: u32, initial: u64, halving_interval: u32) -> Amount {
    let halvings = height / halving_interval.max(1);
    if halvings >= 64 {
        return Amount::ZERO;
    }
    Amount::from_units(initial >> halvings)
}

impl Params {
    /// This network's block subsidy at `height` ([SUBSIDY-1]): nothing during the launch's
    /// free period (ADR 0013). For heights from 1: the genesis block is fixed in code and issues
    /// nothing ([GEN-1]), and no rule asks for `subsidy(0)`, which gives the formula's value.
    pub fn subsidy(&self, height: u32) -> Amount {
        if (1..=self.launch_free_blocks).contains(&height) {
            return Amount::ZERO;
        }
        subsidy(height, self.initial_subsidy, self.halving_interval)
    }

    /// Every unit this network can ever issue: the sum of the subsidy over all eras, less the
    /// free period (which lies inside the first era) and less height 0, the genesis block, whose
    /// only output is worth 0 ([GEN-1]) and which no block can claim for.
    pub fn total_supply(&self) -> u64 {
        let eras: u64 = (0..64)
            .map(|i| u64::from(self.halving_interval) * (self.initial_subsidy >> i))
            .sum();
        let unpaid = u64::from(self.launch_free_blocks) + 1;
        eras - unpaid * self.initial_subsidy
    }

    /// The height of the block ASERT measures from, for a child of a block at `parent_height`
    /// ≥ 1 ([DIFF-1]): block 1, or the end of the launch period once the chain has passed it.
    pub const fn asert_anchor_height(&self, parent_height: u32) -> u32 {
        if self.launch_until > 0 && parent_height >= self.launch_until {
            self.launch_until
        } else {
            1
        }
    }

    /// Whether P2SLH and hybrid outputs ([LOCK-6], [LOCK-7]) are active in a block at `height`.
    pub fn slh_dsa_active(&self, height: u32) -> bool {
        self.slh_dsa_activation.is_some_and(|start| height >= start)
    }

    /// The first height for whose block wallets offer and pay savings outputs ([WAL-12]): the
    /// activation height and the wait after it ([`Self::savings_wait`]). `None`: never.
    pub fn savings_offered_from(&self) -> Option<u32> {
        self.slh_dsa_activation
            .map(|start| start.saturating_add(self.savings_wait))
    }

    /// Whether wallets offer and pay savings outputs in a transaction for the block at `height`.
    /// Spending one needs only [`Self::slh_dsa_active`]: a coin can always be moved away.
    pub fn savings_offered(&self, height: u32) -> bool {
        self.savings_offered_from()
            .is_some_and(|start| height >= start)
    }

    /// Whether policy-tree outputs ([PT-TREE]) are active in a block at `height`.
    pub fn policy_tree_active(&self, height: u32) -> bool {
        self.policy_tree_activation
            .is_some_and(|start| height >= start)
    }

    /// The witness rules of a block at `height`.
    pub fn witness_rules(&self, height: u32) -> WitnessRules {
        WitnessRules {
            slh_dsa: self.slh_dsa_active(height),
            policy_tree: self.policy_tree_active(height),
        }
    }

    /// The witness rules that start at a height above genesis, each as its bit in
    /// [`WitnessRules::bits`] and that height: those a node can have connected blocks without, having
    /// run a release that did not know the height ([CHAIN-8]). Without the rules active from genesis,
    /// which every release has.
    pub fn scheduled_rules(&self) -> impl Iterator<Item = (u8, u32)> {
        // Named here so that a new rule does not compile until it is in the list below.
        let WitnessRules {
            slh_dsa: _,
            policy_tree: _,
        } = WitnessRules::BASE;
        [
            (1, self.slh_dsa_activation),
            (2, self.policy_tree_activation),
        ]
        .into_iter()
        .filter_map(|(rule, from)| from.filter(|h| *h > 0).map(|h| (rule, h)))
    }

    /// The trusted snapshot whose base block is `hash` ([CHAIN-6]), if any.
    pub fn assume_utxo_for(&self, hash: &BlockHash) -> Option<&AssumeUtxo> {
        self.assume_utxo.iter().find(|a| a.block_hash == *hash)
    }

    /// The ASERT half-life for a child of a block at `parent_height` ([DIFF-1]).
    pub const fn asert_half_life_after(&self, parent_height: u32) -> u64 {
        if self.launch_until > 0 && parent_height < self.launch_until {
            self.launch_half_life
        } else {
            self.asert_half_life
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_network_trusts_a_snapshot_yet() {
        // covers: [CHAIN-6]
        for n in Network::ALL {
            let p = params(n);
            assert!(p.assume_utxo.is_empty(), "{n}");
            assert_eq!(p.assume_utxo_for(&p.genesis_hash), None);
        }
    }

    #[test]
    fn main_launches_with_no_checkpoint_snapshot_or_work_floor() {
        // covers: [CHAIN-6] [P2P-19]
        // Lataris has no consensus checkpoints. At launch main also had no light checkpoint, no
        // trusted UTXO snapshot and a minimum chain work of 0; releases after launch add them from
        // main's own chain. The first raised the minimum chain work to block 2,500's.
        let main = params(Network::Main);
        assert_eq!(main.light_checkpoint, None);
        assert_eq!(main.assume_utxo, Vec::<AssumeUtxo>::new());
        assert_eq!(main.minimum_chain_work, U256::from(818_247_582u64));
    }

    #[test]
    fn genesis_message_fits() {
        assert_eq!(MAIN_GENESIS_MESSAGE.len(), 80);
        assert_eq!(TEST_GENESIS_MESSAGE.len(), 73);
        for n in Network::ALL {
            assert!(genesis_coinbase(n).is_coinbase());
        }
    }

    #[test]
    fn main_genesis_is_the_launch_block() {
        // covers: [GEN-1]
        // SPEC §6.1: main's genesis carries the launch time and the launch message in its
        // coinbase's only output (the pinned hash below fixes the message's bytes); devnet and
        // regtest keep the test networks' genesis.
        let main = params(Network::Main);
        assert_eq!(MAIN_GENESIS_TIME, 1_797_261_270);
        assert_eq!(main.genesis.header.time, MAIN_GENESIS_TIME);
        assert_eq!(genesis_message(Network::Main), MAIN_GENESIS_MESSAGE);
        let carrier = &main.genesis.txs[0].outputs[0];
        assert_eq!(carrier.value, Amount::ZERO);
        assert_eq!(
            carrier.lock,
            OutputLock::data(MAIN_GENESIS_MESSAGE).unwrap()
        );
        for n in [Network::Devnet, Network::Regtest] {
            let p = params(n);
            assert_eq!(p.genesis.header.time, TEST_GENESIS_TIME, "{n}");
            assert_eq!(genesis_time(n), TEST_GENESIS_TIME, "{n}");
            assert_eq!(genesis_message(n), TEST_GENESIS_MESSAGE, "{n}");
        }
        assert_eq!(TEST_GENESIS_TIME, 1_796_428_800);
    }

    #[test]
    fn genesis_hashes_are_pinned() {
        // covers: [GEN-1]
        // SPEC §6.1. Also reproduced by the independent scripts/vectors/consensus_ref.py.
        let expect = [
            (
                Network::Main,
                "75f5b57a0d93c2923dcaae0871db05f7d66de283978a38fb13a77ddd51df3278",
            ),
            (
                Network::Devnet,
                "dbcd246cb4b8a7b5b1858684ec328938f49e3db4377e05397bdfd246aaeb9f66",
            ),
            (
                Network::Regtest,
                "24107f65bbeb4b48ff63e2fa9de66a4d393722b70468d82b9b02244611bc332e",
            ),
        ];
        for (n, h) in expect {
            assert_eq!(params(n).genesis_hash.to_string(), h, "{n}");
        }
    }

    #[test]
    fn genesis_hashes_are_distinct() {
        let hashes: std::collections::HashSet<_> = Network::ALL
            .iter()
            .map(|&n| params(n).genesis_hash)
            .collect();
        assert_eq!(hashes.len(), Network::ALL.len());
    }

    #[test]
    fn genesis_blocks_are_rebuilt_not_mined() {
        // covers: [GEN-1] [POW-1]
        // ADR 0022: genesis is exempt from proof of work, so it carries nonce 0 and bits within the limit; its id
        // keys blocks 1 to E + G ([POW-2]).
        for n in Network::ALL {
            let p = params(n);
            let target = target_from_compact(p.genesis.header.bits).expect("bits");
            assert!(target <= p.pow_limit, "{n}");
            assert_eq!(p.genesis.header.nonce, 0, "{n}");
            assert_eq!(p.seed_height(p.randomx_epoch + p.randomx_lag), 0, "{n}");
        }
    }

    #[test]
    fn subsidy_schedule() {
        let main = params(Network::Main);
        let h = main.halving_interval;
        assert_eq!(main.subsidy(0), Amount::from_units(5 * COIN));
        assert_eq!(main.subsidy(h - 1).units(), 5 * COIN);
        assert_eq!(main.subsidy(h).units(), 5 * COIN / 2);
        assert_eq!(main.subsidy(h * 29).units(), 0);
        assert_eq!(main.subsidy(h * 29 - 1).units(), 1);
        assert_eq!(main.subsidy(u32::MAX).units(), 0);
        let regtest = params(Network::Regtest);
        assert_eq!(regtest.subsidy(0).units(), 50 * COIN);
        assert_eq!(regtest.subsidy(210_000).units(), 25 * COIN);
    }

    #[test]
    fn the_launch_period_pays_nothing_then_the_schedule() {
        // covers: [SUBSIDY-1] (ADR 0013)
        let main = params(Network::Main);
        assert_eq!(main.launch_free_blocks, 4_320);
        assert_eq!(main.subsidy(1), Amount::ZERO);
        assert_eq!(main.subsidy(4_320), Amount::ZERO);
        assert_eq!(main.subsidy(4_321), Amount::from_units(5 * COIN));
        assert!(main.launch_free_blocks < main.halving_interval);
        for n in [Network::Devnet, Network::Regtest] {
            assert_eq!(
                params(n).subsidy(1),
                Amount::from_units(params(n).initial_subsidy)
            );
        }
        // Summed block by block over the free period and the start of the schedule.
        let issued: u64 = (1..=10_000).map(|h| main.subsidy(h).units()).sum();
        assert_eq!(issued, (10_000 - 4_320) * 5 * COIN);
    }

    #[test]
    fn the_launch_half_life_ends_with_a_new_anchor() {
        // covers: [DIFF-1] (ADR 0013)
        let main = params(Network::Main);
        assert_eq!(main.asert_anchor_height(1), 1);
        assert_eq!(main.asert_anchor_height(43_199), 1);
        assert_eq!(main.asert_half_life_after(43_199), 3_600);
        assert_eq!(main.asert_anchor_height(43_200), 43_200);
        assert_eq!(main.asert_half_life_after(43_200), 172_800);
        assert_eq!(main.asert_anchor_height(u32::MAX), 43_200);
        for n in [Network::Devnet, Network::Regtest] {
            let p = params(n);
            assert_eq!(p.asert_anchor_height(1_000_000), 1);
            assert_eq!(p.asert_half_life_after(5), p.asert_half_life);
        }
    }

    #[test]
    fn supply_is_21_million_exactly_as_computed() {
        // ADR 0011 and 0013: the same figures as the Python reference
        // (scripts/vectors/consensus_ref.py). Main issues nothing in its 4,320 free blocks, and no
        // network issues anything at height 0 (the genesis block).
        assert_eq!(params(Network::Main).total_supply(), 2_097_839_472_700_000);
        assert_eq!(
            params(Network::Devnet).total_supply(),
            2_099_999_472_700_000
        );
        assert_eq!(
            params(Network::Regtest).total_supply(),
            2_099_994_997_690_000
        );
        for n in Network::ALL {
            assert!(params(n).total_supply() <= ltr_primitives::MAX_MONEY, "{n}");
            assert!(params(n).max_block_weight <= MAX_BLOCK_WEIGHT, "{n}");
        }
    }

    #[test]
    fn one_minute_blocks_keep_time_based_quantities() {
        // ADR 0011: maturity as with ten-minute blocks; weight per hour half of ten-minute
        // blocks of 16,000,000 WU (amendment 1: 800,000 WU, 48,000,000 WU an hour).
        let main = params(Network::Main);
        assert_eq!(main.target_spacing, 60);
        assert_eq!(
            u64::from(main.coinbase_maturity) * main.target_spacing,
            100 * 600
        );
        assert_eq!(
            main.max_block_weight * 3_600 / main.target_spacing,
            16_000_000 * 6 / 2
        );
        assert_eq!(
            main.max_block_weight * 3_600 / main.target_spacing,
            2 * 4_000_000 * 6,
            "48,000,000 WU per hour"
        );
        // Halvings about every four years.
        let years = f64::from(main.halving_interval) * 60.0 / (365.25 * 86_400.0);
        assert!((3.9..4.1).contains(&years), "{years}");
    }

    #[test]
    fn minimum_chain_work_is_per_network_and_zero_at_launch() {
        // covers: [P2P-19] [P2P-5]
        // Each network's value comes from its own table entry, so a release can raise one (main
        // or the public testnet, devnet) without touching the others. At launch all were 0; main's
        // is now block 2,500's chain work, far below its tip's and above a fresh chain's.
        for n in Network::ALL {
            let want = if n == Network::Main {
                U256::from(818_247_582u64)
            } else {
                U256::ZERO
            };
            assert_eq!(params(n).minimum_chain_work, want, "{n}");
            assert_eq!(U256::from_limbs(def(n).minimum_chain_work), want, "{n}");
        }
    }

    #[test]
    fn slh_dsa_is_active_on_regtest_only() {
        // covers: [LOCK-6] [LOCK-7] (ADR 0016: main and devnet wait for an activation decision)
        assert_eq!(params(Network::Main).slh_dsa_activation, None);
        assert_eq!(params(Network::Devnet).slh_dsa_activation, None);
        assert_eq!(params(Network::Regtest).slh_dsa_activation, Some(0));
        for n in [Network::Main, Network::Devnet] {
            let p = params(n);
            assert!(!p.slh_dsa_active(0) && !p.slh_dsa_active(u32::MAX), "{n}");
            assert!(!p.witness_rules(1_000).slh_dsa);
            assert!(!WitnessRules::for_genesis(p.genesis_hash).slh_dsa, "{n}");
        }
        let r = params(Network::Regtest);
        assert!(r.slh_dsa_active(0) && r.slh_dsa_active(u32::MAX));
        assert!(WitnessRules::for_genesis(r.genesis_hash).slh_dsa);
        assert_eq!(
            WitnessRules::for_genesis(BlockHash::ZERO),
            WitnessRules::BASE
        );
        // A height-based activation, as a later soft fork would use.
        let mut later = params(Network::Main).clone();
        later.slh_dsa_activation = Some(500);
        assert!(!later.slh_dsa_active(499));
        assert!(later.slh_dsa_active(500));
        assert!(!later.witness_rules(499).slh_dsa && later.witness_rules(500).slh_dsa);
    }

    #[test]
    fn savings_are_offered_only_after_a_wait_past_their_activation() {
        // covers: [WAL-12] (not consensus: the block at the height already enforces [LOCK-6], [LOCK-7])
        for (n, wait, from) in [
            (Network::Main, 1_440, None),
            (Network::Devnet, 2_880, None),
            (Network::Regtest, 0, Some(0)),
        ] {
            let p = params(n);
            assert_eq!((p.savings_wait, p.savings_offered_from()), (wait, from));
            assert_eq!(p.savings_offered(0), from.is_some(), "{n}");
            assert_eq!(p.savings_offered(u32::MAX), from.is_some(), "{n}");
            // With a height, as a later soft fork would set.
            let mut later = p.clone();
            later.slh_dsa_activation = Some(500);
            assert_eq!(later.savings_offered_from(), Some(500 + wait));
            assert!(!later.savings_offered(499 + wait) && later.savings_offered(500 + wait));
            assert!(later.slh_dsa_active(500));
            later.slh_dsa_activation = Some(u32::MAX);
            assert_eq!(later.savings_offered_from(), Some(u32::MAX));
        }
    }

    #[test]
    fn policy_tree_is_active_from_genesis_on_every_network() {
        // covers: [PT-TREE] [LOCK-5] (ADR 0019: version 0x05 is a policy tree from genesis on main,
        // the public testnet (devnet) and regtest)
        for n in Network::ALL {
            let p = params(n);
            assert_eq!(p.policy_tree_activation, Some(0), "{n}");
            assert!(
                p.policy_tree_active(0) && p.policy_tree_active(u32::MAX),
                "{n}"
            );
            assert!(p.witness_rules(0).policy_tree, "{n}");
            assert!(WitnessRules::for_genesis(p.genesis_hash).policy_tree, "{n}");
        }
        for (n, slh_dsa) in [
            (Network::Main, false),
            (Network::Devnet, false),
            (Network::Regtest, true),
        ] {
            assert_eq!(
                params(n).witness_rules(1),
                WitnessRules {
                    slh_dsa,
                    policy_tree: true
                },
                "{n}"
            );
        }
        // A height-based activation, as a later soft fork would use: the rules flip at exactly that
        // height, and `for_genesis` (the rules at height 0) does not see it.
        let mut later = params(Network::Devnet).clone();
        later.policy_tree_activation = Some(20_160);
        assert!(!later.witness_rules(20_159).policy_tree);
        assert!(later.witness_rules(20_160).policy_tree);
        assert_eq!(later.witness_rules(0), WitnessRules::BASE);
    }

    #[test]
    fn scheduled_rules_are_those_that_start_above_genesis() {
        // covers: [CHAIN-8]
        // No network has one today, so no node judges a stored block again.
        for n in Network::ALL {
            assert_eq!(params(n).scheduled_rules().count(), 0, "{n}");
        }
        let mut p = params(Network::Devnet).clone();
        p.slh_dsa_activation = Some(500);
        assert_eq!(p.scheduled_rules().collect::<Vec<_>>(), [(1, 500)]);
        p.policy_tree_activation = Some(900);
        assert_eq!(
            p.scheduled_rules().collect::<Vec<_>>(),
            [(1, 500), (2, 900)]
        );
        // Each is named by its bit of the rules it changes.
        for (rule, from) in p.scheduled_rules().collect::<Vec<_>>() {
            let (below, at) = (p.witness_rules(from - 1), p.witness_rules(from));
            assert_eq!(below.bits() ^ at.bits(), rule);
        }
    }

    #[test]
    fn witness_rules_have_one_byte_each() {
        // covers: [POL-10]
        let all = [
            WitnessRules::BASE,
            WitnessRules {
                slh_dsa: true,
                policy_tree: false,
            },
            WitnessRules {
                slh_dsa: false,
                policy_tree: true,
            },
            WitnessRules {
                slh_dsa: true,
                policy_tree: true,
            },
        ];
        let bits: Vec<u8> = all.iter().map(|r| r.bits()).collect();
        assert_eq!(bits, [0, 1, 2, 3]);
        // `for_genesis` is the rules at height 0, for every network.
        for n in Network::ALL {
            let p = params(n);
            assert_eq!(
                WitnessRules::for_genesis(p.genesis_hash),
                p.witness_rules(0)
            );
        }
    }
}
