//! The share network's engine: which shares to ask for, check, keep and pass on, and which peers to have (§7, §8). It
//! does no I/O and has no clock: a driver ([`super::driver`]) hands it what happened ([`Input`]) with the time, and does
//! what it answers ([`Output`]). So a test runs a whole network of them in one thread with a clock of its own.
//!
//! A share goes through §7.1's steps in this order, one share a call:
//! 1. **Check** (steps 1 to 6). One that needs a share, a main parent or time it does not have yet is *parked*: at most
//!    [`MAX_PARKED`] in all and [`MAX_PARKED_PER_PEER`] from one peer, each at most [`PARKED_FOR`].
//! 2. **Budget** (§7.2) and **proof of work** (step 7). Out of budget: a share of an answer waits where it is for
//!    [`ASK_AGAIN`], a pushed one is dropped and asked for after that; no score either way.
//! 3. A share that is a main block is *held* until its whole block is here (§7.3). Until then it has no weight, no
//!    child of it is accepted, and it is passed on to nobody. The block then goes to the main chain too, whose answer
//!    changes nothing for the share: it depends on the node's own tip.
//! 4. **Store**, then pass on what the arrival policy of §5.7 lets through.
//!
//! What is missing is fetched with one message, `getshares`: a peer that has shown a share this node lacks is asked for
//! the chain that ends there, from the last share both have.

mod branches;
mod joining;
mod named;
mod own_clock;
mod own_shares;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_consensus::pow::{PowHasher, hash_meets_target, target_from_compact};
use ltr_crypto::sha256;
use ltr_p2p::addrman::{self, AddrMan, Source};
use ltr_p2p::banlist::{BanList, ban_key};
use ltr_p2p::evict;
use ltr_p2p::powbudget::{PowBudget, PowLimits, REFERENCE_EXTRA};
use ltr_p2p::util::{BoundedSet, PeerId, Rng, TokenBucket};
use ltr_p2p::wire::{MAX_ADDRS, TimedAddr, Version};
use ltr_primitives::{Block, BlockHash, BlockHeader, Network};

use self::branches::{Fetch, ParentBlock};
use self::joining::{Apart, Candidate, InboundTurns, MainLine, Rested};
use self::named::Named;
use self::own_clock::TheirClock;
pub use self::own_clock::{ClockOff, SMALL as CLOCK_SMALL};
use self::own_shares::Found;
pub use self::own_shares::OwnShares;
use super::conn::Room;
use super::message::{MAX_ANSWER, Message, PROTOCOL, RawBlock, largest_payload};
use super::side::SideHeaders;
use crate::ShareId;
use crate::chain::join::Hashes;
use crate::chain::{
    BlockFault, Checked, Figures, Invalid, MainParent, MainView, Proved, Rejection, ShareChain,
    Wait, is_whole,
};
use crate::fork::{self, Past};
use crate::main_chain::{MainTip, Submitted, commits_to_a_share};
use crate::params::ChainParams;
use crate::share::{PayoutLock, Share};

/// The most shares that wait for something (§7.1, step 3).
pub const MAX_PARKED: usize = 64;
/// The most of them from one peer: four peers fill the pool, not one.
pub const MAX_PARKED_PER_PEER: usize = 16;
/// How long a share waits, parked or held.
pub const PARKED_FOR: Duration = Duration::from_mins(20);
/// How long a share waits when the budget is empty (§7.2).
pub const ASK_AGAIN: Duration = Duration::from_secs(2);
/// When no inbound peer could be given a hash, they are looked at again after this.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// The score that disconnects a peer and discourages its address ([P2P-10]).
pub const BAN_SCORE: u32 = 100;
/// How long.
pub const DISCOURAGE_SECS: u64 = 24 * 60 * 60;
/// A peer that is asked for shares must send something this often.
pub const ANSWER_STALL: Duration = Duration::from_secs(30);
/// An answer that takes longer no longer keeps this node from asking another peer for a long chain as well.
const LONG_ANSWER: Duration = Duration::from_secs(30);
/// The same share is asked for from a second peer after this.
const ASK_ELSEWHERE: Duration = Duration::from_secs(10);
/// A peer that has sent nothing of its answer for this long no longer keeps this node from asking another one. It may
/// still answer: it is cut only after [`ANSWER_STALL`].
const QUIET: Duration = Duration::from_secs(3);
/// Further behind than this many shares is a long chain, fetched from one peer at a time.
const FAR: u64 = 100;
/// A share older than this is history: it is given to whoever asks, and not pushed.
const NEW_SHARE: Duration = Duration::from_mins(2);
/// Requests in a row that brought nothing before a peer is given up.
const MAX_USELESS: u32 = 3;
/// How long the version exchange may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// A ping is sent this often, and its answer must come within [`PONG_TIMEOUT`].
const PING_EVERY: Duration = Duration::from_secs(60);
const PONG_TIMEOUT: Duration = Duration::from_secs(120);
/// A held share's block is asked for again, and an undecided block handed in again, this often.
const BLOCK_RETRY: Duration = Duration::from_secs(10);
/// An unknown main parent is looked up again this often while a share waits for it.
const MAIN_RETRY: Duration = Duration::from_secs(5);
/// §7.3: a main block that carries a share commitment is counted if its share has not come in this time.
const SHARE_OF_BLOCK: Duration = Duration::from_secs(60);
/// The longest wait before an address is dialled again ([P2P-9]).
const MAX_REDIAL_WAIT: Duration = Duration::from_secs(60);
/// What is queued to a peer before the next share of an answer is added.
const SEND_AHEAD: usize = 256 << 10;
/// A host that waits for an answer is given a small message of it at least this often, whatever the others ask for: a round
/// of blocks takes longer than [`ANSWER_STALL`] if sixty hosts want one.
const SOON: Duration = Duration::from_secs(10);
/// What may be queued to a peer in all, above the largest message. Past it the peer is cut: it does not read.
const SEND_LIMIT: usize = 4 << 20;
/// The same for all peers together, and the one with the most queued is cut. A block of the largest size may be on its
/// way to every peer at once.
const SEND_LIMIT_ALL: usize = 96 << 20;
/// How many of a peer's questions for a block wait.
const ASKED_BLOCKS: usize = 8;
/// How many pushed shares of one inbound peer wait for a hash.
const WAITING_PUSHES: usize = 16;
/// Hashes a host earns with each share it brings whose proof of work holds, and the most it can have.
const EARNED: u32 = 4;
const MOST_EARNED: u32 = 20;
/// How long it can use them.
const EARNED_FOR: Duration = Duration::from_hours(24);
/// How long a group that sent a forged share stands behind the others.
const BEHIND_FOR: Duration = Duration::from_mins(10);
/// Hosts, and groups, remembered for that.
const KEPT_TURNS: usize = 4_096;
/// Whole blocks kept for `getfullblock`; older ones come from the main chain.
const KEPT_BLOCKS: usize = 8;
/// Main parents of inbound peers' shares looked up at the same time.
const INBOUND_LOOKUPS: usize = 8;
/// Main parents remembered.
const KEPT_MAIN: usize = 8_192;
/// Shares remembered as known to a peer.
const KEPT_KNOWN: usize = 2_048;
/// What this node sends a second in answers to all peers together, unless told otherwise ([`Config::upload`]).
pub const UPLOAD: u64 = 1 << 20;
/// So many seconds' worth of it may be sent at once.
const UPLOAD_BURST: u64 = 16;

/// The budgets of §7.2 for a desktop with `cores` cores.
pub fn desktop_budgets(cores: usize) -> PowLimits {
    let cores = u64::try_from(cores.max(1)).unwrap_or(1);
    PowLimits {
        sync_rate: 20,
        sync_burst: 4_400,
        inbound_rate: 1,
        inbound_burst: 20,
        global_rate: (60 * cores).max(200),
        global_burst: 8_800,
        global_inbound_rate: 4,
        global_inbound_burst: 100,
        tip_rate: 2,
        tip_burst: 20,
    }
}

/// The budgets of §7.2 for a phone, which accepts no inbound peers.
pub fn phone_budgets() -> PowLimits {
    PowLimits {
        global_rate: 15,
        ..desktop_budgets(1)
    }
}

/// How a node takes part.
#[derive(Clone, Debug)]
pub struct Config {
    /// The share chain.
    pub chain: ChainParams,
    /// The main chain's network.
    pub network: Network,

    /// How many peers to connect to (§8.3: 8, a phone 4), each in another address group.
    pub outbound: usize,
    /// How many peers may connect to it (§8.3: at most 64, none on phones and laptops).
    pub inbound: usize,
    /// The port it accepts peers on, told to them; 0: none. A node with a listener tells that one's.
    pub listen_port: u16,
    /// What it calls itself.
    pub user_agent: String,
    /// The budgets of §7.2.
    pub budgets: PowLimits,
    /// After joining a share chain, how many groups of outbound peers it hears from before it mines (§5.5: 3).
    pub hear: usize,
    /// How many bytes a second it sends in answers, to all peers together. What is new goes out at once, and counts.
    pub upload: u64,
}

/// The time, as the driver says.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// For waits and rates.
    pub at: Instant,
    /// Unix seconds, the node's adjusted clock.
    pub unix: u64,
}

/// What happened.
#[derive(Debug)]
pub enum Input {
    /// A connection is set up ([`super::conn`]); the version exchange comes next.
    Connected {
        /// Its number, never used twice.
        peer: PeerId,
        /// The peer's address.
        addr: SocketAddr,
        /// Whether the peer opened it.
        inbound: bool,
    },
    /// A dial ([`Output::Dial`]) failed.
    DialFailed(SocketAddr),
    /// A message arrived.
    Message(PeerId, Message, Option<Room>),
    /// The peer sent something no honest peer sends.
    Malformed(PeerId),
    /// The connection ended.
    Closed(PeerId),
    /// This much of what was sent to the peer has left.
    Sent(PeerId, usize),
    /// The answer to [`Output::FindMain`]: `None` if the main chain does not have it, or cannot be asked now.
    Main(BlockHash, Option<MainParent>),
    /// The answer to [`Output::PlaceBranch`], by the same id ([`crate::main_chain::MainChain::branch`]).
    Placed(BlockHash, Option<Vec<MainParent>>),
    /// The answer to [`Output::ReadHeaders`], for the same peer and header; empty if it is not there, `None` if the main
    /// chain cannot be asked now.
    Headers(PeerId, BlockHash, Option<Vec<BlockHeader>>),
    /// The main chain's best block.
    Tip(MainTip),
    /// The answer to [`Output::ReadActive`], from the same height; empty if there is none now.
    Active(u32, Vec<BlockHash>),
    /// The answer to [`Output::FindBlock`].
    Block(BlockHash, Option<Arc<Block>>),
    /// The answer to [`Output::Submit`]; `None` if the main chain cannot be asked now.
    Submitted(BlockHash, Option<Submitted>),
    /// This node's own miner found a share.
    Mined(Box<Share>, Box<Block>),
    /// Time passed, or there is more to do ([`Engine::busy`]).
    Tick,
}

/// What the driver does.
#[derive(Debug)]
pub enum Output {
    /// Connect to this address.
    Dial(SocketAddr),
    /// Send a message.
    Send(PeerId, Message),
    /// Close a connection; nothing more is said about it.
    Disconnect(PeerId, &'static str),
    /// Look up a main parent.
    FindMain(BlockHash),
    /// Find out where these headers, the last of which is the named one, meet the main chain.
    PlaceBranch(BlockHash, Vec<BlockHeader>),
    /// Read the header named and its nearest ancestors, so many in all, for this peer.
    ReadHeaders(PeerId, BlockHash, u8),
    /// Read the ids of the main chain's blocks from this height up, so many at most.
    ReadActive(u32, u32),
    /// Look up a whole block.
    FindBlock(BlockHash),
    /// Hand a share's block to the main chain (§7.3).
    Submit(BlockHash, RawBlock),
    /// There is a new best share: miners go on from [`Engine::mine_on`].
    Best(ShareId),
}

/// What the engine has counted since it began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Shares stored.
    pub accepted: u64,
    /// Shares found invalid, by whatever rule.
    pub invalid: u64,
    /// Of those, by a failed proof of work.
    pub bad_work: u64,
    /// What checking outbound peers' shares cost, in the budgets' unit, a hash of the fast path: 1 for a share, and
    /// [`REFERENCE_EXTRA`] more for one whose proof of work fails and is confirmed by the reference path.
    pub hashes_outbound: u64,
    /// The same for inbound peers.
    pub hashes_inbound: u64,
    /// Shares too far back to be checked with what is kept. Many of them, from several peers, mean that the peers follow
    /// a chain that parts from this one below that (§5.5).
    pub too_old: u64,
    /// Times a share found the budget empty.
    pub deferred: u64,
    /// Pushed shares dropped unread because their sender pushes too many.
    pub flooded: u64,
    /// Parked shares dropped for want of room.
    pub crowded_out: u64,
    /// Blocks of shares that this node's main chain refused for good: it follows another chain than their finders, or
    /// their transactions break a rule that only the main chain can check (§7.3).
    pub refused_blocks: u64,
    /// §7.3's warning: main blocks with a share commitment whose share did not come within 60 seconds.
    pub blocks_without_share: u64,
    /// Peers whose score reached [`BAN_SCORE`].
    pub discouraged: u64,
    /// Times this node joined a share chain, or went over to another one (§5.5).
    pub joined: u64,
    /// What checking such chains cost, in the budgets' unit. They have no budget: before any hash a chain must claim
    /// more than this node's own is worth.
    pub hashes_joining: u64,
}

/// Who sent a share. It outlives the connection: the budget and the score are the address's.
#[derive(Clone, Debug)]
struct Origin {
    peer: PeerId,
    ip: IpAddr,
    group: Vec<u8>,
    inbound: bool,
}

/// Which inbound group is given a hash next.
#[derive(Debug, Default)]
struct Turn {
    /// Counts up with every hash given to any of them.
    served: u64,
    /// When it last sent a share whose proof of work fails.
    forged: Option<Instant>,
}

/// A share on its way through the checks.
#[derive(Debug)]
struct Item {
    id: ShareId,
    share: Box<Share>,
    block: Option<RawBlock>,
    /// `None`: this node's own.
    from: Option<Origin>,
    room: Option<Room>,
}

/// These shares wait for something that may come behind them: they give their places in the receive budget back, and so
/// keep no block. It is asked for again when its share counts.
fn set_aside(answer: &mut VecDeque<Item>) {
    for i in answer {
        (i.room, i.block) = (None, None);
    }
}

/// What a parked share waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    Share(ShareId),
    Main(BlockHash),
    Time(u64),
}

#[derive(Debug)]
struct Parked {
    id: ShareId,
    item: Item,
    need: Need,
    since: Instant,
}

/// A share that is a main block, without weight until its block is here (§7.3).
#[derive(Debug)]
struct Held {
    proved: Box<Proved>,
    from: Option<Origin>,
    /// Peers that have the share, and those already asked for the block.
    has: Vec<PeerId>,
    asked: Vec<PeerId>,
    /// This node's own main chain is looking for it.
    looking: bool,
    since: Instant,
    /// When to ask again.
    next: Instant,
}

/// A block on its way to the main chain: a share's, or an ancestor that the main chain lacks.
#[derive(Debug)]
struct HandIn {
    id: BlockHash,
    prev: BlockHash,
    block: RawBlock,
    share: ShareId,
    /// How far below the share's own block it is.
    depth: u8,
    since: Instant,
    /// When to hand it in again; `None` while the main chain is deciding.
    next: Option<Instant>,
}

/// What an answer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// This node's own chain.
    Own,
    /// Another one, loaded beside it ([`joining`]).
    Candidate,
    /// Nothing any more: the rest of it is dropped as it comes.
    Left,
}

/// One `getshares` this node waits for.
#[derive(Debug)]
struct Request {
    kind: Kind,
    stop: ShareId,
    /// The first share of the answer: on this node's chain its parent is known.
    first: Option<ShareId>,
    since: Instant,
    /// When its answer last moved.
    last: Instant,
    /// The announced shares still to come; `None` before the announcement.
    left: Option<VecDeque<ShareId>>,
    /// All it announced.
    named: BTreeSet<ShareId>,
    /// The answer was as long as allowed: there is more.
    more: bool,
    /// Something in it was new.
    useful: bool,
}

impl Request {
    fn new(kind: Kind, stop: ShareId, now: Instant) -> Self {
        Self {
            kind,
            stop,
            first: None,
            since: now,
            last: now,
            left: None,
            named: BTreeSet::new(),
            more: false,
            useful: false,
        }
    }
}

struct Peer {
    addr: SocketAddr,
    group: Vec<u8>,
    inbound: bool,
    connected: Instant,
    nonce: u64,
    version: Option<Version>,
    /// Its time, if nothing has made that worthless since.
    clock: Option<TheirClock>,
    ready: bool,
    score: u32,
    last_ping: Instant,
    ping: Option<u64>,
    min_ping: Option<Duration>,
    /// Shares both sides know the peer has.
    known: BoundedSet<ShareId>,
    /// The highest share it is known to have.
    height: u64,
    /// Shares it has shown and this node lacks, the newest last, and the newest it ever showed.
    wants: VecDeque<ShareId>,
    shown: Option<ShareId>,
    request: Option<Request>,
    apart: Apart,
    ask_after: Instant,
    useless: u32,
    /// Shares it pushed, and shares of its answer, still to be checked.
    pushed: VecDeque<Item>,
    answer: VecDeque<Item>,
    /// What the answer's first share waits for, and with it all that come after it; or until when, for the budget.
    needs: Option<Need>,
    answer_after: Instant,
    push_bucket: TokenBucket,
    message_bucket: TokenBucket,
    addr_bucket: TokenBucket,
    serve_bucket: TokenBucket,
    /// The `last` of each `getmainhdrs` it has not answered yet.
    header_questions: VecDeque<BlockHash>,
    serving: VecDeque<ShareId>,
    asked_for: Option<(Vec<ShareId>, ShareId)>,
    asked_blocks: VecDeque<BlockHash>,
    asked_headers: VecDeque<(BlockHash, u8)>,
    /// Bytes given to it in answers: the turn among the connections of one host.
    given: u64,
    gave_addrs: bool,
    unsent: usize,
    last_share: Option<Instant>,
    last_best: Option<Instant>,
}

impl Peer {
    fn wants_pushes(&self) -> bool {
        self.ready && self.version.as_ref().is_some_and(|v| v.relay)
    }
}

/// The main parents looked up so far.
#[derive(Default)]
struct KnownMain {
    parents: HashMap<BlockHash, MainParent>,
    order: VecDeque<BlockHash>,
}

impl MainView for KnownMain {
    fn main_parent(&self, id: &BlockHash) -> Option<MainParent> {
        self.parents.get(id).copied()
    }
}

/// What a node keeps between runs besides its shares.
pub struct Memory {
    /// Addresses ([P2P-9]).
    pub addresses: AddrMan,
    /// Discouraged addresses ([P2P-10]).
    pub bans: BanList,
    /// Two peers of the last run, dialled first ([P2P-15]).
    pub anchors: Vec<SocketAddr>,
    /// What its share chain was worth, and how far it followed the main chain (§5.5).
    pub past: Past,
    /// Main headers that peers gave (§8.2).
    pub side: SideHeaders,
}

/// A share-chain node without its sockets.
pub struct Engine {
    config: Config,
    chain: ShareChain,
    pow: Arc<dyn PowHasher>,
    /// The keys it was last told to keep.
    pinned: Vec<BlockHash>,
    rng: Rng,
    secret: [u8; 32],
    now: Clock,
    out: Vec<Output>,
    peers: BTreeMap<PeerId, Peer>,
    turn: PeerId,
    dialing: BTreeMap<SocketAddr, u64>,
    named: Vec<Named>,
    memory: Memory,
    budget: PowBudget,
    /// Bytes that may be sent in answers now.
    upload: TokenBucket,
    /// Bytes given in answers to each host ([`ban_key`]), and what the host served last had had then: one that comes
    /// new, or comes back, begins there, neither before the others nor behind them.
    given: HashMap<IpAddr, u64>,
    given_floor: u64,
    /// When each host was given something last.
    given_at: HashMap<IpAddr, Instant>,
    /// Hashes that inbound hosts ([`ban_key`]) have earned with valid shares, and until when.
    earned: HashMap<IpAddr, (u32, Instant)>,
    turns: HashMap<Vec<u8>, Turn>,
    served: u64,
    /// When to look again whether an inbound peer's share may be next.
    inbound_next: Instant,
    inbound_first: bool,
    slow: bool,
    woken: VecDeque<Item>,
    parked: Vec<Parked>,
    held: Vec<Held>,
    handing_in: Vec<HandIn>,
    /// Blocks handed in before: a miner's own comes again with its share.
    handed_in: BoundedSet<BlockHash>,
    /// Blocks of this node's miner whose main parent is not looked up yet: it tells whether they are blocks at all.
    mined: Vec<Block>,
    /// What this node's miner found lately.
    own: VecDeque<Found>,
    main: KnownMain,
    /// Lookups under way (`None`) or to be repeated at a time.
    lookups: BTreeMap<BlockHash, Option<Instant>>,
    /// Main blocks the main chain does not have, looked for among the peers.
    fetches: BTreeMap<BlockHash, Fetch>,
    /// The peer for which an [`Output::ReadHeaders`] is under way.
    reading_headers: Option<PeerId>,
    parent_blocks: Vec<ParentBlock>,
    /// The parents of the main blocks given to peers.
    next_parents: BoundedSet<BlockHash>,
    tip: Option<MainTip>,
    main_line: MainLine,
    candidate: Option<Candidate>,
    rested: Vec<Rested>,
    /// The proofs of work of chains that were loaded and not taken.
    hashes: Hashes,
    /// No inbound peer's chain is loaded before this.
    inbound_turns: InboundTurns,
    /// Since when it hears its peers before it mines, and the groups heard so far.
    ask_first: Option<Instant>,
    heard: BTreeSet<Vec<u8>>,
    blocks: VecDeque<(ShareId, RawBlock)>,
    /// The block that is read from the main chain for a peer, a share's or one that is not (§7.3): one at a time, so that
    /// each counts before the next is chosen, and since a block read into its parts takes much memory.
    giving_block: Option<(BlockHash, PeerId)>,
    /// Main blocks seen, and until when a marked one's share may come.
    watched: VecDeque<(BlockHash, Option<Instant>)>,
    last_heard: Instant,
    next_sweep: Instant,
    /// The best share came out of an answer: peers hear of it once there is nothing more to check.
    tell_best: bool,
    /// Bytes queued to all peers.
    unsent: usize,
    /// The largest message.
    largest: usize,
    stats: Stats,
}

impl Engine {
    /// A node that keeps `chain` and checks proofs of work with `pow`. `rng` makes its random choices: one from the
    /// operating system ([`Rng::new`]) outside tests, since peers must not foresee them.
    pub fn new(
        config: Config,
        chain: ShareChain,
        pow: Arc<dyn PowHasher>,
        memory: Memory,
        mut rng: Rng,
        now: Clock,
    ) -> Self {
        let budget = PowBudget::new(config.budgets, now.at);
        let upload = TokenBucket::new(
            config.upload.saturating_mul(1_000),
            config.upload.saturating_mul(UPLOAD_BURST),
            now.at,
        );
        let mut secret = [0u8; 32];
        for chunk in secret.as_chunks_mut::<8>().0 {
            *chunk = rng.next_u64().to_le_bytes();
        }
        let main_line = MainLine::new(fork::main_window(&config.chain, config.network));
        let hashes = Hashes::new(&config.chain);
        Self {
            unsent: 0,
            largest: largest_payload(config.network),
            main_line,
            config,
            chain,
            pow,
            pinned: Vec::new(),
            rng,
            secret,
            now,
            out: Vec::new(),
            peers: BTreeMap::new(),
            turn: 0,
            dialing: BTreeMap::new(),
            named: Vec::new(),
            memory,
            budget,
            upload,
            given: HashMap::new(),
            given_floor: 0,
            given_at: HashMap::new(),
            earned: HashMap::new(),
            turns: HashMap::new(),
            served: 0,
            inbound_next: now.at,
            inbound_first: false,
            slow: false,
            woken: VecDeque::new(),
            parked: Vec::new(),
            held: Vec::new(),
            handing_in: Vec::new(),
            handed_in: BoundedSet::new(MAX_PARKED),
            mined: Vec::new(),
            own: VecDeque::new(),
            main: KnownMain::default(),
            lookups: BTreeMap::new(),
            fetches: BTreeMap::new(),
            reading_headers: None,
            parent_blocks: Vec::new(),
            next_parents: BoundedSet::new(MAX_PARKED),
            tip: None,
            candidate: None,
            rested: Vec::new(),
            hashes,
            inbound_turns: InboundTurns::default(),
            ask_first: Some(now.at),
            heard: BTreeSet::new(),
            blocks: VecDeque::new(),
            giving_block: None,
            watched: VecDeque::new(),
            last_heard: now.at,
            next_sweep: now.at,
            tell_best: false,
            stats: Stats::default(),
        }
    }

    /// Other budgets from now on, with full buckets: for a phone that goes from its charger to its battery.
    pub fn set_budgets(&mut self, budgets: PowLimits) {
        self.budget = PowBudget::new(budgets, self.now.at);
        self.slow = false;
    }

    /// The share chain.
    pub const fn chain(&self) -> &ShareChain {
        &self.chain
    }

    /// The share chain, for a miner's next share ([`ShareChain::build`]).
    pub const fn chain_mut(&mut self) -> &mut ShareChain {
        &mut self.chain
    }

    /// The share to mine on: the best one. A share that arrived with a main parent too old for §5.7's policy is not the
    /// best before somebody has built on it. `None` while the node hears its peers after joining (§5.5).
    pub fn mine_on(&self) -> Option<ShareId> {
        self.ask_first.is_none().then(|| self.chain.best())
    }

    /// It accepts peers on `port`, whatever its settings say.
    pub(crate) const fn listens_on(&mut self, port: u16) {
        self.config.listen_port = port;
    }

    /// The pool's figures now, with the part of the lock `own` (§13).
    pub fn figures(&mut self, own: &PayoutLock) -> Figures {
        self.chain.figures(own, self.now.unix)
    }

    /// What was counted.
    pub const fn stats(&self) -> Stats {
        self.stats
    }

    /// What is kept between runs.
    pub const fn memory(&self) -> &Memory {
        &self.memory
    }

    /// The headers peers gave are on disk now.
    pub const fn side_saved(&mut self) {
        self.memory.side.saved();
    }

    /// Learn an address: a seed's, or one the user gives.
    pub fn add_address(&mut self, addr: SocketAddr) {
        let entry = TimedAddr {
            time: self.now.unix,
            services: 0,
            addr,
        };
        self.memory.addresses.add_seed(&entry, self.now.unix);
    }

    /// The outbound peers to dial first next time ([P2P-15]), the longest connected first.
    pub fn anchors(&self) -> Vec<SocketAddr> {
        let mut out: Vec<(Instant, SocketAddr)> = self
            .peers
            .values()
            .filter(|p| !p.inbound && p.ready)
            .map(|p| (p.connected, p.addr))
            .collect();
        out.sort_unstable();
        out.truncate(ltr_p2p::anchors::MAX_ANCHORS);
        out.into_iter().map(|(_, a)| a).collect()
    }

    /// Connected peers past the version exchange: outbound, inbound.
    pub fn connections(&self) -> (usize, usize) {
        let ready = |inbound| {
            self.peers
                .values()
                .filter(|p| p.ready && p.inbound == inbound)
                .count()
        };
        (ready(false), ready(true))
    }

    /// Bytes queued to all peers.
    pub const fn queued(&self) -> usize {
        self.unsent
    }

    /// Shares that wait: parked, and held for their block.
    pub const fn waiting(&self) -> (usize, usize) {
        (self.parked.len(), self.held.len())
    }

    /// Whether there are shares to check now: the driver calls again without waiting.
    pub fn busy(&self) -> bool {
        !self.woken.is_empty()
            || self.candidate_is_busy()
            || self
                .peers
                .values()
                .any(|p| self.has_work(p) && (!p.inbound || self.now.at >= self.inbound_next))
    }

    fn has_work(&self, p: &Peer) -> bool {
        !p.pushed.is_empty() || self.has_answer(p)
    }

    fn has_answer(&self, p: &Peer) -> bool {
        !p.answer.is_empty() && p.needs.is_none() && self.now.at >= p.answer_after
    }

    /// Take in what happened at `now`; what to do about it comes back.
    pub fn handle(&mut self, now: Clock, input: Input) -> Vec<Output> {
        self.clock_goes_to(now);
        let sender = match &input {
            Input::Message(peer, ..) => Some(*peer),
            _ => None,
        };
        match input {
            Input::Connected {
                peer,
                addr,
                inbound,
            } => self.on_connected(peer, addr, inbound),
            Input::DialFailed(addr) => self.on_dial_failed(addr),
            Input::Message(peer, message, room) => self.on_message(peer, message, room),
            Input::Malformed(peer) => self.on_malformed(peer),
            Input::Closed(peer) => self.on_closed(peer),
            Input::Sent(peer, bytes) => {
                if let Some(p) = self.peers.get_mut(&peer) {
                    let sent = bytes.min(p.unsent);
                    p.unsent -= sent;
                    self.unsent = self.unsent.saturating_sub(sent);
                }
            }
            Input::Main(id, answer) => self.on_main(id, answer),
            Input::Placed(id, parents) => self.on_placed(id, parents),
            Input::Headers(peer, last, headers) => self.on_headers_read(peer, last, headers),
            Input::Tip(tip) => self.on_tip(tip),
            Input::Active(from, ids) => self.on_active(from, &ids),
            Input::Block(id, block) => self.on_block(id, block),
            Input::Submitted(id, answer) => self.on_submitted(id, answer.as_ref()),
            Input::Mined(share, block) => self.on_mined(share, *block),
            Input::Tick => self.on_tick(),
        }
        let answerer = self.check_next();
        self.pin_keys();
        self.step_candidate();
        self.tell_best();
        if let Some(peer) = sender {
            // A message changes what its sender can be asked for. The others are looked at with the next tick: looking at
            // all of them each time would make a peer's cheap messages dear.
            self.ask(peer);
            if let Some(other) = answerer.filter(|a| *a != peer) {
                self.ask(other);
            }
        } else {
            for peer in self.peers.keys().copied().collect::<Vec<_>>() {
                self.ask(peer);
            }
        }
        self.serve();
        std::mem::take(&mut self.out)
    }

    /// Tell the proof-of-work engine which RandomX keys are needed: the best share's, and the one under which a loaded
    /// chain is being proved. It keeps their caches, and makes one for any other key only rarely.
    fn pin_keys(&mut self) {
        let best = self.chain.share(&self.chain.best());
        let parent = best.map(|s| s.header.prev_hash);
        let main = parent.and_then(|id| self.main.main_parent(&id));
        if let (Some(id), None) = (parent, main) {
            // After a start nobody has asked for it yet. A header from the disk that is checked again may take the only
            // cache for other keys, and the shares that come next would wait for theirs.
            self.look_up(id, None);
        }
        let keys = main.map(|m| m.child_seed).into_iter();
        let keys: Vec<BlockHash> = keys.chain(self.proving_key()).collect();
        if keys != self.pinned {
            self.pow.pin(&keys);
            self.pinned = keys;
        }
    }

    fn send(&mut self, peer: PeerId, message: Message) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        let size = sent_size(&message);
        p.unsent = p.unsent.saturating_add(size);
        self.unsent = self.unsent.saturating_add(size);
        self.upload.charge(size as u64, self.now.at);
        if p.unsent > SEND_LIMIT.saturating_add(self.largest) {
            self.disconnect(peer, "it does not read");
            return;
        }
        self.out.push(Output::Send(peer, message));
        if self.unsent > SEND_LIMIT_ALL.max(2 * self.largest)
            && let Some((most, _)) = self.peers.iter().max_by_key(|(_, p)| p.unsent)
        {
            self.disconnect(*most, "it reads too slowly");
        }
    }

    // ----- peers -----

    fn on_connected(&mut self, id: PeerId, addr: SocketAddr, inbound: bool) {
        if !inbound {
            self.dialing.remove(&addr);
        }
        let now = self.now;
        if self.memory.bans.is_banned(addr.ip(), now.unix) {
            self.out.push(Output::Disconnect(id, "discouraged"));
            return;
        }
        if inbound && !self.make_room() {
            self.out.push(Output::Disconnect(id, "no room"));
            return;
        }
        let nonce = self.rng.next_u64();
        // A new connection has no turn before the others of its host.
        let host = ban_key(addr.ip());
        let others = self.peers.values().filter(|p| ban_key(p.addr.ip()) == host);
        let given = others.map(|p| p.given).min().unwrap_or(0);
        self.peers.insert(
            id,
            Peer {
                addr,
                group: self.memory.addresses.group(&addr.ip()),
                inbound,
                connected: now.at,
                nonce,
                version: None,
                clock: None,
                ready: false,
                score: 0,
                last_ping: now.at,
                ping: None,
                min_ping: None,
                known: BoundedSet::new(KEPT_KNOWN),
                height: 0,
                wants: VecDeque::new(),
                shown: None,
                request: None,
                apart: Apart::default(),
                ask_after: now.at,
                useless: 0,
                pushed: VecDeque::new(),
                answer: VecDeque::new(),
                needs: None,
                answer_after: now.at,
                push_bucket: TokenBucket::new(5_000, 100, now.at),
                message_bucket: TokenBucket::new(100_000, 2_000, now.at),
                addr_bucket: TokenBucket::new(100, MAX_ADDRS as u64, now.at),
                serve_bucket: TokenBucket::new(500, 30, now.at),
                header_questions: VecDeque::new(),
                serving: VecDeque::new(),
                asked_for: None,
                asked_blocks: VecDeque::new(),
                asked_headers: VecDeque::new(),
                given,
                gave_addrs: false,
                unsent: 0,
                last_share: None,
                last_best: None,
            },
        );
        if !inbound {
            self.send_version(id);
        }
    }

    /// Room for one more inbound peer, made by [P2P-29]'s eviction if every slot is taken.
    fn make_room(&mut self) -> bool {
        let inbound: Vec<evict::Candidate> = self
            .peers
            .iter()
            .filter(|(_, p)| p.inbound)
            .map(|(id, p)| evict::Candidate {
                id: *id,
                group: p.group.clone(),
                keyed_group: self.keyed(&p.group),
                connected: p.connected,
                min_ping: p.min_ping,
                last_tx: p.last_share,
                last_block: p.last_best,
                disadvantaged: evict::is_disadvantaged(&p.addr.ip(), false),
            })
            .collect();
        if inbound.len() < self.config.inbound {
            return true;
        }
        if self.config.inbound == 0 {
            return false;
        }
        match evict::select(inbound) {
            Some(id) => {
                self.disconnect(id, "another peer needs the slot");
                true
            }
            None => false,
        }
    }

    fn keyed(&self, group: &[u8]) -> u64 {
        let h = sha256(&[&self.secret[..], group].concat());
        u64::from_le_bytes(h.as_bytes().first_chunk().copied().unwrap_or_default())
    }

    fn send_version(&mut self, id: PeerId) {
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        let height = self.chain.height(&self.chain.best()).unwrap_or(0);
        let version = Version {
            protocol: PROTOCOL,
            services: 0,
            time: self.now.unix,
            receiver: p.addr,
            listen_port: self.config.listen_port,
            nonce: p.nonce,
            user_agent: self.config.user_agent.clone(),
            start_height: u32::try_from(height).unwrap_or(u32::MAX),
            relay: true,
        };
        self.send(id, Message::Version(version));
    }

    fn on_dial_failed(&mut self, addr: SocketAddr) {
        self.dialing.remove(&addr);
        self.count_failure(&addr);
    }

    fn count_failure(&mut self, addr: &SocketAddr) {
        // [P2P-9]: only while others are heard does a failure say something about the address.
        if self.now.at.duration_since(self.last_heard) <= 2 * PING_EVERY {
            self.memory
                .addresses
                .failed(addr, self.now.at, self.last_heard);
        }
        self.memory
            .addresses
            .wait(addr, self.now.at, MAX_REDIAL_WAIT);
    }

    fn on_closed(&mut self, id: PeerId) {
        let Some(p) = self.peers.remove(&id) else {
            return;
        };
        self.unsent = self.unsent.saturating_sub(p.unsent);
        if !p.ready && !p.inbound {
            self.count_failure(&p.addr);
        }
    }

    fn disconnect(&mut self, id: PeerId, why: &'static str) {
        if self.peers.contains_key(&id) {
            self.on_closed(id);
            self.out.push(Output::Disconnect(id, why));
        }
    }

    fn on_malformed(&mut self, id: PeerId) {
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        // [P2P-10]: before the version exchange is done the peer may simply be something else.
        if p.ready {
            let origin = origin(id, p);
            self.punish(&origin, BAN_SCORE, "malformed message");
        } else {
            self.disconnect(id, "malformed handshake");
        }
    }

    /// Add to the score of whoever sent something wrong ([P2P-10]), connected or not any more.
    fn punish(&mut self, from: &Origin, score: u32, why: &'static str) {
        let total = match self.peers.get_mut(&from.peer) {
            Some(p) => {
                p.score = p.score.saturating_add(score);
                p.score
            }
            None => score,
        };
        if total >= BAN_SCORE {
            self.stats.discouraged += 1;
            self.memory
                .bans
                .discourage(from.ip, self.now.unix.saturating_add(DISCOURAGE_SECS));
            self.disconnect(from.peer, why);
            // What it left waiting is not worth a hash. Another peer that has one of these shares is asked for it.
            let others = |i: &Item| i.from.as_ref().is_none_or(|o| o.peer != from.peer);
            self.parked.retain(|p| others(&p.item));
            self.woken.retain(others);
        }
    }

    fn on_message(&mut self, id: PeerId, message: Message, room: Option<Room>) {
        let now = self.now.at;
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        self.last_heard = now;
        // The shares of an answer are as many as were asked for; every other message counts, pushed shares too.
        let asked = match &message {
            Message::Share(s) | Message::FullBlock(s, _) => p
                .request
                .as_ref()
                .and_then(|r| r.left.as_ref())
                .is_some_and(|left| left.contains(&s.id())),
            _ => false,
        };
        if !asked && !p.message_bucket.take(now) {
            self.disconnect(id, "too many messages");
            return;
        }
        let handshake = matches!(message, Message::Version(_) | Message::Verack);
        if !p.ready && !handshake || p.version.is_some() && matches!(message, Message::Version(_)) {
            let from = origin(id, p);
            self.punish(&from, 10, "out of order in the handshake");
            return;
        }
        match message {
            Message::Version(v) => self.on_version(id, v),
            Message::Verack => self.on_verack(id),
            Message::Ping(n) => self.send(id, Message::Pong(n)),
            Message::Pong(n) => {
                if p.ping == Some(n) {
                    p.ping = None;
                    let took = now.duration_since(p.last_ping);
                    p.min_ping = Some(p.min_ping.map_or(took, |m| m.min(took)));
                }
            }
            Message::GetAddr => self.on_getaddr(id),
            Message::Addr(list) => self.on_addr(id, &list),
            Message::ShareInv(ids) => {
                for s in ids {
                    self.show(id, s);
                }
            }
            Message::GetShares { locator, stop } => p.asked_for = Some((locator, stop)),
            Message::Shares(ids) => self.on_answer(id, ids),
            Message::Share(s) => self.on_share(id, s, None, room),
            Message::GetFullBlock(s) => self.on_getfullblock(id, s),
            Message::FullBlock(s, b) if self.is_candidate_block(id, &s.id()) => {
                if let Some(block) = b.read() {
                    self.on_candidate_block(&s.id(), Some(&block), true);
                }
            }
            Message::FullBlock(s, b) => self.on_share(id, s, Some(b), room),
            Message::GetMainHeaders { last, most } => self.on_get_main_headers(id, last, most),
            Message::MainHeaders { last, headers } => self.on_main_headers(id, last, headers),
            Message::GetMainBlock(b) => self.on_get_main_block(id, b),
            Message::MainBlock(b) => self.on_main_block(id, &b),
        }
    }

    fn on_version(&mut self, id: PeerId, v: Version) {
        if v.protocol == 0 {
            self.disconnect(id, "old protocol");
            return;
        }
        let own = self
            .peers
            .iter()
            .any(|(other, p)| *other != id && p.nonce == v.nonce);
        if own {
            self.disconnect(id, "connected to itself");
            return;
        }
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let (inbound, ip, port) = (p.inbound, p.addr.ip(), v.listen_port);
        p.height = u64::from(v.start_height);
        p.clock = Some(TheirClock::new(v.time, self.now.at));
        p.version = Some(v);
        if inbound {
            if port != 0 {
                let entry = TimedAddr {
                    time: self.now.unix,
                    services: 0,
                    addr: SocketAddr::new(ip, port),
                };
                self.memory
                    .addresses
                    .add_from(&entry, Source::Ip(&ip), self.now.unix);
            }
            self.send_version(id);
        }
        self.send(id, Message::Verack);
    }

    fn on_verack(&mut self, id: PeerId) {
        let alone = !self.peers.values().any(|p| p.ready && !p.inbound);
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if p.version.is_none() || p.ready {
            let from = origin(id, p);
            self.punish(&from, 10, "out of order in the handshake");
            return;
        }
        p.ready = true;
        let (inbound, addr) = (p.inbound, p.addr);
        if !inbound {
            self.memory.addresses.good(&addr, self.now.unix);
            if alone {
                self.memory.addresses.end_waits();
            }
            self.send(id, Message::GetAddr);
        }
        let best = self.chain.best();
        if best != *self.chain.chain_id() {
            self.send(id, Message::ShareInv(vec![best]));
        }
    }

    fn on_getaddr(&mut self, id: PeerId) {
        // [P2P-8]: once a connection, and only to peers that connected to this node.
        let Some(p) = self
            .peers
            .get_mut(&id)
            .filter(|p| p.inbound && !p.gave_addrs)
        else {
            return;
        };
        p.gave_addrs = true;
        let list = self
            .memory
            .addresses
            .sample(&mut self.rng, self.now.unix, MAX_ADDRS);
        if !list.is_empty() {
            self.send(id, Message::Addr(list));
        }
    }

    fn on_addr(&mut self, id: PeerId, list: &[TimedAddr]) {
        let now = self.now;
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let ip = p.addr.ip();
        let mut fresh = Vec::new();
        for a in list {
            if !p.addr_bucket.take(now.at) {
                break;
            }
            if self.memory.addresses.add_from(a, Source::Ip(&ip), now.unix)
                && addrman::is_forwardable(list.len(), a.time, now.unix)
            {
                fresh.push(*a);
            }
        }
        if fresh.is_empty() {
            return;
        }
        let mut others: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(other, p)| **other != id && p.ready)
            .map(|(other, _)| *other)
            .collect();
        for _ in 0..2 {
            if others.is_empty() {
                break;
            }
            let to = others.swap_remove(self.rng.below(others.len()));
            self.send(to, Message::Addr(fresh.clone()));
        }
    }

    // ----- asking for shares -----

    /// Whether nothing need be fetched for `id`: it is stored, invalid, or held for its block.
    fn settled(&self, id: &ShareId) -> bool {
        *id == *self.chain.chain_id()
            || self.chain.contains(id)
            || self.chain.is_known_invalid(id)
            || self.is_held(id)
    }

    fn is_held(&self, id: &ShareId) -> bool {
        self.held.iter().any(|h| h.proved.id() == *id)
    }

    /// `peer` has the share `id`.
    fn show(&mut self, peer: PeerId, id: ShareId) {
        let (settled, stored) = (self.settled(&id), self.chain.contains(&id));
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        p.known.insert(id);
        if settled {
            if stored {
                p.apart.is = false; // it has come over to this node's chain
            }
            return;
        }
        p.shown = Some(id);
        if p.apart.is {
            return;
        }
        p.wants.retain(|w| *w != id);
        p.wants.push_back(id);
        if p.wants.len() > MAX_PARKED_PER_PEER {
            p.wants.pop_front();
        }
    }

    /// The height of the best share, or of one on it that is only held for its block.
    fn height(&self) -> u64 {
        let held = self.held.iter().filter_map(|h| {
            let below = self.chain.height(&h.proved.share().data.parent)?;
            Some(below + 1)
        });
        let best = self.chain.height(&self.chain.best()).unwrap_or(0);
        held.fold(best, u64::max)
    }

    /// Ask the peer `id` for shares if it has something for this node and is not answering already.
    fn ask(&mut self, id: PeerId) {
        let now = self.now.at;
        let height = self.height();
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        // What came of its chain before showed already that it is another one.
        if !p.apart.is && p.ready && p.request.is_none() && self.has_rested(&origin(id, p)) {
            self.set_apart(id);
            self.ask_for_chain(id);
            return;
        }
        if p.apart.is {
            self.ask_for_chain(id);
            return;
        }
        let behind = p.wants.is_empty() && p.height > height;
        let nothing = p.wants.is_empty() && !behind;
        if !p.ready || p.request.is_some() || nothing || now < p.ask_after {
            return;
        }
        let ahead = |p: &Peer| p.ready && p.height > height + FAR;
        let far = ahead(p);
        // The budget of an inbound peer (§7.2) is one share a second: a long chain comes from an outbound one.
        if p.inbound && far && self.peers.values().any(|p| !p.inbound && ahead(p)) {
            return;
        }
        let wants: VecDeque<ShareId> = p
            .wants
            .iter()
            .copied()
            .filter(|w| !self.settled(w))
            .collect();
        let next = wants
            .iter()
            .rev()
            .copied()
            .find(|w| !self.waits_for_no_share(w) && !p.pushed.iter().any(|i| i.id == *w))
            // Its chain goes on, though it has shown nothing since the last answer: up to its best share.
            .or_else(|| behind.then(|| *self.chain.chain_id()));
        let (inbound, any) = (p.inbound, *self.chain.chain_id());
        let asked = |other: &Peer, stop: ShareId| {
            let own = |r: &&Request| r.kind == Kind::Own;
            let quiet =
                |r: &Request| other.answer.is_empty() && now.duration_since(r.last) >= QUIET;
            other.request.as_ref().filter(own).is_some_and(|r| {
                let age = now.duration_since(r.since);
                // Another answer may bring it too, though it was not asked for it by name. An outbound peer does not
                // wait for what an inbound one says it will send.
                let brings = r.named.contains(&stop) || r.stop == any || stop == any;
                let same = r.stop == stop || brings && other.inbound <= inbound;
                !quiet(r)
                    && (same && age < ASK_ELSEWHERE || far && ahead(other) && age < LONG_ANSWER)
            })
        };
        let elsewhere = next.is_some_and(|s| self.peers.values().any(|o| asked(o, s)));
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.wants = wants;
        let Some(stop) = next.filter(|_| !elsewhere) else {
            return;
        };
        let locator = self.chain.locator();
        p.request = Some(Request::new(Kind::Own, stop, now));
        self.send(id, Message::GetShares { locator, stop });
    }

    /// Whether `id` is parked for something a peer's shares cannot give: a main parent, or the time.
    fn waits_for_no_share(&self, id: &ShareId) -> bool {
        self.parked
            .iter()
            .any(|p| p.id == *id && !matches!(p.need, Need::Share(_)))
    }

    fn on_answer(&mut self, id: PeerId, ids: Vec<ShareId>) {
        let now = self.now.at;
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        match &mut p.request {
            Some(r) if r.left.is_none() => {
                r.last = now;
                // An answer ends early only where a share and its uncles would not fit.
                r.more = ids.len() + usize::from(self.config.chain.max_uncles) >= MAX_ANSWER;
                r.first = ids.first().copied();
                r.named = ids.iter().copied().collect();
                r.left = Some(ids.into());
                self.end_answer(id);
            }
            _ => {
                let from = origin(id, p);
                self.punish(&from, 20, "an answer nobody asked for");
            }
        }
    }

    /// The answer of `id` is complete and checked: was it any use?
    fn end_answer(&mut self, id: PeerId) {
        let height = self.height();
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let complete = p.answer.is_empty()
            && p.request
                .as_ref()
                .is_some_and(|r| r.left.as_ref().is_some_and(VecDeque::is_empty));
        if !complete
            || p.request
                .as_ref()
                .is_some_and(|r| r.kind == Kind::Candidate)
        {
            return;
        }
        let Some(r) = p.request.take().filter(|r| r.kind == Kind::Own) else {
            return;
        };
        if r.useful {
            p.useless = 0;
        }
        if r.useful && r.more {
            return; // the rest is asked for at once
        }
        if !r.useful && r.stop == *self.chain.chain_id() {
            // There is nothing behind the height it claims.
            p.height = p.height.min(height);
        }
        p.wants.retain(|w| *w != r.stop);
        if r.useful || self.settled(&r.stop) || self.waits_for_no_share(&r.stop) {
            return;
        }
        if let Some(p) = self.peers.get_mut(&id) {
            p.useless += 1;
            if p.useless >= MAX_USELESS {
                self.disconnect(id, "its answers bring nothing");
            }
        }
    }

    fn on_share(
        &mut self,
        id: PeerId,
        share: Box<Share>,
        block: Option<RawBlock>,
        room: Option<Room>,
    ) {
        let now = self.now.at;
        let sid = share.id();
        let asked_block = self
            .held
            .iter()
            .any(|h| h.proved.id() == sid && h.asked.contains(&id));
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        p.known.insert(sid);
        let item = Item {
            id: sid,
            share,
            block,
            from: Some(origin(id, p)),
            room,
        };
        if let Some(r) = &mut p.request
            && let Some(left) = &mut r.left
            && let Some(at) = left.iter().position(|x| *x == sid)
        {
            left.drain(..=at);
            r.last = now;
            match r.kind {
                Kind::Own => {
                    p.answer.push_back(item);
                    if p.needs.is_some() {
                        set_aside(&mut p.answer);
                    }
                }
                Kind::Candidate => self.on_candidate_share(id, item.share),
                Kind::Left => self.end_answer(id),
            }
            return;
        }
        if p.apart.is && !self.has_come_over(id, &item.share) {
            self.show(id, sid);
            return;
        }
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let (inbound, group) = (p.inbound, p.group.clone());
        if !(asked_block || p.push_bucket.take(now)) || inbound && p.pushed.len() >= WAITING_PUSHES
        {
            self.stats.flooded += 1;
        } else if inbound && !self.needs_hash(&item) {
            self.check(item, false);
        } else {
            if inbound && self.has_earned(&item) {
                self.inbound_next = now;
            } else if inbound && !self.budget.would_take(&group, true, false, 1, now) {
                self.stats.deferred += 1;
            }
            if let Some(p) = self.peers.get_mut(&id) {
                p.pushed.push_back(item);
            }
        }
        // Whatever becomes of a pushed share, the peer has it and can be asked for it.
        self.show(id, sid);
    }

    // ----- checking shares -----

    /// The next share to check: woken ones, then one from the outbound and one from the inbound peers by turns, of each
    /// peer what it pushed before its answer.
    fn next_item(&mut self) -> Option<(Item, bool)> {
        if let Some(i) = self.woken.pop_front() {
            return Some((i, false));
        }
        self.inbound_first = !self.inbound_first;
        let id = if self.inbound_first {
            self.next_inbound().or_else(|| self.next_outbound())
        } else {
            self.next_outbound().or_else(|| self.next_inbound())
        }?;
        let p = self.peers.get_mut(&id)?;
        if let Some(i) = p.pushed.pop_front() {
            return Some((i, false));
        }
        p.answer.pop_front().map(|i| (i, true))
    }

    /// The outbound peer whose turn it is.
    fn next_outbound(&mut self) -> Option<PeerId> {
        let turn = self.turn;
        let id = self
            .peers
            .range(turn.saturating_add(1)..)
            .chain(self.peers.range(..=turn))
            .find(|(_, p)| !p.inbound && self.has_work(p))
            .map(|(id, _)| *id)?;
        self.turn = id;
        Some(id)
    }

    /// The inbound peer whose share is next (§7.2). All of them share few hashes a second, so whose turn it is matters
    /// more than who sends most: first what costs none, then hosts that have earned some, then the group that was
    /// served longest ago, those that sent a forged share lately last.
    fn next_inbound(&mut self) -> Option<PeerId> {
        let now = self.now.at;
        if now < self.inbound_next {
            return None;
        }
        let mut best: Option<((bool, bool, u64), PeerId)> = None;
        for (id, p) in &self.peers {
            if !p.inbound {
                continue;
            }
            let answer = p.answer.front().filter(|_| self.has_answer(p));
            let Some(item) = p.pushed.front().or(answer) else {
                continue;
            };
            if !self.needs_hash(item) {
                self.inbound_next = now;
                return Some(*id);
            }
            let rank = if self.has_earned(item) {
                (false, false, 0)
            } else if self.budget.would_take(&p.group, true, false, 1, now) {
                let turn = self.turns.get(&p.group);
                let forged = turn.and_then(|t| t.forged);
                let behind = forged.is_some_and(|t| now.duration_since(t) < BEHIND_FOR);
                (true, behind, turn.map_or(0, |t| t.served))
            } else {
                self.inbound_next = now + LOOK_AGAIN;
                continue;
            };
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, *id));
            }
        }
        if best.is_some() {
            self.inbound_next = now;
        }
        best.map(|(_, id)| id)
    }

    /// Whether the checks of a share come as far as its proof of work, as far as can be told for nothing.
    fn needs_hash(&self, item: &Item) -> bool {
        !self.settled(&item.id)
            && self.chain.height(&item.share.data.parent).is_some()
            && self.main.parents.contains_key(&item.share.header.prev_hash)
    }

    /// Whether the host that sent it has a hash of its own.
    fn has_earned(&self, item: &Item) -> bool {
        item.from.as_ref().is_some_and(|o| {
            let e = o.inbound.then(|| self.earned.get(&ban_key(o.ip))).flatten();
            e.is_some_and(|(n, until)| *n > 0 && self.now.at < *until)
        })
    }

    /// Check one share; the peer whose answer it was part of.
    fn check_next(&mut self) -> Option<PeerId> {
        let (item, answer) = self.next_item()?;
        let from = item.from.as_ref().map(|o| o.peer).filter(|_| answer);
        self.check(item, answer);
        if let Some(id) = from {
            self.end_answer(id);
        }
        from
    }

    /// Put a share of an answer back where it was. The rest of the answer waits behind it: it needs the same.
    fn put_back(&mut self, item: Item, needs: Option<Need>, after: Instant) {
        if let Some(p) = item.from.as_ref().and_then(|o| self.peers.get_mut(&o.peer)) {
            p.needs = needs;
            p.answer_after = after;
            p.answer.push_front(item);
            if needs.is_some() {
                // What it needs may come behind the rest of the answer, which must not keep it out.
                set_aside(&mut p.answer);
            }
        }
    }

    fn check(&mut self, item: Item, answer: bool) {
        let id = item.id;
        if let Some(h) = self.held.iter_mut().find(|h| h.proved.id() == id) {
            if let Some(o) = &item.from
                && !h.has.contains(&o.peer)
            {
                h.has.push(o.peer);
            }
            self.useful(item.from.as_ref());
            if let Some(b) = item.block {
                self.offer_raw(id, &b, item.from.as_ref());
            }
            return;
        }
        // In an answer it goes on: it waits for the same thing in its place, and the rest of the answer behind it. Left
        // out, the answer would look as if it had brought nothing.
        if !answer && self.is_parked(id, &item.share) {
            return;
        }
        // Step 6 can cost a good part of a hash (a share on an old parent, §18.12), so the budget is asked before it
        // and not only after. What is refused or waits for something else costs next to nothing and goes on.
        if let Some(o) = &item.from
            && self.needs_hash(&item)
            && !self.has_earned(&item)
        {
            let tip = self.may_use_the_lane(o, &item.share);
            let now = self.now.at;
            if !self.budget.would_take(&o.group, o.inbound, tip, 1, now) {
                self.stats.deferred += 1;
                self.later(id, item, answer);
                return;
            }
        }
        let Item {
            share,
            block,
            from,
            room,
            ..
        } = item;
        match self.chain.check(share, &self.main, self.now.unix) {
            Ok(checked) => self.prove(checked, block, from, answer, room),
            Err((Rejection::Duplicate | Rejection::KnownInvalid, _)) => {}
            Err((Rejection::TooOld, _)) => {
                self.stats.too_old += 1;
                // It parts from this node's chain below what can be checked here.
                if let Some(o) = from.filter(|_| answer) {
                    self.set_apart(o.peer);
                }
            }
            Err((Rejection::Invalid { reason, .. }, _)) => {
                self.stats.invalid += 1;
                // A descendant of an invalid share says nothing about whoever passes it on: no score.
                if let Some(o) = &from
                    && !matches!(reason, Invalid::InvalidAncestor | Invalid::InvalidUncle)
                {
                    self.punish(o, BAN_SCORE, "invalid share");
                }
            }
            Err((Rejection::Wait(wait), share)) => {
                let item = Item {
                    id,
                    share,
                    block,
                    from,
                    room,
                };
                match wait {
                    // An answer goes on from a share both have, unless there is none (§8.2).
                    Wait::Parent(_) if answer && self.begins_an_answer(&item) => {
                        if let Some(o) = item.from {
                            self.set_apart(o.peer);
                        }
                    }
                    // Its parent is a main block whose block is being fetched. Without it the rest of the answer cannot
                    // be checked, and must not be asked for again.
                    Wait::Parent(n) | Wait::Uncle(n) if answer && self.is_held(&n) => {
                        self.put_back(item, Some(Need::Share(n)), self.now.at);
                    }
                    Wait::Parent(n) | Wait::Uncle(n) => self.park(id, item, Need::Share(n)),
                    Wait::Clock { time, .. } => self.park(id, item, Need::Time(time)),
                    Wait::MainParent(h) => {
                        let asked = self.look_up(h, item.from.as_ref());
                        if answer && !asked {
                            self.put_back(item, None, self.now.at + ASK_AGAIN);
                        } else if answer {
                            self.put_back(item, Some(Need::Main(h)), self.now.at);
                            self.drop_answers(h);
                        } else {
                            self.park(id, item, Need::Main(h));
                        }
                    }
                    Wait::Pow(_) => {}
                }
            }
        }
    }

    /// Whether a share came first in its sender's answer, and its parent is not one that is held for its block.
    fn begins_an_answer(&self, item: &Item) -> bool {
        let peer = item.from.as_ref().and_then(|o| self.peers.get(&o.peer));
        peer.and_then(|p| p.request.as_ref())
            .is_some_and(|r| r.first == Some(item.id))
            && !self.is_held(&item.share.data.parent)
    }

    fn useful(&mut self, from: Option<&Origin>) {
        if let Some(r) = from
            .and_then(|o| self.peers.get_mut(&o.peer))
            .and_then(|p| p.request.as_mut())
        {
            r.useful = true;
        }
    }

    /// The tip lane (§7.2) is for the next share on the best one, from an outbound peer.
    fn may_use_the_lane(&self, from: &Origin, share: &Share) -> bool {
        !from.inbound && share.data.parent == self.chain.best()
    }

    /// Steps 7 and 8, within the budget of §7.2.
    fn prove(
        &mut self,
        checked: Checked,
        block: Option<RawBlock>,
        from: Option<Origin>,
        answer: bool,
        room: Option<Room>,
    ) {
        let now = self.now.at;
        let id = checked.id();
        if let Some(o) = &from {
            let tip = self.may_use_the_lane(o, checked.share());
            if !self.spend_earned(o) && !self.budget.take(&o.group, o.inbound, tip, 1, now) {
                self.stats.deferred += 1;
                let item = Item {
                    id,
                    share: checked.into_share(),
                    block,
                    from,
                    room,
                };
                self.later(id, item, answer);
                return;
            }
        }
        let (proved, slow) = self.chain.prove(checked, &*self.pow);
        if let Some(o) = &from {
            self.count_hashes(o, slow);
            self.note_turn(o, slow > 0, proved.is_ok());
        }
        match proved {
            Ok(p) if p.is_block() => self.hold(p, block, from.as_ref()),
            Ok(p) => self.store(p, None, from.as_ref()),
            Err((Rejection::Wait(_), share)) => {
                let item = Item {
                    id,
                    share,
                    block,
                    from,
                    room,
                };
                self.later(id, item, answer);
            }
            Err(_) => {
                self.stats.invalid += 1;
                self.stats.bad_work += 1;
                if let Some(o) = &from {
                    self.punish(o, BAN_SCORE, "invalid proof of work");
                }
            }
        }
    }

    /// One hash for what `from` sent is done, and `slow` more by the reference path, which it owes now.
    fn count_hashes(&mut self, from: &Origin, slow: u64) {
        let now = self.now.at;
        self.budget
            .charge_misses(&from.group, from.inbound, slow, now);
        let extra = if self.slow { 1 } else { REFERENCE_EXTRA };
        let cost = slow.saturating_mul(extra).saturating_add(1);
        if from.inbound {
            self.stats.hashes_inbound += cost;
        } else {
            self.stats.hashes_outbound += cost;
        }
    }

    /// Use a hash the host of `from` has earned: it comes from what all shares may cost, not from the inbound peers' part.
    fn spend_earned(&mut self, from: &Origin) -> bool {
        let now = self.now.at;
        let Some((n, until)) = self.earned.get_mut(&ban_key(from.ip)) else {
            return false;
        };
        if !from.inbound || *n == 0 || now >= *until || !self.budget.take_global(false, 1, now) {
            return false;
        }
        *n -= 1;
        true
    }

    /// An inbound group was given a hash, for a share that is `valid` or `forged`.
    fn note_turn(&mut self, from: &Origin, forged: bool, valid: bool) {
        if !from.inbound {
            return;
        }
        let now = self.now.at;
        self.served += 1;
        if self.turns.len() < KEPT_TURNS || self.turns.contains_key(&from.group) {
            let t = self.turns.entry(from.group.clone()).or_default();
            t.served = self.served;
            if forged {
                t.forged = Some(now);
            }
        }
        let host = ban_key(from.ip);
        if forged {
            self.earned.remove(&host);
        } else if valid && (self.earned.len() < KEPT_TURNS || self.earned.contains_key(&host)) {
            let e = self.earned.entry(host).or_insert((0, now));
            *e = (
                e.0.saturating_add(EARNED).min(MOST_EARNED),
                now + EARNED_FOR,
            );
        }
    }

    /// No hash for this share now (§7.2): again in two seconds, with no score.
    fn later(&mut self, id: ShareId, item: Item, answer: bool) {
        let after = self.now.at + ASK_AGAIN;
        let peer = item.from.as_ref().map(|o| o.peer);
        let inbound = item.from.as_ref().is_some_and(|o| o.inbound);
        match peer {
            Some(_) if answer => self.put_back(item, None, after),
            // It waits for its group's turn.
            Some(peer) if inbound => {
                self.inbound_next = self.now.at + LOOK_AGAIN;
                if let Some(p) = self.peers.get_mut(&peer)
                    && p.pushed.len() < WAITING_PUSHES
                {
                    p.pushed.push_front(item);
                }
            }
            Some(peer) => {
                self.show(peer, id);
                if let Some(p) = self.peers.get_mut(&peer) {
                    p.ask_after = after;
                }
            }
            None => self.park(id, item, Need::Time(self.now.unix + ASK_AGAIN.as_secs())),
        }
    }

    /// Whether this very share waits for something. Only the header makes the id: a copy with another parent, or anything
    /// else changed, is another share until the checks have told them apart.
    fn is_parked(&self, id: ShareId, share: &Share) -> bool {
        self.parked
            .iter()
            .any(|p| p.id == id && *p.item.share == *share)
    }

    /// Set a share aside until what it needs is here (§7.1, step 3).
    fn park(&mut self, id: ShareId, mut item: Item, need: Need) {
        if self.is_parked(id, &item.share) {
            return;
        }
        // Its place in the receive budget is given back: the pool has a bound of its own. A peer's block is not kept:
        // nothing shows yet that it is one, and it can be fetched when the share is checked.
        item.room = None;
        if item.from.is_some() {
            item.block = None;
        }
        let of = |p: &Parked| p.item.from.as_ref().map(|o| (o.peer, o.inbound));
        let count = |parked: &[Parked], peer| {
            parked
                .iter()
                .filter(|p| of(p).is_some_and(|(o, _)| o == peer))
                .count()
        };
        if let Some(o) = item.from.clone() {
            if let Need::Share(_) = need {
                self.show(o.peer, id);
            }
            if count(&self.parked, o.peer) >= MAX_PARKED_PER_PEER {
                self.stats.crowded_out += 1;
                return;
            }
        }
        if self.parked.len() >= MAX_PARKED {
            // The peer with the most gives way, an inbound one first, with its newest share.
            let most = self
                .parked
                .iter()
                .filter_map(of)
                .map(|(peer, inbound)| (count(&self.parked, peer), inbound, peer))
                .max();
            let mine = item
                .from
                .as_ref()
                .map(|o| (count(&self.parked, o.peer) + 1, o.inbound, o.peer));
            self.stats.crowded_out += 1;
            if most.is_none() || mine > most {
                return;
            }
            if let Some((_, _, peer)) = most
                && let Some(at) = self
                    .parked
                    .iter()
                    .rposition(|p| of(p).is_some_and(|(o, _)| o == peer))
            {
                self.parked.remove(at);
            }
        }
        self.parked.push(Parked {
            id,
            item,
            need,
            since: self.now.at,
        });
    }

    /// Check again what waited for this.
    fn wake(&mut self, met: impl Fn(&Need) -> bool) {
        for p in self.peers.values_mut() {
            if p.needs.as_ref().is_some_and(&met) {
                p.needs = None;
            }
        }
        let (ready, rest): (Vec<Parked>, Vec<Parked>) = std::mem::take(&mut self.parked)
            .into_iter()
            .partition(|p| met(&p.need));
        self.parked = rest;
        self.woken.extend(ready.into_iter().map(|p| p.item));
    }

    fn store(&mut self, proved: Proved, block: Option<&RawBlock>, from: Option<&Origin>) {
        let id = proved.id();
        let Ok(accepted) = self.chain.store(proved) else {
            return;
        };
        self.stats.accepted += 1;
        self.useful(from);
        if let Some(p) = from.and_then(|o| self.peers.get_mut(&o.peer)) {
            p.last_share = Some(self.now.at);
            if accepted.best {
                p.last_best = Some(self.now.at);
            }
        }
        if let Some(b) = block {
            self.blocks.push_back((id, b.clone()));
            if self.blocks.len() > KEPT_BLOCKS {
                self.blocks.pop_front();
            }
        }
        if let Some(w) = self.watched.iter_mut().find(|(b, _)| b.as_hash() == &id) {
            w.1 = None;
        }
        if accepted.best {
            self.out.push(Output::Best(self.chain.best()));
        }
        let height = self.chain.height(&id).unwrap_or(0);
        for p in self.peers.values_mut() {
            if p.height < height && p.known.contains(&id) {
                p.height = height;
            }
        }
        self.pass_on(&id, block, accepted.best);
        self.wake(|n| *n == Need::Share(id));
    }

    /// Push a new share to the peers that lack it, with its block if it is one, as far as §5.7's policy lets it. `best`:
    /// it changed what the best share is.
    fn pass_on(&mut self, id: &ShareId, block: Option<&RawBlock>, best: bool) {
        let Some(share) = self.chain.share(id).cloned() else {
            return;
        };
        let old = share.header.time.saturating_add(NEW_SHARE.as_secs()) < self.now.unix;
        if old || self.tip.is_none() || self.chain.is_late(id) {
            self.tell_best |= best;
            return;
        }
        for peer in self.peers.keys().copied().collect::<Vec<_>>() {
            let Some(p) = self.peers.get_mut(&peer) else {
                continue;
            };
            if !p.ready || p.known.contains(id) {
                continue;
            }
            p.known.insert(*id);
            let message = if p.wants_pushes() {
                let share = Box::new(share.clone());
                match block {
                    Some(b) => Message::FullBlock(share, b.clone()),
                    None => Message::Share(share),
                }
            } else {
                Message::ShareInv(vec![*id])
            };
            self.send(peer, message);
        }
    }

    /// After a catch-up, tell the peers that may lack it what the best share is now.
    fn tell_best(&mut self) {
        let asking = |p: &Peer| p.request.as_ref().is_some_and(|r| r.kind == Kind::Own);
        if !self.tell_best || self.busy() || self.peers.values().any(asking) {
            return;
        }
        self.tell_best = false;
        let best = self.chain.best();
        for peer in self.peers.keys().copied().collect::<Vec<_>>() {
            if let Some(p) = self.peers.get_mut(&peer)
                && p.ready
                && p.known.insert(best)
            {
                self.send(peer, Message::ShareInv(vec![best]));
            }
        }
    }

    // ----- a share that is a block (§7.3) -----

    /// This node's miner found a share. If it is a block, that goes to the main chain before anything else: every other
    /// miner is looking for one of the same height, and the share may still wait for something.
    fn on_mined(&mut self, share: Box<Share>, block: Block) {
        let raw = RawBlock::new(&block);
        self.remember_own(&share);
        match self.main.main_parent(&block.header.prev_hash) {
            Some(m) => self.hand_in_if_block(&m, &block),
            None if self.mined.len() < KEPT_BLOCKS => {
                self.look_up(block.header.prev_hash, None);
                self.mined.push(block);
            }
            None => self.hand_in_own(&block),
        }
        self.woken.push_back(Item {
            id: share.id(),
            share,
            block: Some(raw),
            from: None,
            room: None,
        });
    }

    fn hand_in_if_block(&mut self, main: &MainParent, block: &Block) {
        let hash = self.pow.hash(&main.child_seed, &block.header.to_bytes());
        // What cannot be hashed now, the main chain judges.
        if hash.map_or(true, |h| {
            target_from_compact(block.header.bits).is_ok_and(|t| hash_meets_target(&h, t))
        }) {
            self.hand_in_own(block);
        }
    }

    /// Give the main chain the block of a share, one that this node found or that it needed for a loaded chain.
    fn hand_in_own(&mut self, block: &Block) {
        let share = *block.header.hash().as_hash();
        self.hand_in(&block.header, RawBlock::new(block), share, 0);
    }

    /// Give the main chain a block, once: the one of `share`, or its ancestor `depth` blocks below.
    fn hand_in(&mut self, header: &BlockHeader, block: RawBlock, share: ShareId, depth: u8) {
        let id = header.hash();
        if !self.handed_in.insert(id) {
            return;
        }
        if self.handing_in.len() >= KEPT_BLOCKS {
            self.handing_in.remove(0);
        }
        self.handing_in.push(HandIn {
            id,
            prev: header.prev_hash,
            block: block.clone(),
            share,
            depth,
            since: self.now.at,
            next: None,
        });
        self.out.push(Output::Submit(id, block));
    }

    fn hold(&mut self, proved: Proved, block: Option<RawBlock>, from: Option<&Origin>) {
        let id = proved.id();
        let now = self.now.at;
        self.useful(from);
        // Each costs a main block's work, so the pool fills only where that is almost nothing.
        if self.held.len() >= MAX_PARKED {
            let old = self.held.remove(0).proved.id();
            self.wake(|n| *n == Need::Share(old));
        }
        self.held.push(Held {
            proved: Box::new(proved),
            has: from.iter().map(|o| o.peer).collect(),
            from: from.cloned(),
            asked: Vec::new(),
            looking: false,
            since: now,
            next: now,
        });
        match block {
            Some(b) => self.offer_raw(id, &b, from),
            None => self.seek_block(id),
        }
    }

    /// Look for the block of a held share at this node's own main chain, where it may be public already; a peer is
    /// asked for it only if it is not there, or no answer came since the last time.
    fn seek_block(&mut self, id: ShareId) {
        let next = self.now.at + BLOCK_RETRY;
        let Some(h) = self.held.iter_mut().find(|h| h.proved.id() == id) else {
            return;
        };
        h.next = next;
        let silent = std::mem::replace(&mut h.looking, true);
        self.out.push(Output::FindBlock(BlockHash(id)));
        if silent {
            self.ask_for_block(id);
        }
    }

    /// Ask one peer that has the share, another one each time.
    fn ask_for_block(&mut self, id: ShareId) {
        let Some(h) = self.held.iter_mut().find(|h| h.proved.id() == id) else {
            return;
        };
        h.looking = false;
        let peers = &self.peers;
        let has = |peer: &PeerId| peers.get(peer).is_some_and(|p| p.ready);
        let mut left: Vec<PeerId> = h.has.iter().copied().filter(has).collect();
        left.extend(
            peers
                .iter()
                .filter(|(i, p)| p.ready && p.known.contains(&id) && !h.has.contains(i))
                .map(|(i, _)| *i),
        );
        if left.iter().all(|p| h.asked.contains(p)) {
            h.asked.clear();
        }
        let ask = left.into_iter().find(|p| !h.asked.contains(p));
        h.asked.extend(ask);
        if let Some(peer) = ask {
            self.send(peer, Message::GetFullBlock(id));
        }
    }

    fn offer_raw(&mut self, id: ShareId, block: &RawBlock, from: Option<&Origin>) {
        if let Some(b) = block.read() {
            self.offer_block(id, &b, from);
        }
    }

    /// A block for a held share. The share counts, or is invalid, by what every node finds in the block itself; what
    /// this node's main chain says of the block depends on its tip and decides nothing here (§7.3).
    fn offer_block(&mut self, id: ShareId, block: &Block, from: Option<&Origin>) {
        let Some(at) = self.held.iter().position(|h| h.proved.id() == id) else {
            return;
        };
        let params = ltr_consensus::params(self.config.network);
        let verdict = self
            .held
            .get(at)
            .map(|h| h.proved.check_block(block, params));
        match verdict {
            Some(Ok(())) => {
                let h = self.held.remove(at);
                self.hand_in_own(block);
                self.store(*h.proved, Some(&RawBlock::new(block)), h.from.as_ref());
                self.ask_again(&h.has);
            }
            Some(Err(BlockFault::Another)) => {
                if let Some(o) = from {
                    self.punish(o, BAN_SCORE, "a block that is not the share's");
                }
            }
            Some(Err(BlockFault::Invalid(_))) => {
                self.held.remove(at);
                self.chain.refuse(id);
                self.stats.invalid += 1;
                if let Some(o) = from {
                    self.punish(o, BAN_SCORE, "a share whose block is invalid");
                }
                self.wake(|n| *n == Need::Share(id));
            }
            None => {}
        }
    }

    fn on_submitted(&mut self, id: BlockHash, answer: Option<&Submitted>) {
        let next = self.now.at + BLOCK_RETRY;
        let Some(at) = self.handing_in.iter().position(|h| h.id == id) else {
            return;
        };
        match answer {
            Some(Submitted::Tip | Submitted::Stored | Submitted::Known) => {
                self.handing_in.remove(at);
                // What waited for it can go now.
                for h in &mut self.handing_in {
                    if h.prev == id && h.next.is_some() {
                        h.next = Some(self.now.at);
                    }
                }
            }
            Some(Submitted::Refused(_)) => {
                self.handing_in.remove(at);
                self.stats.refused_blocks += 1;
            }
            Some(Submitted::NoParent | Submitted::NotYet(_)) | None => {
                let Some(h) = self.handing_in.get_mut(at) else {
                    return;
                };
                h.next = Some(next);
                if answer == Some(&Submitted::NoParent) {
                    let (parent, share, depth) = (h.prev, h.share, h.depth);
                    self.seek_parent(parent, share, depth);
                }
            }
        }
    }

    /// Peers whose newest share could not be reached before may be able to give it now.
    fn ask_again(&mut self, peers: &[PeerId]) {
        for id in peers {
            if let Some(s) = self.peers.get(id).and_then(|p| p.shown) {
                self.show(*id, s);
            }
        }
    }

    fn on_getfullblock(&mut self, peer: PeerId, id: ShareId) {
        if self.chain.is_block(&id) == Some(true) {
            self.ask_block_of_us(peer, BlockHash(id));
        }
    }

    /// A main block that is no share, for a peer whose main chain lacks it. Only one that a share names, or the parent
    /// of one just given: this network does not hand out the main chain.
    fn on_get_main_block(&mut self, peer: PeerId, id: BlockHash) {
        if self.main.parents.contains_key(&id) || self.next_parents.contains(&id) {
            self.ask_block_of_us(peer, id);
        }
    }

    /// It is given when the peer's turn comes ([`Self::serve`]).
    fn ask_block_of_us(&mut self, peer: PeerId, id: BlockHash) {
        if let Some(p) = self.peers.get_mut(&peer)
            && p.asked_blocks.len() < ASKED_BLOCKS
            && !p.asked_blocks.contains(&id)
        {
            p.asked_blocks.push_back(id);
        }
    }

    fn give_block(&mut self, peer: PeerId, id: BlockHash) {
        if let Some((_, b)) = self.blocks.iter().find(|(s, _)| *s == id.0) {
            let b = b.clone();
            self.send_block(peer, &id.0, b);
        } else {
            self.giving_block = Some((id, peer));
            self.out.push(Output::FindBlock(id));
        }
    }

    fn send_block(&mut self, peer: PeerId, id: &ShareId, block: RawBlock) {
        if let Some(s) = self.chain.share(id) {
            let share = Box::new(s.clone());
            self.give(peer, Message::FullBlock(share, block));
        }
    }

    fn on_block(&mut self, hash: BlockHash, block: Option<Arc<Block>>) {
        let id = *hash.as_hash();
        let asker = self.giving_block.take_if(|(b, _)| *b == hash);
        // What this computer has of a block can be damaged.
        let block = block.filter(|b| b.header.hash() == hash && is_whole(b));
        self.on_candidate_block(&id, block.as_deref(), false);
        let Some(block) = block else {
            if self.held.iter().any(|h| h.looking && h.proved.id() == id) {
                self.ask_for_block(id);
            }
            return;
        };
        if let Some((_, peer)) = asker {
            let raw = RawBlock::new(&block);
            if self.chain.contains(&id) {
                self.send_block(peer, &id, raw);
            } else {
                self.next_parents.insert(block.header.prev_hash);
                self.give(peer, Message::MainBlock(raw));
            }
        }
        self.offer_block(id, &block, None);
        // §7.3's warning.
        if let Some(w) = self.watched.iter().position(|(b, _)| *b == hash) {
            if commits_to_a_share(&block)
                && !self.chain.contains(&id)
                && let Some(w) = self.watched.get_mut(w)
            {
                w.1 = Some(self.now.at + SHARE_OF_BLOCK);
            }
            // Blocks between two looks at the tip: at most ten, none before the first look.
            let prev = block.header.prev_hash;
            if w > 0 && w <= 10 && !self.watched.iter().any(|(b, _)| *b == prev) {
                self.watch(prev);
            }
        }
    }

    fn watch(&mut self, block: BlockHash) {
        self.watched.push_back((block, None));
        if self.watched.len() > 2 * MAX_PARKED {
            self.watched.pop_front();
        }
        self.out.push(Output::FindBlock(block));
    }

    // ----- the main chain -----

    /// Ask for the main parent `id` unless that is under way or waits to be repeated. False if there is no place for an
    /// inbound peer's question: made-up main parents cost nothing, and a found block waits behind the questions.
    fn look_up(&mut self, id: BlockHash, from: Option<&Origin>) -> bool {
        if self.lookups.contains_key(&id) {
            return true;
        }
        let under_way = self.lookups.values().filter(|t| t.is_none()).count();
        if under_way >= INBOUND_LOOKUPS && from.is_some_and(|o| o.inbound) {
            return false;
        }
        self.lookups.insert(id, None);
        self.out.push(Output::FindMain(id));
        true
    }

    fn on_main(&mut self, id: BlockHash, answer: Option<MainParent>) {
        let (mined, rest) = std::mem::take(&mut self.mined)
            .into_iter()
            .partition(|b: &Block| b.header.prev_hash == id);
        self.mined = rest;
        for block in mined {
            match &answer {
                Some(m) => self.hand_in_if_block(m, &block),
                None => self.hand_in_own(&block),
            }
        }
        if let Some(m) = answer {
            self.main_is_known(id, m);
        } else if self.main.parents.contains_key(&id) {
            self.lookups.remove(&id); // a peer gave it meanwhile
        } else {
            self.lookups.insert(id, Some(self.now.at + MAIN_RETRY));
            self.fetch_main(id);
        }
    }

    /// The main block `id` is valid, and this is what its child must carry: go on with what waited for it.
    fn main_is_known(&mut self, id: BlockHash, m: MainParent) {
        self.lookups.remove(&id);
        if self.main.parents.insert(id, m).is_none() {
            self.main.order.push_back(id);
            if self.main.order.len() > KEPT_MAIN
                && let Some(old) = self.main.order.pop_front()
            {
                self.main.parents.remove(&old);
            }
        }
        self.wake(|n| *n == Need::Main(id));
    }

    fn on_tip(&mut self, tip: MainTip) {
        let first = self.tip.is_none();
        if self.tip == Some(tip) {
            return;
        }
        if self.tip.is_some_and(|t| tip.height > t.height + 1) {
            self.main_goes_on();
        }
        self.tip = Some(tip);
        self.chain.set_main_tip(tip.height);
        self.follow_main();
        if first {
            // Older blocks are not this node's to watch.
            self.watched.push_back((tip.hash, None));
        } else if !self.watched.iter().any(|(b, _)| *b == tip.hash) {
            self.watch(tip.hash);
        }
    }

    // ----- giving shares -----

    /// Answer the peers that asked, a message at a time, as far as the upload limit and their queues allow: always the
    /// host that was given the fewest bytes, and of its connections the one that was. Messages differ in size by a
    /// thousand times, and one host may hold many connections. A host that was given nothing for [`SOON`] comes first, for
    /// one message that is no block.
    fn serve(&mut self) {
        let waiting = |p: &Peer| {
            !p.serving.is_empty()
                || p.asked_for.is_some()
                || !p.asked_blocks.is_empty()
                || !p.asked_headers.is_empty()
        };
        let mut ids: Vec<(PeerId, IpAddr)> = self
            .peers
            .iter()
            .filter(|(_, p)| waiting(p))
            .map(|(id, p)| (*id, ban_key(p.addr.ip())))
            .collect();
        for (id, host) in self.overdue(&ids) {
            if !self.upload.has(1, self.now.at) {
                return;
            }
            if self.is_overdue(&host) {
                self.serve_one(id, true);
            }
        }
        while self.upload.has(1, self.now.at) {
            let had = |h: &IpAddr| (self.given.get(h).copied().unwrap_or(0)).max(self.given_floor);
            let of = |id: &PeerId| self.peers.get(id).map_or(0, |p| p.given);
            let next = (ids.iter().enumerate())
                .min_by_key(|(_, (id, host))| (had(host), *host, of(id), *id))
                .map(|(i, (id, host))| (i, *id, had(host)));
            let Some((i, id, had)) = next else {
                return;
            };
            if self.serve_one(id, false) {
                self.given_floor = had;
            } else {
                ids.swap_remove(i);
            }
        }
    }

    fn is_overdue(&self, host: &IpAddr) -> bool {
        let at = self.given_at.get(host);
        at.is_none_or(|at| self.now.at.duration_since(*at) >= SOON)
    }

    /// Those of `ids` whose host was given nothing for [`SOON`], the longest wait first.
    fn overdue(&self, ids: &[(PeerId, IpAddr)]) -> Vec<(PeerId, IpAddr)> {
        let mut out = ids.to_vec();
        out.retain(|(_, host)| self.is_overdue(host));
        out.sort_by_key(|(id, host)| (self.given_at.get(host), *id));
        out
    }

    /// Send a part of an answer, and count it for the turns.
    fn give(&mut self, peer: PeerId, message: Message) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        let size = sent_size(&message) as u64;
        p.given = p.given.saturating_add(size);
        let had = self.given.entry(ban_key(p.addr.ip())).or_default();
        *had = (*had).max(self.given_floor).saturating_add(size);
        self.given_at.insert(ban_key(p.addr.ip()), self.now.at);
        self.send(peer, message);
    }

    /// The next message of the answer to `id`, or the next one that is no block if it has to be `small`; false if there is
    /// none now.
    fn serve_one(&mut self, id: PeerId, small: bool) -> bool {
        let Some(p) = self.peers.get_mut(&id).filter(|p| p.unsent < SEND_AHEAD) else {
            return false;
        };
        // A block first: the peer cannot go on without it. One at a time is read, so that each counts before the next.
        if !small
            && !p.asked_blocks.is_empty()
            && self.giving_block.is_none()
            && p.serve_bucket.take(self.now.at)
        {
            if let Some(b) = p.asked_blocks.pop_front() {
                self.give_block(id, b);
            }
            return true;
        }
        if self.reading_headers.is_none()
            && !p.asked_headers.is_empty()
            && p.serve_bucket.take(self.now.at)
        {
            if let Some((last, most)) = p.asked_headers.pop_front() {
                self.give_headers(id, last, most);
            }
            return true;
        }
        if let Some(s) = p.serving.pop_front() {
            p.known.insert(s);
            if let Some(share) = self.chain.share(&s) {
                let share = Box::new(share.clone());
                self.give(id, Message::Share(share));
            }
            return true;
        }
        if p.asked_for.is_some()
            && p.serve_bucket.take(self.now.at)
            && let Some((locator, stop)) = p.asked_for.take()
        {
            let ids = self.chain.answer(&locator, &stop, MAX_ANSWER);
            p.serving = ids.iter().copied().collect();
            self.give(id, Message::Shares(ids));
            return true;
        }
        false
    }

    // ----- time -----

    fn on_tick(&mut self) {
        let now = self.now;
        if !self.slow && self.pow.fast_path_jit() == Some(false) {
            self.slow = true;
            self.budget.slow_engine(now.at);
        }
        if now.at >= self.next_sweep {
            self.next_sweep = now.at + Duration::from_secs(60);
            self.budget.sweep(now.at);
            self.chain.prune();
            self.memory.bans.sweep(now.unix);
            self.earned.retain(|_, (_, until)| now.at < *until);
            self.given.retain(|_, had| *had > self.given_floor);
            self.given_at
                .retain(|_, at| now.at.duration_since(*at) < SOON);
            let peers = &self.peers;
            self.turns.retain(|g, t| {
                let recent = |t: Instant| now.at.duration_since(t) < BEHIND_FOR;
                t.forged.is_some_and(recent) || peers.values().any(|p| p.inbound && p.group == *g)
            });
            // Peers whose newest share was not reached, for whatever reason, are asked once more.
            let all: Vec<PeerId> = self.peers.keys().copied().collect();
            self.ask_again(&all);
        }
        self.parked
            .retain(|p| now.at.duration_since(p.since) < PARKED_FOR);
        let limit = u64::from(self.config.chain.future_limit);
        self.wake(|n| matches!(n, Need::Time(t) if *t <= now.unix.saturating_add(limit)));
        self.tick_held();
        self.tick_parent_blocks();
        self.tick_lookups();
        self.tick_fetches();
        let late = |w: &(BlockHash, Option<Instant>)| w.1.is_some_and(|t| now.at >= t);
        for w in self.watched.iter_mut().filter(|w| late(w)) {
            w.1 = None;
            self.stats.blocks_without_share += 1;
        }
        self.tick_joining();
        self.tick_peers();
        self.fill_slots();
    }

    fn tick_held(&mut self) {
        let now = self.now.at;
        let old = |h: &Held| now.duration_since(h.since) >= PARKED_FOR;
        let gone: Vec<ShareId> = self
            .held
            .iter()
            .filter(|h| old(h))
            .map(|h| h.proved.id())
            .collect();
        self.held.retain(|h| !old(h));
        self.wake(|n| matches!(n, Need::Share(id) if gone.contains(id)));
        let due: Vec<ShareId> = self
            .held
            .iter()
            .filter(|h| now >= h.next)
            .map(|h| h.proved.id())
            .collect();
        for id in due {
            self.seek_block(id);
        }
        self.handing_in
            .retain(|h| now.duration_since(h.since) < PARKED_FOR);
        for h in &mut self.handing_in {
            if h.next.is_some_and(|t| now >= t) {
                h.next = None;
                self.out.push(Output::Submit(h.id, h.block.clone()));
            }
        }
    }

    fn tick_lookups(&mut self) {
        let now = self.now.at;
        let due: Vec<BlockHash> = self
            .lookups
            .iter()
            .filter(|(_, t)| t.is_some_and(|t| now >= t))
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.lookups.remove(&id);
        }
        let waiting = self.peers.iter().filter_map(|(id, p)| match p.needs {
            Some(Need::Main(main)) => Some((main, Some(origin(*id, p)))),
            _ => None,
        });
        let wanted: Vec<(BlockHash, Option<Origin>)> = self
            .parked
            .iter()
            .filter_map(|p| match p.need {
                Need::Main(id) => Some((id, p.item.from.clone())),
                _ => None,
            })
            .chain(waiting)
            .collect();
        for (id, from) in wanted.into_iter().chain(self.candidate_wants()) {
            self.look_up(id, from.as_ref());
        }
    }

    fn tick_peers(&mut self) {
        let now = self.now.at;
        for id in self.peers.keys().copied().collect::<Vec<_>>() {
            let Some(p) = self.peers.get_mut(&id) else {
                continue;
            };
            if !p.ready {
                if now.duration_since(p.connected) >= HANDSHAKE_TIMEOUT {
                    self.disconnect(id, "no handshake");
                }
                continue;
            }

            if let Some(r) = &mut p.request {
                if !p.answer.is_empty() {
                    r.last = now; // this node is the slow one
                }
                // Nobody waits for the rest of an answer that is of no use.
                let over = r.kind == Kind::Left && now.duration_since(r.since) >= 2 * ANSWER_STALL;
                if over || now.duration_since(r.last) >= ANSWER_STALL {
                    self.disconnect(id, "it does not answer");
                    continue;
                }
            }
            let since = now.duration_since(p.last_ping);
            if p.ping.is_some() && since >= PONG_TIMEOUT {
                self.disconnect(id, "no pong");
            } else if p.ping.is_none() && since >= PING_EVERY {
                let n = self.rng.next_u64();
                p.ping = Some(n);
                p.last_ping = now;
                self.send(id, Message::Ping(n));
            }
        }
    }

    /// Dial until there are enough outbound peers, one in each address group ([P2P-9]), the last run's anchors first.
    fn fill_slots(&mut self) {
        let now = self.now;
        self.dial_named();
        loop {
            let outbound = self
                .peers
                .values()
                .filter(|p| !p.inbound && !self.is_named(&p.addr))
                .count();
            let dialing = self.dialing.keys().filter(|a| !self.is_named(a)).count();
            if outbound + dialing >= self.config.outbound {
                return;
            }
            let addresses = &self.memory.addresses;
            let mut taken: Vec<Vec<u8>> = self
                .dialing
                .keys()
                .map(|a| addresses.group(&a.ip()))
                .collect();
            taken.extend(
                self.peers
                    .values()
                    .filter(|p| !p.inbound)
                    .map(|p| p.group.clone()),
            );
            let skip = |a: &SocketAddr| {
                self.memory.bans.is_banned(a.ip(), now.unix)
                    || taken.contains(&addresses.group(&a.ip()))
                    || addresses.waits(a, now.at)
            };
            let anchor = self.memory.anchors.iter().position(|a| !skip(a));
            let next = match anchor {
                Some(_) => None,
                None => addresses.select(&mut self.rng, now.unix, skip),
            };
            let Some(addr) = anchor.map(|i| self.memory.anchors.remove(i)).or(next) else {
                self.memory.anchors.clear();
                return;
            };
            self.dial(addr);
        }
    }

    fn dial(&mut self, addr: SocketAddr) {
        self.memory.addresses.attempt(&addr, self.now.unix);
        self.dialing.insert(addr, self.now.unix);
        self.out.push(Output::Dial(addr));
    }
}

fn origin(peer: PeerId, p: &Peer) -> Origin {
    Origin {
        peer,
        ip: p.addr.ip(),
        group: p.group.clone(),
        inbound: p.inbound,
    }
}

/// What [`Input::Sent`] reports once `message` has left: its payload and its command.
pub fn sent_size(message: &Message) -> usize {
    message.size() + 12
}
