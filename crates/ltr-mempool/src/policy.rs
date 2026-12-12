//! Relay policy (SPEC §8): configuration and standardness.

use ltr_consensus::{Coin, WitnessRules};
use ltr_primitives::lock::{PolicyError, VERSION_P2HYB, VERSION_P2SLH, VERSION_POLICY_TREE};
use ltr_primitives::{LockKind, MultisigPolicy, OutputLock, Transaction};

use crate::{MempoolError, policy};

/// Maximum weight of a standard transaction ([POL-2]).
pub const MAX_STANDARD_TX_WEIGHT: u64 = 400_000;
/// Smallest standard value of a P2PQH or P2PQMS output ([POL-3]): about 3x the cost of spending
/// a P2PQH output (1,357 vB) at the minimum relay fee rate.
pub const DUST_LIMIT: u64 = 5_000;
/// Smallest standard value of a P2SLH output where it is standard ([POL-3]): about 3x the cost
/// of spending it (8,053 WU, 2,014 vB) at the minimum relay fee rate.
pub const DUST_LIMIT_P2SLH: u64 = 6_000;
/// Smallest standard value of a hybrid output where it is standard ([POL-3]): about 3x the cost
/// of spending it (13,320 WU, 3,330 vB) at the minimum relay fee rate.
pub const DUST_LIMIT_P2HYB: u64 = 10_000;
/// Smallest standard value of a policy-tree output where it is standard ([POL-3]), provisional:
/// at least 3x the cost of a one-key version 1 claim through a path of one hash (about 1,440 vB,
/// measured by `ptree_tests::tree_dust_is_at_least_three_times_a_claim`) at the minimum relay
/// fee rate.
pub const DUST_LIMIT_PTREE: u64 = 6_000;

/// Mempool limits and fees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MempoolConfig {
    /// Minimum relay fee rate in units/vB ([POL-1]).
    pub min_relay_fee_rate: u64,
    /// Maximum total virtual size ([POL-7]).
    pub max_vsize: u64,
    /// Maximum transactions in an ancestor package, itself included ([POL-5]).
    pub max_ancestors: usize,
    /// Maximum descendants of any transaction, itself included ([POL-5]).
    pub max_descendants: usize,
    /// Maximum virtual size of an ancestor package ([POL-5]).
    pub max_package_vsize: u64,
    /// Maximum transactions one replacement may evict ([POL-6]).
    pub max_replacements: usize,
    /// Seconds a transaction may wait before it is dropped ([POL-11]).
    pub expiry_secs: u64,
}

/// Default for [`MempoolConfig::expiry_secs`]: 14 days.
pub const DEFAULT_MEMPOOL_EXPIRY_SECS: u64 = 14 * 24 * 60 * 60;

impl Default for MempoolConfig {
    fn default() -> Self {
        Self {
            min_relay_fee_rate: 1,
            // About 360 MiB of ML-DSA transactions (300,000,000 vB would be over 1 GiB), and
            // still 500 blocks of 200,000 vB.
            max_vsize: 100_000_000,
            max_ancestors: 25,
            max_descendants: 25,
            max_package_vsize: 101_000,
            max_replacements: 100,
            expiry_secs: DEFAULT_MEMPOOL_EXPIRY_SECS,
        }
    }
}

/// Whether `lock` is a P2SLH or hybrid lock with a 32-byte program, and `rules` give those
/// versions their meanings ([LOCK-6], [LOCK-7]): then they are standard ([POL-2]).
fn is_standard_slh_lock(lock: &OutputLock, rules: WitnessRules) -> bool {
    rules.slh_dsa
        && matches!(lock.version, VERSION_P2SLH | VERSION_P2HYB)
        && lock.program.len() == 32
}

/// Whether `lock` is a policy-tree lock with a 32-byte program and `rules` make it a tree
/// ([PT-TREE]): then it is standard ([POL-2]).
fn is_standard_tree_lock(lock: &OutputLock, rules: WitnessRules) -> bool {
    rules.policy_tree && lock.version == VERSION_POLICY_TREE && lock.program.len() == 32
}

/// The [POL-3] dust limit of a standard P2SLH, hybrid or policy-tree output: each kind's own,
/// from the size of its spend.
fn reserved_dust_limit(lock: &OutputLock) -> u64 {
    match lock.version {
        VERSION_P2HYB => DUST_LIMIT_P2HYB,
        VERSION_POLICY_TREE => DUST_LIMIT_PTREE,
        _ => DUST_LIMIT_P2SLH,
    }
}

/// [POL-2] and [POL-3] checks that need only the transaction, where P2SLH and hybrid outputs are
/// not active (main and devnet today): [`check_standard_tx_with`] and [`WitnessRules::BASE`].
pub fn check_standard_tx(tx: &Transaction) -> Result<(), MempoolError> {
    check_standard_tx_with(tx, WitnessRules::BASE)
}

/// [POL-2] and [POL-3] checks that need only the transaction, under the witness rules of the next
/// block: P2SLH and hybrid outputs are standard only where they are active.
pub fn check_standard_tx_with(tx: &Transaction, rules: WitnessRules) -> Result<(), MempoolError> {
    if !(1..=2).contains(&tx.version) {
        return Err(policy(
            "POL-2",
            format!("version {} is not standard", tx.version),
        ));
    }
    let weight = tx.weight();
    if weight > MAX_STANDARD_TX_WEIGHT {
        return Err(policy(
            "POL-2",
            format!("weight {weight} above {MAX_STANDARD_TX_WEIGHT}"),
        ));
    }
    let mut data_outputs = 0;
    for out in &tx.outputs {
        match out.lock.kind() {
            LockKind::DataCarrier(_) => data_outputs += 1,
            LockKind::P2pqh(_) | LockKind::P2pqms(_) => {
                if out.value.units() < DUST_LIMIT {
                    return Err(policy(
                        "POL-3",
                        format!("output of {} units is dust", out.value.units()),
                    ));
                }
            }
            LockKind::Reserved
                if is_standard_slh_lock(&out.lock, rules)
                    || is_standard_tree_lock(&out.lock, rules) =>
            {
                let limit = reserved_dust_limit(&out.lock);
                if out.value.units() < limit {
                    return Err(policy(
                        "POL-3",
                        format!(
                            "output of {} units is dust (version {} needs {limit})",
                            out.value.units(),
                            out.lock.version
                        ),
                    ));
                }
            }
            LockKind::Reserved | LockKind::Malformed => {
                return Err(policy(
                    "POL-2",
                    format!("output version {} is not standard", out.lock.version),
                ));
            }
        }
    }
    if data_outputs > 1 {
        return Err(policy("POL-2", "more than one data-carrier output"));
    }
    Ok(())
}

fn policy_err_dup() -> MempoolError {
    policy(
        "POL-13",
        "spends a multisig policy that lists a key twice (one key would count as two signers)",
    )
}

/// [POL-2]: every input spends a P2PQH or P2PQMS output. [POL-13]: a multisig policy that lists
/// a key twice is refused before any signature is checked. For networks where P2SLH and hybrid outputs are not active:
/// [`check_standard_inputs_with`] and [`WitnessRules::BASE`].
pub fn check_standard_inputs(tx: &Transaction, coins: &[Coin]) -> Result<(), MempoolError> {
    check_standard_inputs_with(tx, coins, WitnessRules::BASE)
}

/// [POL-2]: every input spends a P2PQH or P2PQMS output, or, where they are active, a P2SLH or
/// hybrid output. [POL-13]: a multisig policy that lists a key twice is refused before any
/// signature is checked; consensus forbids it too ([LOCK-3]), through the same parser.
pub fn check_standard_inputs_with(
    tx: &Transaction,
    coins: &[Coin],
    rules: WitnessRules,
) -> Result<(), MempoolError> {
    for (input, coin) in tx.inputs.iter().zip(coins) {
        if let LockKind::P2pqms(_) = coin.output.lock.kind()
            && let Some(policy_bytes) = input.witness.items().first()
            && MultisigPolicy::from_bytes(policy_bytes) == Err(PolicyError::DuplicateKey)
        {
            return Err(policy_err_dup());
        }
    }
    for coin in coins {
        if !matches!(
            coin.output.lock.kind(),
            LockKind::P2pqh(_) | LockKind::P2pqms(_)
        ) && !is_standard_slh_lock(&coin.output.lock, rules)
            && !is_standard_tree_lock(&coin.output.lock, rules)
        {
            return Err(policy(
                "POL-2",
                format!(
                    "spends a non-standard output (version {})",
                    coin.output.lock.version
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod slh_tests {
    //! [POL-2] for P2SLH and hybrid outputs (ADR 0016): standard on regtest, where they are
    //! active, and still non-standard on main and devnet.

    use super::*;
    use crate::Mempool;
    use ltr_chain::{ChainConfig, Chainstate};
    use ltr_consensus::testkit::{
        TestKey, TestSlhKey, build_block, sign_p2hyb, sign_p2pqh, sign_p2slh, spend,
    };
    use ltr_consensus::{ConsensusError, params};
    use ltr_primitives::{Amount, Network, OutPoint, TxOut};

    const NOW: u64 = 4_000_000_000;

    fn out(lock: OutputLock, units: u64) -> TxOut {
        TxOut {
            value: Amount::from_units(units),
            lock,
        }
    }

    fn rule(r: Result<(), MempoolError>) -> &'static str {
        match r {
            Err(MempoolError::Policy { rule, .. }) => rule,
            other => panic!("expected a policy error, got {other:?}"),
        }
    }

    fn coin(output: TxOut) -> Coin {
        Coin {
            output,
            height: 1,
            is_coinbase: false,
        }
    }

    #[test]
    fn a_policy_listing_a_key_twice_is_refused_before_its_signatures() {
        // covers: [POL-13]
        use ltr_crypto::hash::{Tag, tagged_hash};
        let keys: Vec<_> = (1..=3).map(TestKey::new).collect();
        // A spend of an output committing to `m`-of-`policy` (key numbers, encoded by hand so
        // that a key may repeat), with empty signature slots: [POL-13] looks at the policy only.
        let check = |m: u8, policy: &[usize]| {
            let mut bytes = vec![m, u8::try_from(policy.len()).expect("n")];
            for &k in policy {
                bytes.extend_from_slice(keys[k].pk.as_bytes());
            }
            let lock = OutputLock {
                version: 2,
                program: tagged_hash(Tag::P2pqms, &bytes).as_bytes().to_vec(),
            };
            let mut items = vec![bytes];
            items.resize(policy.len() + 1, Vec::new());
            let mut tx = spend(&[OutPoint::new(ltr_primitives::Txid::default(), 0)], vec![]);
            tx.inputs[0].witness = ltr_primitives::Witness(items);
            check_standard_inputs(&tx, &[coin(out(lock, 10_000))])
        };
        assert_eq!(check(2, &[0, 1]), Ok(()));
        assert_eq!(check(2, &[0, 1, 2]), Ok(()));
        assert_eq!(rule(check(2, &[0, 0])), "POL-13");
        assert_eq!(rule(check(2, &[1, 0, 0])), "POL-13");
        assert_eq!(rule(check(2, &[0, 1, 0])), "POL-13");
        // The same parser decides consensus: the duplicate is [LOCK-3] there.
        let mut dup = vec![2, 2];
        dup.extend_from_slice(keys[0].pk.as_bytes());
        dup.extend_from_slice(keys[0].pk.as_bytes());
        assert_eq!(
            MultisigPolicy::from_bytes(&dup),
            Err(PolicyError::DuplicateKey)
        );
    }

    #[test]
    fn slh_outputs_are_standard_only_where_active() {
        // covers: [POL-2] [POL-3]
        let ml = TestKey::new(1);
        let slh = TestSlhKey::new(1);
        let active = params(Network::Regtest).witness_rules(1);
        assert!(active.slh_dsa);
        for n in [Network::Main, Network::Devnet] {
            assert!(!params(n).witness_rules(1).slh_dsa, "{n}");
        }
        for lock in [slh.lock(), slh.hybrid_lock(&ml)] {
            let tx = spend(&[OutPoint::NULL], vec![out(lock.clone(), 10_000)]);
            assert_eq!(check_standard_tx_with(&tx, active), Ok(()));
            assert_eq!(
                rule(check_standard_tx_with(&tx, WitnessRules::BASE)),
                "POL-2"
            );
            assert_eq!(rule(check_standard_tx(&tx)), "POL-2");
            // Dust applies as to every spendable output, with each kind's own limit.
            let dust = spend(&[OutPoint::NULL], vec![out(lock.clone(), DUST_LIMIT - 1)]);
            assert_eq!(rule(check_standard_tx_with(&dust, active)), "POL-3");
            // Spending them.
            let spends = spend(&[OutPoint::NULL], vec![ml.out(10_000)]);
            let coins = [coin(out(lock.clone(), 20_000))];
            assert_eq!(check_standard_inputs_with(&spends, &coins, active), Ok(()));
            assert_eq!(
                rule(check_standard_inputs_with(
                    &spends,
                    &coins,
                    WitnessRules::BASE
                )),
                "POL-2"
            );
            assert_eq!(rule(check_standard_inputs(&spends, &coins)), "POL-2");
            // A program that is not 32 bytes is never standard.
            let odd = OutputLock {
                version: lock.version,
                program: vec![0; 31],
            };
            let tx = spend(&[OutPoint::NULL], vec![out(odd.clone(), 10_000)]);
            assert_eq!(rule(check_standard_tx_with(&tx, active)), "POL-2");
            let coins = [coin(out(odd, 20_000))];
            assert_eq!(
                rule(check_standard_inputs_with(&spends, &coins, active)),
                "POL-2"
            );
        }
        // Other reserved versions stay non-standard even where SLH-DSA is active (version 5 is
        // a policy tree there: `ptree_tests`).
        let v6 = OutputLock {
            version: 6,
            program: vec![0; 32],
        };
        let tx = spend(&[OutPoint::NULL], vec![out(v6, 10_000)]);
        assert_eq!(rule(check_standard_tx_with(&tx, active)), "POL-2");
    }

    #[test]
    fn slh_dust_limits_are_about_three_times_the_spend_cost() {
        // covers: [POL-3]
        let ml = TestKey::new(1);
        let slh = TestSlhKey::new(1);
        let active = params(Network::Regtest).witness_rules(1);
        // vsize of each kind's spending input at 1 unit/vB ([POL-1]), measured on a signed input.
        let g = params(Network::Regtest).genesis_hash;
        let input_vsize = |lock: &OutputLock, sign: &dyn Fn(&mut Transaction, &[TxOut])| {
            // One unsigned input, against two: a signed input of this kind and an unsigned one.
            let one = spend(&[OutPoint::NULL], vec![ml.out(1)]);
            let mut two = spend(&[OutPoint::NULL, OutPoint::NULL], vec![ml.out(1)]);
            sign(&mut two, &[out(lock.clone(), 100_000), out(ml.lock(), 1)]);
            two.weight().div_ceil(4) - one.weight().div_ceil(4)
        };
        let pqh = input_vsize(&ml.lock(), &|tx, spent| sign_p2pqh(tx, 0, &ml, spent, g));
        let slh_v = input_vsize(&slh.lock(), &|tx, spent| sign_p2slh(tx, 0, &slh, spent, g));
        let hyb_v = input_vsize(&slh.hybrid_lock(&ml), &|tx, spent| {
            sign_p2hyb(tx, 0, &ml, &slh, spent, g);
        });
        for (limit, vsize) in [
            (DUST_LIMIT, pqh),
            (DUST_LIMIT_P2SLH, slh_v),
            (DUST_LIMIT_P2HYB, hyb_v),
        ] {
            // At least 2.9x the spend cost at the minimum relay fee rate, and at most 4x.
            assert!(limit * 10 >= vsize * 29, "{limit} for {vsize} vB");
            assert!(limit <= vsize * 4, "{limit} for {vsize} vB");
        }
        for (lock, limit) in [
            (slh.lock(), DUST_LIMIT_P2SLH),
            (slh.hybrid_lock(&ml), DUST_LIMIT_P2HYB),
        ] {
            let at = spend(&[OutPoint::NULL], vec![out(lock.clone(), limit)]);
            assert_eq!(check_standard_tx_with(&at, active), Ok(()));
            let below = spend(&[OutPoint::NULL], vec![out(lock, limit - 1)]);
            assert_eq!(rule(check_standard_tx_with(&below, active)), "POL-3");
        }
        // The P2PQH limit is unchanged.
        let at = spend(&[OutPoint::NULL], vec![ml.out(DUST_LIMIT)]);
        assert_eq!(check_standard_tx_with(&at, active), Ok(()));
    }

    #[test]
    fn regtest_relays_p2slh_and_hybrid_payments_and_spends() {
        // covers: [POL-2] [LOCK-6] [LOCK-7]
        let dir = tempfile::tempdir().expect("tmp");
        let p = params(Network::Regtest);
        let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("open");
        let key = TestKey::new(2);
        let slh = TestSlhKey::new(2);
        let mut tip = p.genesis.clone();
        let mut coinbases = Vec::new();
        let mine = |cs: &mut Chainstate, tip: &mut ltr_primitives::Block, txs: Vec<Transaction>| {
            let height = cs.height() + 1;
            let b = build_block(
                p,
                &tip.header,
                height,
                tip.header.time + 1,
                &key.lock(),
                Amount::ZERO,
                txs,
            );
            cs.process_block(&b, NOW).expect("block");
            *tip = b.clone();
            b
        };
        for _ in 0..101 {
            coinbases.push(mine(&mut cs, &mut tip, vec![]).txs[0].clone());
        }
        let mut pool = Mempool::new(MempoolConfig::default());

        // Pay a P2SLH and a hybrid output from a mature coinbase.
        let cb = &coinbases[0];
        let funding_spent = vec![cb.outputs[0].clone()];
        let total = funding_spent[0].value.units();
        let mut fund = spend(
            &[OutPoint::new(cb.txid(), 0)],
            vec![
                out(slh.lock(), 1_000_000),
                out(slh.hybrid_lock(&key), 1_000_000),
                key.out(total - 2_000_000 - 20_000),
            ],
        );
        sign_p2pqh(&mut fund, 0, &key, &funding_spent, p.genesis_hash);
        pool.accept(fund.clone(), &cs, NOW)
            .expect("paying P2SLH and hybrid");

        // Spend both from the mempool: an SLH-DSA spend and a hybrid spend in one transaction.
        let spent = vec![fund.outputs[0].clone(), fund.outputs[1].clone()];
        let mut both = spend(
            &[OutPoint::new(fund.txid(), 0), OutPoint::new(fund.txid(), 1)],
            vec![key.out(2_000_000 - 30_000)],
        );
        sign_p2slh(&mut both, 0, &slh, &spent, p.genesis_hash);
        sign_p2hyb(&mut both, 1, &key, &slh, &spent, p.genesis_hash);
        // A forged SLH-DSA signature is a consensus failure, not a policy one.
        let mut forged = both.clone();
        forged.inputs[0].witness.0[1][7] ^= 1;
        assert_eq!(
            pool.accept(forged, &cs, NOW).map(|_| ()),
            Err(MempoolError::Consensus(ConsensusError::BadSlhSignature {
                input: 0
            }))
        );
        pool.accept(both.clone(), &cs, NOW)
            .expect("spending P2SLH and hybrid");

        // Both confirm in a block.
        mine(&mut cs, &mut tip, vec![fund, both]);
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod ptree_tests {
    //! [POL-2], [POL-3] and [POL-9] for policy-tree outputs (ADR 0019): standard on regtest,
    //! where [PT-TREE] is active, and still non-standard on main and devnet.

    use super::*;
    use crate::Mempool;
    use ltr_chain::{ChainConfig, Chainstate};
    use ltr_consensus::params;
    use ltr_consensus::testkit::{
        TestKey, build_block, sign_p2pqh, spend, tree_signature, tree_witness,
    };
    use ltr_crypto::TREE_SIGNING_CONTEXT;
    use ltr_crypto::hash::{Hash256, sha256};
    use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
    use ltr_primitives::{Amount, Block, Network, OutPoint, SEQUENCE_FINAL, TxOut};

    const NOW: u64 = 4_000_000_000;
    const X: [u8; 32] = [0x42; 32];

    fn out(lock: OutputLock, units: u64) -> TxOut {
        TxOut {
            value: Amount::from_units(units),
            lock,
        }
    }

    fn rule(r: Result<(), MempoolError>) -> &'static str {
        match r {
            Err(MempoolError::Policy { rule, .. }) => rule,
            other => panic!("expected a policy error, got {other:?}"),
        }
    }

    fn coin(output: TxOut) -> Coin {
        Coin {
            output,
            height: 1,
            is_coinbase: false,
        }
    }

    /// A two-leaf tree: a claim leaf (key 2, hash lock) and a refund leaf (key 3, `absolute`).
    fn tree(absolute: u64) -> (PolicyLeaf, PolicyLeaf, Hash256) {
        let claim = PolicyLeaf::new(1, vec![TestKey::new(2).pk], 0, 0, Some(sha256(&X))).unwrap();
        let refund = PolicyLeaf::new(1, vec![TestKey::new(3).pk], 0, absolute, None).unwrap();
        let root = branch_hash(&claim.hash(), &refund.hash());
        (claim, refund, root)
    }

    #[test]
    fn tree_outputs_are_standard_on_every_network() {
        // covers: [POL-2] [PT-TREE]
        let active = params(Network::Regtest).witness_rules(1);
        assert!(active.policy_tree);
        let (_, _, root) = tree(0);
        let lock = OutputLock::policy_tree(&root);
        let pay = spend(&[OutPoint::NULL], vec![out(lock.clone(), 10_000)]);
        assert_eq!(check_standard_tx_with(&pay, active), Ok(()));
        let coins = [coin(out(lock, 20_000))];
        assert_eq!(check_standard_inputs_with(&pay, &coins, active), Ok(()));
        // Main and the public testnet (devnet) activate the policy tree at genesis too (SPEC §6.1):
        // version 5 with a 32-byte root is standard from block 1, as an output and as an input.
        for n in [Network::Main, Network::Devnet] {
            let rules = params(n).witness_rules(1);
            assert!(rules.policy_tree, "{n}");
            assert_eq!(check_standard_tx_with(&pay, rules), Ok(()), "{n}");
            assert_eq!(
                check_standard_inputs_with(&pay, &coins, rules),
                Ok(()),
                "{n}"
            );
        }
        // The base rules (no activation): version 5 is reserved and non-standard ([LOCK-5]).
        assert_eq!(rule(check_standard_tx(&pay)), "POL-2");
        assert_eq!(
            rule(check_standard_inputs_with(&pay, &coins, WitnessRules::BASE)),
            "POL-2"
        );
        // A program that is not 32 bytes is not a tree ([LOCK-5]): non-standard where active too.
        for len in [0usize, 31, 33] {
            let odd = OutputLock {
                version: VERSION_POLICY_TREE,
                program: vec![7; len],
            };
            let tx = spend(&[OutPoint::NULL], vec![out(odd.clone(), 10_000)]);
            assert_eq!(rule(check_standard_tx_with(&tx, active)), "POL-2", "{len}");
            let coins = [coin(out(odd, 20_000))];
            assert_eq!(
                rule(check_standard_inputs_with(&tx, &coins, active)),
                "POL-2"
            );
        }
    }

    #[test]
    fn tree_dust_is_at_least_three_times_a_claim() {
        // covers: [POL-3] [PT-HASH]
        let active = params(Network::Regtest).witness_rules(1);
        let g = params(Network::Regtest).genesis_hash;
        let (claim, refund, root) = tree(0);
        let lock = OutputLock::policy_tree(&root);
        let at = |units: u64| {
            check_standard_tx_with(
                &spend(&[OutPoint::NULL], vec![out(lock.clone(), units)]),
                active,
            )
        };
        assert_eq!(rule(at(DUST_LIMIT_PTREE - 1)), "POL-3");
        assert_eq!(at(DUST_LIMIT_PTREE), Ok(()));
        // The cheapest spend a swap makes: a one-key version 1 claim through a path of one hash,
        // one input and one P2PQH output, measured on a signed transaction.
        let spent = vec![out(lock, 100_000)];
        let mut tx = spend(&[OutPoint::NULL], vec![TestKey::new(9).out(90_000)]);
        let sig = tree_signature(
            &tx,
            0,
            &TestKey::new(2),
            &claim.hash(),
            &spent,
            g,
            TREE_SIGNING_CONTEXT,
        );
        tx.inputs[0].witness = tree_witness(&claim, &[refund.hash()], Some(&X), vec![sig]);
        assert_eq!(
            ltr_consensus::validation::verify_tx_witnesses_with(&tx, &spent, g, active),
            Ok(())
        );
        let vsize = tx.vsize();
        assert!((1_400..=1_500).contains(&vsize), "{vsize} vB");
        assert!(3 * vsize <= DUST_LIMIT_PTREE, "{vsize} vB");
    }

    #[test]
    fn a_reorg_lowering_mtp_drops_a_refund() {
        // covers: [POL-9] [PT-TIME] [TX-8]
        let dir = tempfile::tempdir().expect("tmp");
        let p = params(Network::Regtest);
        let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).expect("open");
        let key = TestKey::new(1);
        let add = |cs: &mut Chainstate, parent: &Block, dt: u64, txs: Vec<Transaction>| {
            let height = cs.entry(&parent.hash()).expect("known parent").height + 1;
            let b = build_block(
                p,
                &parent.header,
                height,
                parent.header.time + dt,
                &key.lock(),
                Amount::ZERO,
                txs,
            );
            cs.process_block(&b, NOW).expect("block");
            b
        };
        let mut tip = p.genesis.clone();
        let mut coinbases = Vec::new();
        for _ in 0..101 {
            tip = add(&mut cs, &tip, 1, vec![]);
            coinbases.push(tip.txs[0].clone());
        }
        // Fund a tree whose refund leaf opens at T, 50 s after the tip's median time past.
        let t = cs.median_time_past(&cs.tip().hash) + 50;
        let (claim, refund, root) = tree(t);
        let cb = &coinbases[0];
        let cb_spent = vec![cb.outputs[0].clone()];
        let mut fund = spend(
            &[OutPoint::new(cb.txid(), 0)],
            vec![
                out(OutputLock::policy_tree(&root), 1_000_000),
                key.out(cb_spent[0].value.units() - 1_000_000 - 20_000),
            ],
        );
        sign_p2pqh(&mut fund, 0, &key, &cb_spent, p.genesis_hash);
        let funded = add(&mut cs, &tip, 1, vec![fund.clone()]);
        // The active chain moves 100 s a block: after 11 blocks its median time past is past T.
        let mut main = funded.clone();
        for _ in 0..11 {
            main = add(&mut cs, &main, 100, vec![]);
        }
        assert!(cs.median_time_past(&cs.tip().hash) > t);
        let spent = vec![fund.outputs[0].clone()];
        let mut refund_tx = spend(
            &[OutPoint::new(fund.txid(), 0)],
            vec![key.out(1_000_000 - 20_000)],
        );
        refund_tx.lock_time = t;
        refund_tx.inputs[0].sequence = SEQUENCE_FINAL - 1;
        let sig = tree_signature(
            &refund_tx,
            0,
            &TestKey::new(3),
            &refund.hash(),
            &spent,
            p.genesis_hash,
            TREE_SIGNING_CONTEXT,
        );
        refund_tx.inputs[0].witness = tree_witness(&refund, &[claim.hash()], None, vec![sig]);
        let mut pool = Mempool::new(MempoolConfig::default());
        pool.accept(refund_tx.clone(), &cs, NOW)
            .expect("the refund, once the median time past exceeds T");
        // A longer branch from the funding block whose blocks are 1 s apart wins: its median
        // time past stays below T, so the refund is not final any more and leaves the mempool.
        let mut side = funded;
        for _ in 0..12 {
            side = add(&mut cs, &side, 1, vec![]);
        }
        assert_eq!(cs.tip().hash, side.hash(), "the longer branch is active");
        assert!(cs.median_time_past(&cs.tip().hash) <= t);
        let kept = pool.resubmit_after_reorg(Vec::new(), &cs, NOW);
        assert_eq!(kept.kept, 0);
        assert!(pool.get(&refund_tx.txid()).is_none());
        assert!(matches!(
            pool.accept(refund_tx, &cs, NOW),
            Err(MempoolError::Consensus(
                ltr_consensus::ConsensusError::NonFinal(_)
            ))
        ));
    }
}
