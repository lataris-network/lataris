//! What one operator can cost in one step, whatever it answers: every method by dice, against a step from every state
//! that a swap with a lock out can be in. The other operator is honest, and is heard in the same step.

use super::table::Side;
use super::watching::pass;
use super::*;
use crate::allowance::OPERATOR;
use crate::clock::Clock;
use crate::course::Lock;
use crate::engine::tests::anything::{ENDLESS, Manner, holds, shows};
use crate::engine::tests::table::WATCHED;
use crate::error::Result;
use crate::eth::contract::CLAIMED_TOPIC;
use crate::eth::rpc::{Block, BlockTag, CallRequest, LogFilter, Receipt};
use crate::eth::{Address, Log};
use crate::record::Role;

/// An operator that answers anything.
struct Anything {
    inner: Arc<FakeSource>,
    manner: Manner,
}

impl Anything {
    fn block_near(&self, n: u64) -> Block {
        let dice = &self.manner.dice;
        let now = self
            .inner
            .with(|s| s.blocks.values().next_back().unwrap().timestamp);
        Block {
            number: n,
            hash: dice.hash(),
            timestamp: dice.near(now),
            base_fee: u128::from(dice.near(1_000_000_000)),
        }
    }

    /// `n` logs with the topics asked for: amounts, memos, times and secrets of any kind.
    fn made_up(&self, f: &LogFilter, n: u64) -> Vec<Log> {
        let dice = &self.manner.dice;
        let topic = |i: usize| {
            f.topics
                .get(i)
                .copied()
                .flatten()
                .unwrap_or_else(|| dice.hash())
        };
        let blk = self.block_near(f.from_block);
        let one = |i| {
            if topic(0) == CLAIMED_TOPIC {
                return claimed_log(f.address, topic(1), dice.hash(), &blk);
            }
            let p = LockParams {
                token: [0; 20],
                amount: u128::from(dice.near(1 << 40)) + i,
                hash_lock: topic(2),
                recipient: topic(3)[12..].try_into().unwrap(),
                refund_to: [7; 20],
                timelock: dice.near(T0),
                memo_hash: crate::eth::contract::memo_hash(&[2; 78]),
            };
            let id = lock_id(31_337, &f.address, &p);
            locked_log(f.address, id, &p, &[2; 78], &blk)
        };
        (0..u128::from(n)).map(one).collect()
    }
}

impl EthSource for Anything {
    fn name(&self) -> &'static str {
        "anything"
    }
    fn chain_id(&self) -> Result<u64> {
        let honest = self.manner.or_fails()?;
        Ok(if honest || self.manner.dice.below(4) > 0 {
            31_337
        } else {
            1
        })
    }
    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        let honest = self.manner.or_fails()?;
        let real = self.inner.block(tag)?;
        if self.manner.steady && tag == BlockTag::Latest {
            let far = |b: Block| Block {
                number: b.number + (1 << 50),
                ..b
            };
            return Ok(real.map(far));
        }
        if honest || self.manner.dice.below(9) == 0 {
            return Ok(real);
        }
        let n = if let BlockTag::Number(n) = tag {
            n
        } else {
            let top = self.inner.with(|s| *s.blocks.keys().next_back().unwrap());
            self.manner.dice.near(top)
        };
        Ok(Some(self.block_near(n)))
    }
    fn code(&self, a: &Address) -> Result<Vec<u8>> {
        if self.manner.or_fails()? || self.manner.dice.below(4) > 0 {
            return self.inner.code(a);
        }
        Ok(vec![1; 9])
    }
    fn logs(&self, f: &LogFilter) -> Result<Vec<Log>> {
        if self.manner.or_fails()? {
            return self.inner.logs(f);
        }
        if self.manner.steady {
            return Ok(vec![]);
        }
        let n = [0, 0, 3, 40, 2_000][usize::try_from(self.manner.dice.below(5)).unwrap()];
        Ok(self.made_up(f, n))
    }
    fn call(
        &self,
        req: &CallRequest,
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        if self.manner.or_fails()? {
            return self.inner.call(req, tag);
        }
        let dice = &self.manner.dice;
        let mut word = [0u8; 32];
        word[31] = u8::try_from(dice.below(4)).unwrap();
        Ok(match dice.below(8) {
            0 => Err("execution reverted".into()),
            1 => Ok(dice.hash().to_vec()),
            2 => Ok(vec![0xff; 10_000]),
            _ => Ok(word.to_vec()),
        })
    }
    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        if self.manner.or_fails()? {
            return self.inner.estimate_gas(req);
        }
        Ok(Ok(self.manner.dice.near(60_000)))
    }
    fn nonce(&self, a: &Address, pending: bool) -> Result<u64> {
        if self.manner.or_fails()? {
            return self.inner.nonce(a, pending);
        }
        Ok(self.manner.dice.near(1))
    }
    fn balance(&self, a: &Address) -> Result<u128> {
        if self.manner.or_fails()? {
            return self.inner.balance(a);
        }
        Ok(u128::from(self.manner.dice.near(1 << 60)) << self.manner.dice.below(60))
    }
    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        if self.manner.or_fails()? {
            return self.inner.receipt(hash);
        }
        let dice = &self.manner.dice;
        Ok((dice.below(3) > 0).then(|| Receipt {
            tx_hash: *hash,
            success: dice.below(2) == 0,
            block_number: dice.near(101),
            block_hash: dice.hash(),
            gas_used: dice.near(60_000),
            logs: Vec::new(),
        }))
    }
    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        if self.manner.or_fails()? {
            return self.inner.send_raw(raw);
        }
        Ok(self.manner.dice.hash())
    }
    fn priority_fee(&self) -> Result<u128> {
        if self.manner.or_fails()? {
            return self.inner.priority_fee();
        }
        Ok(u128::from(self.manner.dice.near(1_000_000_000)) << self.manner.dice.below(60))
    }
}

/// Every state, both sides and directions, before T2 and after T1: no step takes more than its part, and what the
/// honest operator shows is read in it, whichever of the two is asked first.
#[test]
fn no_operator_costs_more_than_its_part() {
    let (mut requests, mut time, mut seed) = (0, 0, 0);
    for direction in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
        for role in [Role::Taker, Role::Maker] {
            let mut s = Side::new(direction, role);
            let honest = [s.o.w.a.clone(), s.o.w.b.clone()].map(|a| a as Arc<dyn EthSource>);
            let claiming = s.claiming();
            for due in [false, true] {
                if due {
                    pass(&s.o.w, s.o.terms.t1);
                }
                s.reads(honest.to_vec());
                for (start, rec) in s.starts(&claiming, due) {
                    for shown in shows() {
                        seed += 1;
                        let clock = s.o.w.clock.clone();
                        let liar = Arc::new(Anything {
                            inner: s.o.w.b.clone(),
                            manner: Manner::new(seed, &clock),
                        });
                        let mut operators = vec![honest[0].clone(), liar.clone() as _];
                        if seed % 2 == 0 {
                            operators.reverse();
                        }
                        s.reads(operators);
                        liar.manner.wakes();
                        let began = clock.now();
                        let after = s.once(&rec, shown);
                        let secs = clock.now() - began;
                        clock.set(began);
                        let what =
                            format!("{seed}: {direction:?} {role:?} {start} {due} {shown:?}");
                        let asked = liar.manner.asked();
                        holds(&what, asked, secs);
                        (requests, time) = (asked.max(requests), secs.max(time));
                        // The taker's claim, which one operator shows, is all that a maker needs to be paid.
                        let paid = role == Role::Maker && matches!(shown.0, Lock::Claimed(_));
                        assert!(
                            !paid || start == WATCHED || after.preimage.is_some(),
                            "{what}: x is not read: {after:?}"
                        );
                    }
                }
            }
        }
    }
    // (The dice do reach what an operator has: else this says nothing.)
    assert!(requests >= OPERATOR.look.requests, "{requests}");
    assert!(time >= OPERATOR.look.time.as_secs(), "{time}");
}

/// The maker has locked its ETH and waits for x, and one of its operators names a height that it made up: that one is
/// searched for no more blocks than there can be, and x is read where it is.
#[test]
fn a_height_that_is_made_up_holds_nothing_up() {
    for (ahead, first) in [
        (1 << 20, true),
        (1 << 50, true),
        (1 << 50, false),
        (u64::MAX, true),
    ] {
        let mut s = Side::new(EvmDirection::SellLtr, Role::Maker);
        let liar = Arc::new(FakeSource::new("high", 31_337, CODE, 100, T0 - 1_200));
        liar.with(|st| {
            let top = *st.blocks.values().next_back().unwrap();
            let number = top.number.saturating_add(ahead);
            st.blocks.insert(number, Block { number, ..top });
            st.slow = Some((s.o.w.clock.clone(), 1));
            st.most = Some(ENDLESS);
        });
        let mut operators: Vec<Arc<dyn EthSource>> = vec![s.o.w.a.clone(), liar];
        if first {
            operators.reverse();
        }
        s.reads(operators);
        let began = s.o.w.clock.now();
        let shown = (Lock::Claimed(crate::course::Depth::Mined), Lock::Open, true);
        let after = s.once(&s.record(), shown);
        assert!(
            after.preimage.is_some() && after.ltr_claim.is_some(),
            "{after:?}"
        );
        holds("a height", 0, s.o.w.clock.now() - began);
    }
}

/// A restore that has much to read reads it in steps, each within what an operator has, and the open swaps have their
/// turn between them. One operator that is too slow for it ends it, and does not hold them up either.
#[test]
fn a_restore_gives_the_open_swaps_their_turn() {
    let w = world();
    let (_, _, id) = restored_seller(&w, &[WEI]);
    w.eth_to(1_100);
    // (Anew in each step.)
    let limited = || [&w.a, &w.b].map(|s| s.with(|st| st.most = Some(ENDLESS)));
    let restore = |window: u64, slow: u64| {
        w.b.with(|st| st.slow = (slow > 0).then(|| (w.clock.clone(), slow)));
        let operators: Vec<Arc<dyn EthSource>> = vec![w.a.clone(), w.b.clone()];
        let q = EthQuorum::new(operators, deployment()).unwrap();
        let (fresh, _) = engine(11, q.with_log_window(window), &w.ltr, "taker", &w.clock);
        let (mut turns, mut longest, mut last) = (0, 0, w.clock.now());
        limited();
        let found = fresh.restore_with(crate::engine::restore::GAP, &mut || {
            limited();
            turns += 1;
            longest = longest.max(w.clock.now() - last);
            last = w.clock.now();
        });
        (found.map(|r| r.restored), turns, longest)
    };
    let (found, once, _) = restore(10_000, 0);
    assert_eq!(found.unwrap(), [id]);
    let (found, turns, _) = restore(1, 0);
    assert_eq!(found.unwrap(), [id], "it goes on where it stopped");
    assert_eq!(turns, once + 2, "1,100 blocks, and 400 requests in a step");
    let (found, turns, longest) = restore(1, 5);
    assert!(found.is_err() && turns >= 29, "{found:?} after {turns}");
    holds("a restore", 0, longest);
}
