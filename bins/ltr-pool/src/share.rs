//! Share validation (docs/POOL.md §6): the jobs one connection was sent, and the checks a
//! `submit` goes through, in order.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use ltr_consensus::pow::{PowError, U256, block_work, hash_to_u256};
use ltr_primitives::{Block, BlockHash};

use crate::job::{EXTRANONCE2_SIZE, JOB_SALT_SIZE, Template};
use crate::protocol::{ErrorCode, Submit};

/// Jobs a connection keeps; older job ids are forgotten ([`Reject::JobNotFound`]), and with them
/// the hashes credited on them.
pub const MAX_JOBS: usize = 16;
/// Shares one connection may have credited on one tip. Vardiff keeps the real number near a share
/// per 10 s and a block comes about every minute; reaching this means the share target is far too
/// easy for the miner. It also bounds the hashes a connection's [`Book`] remembers. A share over
/// it is refused before its RandomX hash is computed: the server answers [`Reject::TooMany`]
/// without counting an error, and counts the share for vardiff, which then makes the target harder
/// at once.
pub const MAX_SHARES_PER_TIP: usize = 1024;

/// One job as sent to one connection.
#[derive(Clone, Debug)]
pub struct Job {
    /// Its id on this connection.
    pub id: String,
    /// Its salt in the coinbase (`coinbase1` ends with it): no two jobs on a connection share
    /// one, so no two share a header.
    pub salt: [u8; JOB_SALT_SIZE],
    /// The template.
    pub template: Arc<Template>,
    /// The share target it is judged at: the connection's target when it was sent, or the
    /// block target if that is easier, so every block is also a share.
    pub share_target: U256,
}

/// Why a share was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Reject {
    /// Unknown job id.
    #[error("job not found")]
    JobNotFound,
    /// The job's parent is no longer the tip.
    #[error("stale: the job's parent is no longer the tip")]
    Stale,
    /// `extranonce2` has the wrong length.
    #[error("extranonce2 must be {EXTRANONCE2_SIZE} bytes")]
    BadExtranonce2,
    /// `time` is outside `min_time ..= max_time`.
    #[error("time out of range ({min} ..= {max})")]
    BadTime {
        /// Earliest allowed.
        min: u64,
        /// Latest allowed.
        max: u64,
    },
    /// Already credited.
    #[error("duplicate share")]
    Duplicate,
    /// Hash above the share target.
    #[error("hash above the share target")]
    LowDifficulty,
    /// [`MAX_SHARES_PER_TIP`] reached.
    #[error("too many shares on this tip")]
    TooMany,
    /// The pool could not compute RandomX now (no engine, no memory for a cache): not the miner's fault.
    #[error("the pool cannot check shares right now")]
    Unavailable,
}

impl Reject {
    /// The protocol error code.
    pub fn code(self) -> ErrorCode {
        match self {
            Self::JobNotFound => ErrorCode::JobNotFound,
            Self::Stale => ErrorCode::Stale,
            Self::BadExtranonce2 => ErrorCode::BadExtranonce2,
            Self::BadTime { .. } => ErrorCode::BadTime,
            Self::Duplicate => ErrorCode::Duplicate,
            Self::LowDifficulty => ErrorCode::LowDifficulty,
            Self::TooMany | Self::Unavailable => ErrorCode::Other,
        }
    }

    /// A short label for metrics.
    pub fn label(self) -> &'static str {
        match self {
            Self::JobNotFound => "job_not_found",
            Self::Stale => "stale",
            Self::BadExtranonce2 => "bad_extranonce2",
            Self::BadTime { .. } => "bad_time",
            Self::Duplicate => "duplicate",
            Self::LowDifficulty => "low_difficulty",
            Self::TooMany => "too_many",
            Self::Unavailable => "unavailable",
        }
    }
}

/// An accepted share.
#[derive(Clone, Debug)]
pub struct Accepted {
    /// The header's id ([HASH-3]); duplicates are found by it, before any RandomX hash.
    pub hash: BlockHash,
    /// Expected hashes per share at the job's share target ([CHAIN-1]'s work formula),
    /// saturated to `u128`: the share's PPLNS weight.
    pub work: u128,
    /// The job's template.
    pub template: Arc<Template>,
    /// The full block, when the hash also meets the block target.
    pub block: Option<Block>,
}

/// `floor(2^256 / (target + 1))` as a `u128` (saturating).
pub fn work_of(target: U256) -> u128 {
    let w = block_work(target);
    if w.bit_len() > 128 {
        u128::MAX
    } else {
        let l = w.as_limbs();
        u128::from(l[0]) | (u128::from(l[1]) << 64)
    }
}

/// A job and the header hashes credited on it.
#[derive(Debug)]
struct Kept {
    job: Job,
    seen: HashSet<BlockHash>,
    /// Sent before the connection's tip last moved: its shares are stale, whatever the tip is
    /// now (it may move back), so its hashes are no longer needed.
    retired: bool,
}

/// The jobs of one connection and the shares it was credited on them.
///
/// Every job has its own salt, so a header belongs to exactly one job, and duplicates are kept
/// per job: a job's hashes are forgotten with the job (after [`MAX_JOBS`] newer ones, or when the
/// tip moves and its shares can only be stale).
#[derive(Debug, Default)]
pub struct Book {
    jobs: VecDeque<Kept>,
    next_id: u64,
    tip: Option<BlockHash>,
    /// Shares credited on the current tip.
    on_tip: usize,
}

impl Book {
    /// Record `template` as a new job judged at `session_target` (or the block target if
    /// easier). Returns the job and whether it is on a new tip (`clean`).
    pub fn add(&mut self, template: Arc<Template>, session_target: U256) -> (Job, bool) {
        let clean = self.tip != Some(template.prev_hash);
        if clean {
            self.tip = Some(template.prev_hash);
            self.on_tip = 0;
            // Shares on jobs of the old tip are refused as stale before the duplicate check:
            // their hashes are no longer needed.
            for k in &mut self.jobs {
                k.retired = true;
                k.seen = HashSet::new();
            }
        }
        let id = format!("{:x}", self.next_id);
        // The id's low 32 bits: unique among the last 2^32 jobs, so among the kept ones.
        let salt = u32::try_from(self.next_id & u64::from(u32::MAX))
            .unwrap_or(0)
            .to_be_bytes();
        self.next_id = self.next_id.wrapping_add(1);
        let job = Job {
            id,
            salt,
            share_target: session_target.max(template.target),
            template,
        };
        if self.jobs.len() >= MAX_JOBS {
            self.jobs.pop_front();
        }
        self.jobs.push_back(Kept {
            job: job.clone(),
            seen: HashSet::new(),
            retired: false,
        });
        (job, clean)
    }

    /// The newest job, if any.
    pub fn latest(&self) -> Option<&Job> {
        self.jobs.back().map(|k| &k.job)
    }

    /// Header hashes remembered for the duplicate check, over every kept job.
    pub fn remembered(&self) -> usize {
        self.jobs.iter().map(|k| k.seen.len()).sum()
    }

    /// Check `s` from the connection with `extranonce1` (docs/POOL.md §6). `tip` is the parent
    /// of the pool's newest template; `now` the pool's clock (Unix seconds).
    pub fn check(
        &mut self,
        s: &Submit,
        extranonce1: &[u8],
        tip: Option<BlockHash>,
        now: u64,
    ) -> Result<Accepted, Reject> {
        // 1. The job.
        let on_tip = self.on_tip;
        let kept = self
            .jobs
            .iter_mut()
            .find(|k| k.job.id == s.job_id)
            .ok_or(Reject::JobNotFound)?;
        let job = &kept.job;
        let t = &job.template;
        // 2. Its parent is still the tip (and was when the connection's newest job was sent).
        if kept.retired || tip != Some(t.prev_hash) {
            return Err(Reject::Stale);
        }
        // 3. extranonce2.
        if s.extranonce2.len() != EXTRANONCE2_SIZE {
            return Err(Reject::BadExtranonce2);
        }
        // 4. time.
        let (min, max) = (t.min_time, t.max_time(now));
        if s.time < min || s.time > max {
            return Err(Reject::BadTime { min, max });
        }
        // 5. The header (with this job's salt) and its id, which costs a microsecond.
        let header = t.header(&job.salt, extranonce1, &s.extranonce2, s.time, s.nonce);
        let hash = header.hash();
        // 6. Not credited before: duplicates are found by the id, before any RandomX hash.
        if kept.seen.contains(&hash) {
            return Err(Reject::Duplicate);
        }
        if on_tip >= MAX_SHARES_PER_TIP {
            return Err(Reject::TooMany);
        }
        // 7. The share target, by the proof-of-work hash under the job's key ([POW-2], [POW-3]): the one
        //    expensive step, last.
        let engine = ltr_consensus::pow::engine().ok_or(Reject::Unavailable)?;
        let pow = engine
            .hash(&t.seed_hash, &header.to_bytes())
            .map_err(|_: PowError| Reject::Unavailable)?;
        let value = hash_to_u256(&pow);
        if value > job.share_target {
            return Err(Reject::LowDifficulty);
        }
        kept.seen.insert(hash);
        // 8. A block?
        let block = (value <= t.target)
            .then(|| {
                t.block(&job.salt, extranonce1, &s.extranonce2, s.time, s.nonce)
                    .ok()
            })
            .flatten();
        let accepted = Accepted {
            hash,
            work: work_of(job.share_target),
            template: Arc::clone(t),
            block,
        };
        self.on_tip = on_tip.saturating_add(1);
        Ok(accepted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ltr_consensus::testkit::TestKey;
    use ltr_primitives::Network;
    use serde_json::json;

    const EN1: [u8; 4] = [9, 9, 9, 9];

    fn template(prev: &str, bits: &str) -> Arc<Template> {
        let v = json!({
            "network": "regtest", "version": 1, "height": 5, "bits": bits,
            "previousblockhash": prev.repeat(32), "mintime": 1000, "curtime": 2000,
            "coinbasevalue": 1_000u64, "fees": 0, "transactions": [], "longpollid": "1:1",
            "seed_hash": "00".repeat(32),
        });
        Arc::new(
            Template::from_gbt(&v, 1, Network::Regtest, &TestKey::new(3).lock(), b"/t/")
                .unwrap_or_else(|e| panic!("{e}")),
        )
    }

    fn submit(job: &Job, en2: [u8; 4], time: u64, nonce: u64) -> Submit {
        Submit {
            job_id: job.id.clone(),
            extranonce2: en2.to_vec(),
            time,
            nonce,
        }
    }

    #[test]
    fn a_share_exactly_at_the_target_is_accepted_and_one_above_is_not() {
        // A hard block target, so the share target decides.
        let t = template("44", "1d00ffff");
        let tip = Some(t.prev_hash);
        let (en2, time, nonce) = (vec![1, 2, 3, 4], 2000, 77);
        // Jobs 0 and 1 have the salts 0 and 1.
        let value = |salt: u32| {
            hash_to_u256(
                t.header(&salt.to_be_bytes(), &EN1, &en2, time, nonce)
                    .hash()
                    .as_hash(),
            )
        };
        let (h0, h1) = (value(0), value(1));
        assert!(h0 > t.target && h1 > t.target, "not a block");

        let mut book = Book::default();
        let (job0, _) = book.add(Arc::clone(&t), h0 - U256::from(1u8));
        let s0 = Submit {
            job_id: job0.id.clone(),
            extranonce2: en2.clone(),
            time,
            nonce,
        };
        assert_eq!(
            book.check(&s0, &EN1, tip, 2000).err(),
            Some(Reject::LowDifficulty)
        );
        let (job1, clean) = book.add(Arc::clone(&t), h1);
        assert!(!clean, "same tip");
        let s1 = Submit {
            job_id: job1.id.clone(),
            ..s0.clone()
        };
        let ok = book
            .check(&s1, &EN1, tip, 2000)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            ok.hash,
            t.header(&job1.salt, &EN1, &en2, time, nonce).hash()
        );
        assert!(ok.block.is_none());
        assert_eq!(ok.work, work_of(h1));
        // The same share again.
        assert_eq!(
            book.check(&s1, &EN1, tip, 2000).err(),
            Some(Reject::Duplicate)
        );
        assert_eq!(book.remembered(), 1);
    }

    // Review finding H4: after a retarget the same template is resent under a new job id. A hash
    // found on one job must not count under another job judged at another target, or a miner
    // files each hash under whichever job credits it most.
    #[test]
    fn a_hash_counts_only_under_the_job_it_was_found_on() {
        let t = template("45", "1d00ffff");
        let tip = Some(t.prev_hash);
        let mut book = Book::default();
        // The job judged at a hard target (work 8), then the same template after a retarget to
        // an easy one (work 1).
        let hard = U256::MAX / U256::from(8u8);
        let (harder, _) = book.add(Arc::clone(&t), hard);
        let (easier, clean) = book.add(Arc::clone(&t), U256::MAX);
        assert!(!clean);
        assert_ne!(harder.salt, easier.salt);
        let value = |job: &Job, n: u64| {
            hash_to_u256(t.header(&job.salt, &EN1, &[7; 4], 2000, n).hash().as_hash())
        };
        // A hash the miner computed on the easy job that would meet the hard target.
        let n = (0..10_000u64)
            .find(|&n| value(&easier, n) <= hard && value(&harder, n) > hard)
            .unwrap_or_else(|| panic!("every hash is the same under both jobs"));
        // Filed under the hard job for eight times the credit: the pool computes that job's own
        // header, which the miner never hashed.
        assert_eq!(
            book.check(&submit(&harder, [7; 4], 2000, n), &EN1, tip, 2000)
                .err(),
            Some(Reject::LowDifficulty)
        );
        // Under the job it was found on it counts once, at that job's work.
        let ok = book
            .check(&submit(&easier, [7; 4], 2000, n), &EN1, tip, 2000)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(ok.work, work_of(U256::MAX));

        // The strategy over many hashes: each hash the miner computed on the easy job is filed
        // under the hard job when it meets the hard target, and under the easy job otherwise
        // (or when the pool refuses it there). With one header space for both jobs that pays
        // 7/8 + 1/8 × 8 = 1.875 units of work per hash; with a header space per job, about 1.1
        // (the pool's own hash of the hard job's header is a lottery worth one unit).
        let tries = 900u64;
        let mut credit = 0u128;
        for n in 20_000..20_000 + tries {
            let filed_hard = (value(&easier, n) <= hard)
                .then(|| {
                    book.check(&submit(&harder, [7; 4], 2000, n), &EN1, tip, 2000)
                        .ok()
                })
                .flatten();
            let got = filed_hard.or_else(|| {
                book.check(&submit(&easier, [7; 4], 2000, n), &EN1, tip, 2000)
                    .ok()
            });
            credit += got.map_or(0, |a| a.work);
        }
        assert!(
            credit < u128::from(tries) * 5 / 4,
            "{credit} units of work credited for {tries} hashes"
        );
    }

    #[test]
    fn remembered_hashes_go_with_their_job_and_the_tip_caps_shares() {
        let t = template("46", "1d00ffff");
        let tip = Some(t.prev_hash);
        let mut book = Book::default();
        let (first, _) = book.add(Arc::clone(&t), U256::MAX);
        for n in 0..10 {
            assert!(
                book.check(&submit(&first, [1; 4], 2000, n), &EN1, tip, 2000)
                    .is_ok()
            );
        }
        assert_eq!(book.remembered(), 10);
        // Newer jobs on the same tip push the first one out, and its hashes with it.
        for _ in 0..MAX_JOBS {
            book.add(Arc::clone(&t), U256::MAX);
        }
        assert_eq!(book.remembered(), 0);
        assert_eq!(
            book.check(&submit(&first, [1; 4], 2000, 0), &EN1, tip, 2000)
                .err(),
            Some(Reject::JobNotFound)
        );
        // At most MAX_SHARES_PER_TIP shares per tip, over every job.
        let job = book.latest().cloned().unwrap_or_else(|| panic!("a job"));
        for n in 10..MAX_SHARES_PER_TIP as u64 {
            assert!(
                book.check(&submit(&job, [2; 4], 2000, n), &EN1, tip, 2000)
                    .is_ok(),
                "share {n}"
            );
        }
        assert_eq!(
            book.check(&submit(&job, [3; 4], 2000, 0), &EN1, tip, 2000)
                .err(),
            Some(Reject::TooMany)
        );
        assert!(book.remembered() <= MAX_SHARES_PER_TIP);
        // A new tip: the old jobs are stale and forget their hashes; the count starts again.
        let next = template("47", "1d00ffff");
        let (fresh, clean) = book.add(Arc::clone(&next), U256::MAX);
        assert!(clean);
        assert_eq!(book.remembered(), 0);
        let new_tip = Some(next.prev_hash);
        assert_eq!(
            book.check(&submit(&job, [3; 4], 2000, 0), &EN1, new_tip, 2000)
                .err(),
            Some(Reject::Stale)
        );
        assert!(
            book.check(&submit(&fresh, [3; 4], 2000, 0), &EN1, new_tip, 2000)
                .is_ok()
        );
        // The tip moving back does not revive the old jobs (their hashes are forgotten).
        let (_, clean) = book.add(Arc::clone(&t), U256::MAX);
        assert!(clean);
        assert_eq!(
            book.check(&submit(&job, [2; 4], 2000, 10), &EN1, tip, 2000)
                .err(),
            Some(Reject::Stale)
        );
    }

    #[test]
    fn checks_run_in_order_and_refuse_bad_shares() {
        let t = template("55", "207fffff");
        let tip = Some(t.prev_hash);
        let mut book = Book::default();
        let (job, clean) = book.add(Arc::clone(&t), U256::MAX);
        assert!(clean);
        assert_eq!(job.share_target, U256::MAX);
        let now = 2000;

        let mut unknown = submit(&job, [0; 4], now, 0);
        unknown.job_id = "zz".into();
        assert_eq!(
            book.check(&unknown, &EN1, tip, now).err(),
            Some(Reject::JobNotFound)
        );
        let mut short = submit(&job, [0; 4], now, 0);
        short.extranonce2.pop();
        assert_eq!(
            book.check(&short, &EN1, tip, now).err(),
            Some(Reject::BadExtranonce2)
        );
        assert!(matches!(
            book.check(&submit(&job, [0; 4], 999, 0), &EN1, tip, now),
            Err(Reject::BadTime { min: 1000, .. })
        ));
        let late = now + crate::job::MAX_TIME_AHEAD + 1;
        assert!(matches!(
            book.check(&submit(&job, [0; 4], late, 0), &EN1, tip, now),
            Err(Reject::BadTime { .. })
        ));

        // On regtest about every other hash is a block: find one.
        let block = (0u64..64)
            .find_map(|n| {
                book.check(&submit(&job, [1; 4], now, n), &EN1, tip, now)
                    .ok()
                    .and_then(|a| a.block)
            })
            .unwrap_or_else(|| panic!("no block in 64 nonces"));
        assert_eq!(
            block.compute_witness_root(),
            Some(block.header.witness_root)
        );
        assert_eq!(block.compute_merkle_root(), Some(block.header.merkle_root));
        let cb = block.txs.first().unwrap_or_else(|| panic!("coinbase"));
        assert_eq!(
            cb.inputs.first().map(|i| i.witness.0.clone()),
            Some(vec![
                b"/t/\x00\x00\x00\x00\x09\x09\x09\x09\x01\x01\x01\x01".to_vec()
            ])
        );

        // A new tip makes the old job stale; its id is still known.
        let next = template("66", "207fffff");
        let (_, clean) = book.add(Arc::clone(&next), U256::MAX);
        assert!(clean);
        assert_eq!(
            book.check(
                &submit(&job, [2; 4], now, 0),
                &EN1,
                Some(next.prev_hash),
                now
            )
            .err(),
            Some(Reject::Stale)
        );
        // The pool's tip moving before this connection heard of it counts too.
        assert_eq!(
            book.check(&submit(&job, [2; 4], now, 0), &EN1, None, now)
                .err(),
            Some(Reject::Stale)
        );
        // Old job ids are forgotten.
        for _ in 0..MAX_JOBS {
            book.add(Arc::clone(&next), U256::MAX);
        }
        assert_eq!(
            book.check(
                &submit(&job, [2; 4], now, 0),
                &EN1,
                Some(next.prev_hash),
                now
            )
            .err(),
            Some(Reject::JobNotFound)
        );
    }

    #[test]
    fn the_share_target_is_never_harder_than_the_block_target() {
        let t = template("77", "207fffff");
        let mut book = Book::default();
        let (job, _) = book.add(Arc::clone(&t), U256::from(1u8));
        assert_eq!(job.share_target, t.target);
        assert_eq!(work_of(U256::MAX), 1);
        assert_eq!(work_of(U256::from(1u8)), u128::MAX);
    }
}
