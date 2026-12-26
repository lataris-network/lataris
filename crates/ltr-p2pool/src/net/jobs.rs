//! What this node's miner works on, and what becomes of what it finds.
//!
//! [`Jobs`] keeps one [`Job`]: on the best share the node may build on ([`Engine::mine_on`]), with the uncles it can
//! name and the main chain's template. When any of them changes the next one takes its place in one move, and the miner's
//! threads leave the old one with their next look at it. When there is nothing to build on, there is no job, and
//! [`Jobs::why`] says so; everything here goes on by itself when that passes.
//!
//! The main chain is asked on a thread of its own, since a template is waited for up to a minute. Another one asks it
//! something short every few seconds, so that a node that hangs is noticed long before that. It must also be fit to
//! build on ([`Fitness`]): a node that was off comes back with an old block as its best one, and shares on that would be
//! blocks nobody takes.
//!
//! What the miner finds is always handed in, also when the job is stale: the share may still be an uncle, and the block
//! still win. If it is a main block, that goes to the main chain first, on a thread that does nothing else.

use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_primitives::{Block, BlockHash, Network};
use tokio::runtime::Handle as Runtime;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval, sleep};

use super::driver::Handle;
use super::engine::{Engine, Input};
use crate::ShareId;
use crate::job::{Job, Plan, Stock, Why, Work};
use crate::main_chain::{MainChain, MainState, Submitted};
use crate::share::PayoutLock;

/// How often the job is compared with what the node has now: also when the best share stays, there may be a new uncle,
/// or the node may have heard enough of its peers. A miner that found a share waits no longer than this for its next job.
const LOOK: Duration = Duration::from_secs(1);
/// A main chain that failed, or is not fit to build on, is asked again after this.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// A node may have the headers of so many blocks before the blocks themselves, and still be in step.
const HEADERS_AHEAD: u32 = 2;
/// A best block older than so many block times is an old one.
const OLD: u64 = 20;
/// A node whose best block is old, or that lacks blocks, is waited for as long as something moves, and then this long.
/// After that its best block is taken for the chain's last one: if everybody waited, there would never be another.
const PATIENCE: Duration = Duration::from_mins(2);
/// The main chain's node hangs when it has answered no question for so long. That it holds back a template for up to a
/// minute says nothing, so it is asked something short beside that, four times as often.
const SILENCE: Duration = Duration::from_secs(20);
/// A block about which the main chain has decided nothing is handed in again after this, and so many of them at most.
const HAND_IN_AGAIN: Duration = Duration::from_secs(10);
const UNDECIDED: usize = 8;
/// How long the node may take to check a share of its own miner, before the miner hears that it did not.
const CHECKED_IN: Duration = Duration::from_secs(30);

/// Whether the main chain's node is fit to build on.
#[derive(Debug)]
pub struct Fitness {
    /// A main chain without peers and with an old block is as it should be: regtest.
    alone: bool,
    /// An old block's age, seconds.
    old: u64,
    /// The node's heights, and since when they are those.
    moved: Option<(Instant, u32, u32)>,
    /// How long it may say nothing.
    silence: Duration,
}

impl Fitness {
    /// For the main chain of `network`, whose blocks come every `spacing` seconds.
    pub const fn new(network: Network, spacing: u64) -> Self {
        Self {
            alone: matches!(network, Network::Regtest),
            old: spacing.saturating_mul(OLD),
            moved: None,
            silence: SILENCE,
        }
    }

    /// The same, for a node that may say nothing for `silence` instead (tests shorten it).
    #[must_use]
    pub const fn with_silence(mut self, silence: Duration) -> Self {
        self.silence = silence;
        self
    }

    /// The node did not answer: what it says next is news.
    pub const fn lost(&mut self) {
        self.moved = None;
    }

    /// The node says `s` at `now`, the clock being `unix`: may a share be built on its best block?
    pub fn judge(&mut self, s: &MainState, now: Instant, unix: u64) -> Result<(), Why> {
        if !self.alone && s.peers == 0 {
            self.lost();
            return Err(Why::Alone);
        }
        let since = match self.moved {
            Some((t, b, h)) if (b, h) == (s.blocks, s.headers) => t,
            _ => now,
        };
        self.moved = Some((since, s.blocks, s.headers));
        let catching_up = Why::CatchingUp {
            blocks: s.blocks,
            headers: s.headers.max(s.blocks),
        };
        let waited = now.duration_since(since) >= PATIENCE;
        let lacks_blocks = s.headers > s.blocks.saturating_add(HEADERS_AHEAD);
        let age = unix.saturating_sub(s.time);
        if !self.alone && s.first_download {
            return Err(if waited && !lacks_blocks && age > self.old {
                Why::NoBlockForADay(age)
            } else {
                catching_up
            });
        }
        if waited {
            return Ok(());
        }
        if lacks_blocks {
            return Err(catching_up);
        }
        if !self.alone && age > self.old {
            return Err(Why::OldBlock(age));
        }
        Ok(())
    }
}

/// What became of something the miner found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// A share.
    Share {
        /// Its id.
        id: ShareId,
        /// Its height in the share chain.
        height: u64,
        /// Whether this miner's own node took it. If it did not, either the miner computes wrong hashes, or the main
        /// chain could not be asked.
        taken: bool,
    },
    /// The block of a share.
    Block {
        /// Its id.
        id: BlockHash,
        /// Its height.
        height: u32,
        /// The main chain's answer; `None` if it could not be asked. Then it is asked again, and the share's node and its
        /// peers do the same.
        answer: Option<Submitted>,
    },
    /// What the main chain has decided about a block after all, of which a [`News::Block`] said that it had not.
    Decided {
        /// Its id.
        id: BlockHash,
        /// Its height.
        height: u32,
        /// The answer.
        answer: Submitted,
    },
}

/// Whether the main chain need not be given the block again.
const fn is_decided(answer: Option<&Submitted>) -> bool {
    !matches!(
        answer,
        None | Some(Submitted::NoParent | Submitted::NotYet(_))
    )
}

/// The job, for the miner's threads.
struct Slot {
    now: Mutex<Result<Arc<Job>, Why>>,
    changed: Condvar,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Result<Arc<Job>, Why>> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The old one ends with it.
    fn put(&self, next: Result<Arc<Job>, Why>) {
        let mut now = self.lock();
        if let Ok(old) = &*now {
            old.retire();
        }
        *now = next;
        drop(now);
        self.changed.notify_all();
    }
}

/// What is on its way to the main chain or the node: [`Jobs::stop`] waits for it.
#[derive(Default)]
struct OnItsWay {
    count: Mutex<usize>,
    none: Condvar,
}

/// One thing on its way; dropped, it has arrived.
struct Going(Arc<OnItsWay>);

impl Going {
    fn new(all: &Arc<OnItsWay>) -> Self {
        *all.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Self(Arc::clone(all))
    }
}

impl Drop for Going {
    fn drop(&mut self) {
        let mut count = self.0.count.lock().unwrap_or_else(PoisonError::into_inner);
        *count = count.saturating_sub(1);
        self.0.none.notify_all();
    }
}

/// When the main chain's node last answered a short question.
struct Pulse {
    last: Mutex<Instant>,
    silence: Duration,
}

impl Pulse {
    fn new(silence: Duration) -> Self {
        Self {
            last: Mutex::new(Instant::now()),
            silence,
        }
    }

    fn beat(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// An error if it hangs.
    fn check(&self) -> Result<(), Why> {
        let last = *self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.elapsed() < self.silence {
            return Ok(());
        }
        let seconds = self.silence.as_secs();
        Err(Why::NoNode(format!("it has not answered for {seconds} s")))
    }
}

/// The main chain's template, or why there is none to use.
type Supply = Result<Arc<Stock>, Why>;

/// Keeps a miner in work and hands in what it finds.
pub struct Jobs {
    slot: Arc<Slot>,
    node: Handle,
    runtime: Runtime,
    blocks: mpsc::Sender<(Block, u32, Going)>,
    going: Arc<OnItsWay>,
    news: mpsc::Sender<News>,
    /// Dropped, they end the main chain's two threads.
    _asking: [mpsc::Sender<()>; 2],
    maker: AbortHandle,
}

impl Jobs {
    /// Jobs paying `payout` on the best share of `node`, whose main chain is `main`. What becomes of what the miner finds
    /// goes to `news`. Must be called within a Tokio runtime.
    pub fn start(
        node: Handle,
        main: Arc<dyn MainChain>,
        fitness: Fitness,
        payout: PayoutLock,
        news: mpsc::Sender<News>,
    ) -> io::Result<Self> {
        let runtime = Runtime::try_current().map_err(io::Error::other)?;
        let slot = Arc::new(Slot {
            now: Mutex::new(Err(Why::Starting)),
            changed: Condvar::new(),
        });
        let (tell, supply) = watch::channel(Err(Why::Starting));
        let pulse = Arc::new(Pulse::new(fitness.silence));
        let (asking, asked) = mpsc::channel();
        let (chain, heard) = (Arc::clone(&main), Arc::clone(&pulse));
        std::thread::Builder::new()
            .name("p2pool-template".into())
            .spawn(move || watch_main(&*chain, fitness, &heard, &tell, &asked))?;
        let (feeling, felt) = mpsc::channel();
        let (chain, beating) = (Arc::clone(&main), Arc::clone(&pulse));
        std::thread::Builder::new()
            .name("p2pool-pulse".into())
            .spawn(move || feel(&*chain, &beating, &felt))?;
        let (blocks, found) = mpsc::channel();
        let tell = news.clone();
        std::thread::Builder::new()
            .name("p2pool-block".into())
            .spawn(move || hand_in(&*main, &found, &tell))?;
        let maker = runtime
            .spawn(make(node.clone(), supply, pulse, payout, Arc::clone(&slot)))
            .abort_handle();
        Ok(Self {
            slot,
            node,
            runtime,
            blocks,
            going: Arc::default(),
            news,
            _asking: [asking, feeling],
            maker,
        })
    }

    /// The job, waiting up to `wait` for one that is not stale.
    pub fn job(&self, wait: Duration) -> Option<Arc<Job>> {
        let good = |now: &Result<Arc<Job>, Why>| {
            let job = now.as_ref().ok();
            job.filter(|j| !j.is_stale()).cloned()
        };
        let waits = self.slot.lock();
        let (now, _) = (self.slot.changed)
            .wait_timeout_while(waits, wait, |now| good(now).is_none())
            .unwrap_or_else(PoisonError::into_inner);
        good(&now)
    }

    /// What the block of the newest job pays, in units, also after a share was found with it; `None` if there is no job.
    pub fn value(&self) -> Option<u64> {
        let now = self.slot.lock();
        now.as_ref().ok().map(|j| j.data().coinbase_value)
    }

    /// Why there is no job; `None` if there is one.
    pub fn why(&self) -> Option<Why> {
        self.slot.lock().as_ref().err().cloned()
    }

    /// `work` of `job` has this proof-of-work hash (big-endian bytes), at or below the share target. The job ends with
    /// it: the next one builds on this share. Does not wait.
    pub fn found(&self, job: &Job, work: &Work, hash: &[u8; 32]) {
        job.retire();
        let (share, block) = job.solved(work);
        let going = Going::new(&self.going);
        if hash <= job.main_target() {
            // First of all: every other miner on the main chain is a rival for this one.
            let first = (block.clone(), job.main_height(), Going::new(&self.going));
            let _ = self.blocks.send(first);
        }
        let (node, news) = (self.node.clone(), self.news.clone());
        self.runtime.spawn(async move {
            let (id, height) = (share.id(), share.data.height);
            let input = Input::Mined(Box::new(share), Box::new(block));
            node.input(input).await;
            let taken = is_taken(&node, id).await;
            let _ = news.send(News::Share { id, height, taken });
            drop(going);
        });
    }

    /// No more jobs. Waits until what was found is handed in, `wait` at most; whether it was.
    pub fn stop(&self, wait: Duration) -> bool {
        self.maker.abort();
        self.slot.put(Err(Why::Stopped));
        let count = (self.going.count.lock()).unwrap_or_else(PoisonError::into_inner);
        let (count, _) = (self.going.none)
            .wait_timeout_while(count, wait, |n| *n > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *count == 0
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.maker.abort();
        self.slot.put(Err(Why::Stopped));
    }
}

/// Whether the node takes the share `id`, which it was just given.
async fn is_taken(node: &Handle, id: ShareId) -> bool {
    let end = Instant::now() + CHECKED_IN;
    let mut pause = Duration::from_millis(5);
    loop {
        let known = move |e: &mut Engine| {
            let chain = e.chain();
            (chain.contains(&id), chain.is_known_invalid(&id))
        };
        match node.with(known).await {
            Some((true, _)) => return true,
            Some((false, false)) if Instant::now() < end => {}
            _ => return false,
        }
        sleep(pause).await;
        pause = (2 * pause).min(LOOK);
    }
}

/// The thread that hands in blocks: the engine, which does it as well, may be in the middle of other work.
fn hand_in(
    main: &dyn MainChain,
    found: &mpsc::Receiver<(Block, u32, Going)>,
    news: &mpsc::Sender<News>,
) {
    // Blocks about which nothing is decided, the oldest first.
    let mut left: Vec<(Block, u32)> = Vec::new();
    loop {
        let next = if left.is_empty() {
            found.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            found.recv_timeout(HAND_IN_AGAIN)
        };
        match next {
            Ok((block, height, going)) => {
                let (id, answer) = (block.header.hash(), give(main, &block, height));
                let decided = is_decided(answer.as_ref());
                let _ = news.send(News::Block { id, height, answer });
                drop(going);
                if !decided {
                    if left.len() >= UNDECIDED {
                        left.remove(0);
                    }
                    left.push((block, height));
                }
            }
            Err(RecvTimeoutError::Timeout) => left.retain(|(block, height)| {
                let (id, height) = (block.header.hash(), *height);
                match give(main, block, height).filter(|a| is_decided(Some(a))) {
                    Some(answer) => {
                        let _ = news.send(News::Decided { id, height, answer });
                        false
                    }
                    None => true,
                }
            }),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Hand in `block`, and say what became of it; `None` if the main chain cannot be asked.
fn give(main: &dyn MainChain, block: &Block, height: u32) -> Option<Submitted> {
    match main.submit(block).ok()? {
        // The engine was faster. What became of the block is known all the same.
        Submitted::Known => {
            let active = main.active(height, 1).ok()?;
            Some(if active.first() == Some(&block.header.hash()) {
                Submitted::Tip
            } else {
                Submitted::Stored
            })
        }
        answer => Some(answer),
    }
}

/// The thread that feels the main chain's pulse, until `felt` has no other end.
fn feel(main: &dyn MainChain, pulse: &Pulse, felt: &mpsc::Receiver<()>) {
    while matches!(
        felt.recv_timeout(pulse.silence / 4),
        Err(RecvTimeoutError::Timeout)
    ) {
        if main.tip().is_ok() {
            pulse.beat();
        }
    }
}

/// The thread that asks the main chain, until `asked` has no other end.
fn watch_main(
    main: &dyn MainChain,
    mut fitness: Fitness,
    pulse: &Pulse,
    tell: &watch::Sender<Supply>,
    asked: &mpsc::Receiver<()>,
) {
    let mut last: Option<String> = None;
    loop {
        let began = Instant::now();
        let next = next_supply(main, &mut fitness, pulse, last.as_deref());
        let (id, failed) = match &next {
            Ok(stock) => (Some(stock.template().id.clone()), false),
            Err(_) => (None, true),
        };
        // The same template again, after a minute without news, is no news.
        let same = id.is_some() && id == last;
        last = id;
        if !same && tell.send(next).is_err() {
            return;
        }
        let pause = if failed || same && began.elapsed() < ASK_AGAIN {
            ASK_AGAIN
        } else {
            Duration::ZERO
        };
        if !matches!(asked.recv_timeout(pause), Err(RecvTimeoutError::Timeout)) {
            return;
        }
    }
}

/// A template newer than the one `last`, waited for, on a main chain that is fit to build on.
fn next_supply(
    main: &dyn MainChain,
    fitness: &mut Fitness,
    pulse: &Pulse,
    last: Option<&str>,
) -> Supply {
    let mut fit = || {
        let state = main.state().map_err(|e| {
            fitness.lost();
            Why::NoNode(e.0)
        })?;
        // It is back: what it says next counts at once.
        pulse.beat();
        fitness.judge(&state, Instant::now(), unix_now())
    };
    // Whoever is not fit is not asked for a template, which is work for the node.
    if last.is_none() {
        fit()?;
    }
    let template = main.template(last).map_err(|e| Why::NoNode(e.0));
    // It may have waited for a minute, or failed.
    fit()?;
    Ok(Arc::new(Stock::new(template?)))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Makes the jobs.
async fn make(
    node: Handle,
    mut supply: watch::Receiver<Supply>,
    pulse: Arc<Pulse>,
    payout: PayoutLock,
    slot: Arc<Slot>,
) {
    let mut best = node.best();
    let mut look = interval(LOOK);
    look.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Noted before the job is made, so that a change meanwhile makes the next one.
        let _ = best.borrow_and_update();
        let stock = supply.borrow_and_update().clone();
        // Why it gives no work, if it says so itself, comes first.
        let stock = stock.and_then(|s| pulse.check().map(|()| s));
        match next_job(&node, stock, payout, &slot).await {
            Ok(Some(job)) => slot.put(Ok(Arc::new(job))),
            Ok(None) => {}
            Err(why) => {
                let stopped = why == Why::Stopped;
                slot.put(Err(why));
                if stopped {
                    return;
                }
            }
        }
        tokio::select! {
            Ok(()) = best.changed() => {}
            Ok(()) = supply.changed() => {}
            _ = look.tick() => {}
        }
    }
}

/// The job for what the node and the main chain have now; `None` if it is the one that is there.
async fn next_job(
    node: &Handle,
    stock: Supply,
    payout: PayoutLock,
    slot: &Slot,
) -> Result<Option<Job>, Why> {
    let stock = stock?;
    let there = slot.lock().as_ref().ok().cloned();
    let there = there.filter(|j| !j.is_stale() && Arc::ptr_eq(j.stock(), &stock));
    let with = Arc::clone(&stock);
    let plan = move |e: &mut Engine| {
        let parent = e.mine_on().ok_or(Why::Hearing)?;
        let uncles = e.chain().eligible_uncles(&parent);
        if there.is_some_and(|j| (j.data().parent, &j.data().uncles) == (parent, &uncles)) {
            return Ok(None);
        }
        Plan::new(e.chain_mut(), parent, &uncles, &with, payout, unix_now()).map(Some)
    };
    let plan = node.with(plan).await.ok_or(Why::Stopped)??;
    plan.map(|p| Job::new(p, stock)).transpose()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ltr_primitives::BlockHeader;

    use super::*;
    use crate::MainParent;
    use crate::main_chain::{MainError, MainTemplate, MainTip};

    const T: u64 = 2_000_000_000;

    fn state(blocks: u32, headers: u32, age: u64, peers: u32) -> MainState {
        MainState {
            blocks,
            headers,
            time: T - age,
            peers,
            first_download: false,
        }
    }

    #[test]
    fn a_node_that_was_away_is_waited_for_and_a_chain_that_stands_still_is_not() {
        let began = Instant::now();
        let at = |secs| began + Duration::from_secs(secs);
        let mut f = Fitness::new(Network::Devnet, 30);
        // In step, also when a block takes its time or its header comes first.
        assert_eq!(f.judge(&state(100, 100, 5, 3), at(0), T), Ok(()));
        assert_eq!(f.judge(&state(100, 102, 600, 3), at(1), T), Ok(()));
        // It was off for an hour: alone, then with the headers, then with more and more of the blocks.
        f.lost();
        let old = Err(Why::OldBlock(3_600));
        assert_eq!(
            f.judge(&state(100, 100, 3_600, 0), at(10), T),
            Err(Why::Alone)
        );
        assert_eq!(f.judge(&state(100, 100, 3_600, 1), at(500), T), old);
        let behind = |blocks, headers| Err(Why::CatchingUp { blocks, headers });
        assert_eq!(
            f.judge(&state(100, 220, 3_600, 1), at(619), T),
            behind(100, 220)
        );
        assert_eq!(
            f.judge(&state(160, 220, 1_800, 1), at(738), T),
            behind(160, 220)
        );
        assert_eq!(f.judge(&state(220, 220, 5, 1), at(740), T), Ok(()));
        // Nobody found a block for an hour. After a restart its node is waited for two minutes, not for ever.
        f.lost();
        assert_eq!(f.judge(&state(220, 220, 3_600, 1), at(1_000), T), old);
        assert_eq!(f.judge(&state(220, 220, 3_600, 1), at(1_119), T), old);
        assert_eq!(f.judge(&state(220, 220, 3_600, 1), at(1_120), T), Ok(()));
        // The same with headers whose blocks nobody has.
        assert_eq!(
            f.judge(&state(220, 223, 5, 1), at(2_000), T),
            behind(220, 223)
        );
        assert_eq!(f.judge(&state(220, 223, 5, 1), at(2_120), T), Ok(()));
        // What the node says itself holds as long as it says it.
        let first = MainState {
            first_download: true,
            ..state(220, 223, 5, 1)
        };
        assert_eq!(f.judge(&first, at(9_000), T), behind(220, 223));
        // A node that starts again when nobody has found a block for a day says so until there is one, and only a block
        // mined without the pool ends that: the miner is told after two minutes in which nothing came.
        let day = MainState {
            first_download: true,
            ..state(220, 220, 90_000, 1)
        };
        assert_eq!(f.judge(&day, at(20_000), T), behind(220, 220));
        assert_eq!(f.judge(&day, at(20_119), T), behind(220, 220));
        let stuck = Err(Why::NoBlockForADay(90_000));
        assert_eq!(f.judge(&day, at(20_120), T), stuck);
        let said = Why::NoBlockForADay(90_000).to_string();
        assert!(said.contains("25 h") && said.contains("without --p2pool"));
        // Unless there are newer ones that it only lacks.
        let lacking = MainState {
            headers: 223,
            ..day
        };
        assert_eq!(f.judge(&lacking, at(30_000), T), behind(220, 223));
        assert_eq!(f.judge(&lacking, at(30_120), T), behind(220, 223));
        // The first download goes on.
        let more = MainState { blocks: 221, ..day };
        assert_eq!(f.judge(&more, at(20_200), T), behind(221, 221));
    }

    /// A main chain that cannot be reached.
    struct Gone;

    impl MainChain for Gone {
        fn tip(&self) -> Result<MainTip, MainError> {
            Err(MainError("gone".into()))
        }
        fn state(&self) -> Result<MainState, MainError> {
            Err(MainError("gone".into()))
        }
        fn active(&self, _: u32, _: u32) -> Result<Vec<BlockHash>, MainError> {
            Err(MainError("gone".into()))
        }
        fn main_parent(&self, _: &BlockHash) -> Result<Option<MainParent>, MainError> {
            Err(MainError("gone".into()))
        }
        fn headers(&self, _: &BlockHash, _: usize) -> Result<Vec<BlockHeader>, MainError> {
            Err(MainError("gone".into()))
        }
        fn branch(&self, _: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
            Err(MainError("gone".into()))
        }
        fn block(&self, _: &BlockHash) -> Result<Option<Block>, MainError> {
            Err(MainError("gone".into()))
        }
        fn template(&self, _: Option<&str>) -> Result<MainTemplate, MainError> {
            Err(MainError("gone".into()))
        }
        fn submit(&self, _: &Block) -> Result<Submitted, MainError> {
            Err(MainError("gone".into()))
        }
    }

    #[test]
    fn a_node_that_was_not_there_is_waited_for_anew() {
        let mut f = Fitness::new(Network::Devnet, 30);
        let now = Instant::now();
        assert_eq!(f.judge(&state(100, 100, 5, 3), now, T), Ok(()));
        let pulse = Pulse::new(SILENCE);
        // Whether it is asked for the first template or for the next one.
        for last in [None, Some("1")] {
            f.moved = Some((now, 100, 100));
            let gone = next_supply(&Gone, &mut f, &pulse, last).err();
            assert_eq!(gone, Some(Why::NoNode("gone".into())));
            assert!(f.moved.is_none(), "the two minutes would count from before");
        }
    }

    #[test]
    fn on_regtest_a_lone_node_with_an_old_block_will_do() {
        let now = Instant::now();
        let mut f = Fitness::new(Network::Regtest, 600);
        let first = MainState {
            first_download: true,
            ..state(0, 0, T, 0)
        };
        assert_eq!(f.judge(&first, now, T), Ok(()));
        let behind = f.judge(&state(0, 3, 5, 0), now, T);
        assert_eq!(
            behind,
            Err(Why::CatchingUp {
                blocks: 0,
                headers: 3
            })
        );
    }
}
