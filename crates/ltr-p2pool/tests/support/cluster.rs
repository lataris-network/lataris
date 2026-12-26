//! A share network in one thread with a clock of its own: real engines, links with latency and loss, a made-up main
//! chain, and scripted hostile peers. A run takes as long as its hashes take, not as long as it lasts, and everything
//! random in it comes from one seed but one thing: which of several known addresses a node dials first depends on the
//! order of the address manager's hash map. So no test may depend on that choice.
//!
//! A link is a TCP connection: it delivers everything once and in order. A lost segment shows as delay (it is sent
//! again), which is what `loss_ppm` adds.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_consensus::pow::{PowHasher, hash_meets_target, target_from_compact};
use ltr_consensus::testkit::Sha256dPow;
use ltr_crypto::{Hash256, sha256};
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::powbudget::PowLimits;
use ltr_p2p::util::Rng;
use ltr_p2p::wire::Version;
use ltr_p2pool::chain::Template;
use ltr_p2pool::disk::ShareFile;
use ltr_p2pool::fork::Past;
use ltr_p2pool::main_chain::{MainTip, Submitted};
use ltr_p2pool::net::engine::{
    Clock, Config, Engine, Input, Memory, Output, UPLOAD, desktop_budgets, sent_size,
};
use ltr_p2pool::net::message::{Message, PROTOCOL, RawBlock};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::{ChainParams, MainParent, Share, ShareChain, ShareId};
use ltr_primitives::{Block, BlockHash, BlockHeader, Encode, Network, Transaction};

use super::support::{MAIN_BITS, SUBSIDY, T0, easy, lock, main_id, mine};

/// What a script answers.
pub enum Act {
    Send(usize, Message),
    Hang(usize),
    /// Connect to a node.
    Dial(usize),
}

/// What a scripted peer sees; the number is the link's.
pub enum Seen {
    Open(usize),
    Got(usize, Message),
    Closed(usize),
    /// Every 100 ms.
    Tick,
}

pub type Script = Box<dyn FnMut(&mut Look<'_>, Seen) -> Vec<Act>>;

pub fn script(f: impl FnMut(&mut Look<'_>, Seen) -> Vec<Act> + 'static) -> Script {
    Box::new(f)
}

/// What a script may look at: hostile peers know everything.
pub struct Look<'a> {
    pub ms: u64,
    pub nodes: &'a mut [Node],
    pub me: usize,
}

enum Who {
    Honest(Box<Engine>),
    Hostile(Option<Script>),
}

pub struct Node {
    who: Who,
    pub addr: SocketAddr,
    /// Main headers this node does not have yet.
    pub lacks: HashSet<BlockHash>,
    /// The best block of its main chain, and where that differs from [`main_id`]'s.
    pub tip: MainTip,
    pub branch: Vec<(u32, BlockHash)>,
    /// What its main chain says of a block handed in.
    pub verdict: Submitted,
    /// Its Lataris node answers no question about headers.
    pub away: bool,
    pub discarded: bool,
    /// Its clock is so many seconds behind.
    pub slow: u64,
    /// Bytes, shares and whole blocks received.
    pub received: usize,
    pub shares_received: usize,
    pub blocks_received: usize,
    pub submitted: Vec<BlockHash>,
    pub best_changes: usize,
    /// Connections it has tried to make.
    pub dials: usize,
    /// How long its main chain takes to look a header up, and how many lookups there were at once.
    pub main_ms: u64,
    pub looking: usize,
    pub most_looking: usize,
    /// It reads nothing: what is sent to it stays with the sender. So many bytes, and shares and blocks.
    pub deaf: bool,
    pub unread: usize,
    /// Blocks its main chain is reading, and the most there were at once.
    pub reading: usize,
    pub most_reading: usize,
    /// The same of the questions for headers.
    pub reading_headers: usize,
    pub most_reading_headers: usize,
}

impl Node {
    pub fn engine(&self) -> &Engine {
        match &self.who {
            Who::Honest(e) => e,
            Who::Hostile(_) => panic!("not a node"),
        }
    }

    pub fn engine_mut(&mut self) -> &mut Engine {
        match &mut self.who {
            Who::Honest(e) => e,
            Who::Hostile(_) => panic!("not a node"),
        }
    }
}

struct Link {
    ends: [usize; 2],
    open: bool,
    /// When the last thing sent to each end arrives.
    last: [u64; 2],
}

enum Event {
    Dialled {
        from: usize,
        to: SocketAddr,
    },
    Opened {
        link: usize,
    },
    Arrives {
        link: usize,
        to: usize,
        bytes: Vec<u8>,
        command: &'static str,
    },
    Hung {
        link: usize,
        to: usize,
    },
    Main {
        node: usize,
        input: Input,
    },
    Tick(usize),
}

pub struct Net {
    pub ms: u64,
    base: Instant,
    seq: u64,
    queue: BinaryHeap<Reverse<(u64, u64)>>,
    events: HashMap<u64, Event>,
    pub nodes: Vec<Node>,
    links: Vec<Link>,
    pub rng: Rng,
    pub latency: (u64, u64),
    pub loss_ppm: u64,
    pub headers: HashMap<BlockHash, MainParent>,
    /// The headers themselves of the few main blocks that have one ([`Net::lost`]).
    pub raw: HashMap<BlockHash, BlockHeader>,
    pub tip: MainTip,
    pub public: HashMap<BlockHash, Arc<Block>>,
    pub params: ChainParams,
    tick_ms: u64,
    /// A hash over everything sent, when and to whom: two runs of one seed must agree on it.
    pub digest: Hash256,
}

/// Main bits that every other hash meets.
pub const EASY_BITS: u32 = 0x207F_FFFF;

/// What the child of a main block at `height` must carry in these tests: no share is a block.
fn main_after(height: u32) -> MainParent {
    MainParent {
        height,
        mtp: T0 - 1_000,
        child_bits: MAIN_BITS,
        child_seed: BlockHash::ZERO,
        child_subsidy: SUBSIDY,
        after_start: true,
    }
}

/// Every share made on a main parent of this height is a main block; on the others none is.
pub const EASY_HEIGHT: u32 = 500;
/// A height none is made on.
pub const HARD: u32 = EASY_HEIGHT - 1;

impl Net {
    pub fn new(seed: u64, params: ChainParams) -> Self {
        let mut headers = HashMap::new();
        for h in 0..=EASY_HEIGHT {
            headers.insert(
                main_id(h),
                MainParent {
                    height: h,
                    mtp: T0 - 1_000,
                    child_bits: if h == EASY_HEIGHT {
                        0x207F_FFFF
                    } else {
                        MAIN_BITS
                    },
                    child_seed: BlockHash::ZERO,
                    child_subsidy: SUBSIDY,
                    after_start: true,
                },
            );
        }
        Self {
            ms: 0,
            base: Instant::now(),
            seq: 0,
            queue: BinaryHeap::new(),
            events: HashMap::new(),
            nodes: Vec::new(),
            links: Vec::new(),
            rng: Rng::from_seed(seed),
            latency: (20, 200),
            loss_ppm: 0,
            headers,
            raw: HashMap::new(),
            tip: MainTip {
                hash: main_id(EASY_HEIGHT - 1),
                height: EASY_HEIGHT - 1,
                time: T0,
            },
            public: HashMap::new(),
            params,
            tick_ms: 100,
            digest: Hash256::ZERO,
        }
    }

    pub fn clock(&self) -> Clock {
        Clock {
            at: self.base + Duration::from_millis(self.ms),
            unix: T0 + self.ms / 1_000,
        }
    }

    pub fn config(&self) -> Config {
        Config {
            chain: self.params.clone(),
            network: Network::Regtest,
            outbound: 8,
            inbound: 64,
            listen_port: 47_560,
            user_agent: "/test/".into(),
            budgets: desktop_budgets(4),
            hear: 0,
            upload: UPLOAD,
        }
    }

    /// An address in a group of its own.
    fn address(i: usize) -> SocketAddr {
        let [_, _, hi, lo] = u32::try_from(i).unwrap().to_be_bytes();
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(80 + hi, lo, 0, 1)), 47_560)
    }

    fn push_node(&mut self, who: Who) -> usize {
        let n = self.nodes.len();
        self.nodes.push(Node {
            who,
            addr: Self::address(n),
            lacks: HashSet::new(),
            tip: self.tip,
            branch: Vec::new(),
            verdict: Submitted::Tip,
            away: false,
            discarded: false,
            slow: 0,
            received: 0,
            shares_received: 0,
            blocks_received: 0,
            submitted: Vec::new(),
            best_changes: 0,
            dials: 0,
            main_ms: 3,
            looking: 0,
            most_looking: 0,
            deaf: false,
            unread: 0,
            reading: 0,
            reading_headers: 0,
            most_reading_headers: 0,
            most_reading: 0,
        });
        let at = self.ms + self.rng.next_u64() % 100;
        self.schedule(at, Event::Tick(n));
        n
    }

    pub fn node(&mut self, config: Config) -> usize {
        self.node_with(config, Arc::new(Sha256dPow))
    }

    pub fn node_with(&mut self, config: Config, pow: Arc<dyn PowHasher>) -> usize {
        let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
        let chain = ShareChain::new(self.params.clone(), &genesis);
        let mut key = [0u8; 32];
        key[0] = u8::try_from(self.nodes.len()).unwrap();
        let memory = Memory {
            addresses: AddrMan::new(key),
            bans: BanList::default(),
            anchors: Vec::new(),
            past: Past::default(),
            side: SideHeaders::default(),
        };
        let rng = Rng::from_seed(self.rng.next_u64());
        let engine = Engine::new(config, chain, pow, memory, rng, self.clock());
        let n = self.push_node(Who::Honest(Box::new(engine)));
        let tip = self.tip;
        self.see(n, tip);
        n
    }

    pub fn hostile(&mut self, script: Script) -> usize {
        self.push_node(Who::Hostile(Some(script)))
    }

    /// Node `a` learns the address of `b`.
    pub fn introduce(&mut self, a: usize, b: usize) {
        let addr = self.nodes[b].addr;
        self.nodes[a].engine_mut().add_address(addr);
    }

    /// A hostile peer connects to node `to`.
    pub fn connect(&mut self, from: usize, to: usize) {
        let to = self.nodes[to].addr;
        let at = self.ms + 1;
        self.schedule(at, Event::Dialled { from, to });
    }

    /// Every open link of `n` breaks.
    pub fn cut(&mut self, n: usize) {
        for link in 0..self.links.len() {
            if self.links[link].open && self.links[link].ends.contains(&n) {
                self.hang(link, 2);
            }
        }
    }

    pub fn linked(&self, a: usize, b: usize) -> bool {
        self.links
            .iter()
            .any(|l| l.open && l.ends.contains(&a) && l.ends.contains(&b))
    }

    fn schedule(&mut self, at: u64, event: Event) {
        self.seq += 1;
        self.queue.push(Reverse((at.max(self.ms), self.seq)));
        self.events.insert(self.seq, event);
    }

    fn delay(&mut self) -> u64 {
        let (lo, hi) = self.latency;
        let mut d = lo + self.rng.next_u64() % (hi - lo + 1);
        while self.rng.chance_ppm(self.loss_ppm) {
            d += 300;
        }
        d
    }

    pub fn run(&mut self, ms: u64) {
        let end = self.ms + ms;
        while let Some(Reverse((at, seq))) = self.queue.peek().copied() {
            if at > end {
                break;
            }
            self.queue.pop();
            self.ms = at;
            let event = self.events.remove(&seq).unwrap();
            self.happen(event);
        }
        self.ms = end;
    }

    /// Run until `done`, at most `ms`; how long it took.
    pub fn until(&mut self, ms: u64, mut done: impl FnMut(&Net) -> bool) -> Option<u64> {
        let start = self.ms;
        while self.ms < start + ms {
            if done(self) {
                return Some(self.ms - start);
            }
            self.run(50);
        }
        done(self).then_some(self.ms - start)
    }

    fn happen(&mut self, event: Event) {
        match event {
            Event::Tick(n) => {
                match &self.nodes[n].who {
                    Who::Honest(_) => self.feed(n, Input::Tick),
                    Who::Hostile(_) => self.play(n, Seen::Tick),
                }
                let at = self.ms + self.tick_ms;
                self.schedule(at, Event::Tick(n));
            }
            Event::Dialled { from, to } => {
                let away = self.nodes[from].discarded;
                let found = self.nodes.iter().position(|n| n.addr == to && !n.discarded);
                let Some(b) = found.filter(|_| !away) else {
                    self.feed(from, Input::DialFailed(to));
                    return;
                };
                self.links.push(Link {
                    ends: [from, b],
                    open: true,
                    last: [0, 0],
                });
                let link = self.links.len() - 1;
                let at = self.ms + 2 * self.delay();
                self.schedule(at, Event::Opened { link });
            }
            Event::Opened { link } => {
                let [a, b] = self.links[link].ends;
                for (me, other, inbound, end) in [(b, a, true, 1), (a, b, false, 0)] {
                    // Who connects does so from some port, not the one it listens on.
                    let mut addr = self.nodes[other].addr;
                    if inbound {
                        addr.set_port(10_000 + u16::try_from(link % 30_000).unwrap());
                    }
                    match &self.nodes[me].who {
                        Who::Honest(_) => self.feed(
                            me,
                            Input::Connected {
                                peer: Self::peer(link, end),
                                addr,
                                inbound,
                            },
                        ),
                        Who::Hostile(_) => self.play(me, Seen::Open(link)),
                    }
                }
            }
            Event::Arrives {
                link,
                to,
                bytes,
                command,
            } => {
                if !self.links[link].open {
                    return;
                }
                let n = self.links[link].ends[to];
                self.nodes[n].received += bytes.len();
                if matches!(command, "share" | "fullblock") {
                    self.nodes[n].shares_received += 1;
                }
                if command == "fullblock" {
                    self.nodes[n].blocks_received += 1;
                }
                let message = Message::decode(command, &bytes);
                match (&self.nodes[n].who, message) {
                    (Who::Honest(_), Ok(Some(m))) => {
                        self.feed(n, Input::Message(Self::peer(link, to), m, None));
                    }
                    (Who::Honest(_), Err(_)) => {
                        self.feed(n, Input::Malformed(Self::peer(link, to)));
                    }
                    (Who::Hostile(_), Ok(Some(m))) => self.play(n, Seen::Got(link, m)),
                    _ => {}
                }
                // The sender's queue is shorter by it.
                let from = self.links[link].ends[1 - to];
                if matches!(self.nodes[from].who, Who::Honest(_)) {
                    self.feed(
                        from,
                        Input::Sent(Self::peer(link, 1 - to), bytes.len() + 12),
                    );
                }
            }
            Event::Hung { link, to } => {
                let n = self.links[link].ends[to];
                match &self.nodes[n].who {
                    Who::Honest(_) => self.feed(n, Input::Closed(Self::peer(link, to))),
                    Who::Hostile(_) => self.play(n, Seen::Closed(link)),
                }
            }
            Event::Main { node, input } => {
                let its = &mut self.nodes[node];
                match input {
                    Input::Main(..) => its.looking -= 1,
                    Input::Block(..) => its.reading -= 1,
                    Input::Headers(..) => its.reading_headers -= 1,
                    _ => {}
                }
                self.feed(node, input);
            }
        }
    }

    /// The number one end of a link knows it by, and back.
    fn peer(link: usize, end: usize) -> u64 {
        (2 * link + end) as u64 + 1
    }

    fn end(peer: u64) -> (usize, usize) {
        let n = usize::try_from(peer).unwrap() - 1;
        (n / 2, n % 2)
    }

    fn transmit(&mut self, link: usize, end: usize, message: &Message) {
        if !self.links[link].open {
            return;
        }
        let to = 1 - end;
        let reader = self.links[link].ends[to];
        if self.nodes[reader].deaf {
            self.nodes[reader].unread += message.size();
            return;
        }
        let at = (self.ms + self.delay()).max(self.links[link].last[to]);
        self.links[link].last[to] = at;
        let mut message = message.clone();
        if let Message::Addr(list) = &mut message {
            // The address manager gives them in the order of a hash map, another one in each run.
            list.sort_by_key(|a| a.addr);
        }
        let message = &message;
        let bytes = message.encode();
        let place = [at, link as u64, to as u64].map(u64::to_le_bytes).concat();
        self.digest = sha256(&[self.digest.as_bytes(), &place[..], &bytes].concat());
        assert_eq!(bytes.len() + 12, sent_size(message));
        self.schedule(
            at,
            Event::Arrives {
                link,
                to,
                bytes,
                command: message.command(),
            },
        );
    }

    /// Close a link; `by`: the end that closes it and is not told (2: both are told).
    fn hang(&mut self, link: usize, by: usize) {
        if !std::mem::replace(&mut self.links[link].open, false) {
            return;
        }
        for to in 0..2 {
            if to != by {
                let at = self.ms + 1;
                self.schedule(at, Event::Hung { link, to });
            }
        }
    }

    pub fn feed(&mut self, n: usize, input: Input) {
        let mut clock = self.clock();
        clock.unix -= self.nodes[n].slow;
        let mut input = Some(input);
        loop {
            let Who::Honest(e) = &mut self.nodes[n].who else {
                return;
            };
            let out = e.handle(clock, input.take().unwrap_or(Input::Tick));
            let busy = e.busy();
            for o in out {
                self.does(n, o);
            }
            if !busy {
                return;
            }
        }
    }

    fn does(&mut self, n: usize, o: Output) {
        let soon = self.ms + 3;
        match o {
            Output::Dial(to) => {
                self.nodes[n].dials += 1;
                self.schedule(soon, Event::Dialled { from: n, to });
            }
            Output::Send(peer, m) => {
                let (link, end) = Self::end(peer);
                self.transmit(link, end, &m);
            }
            Output::Disconnect(peer, _) => {
                let (link, end) = Self::end(peer);
                self.hang(link, end);
            }
            Output::FindMain(id) => {
                let known = !self.nodes[n].lacks.contains(&id);
                let answer = self.headers.get(&id).copied().filter(|_| known);
                let node = &mut self.nodes[n];
                node.looking += 1;
                node.most_looking = node.most_looking.max(node.looking);
                let soon = self.ms + node.main_ms;
                self.schedule(
                    soon,
                    Event::Main {
                        node: n,
                        input: Input::Main(id, answer),
                    },
                );
            }
            Output::PlaceBranch(id, headers) => {
                let first = headers[0].prev_hash;
                let parents = self
                    .headers
                    .get(&first)
                    .filter(|_| !self.nodes[n].lacks.contains(&first))
                    .map(|met| {
                        let after = |i: usize| self.headers.get(&headers[i].hash()).copied();
                        let height = |i: usize| met.height + u32::try_from(i).unwrap() + 1;
                        std::iter::once(*met)
                            .chain(
                                (0..headers.len())
                                    .map(|i| after(i).unwrap_or_else(|| main_after(height(i)))),
                            )
                            .collect()
                    });
                let input = Input::Placed(id, parents);
                self.schedule(soon, Event::Main { node: n, input });
            }
            Output::ReadHeaders(peer, last, most) => {
                let out = self.headers_up_to(n, last, most);
                let node = &mut self.nodes[n];
                node.reading_headers += 1;
                node.most_reading_headers = node.most_reading_headers.max(node.reading_headers);
                let away = node.away;
                let input = Input::Headers(peer, last, (!away).then_some(out));
                self.schedule(soon, Event::Main { node: n, input });
            }
            Output::FindBlock(id) => {
                let known = !self.nodes[n].lacks.contains(&id);
                let block = self.public.get(&id).filter(|_| known).cloned();
                let node = &mut self.nodes[n];
                node.reading += 1;
                node.most_reading = node.most_reading.max(node.reading);
                self.schedule(
                    soon,
                    Event::Main {
                        node: n,
                        input: Input::Block(id, block),
                    },
                );
            }
            Output::Submit(id, block) => {
                self.nodes[n].submitted.push(id);
                let block = block.read().unwrap();
                let verdict = if self.nodes[n].lacks.contains(&block.header.prev_hash) {
                    Submitted::NoParent
                } else {
                    self.nodes[n].verdict.clone()
                };
                if matches!(
                    verdict,
                    Submitted::Tip | Submitted::Stored | Submitted::Known
                ) {
                    self.nodes[n].lacks.remove(&id);
                    self.public.insert(id, Arc::new(block));
                }
                let input = Input::Submitted(id, Some(verdict));
                self.schedule(soon, Event::Main { node: n, input });
            }
            Output::Best(_) => self.nodes[n].best_changes += 1,
            Output::ReadActive(from, most) => {
                let node = &self.nodes[n];
                let to = node.tip.height.min(from.saturating_add(most) - 1);
                let ids = (from..=to).map(|h| self.active_id(n, h)).collect();
                let input = Input::Active(from, ids);
                self.schedule(soon, Event::Main { node: n, input });
            }
        }
    }

    fn play(&mut self, n: usize, seen: Seen) {
        let Who::Hostile(s) = &mut self.nodes[n].who else {
            return;
        };
        let Some(mut script) = s.take() else {
            return;
        };
        let mut look = Look {
            ms: self.ms,
            nodes: &mut self.nodes,
            me: n,
        };
        let acts = script(&mut look, seen);
        self.nodes[n].who = Who::Hostile(Some(script));
        for a in acts {
            match a {
                Act::Send(link, m) => {
                    let end = usize::from(self.links[link].ends[1] == n);
                    self.transmit(link, end, &m);
                }
                Act::Hang(link) => {
                    let by = usize::from(self.links[link].ends[1] == n);
                    self.hang(link, by);
                }
                Act::Dial(to) => self.connect(n, to),
            }
        }
    }

    /// The main chain of node `n` has the tip `main_id(height)` now.
    pub fn see_tip(&mut self, n: usize, height: u32) {
        let time = self.clock().unix;
        self.see(
            n,
            MainTip {
                hash: main_id(height),
                height,
                time,
            },
        );
    }

    pub fn see(&mut self, n: usize, tip: MainTip) {
        self.nodes[n].tip = tip;
        self.feed(n, Input::Tip(tip));
    }

    /// The block at `height` on the active main chain of node `n`.
    fn active_id(&self, n: usize, height: u32) -> BlockHash {
        let own = |(h, id): &(u32, BlockHash)| (*h == height).then_some(*id);
        self.nodes[n]
            .branch
            .iter()
            .find_map(own)
            .unwrap_or_else(|| main_id(height))
    }

    /// A share on `parent` as node `n` would make it now, at main height `main_h`, mined.
    pub fn make(&mut self, n: usize, parent: ShareId, main_h: u32, who: u16) -> (Share, Block) {
        self.make_with(n, parent, main_h, who, Vec::new())
    }

    /// [`Net::make`], its block with these transactions after the coinbase.
    pub fn make_with(
        &mut self,
        n: usize,
        parent: ShareId,
        main_h: u32,
        who: u16,
        txs: Vec<Transaction>,
    ) -> (Share, Block) {
        self.make_at(n, parent, main_id(main_h), who, txs)
    }

    /// [`Net::make_with`] on any main block.
    pub fn make_at(
        &mut self,
        n: usize,
        parent: ShareId,
        main_parent: BlockHash,
        who: u16,
        txs: Vec<Transaction>,
    ) -> (Share, Block) {
        let main = self.headers[&main_parent];
        let time = self.clock().unix;
        let tag = self.rng.next_u64();
        let chain = self.nodes[n].engine_mut().chain_mut();
        let t = Template {
            parent,
            main_parent,
            main,
            payout: lock(who),
            uncles: chain.eligible_uncles(&parent),
            time: time.max(chain.median_time_after(&parent).map_or(0, |m| m + 1)),
            coinbase_value: SUBSIDY,
            extranonce: tag.to_le_bytes().to_vec(),
            txs,
        };
        let (mut share, mut block) = chain.build(&t).unwrap();
        mine(&mut share);
        block.header = share.header;
        (share, block)
    }

    /// Node `n` finds a share where it mines and takes it in.
    pub fn find(&mut self, n: usize, main_h: u32) -> ShareId {
        self.find_at(n, main_id(main_h))
    }

    /// A real main block on `prev` that only the nodes `have` ever hear of: it lost its race.
    pub fn lost(&mut self, prev: BlockHash, have: &[usize]) -> BlockHash {
        let parent = self.headers.get_mut(&prev).unwrap();
        parent.child_bits = EASY_BITS;
        let height = parent.height + 1;
        // Any block will do; a share's at the easiest target is one.
        let n = have[0];
        let genesis = *self.nodes[n].engine().chain().chain_id();
        let (_, block) = self.make_at(n, genesis, prev, 99, Vec::new());
        let id = block.header.hash();
        self.raw.insert(id, block.header);
        self.public.insert(id, Arc::new(block));
        self.headers.insert(id, main_after(height));
        for n in 0..self.nodes.len() {
            if !have.contains(&n) {
                self.nodes[n].lacks.insert(id);
            }
        }
        id
    }

    /// [`Net::find`] on any main block.
    pub fn find_at(&mut self, n: usize, main: BlockHash) -> ShareId {
        let best = self.nodes[n].engine();
        let best = best.mine_on().unwrap_or_else(|| best.chain().best());
        let who = u16::try_from(n).unwrap();
        let (s, b) = self.make_at(n, best, main, who, Vec::new());
        let id = s.id();
        self.feed(n, Input::Mined(Box::new(s), Box::new(b)));
        id
    }

    /// What the Lataris node of `n` says of the header `last` and those before it.
    fn headers_up_to(&self, n: usize, last: BlockHash, most: u8) -> Vec<BlockHeader> {
        let mut out: Vec<BlockHeader> = Vec::new();
        while out.len() < most.into() {
            let id = out.last().map_or(last, |h| h.prev_hash);
            let known = !self.nodes[n].lacks.contains(&id);
            let Some(h) = self.raw.get(&id).filter(|_| known) else {
                break;
            };
            out.push(*h);
        }
        out.reverse();
        out
    }

    /// The clocks of the nodes tick every five seconds, or as fast as they do in the program.
    pub fn ticks_slowly(&mut self, slowly: bool) {
        self.tick_ms = if slowly { 5_000 } else { 100 };
    }

    /// Node `n` is switched off and on again, with what it keeps in `dir`. It knows no peer then.
    pub fn restart(&mut self, n: usize, config: Config, dir: &std::path::Path) {
        self.restart_with(n, config, dir, |side| side);
    }

    /// [`Net::restart`], `side` changing its file of main headers.
    pub fn restart_with(
        &mut self,
        n: usize,
        config: Config,
        dir: &std::path::Path,
        side: impl FnOnce(Vec<u8>) -> Vec<u8>,
    ) {
        self.restart_under(n, config, dir, side, Arc::new(Sha256dPow));
    }

    /// [`Net::restart_with`], with another proof-of-work engine.
    pub fn restart_under(
        &mut self,
        n: usize,
        config: Config,
        dir: &std::path::Path,
        side: impl FnOnce(Vec<u8>) -> Vec<u8>,
        pow: Arc<dyn PowHasher>,
    ) {
        self.cut(n);
        self.run(10);
        let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
        let path = dir.join(format!("{n}.dat"));
        let now = self.clock().unix;
        let open = || ShareFile::open(&path, self.params.clone(), &genesis, now).unwrap();
        let old = self.nodes[n].engine_mut();
        let (mut file, _) = open();
        file.save(old.chain_mut()).unwrap();
        let past = old.memory().past.serialize(old.chain());
        let id = *old.chain().chain_id();
        let side = side(old.memory().side.serialize(&id));
        let (_, chain) = open();
        let memory = Memory {
            addresses: AddrMan::new([77; 32]),
            bans: BanList::default(),
            anchors: Vec::new(),
            past: Past::deserialize(&past, &chain).unwrap(),
            side: SideHeaders::deserialize(&side, &id).unwrap(),
        };
        let rng = Rng::from_seed(self.rng.next_u64());
        let engine = Engine::new(config, chain, pow, memory, rng, self.clock());
        self.nodes[n].who = Who::Honest(Box::new(engine));
    }

    /// `n` shares in a row at one node, ten seconds apart, before anybody is connected.
    pub fn history(&mut self, node: usize, n: usize) {
        self.history_on(node, n, |_| HARD);
    }

    /// [`Net::history`], the `i`th share on the main block of height `main(i)`.
    pub fn history_on(&mut self, node: usize, n: usize, main: impl Fn(usize) -> u32) {
        let before = self.height(node);
        self.tick_ms = 5_000;
        for i in 0..n {
            self.run(10_000);
            self.find(node, main(i));
        }
        self.run(5_000);
        self.tick_ms = 100;
        // The main chain has gone on meanwhile, however little of it a test needs.
        self.tip.time = self.clock().unix;
        for n in 0..self.nodes.len() {
            if matches!(self.nodes[n].who, Who::Honest(_)) {
                let time = self.tip.time;
                let tip = MainTip {
                    time,
                    ..self.nodes[n].tip
                };
                self.see(n, tip);
            }
        }
        assert_eq!(
            self.height(node),
            before + n as u64,
            "every share was taken in"
        );
    }

    pub fn height(&self, n: usize) -> u64 {
        let chain = self.nodes[n].engine().chain();
        chain.height(&chain.best()).unwrap()
    }

    pub fn best(&self, n: usize) -> ShareId {
        self.nodes[n].engine().chain().best()
    }

    pub fn has(&self, n: usize, id: &ShareId) -> bool {
        self.nodes[n].engine().chain().contains(id)
    }
}

/// The `i`th share made of `s` whose hash misses the share target: it passes every check but the proof of work.
pub fn forged(s: &Share, i: u32) -> Share {
    let mut s = s.clone();
    s.header.nonce = u64::from(i + 1) << 32;
    let target = target_from_compact(s.data.share_bits).unwrap();
    while hash_meets_target(&s.id(), target) {
        s.header.nonce += 1;
    }
    s
}

pub fn version(relay: bool) -> Version {
    Version {
        protocol: PROTOCOL,
        services: 0,
        time: T0,
        receiver: "80.0.0.1:1".parse().unwrap(),
        listen_port: 0,
        nonce: 0x6865_6c6c_6f00 + u64::from(relay),
        user_agent: "/hostile/".into(),
        start_height: 0,
        relay,
    }
}

/// The version exchange of a scripted peer; `true` once it is done on this link.
pub fn shake(seen: &Seen, acts: &mut Vec<Act>, nonce: u64) -> bool {
    match seen {
        Seen::Open(l) => {
            let mut v = version(true);
            v.nonce = nonce;
            acts.push(Act::Send(*l, Message::Version(v)));
            false
        }
        Seen::Got(l, Message::Version(_)) => {
            acts.push(Act::Send(*l, Message::Verack));
            false
        }
        Seen::Got(l, Message::Ping(n)) => {
            acts.push(Act::Send(*l, Message::Pong(*n)));
            false
        }
        Seen::Got(_, Message::Verack) => true,
        _ => false,
    }
}

/// Connects, and once past the handshake sends `messages`, and a block among them again when asked for it; connects to
/// `again` once more a second after it is closed.
pub fn sender(messages: Vec<Message>, nonce: u64, again: Option<usize>) -> Script {
    let mut redial = None;
    script(move |look, seen| {
        let mut acts = Vec::new();
        if shake(&seen, &mut acts, nonce)
            && let Seen::Got(l, _) = seen
        {
            acts.extend(messages.iter().cloned().map(|m| Act::Send(l, m)));
        }
        match seen {
            Seen::Got(l, Message::GetFullBlock(id)) => {
                let its = |m: &&Message| matches!(m, Message::FullBlock(s, _) if s.id() == id);
                acts.extend(messages.iter().find(its).cloned().map(|m| Act::Send(l, m)));
            }
            Seen::Closed(_) => redial = Some(look.ms + 1_000),
            Seen::Tick if redial.is_some_and(|t| look.ms >= t) => {
                redial = None;
                acts.extend(again.map(Act::Dial));
            }
            _ => {}
        }
        acts
    })
}

/// The answer about the main header `last`.
pub fn headers(last: BlockHash, headers: Vec<BlockHeader>) -> Message {
    let headers = Some(headers);
    Message::MainHeaders { last, headers }
}

pub fn share(s: &Share) -> Message {
    Message::Share(Box::new(s.clone()))
}

pub fn with_block(s: &Share, b: &Block) -> Message {
    Message::FullBlock(Box::new(s.clone()), RawBlock::new(b))
}

/// Two connected nodes with twenty shares; the second connects to the first.
pub fn pair(seed: u64) -> (Net, usize, usize) {
    pair_with(seed, desktop_budgets(4))
}

/// [`pair`], the second with these budgets.
pub fn pair_with(seed: u64, budgets: PowLimits) -> (Net, usize, usize) {
    let mut net = Net::new(seed, easy(50));
    let mut config = net.config();
    let a = net.node(config.clone());
    config.budgets = budgets;
    // It tells nobody its port, so what comes in from outside is hostile and nothing else.
    config.listen_port = 0;
    let b = net.node(config);
    net.history(a, 20);
    net.introduce(b, a);
    let best = net.best(a);
    net.until(30_000, |n| n.best(b) == best).expect("synced");
    (net, a, b)
}

/// A share that is a main block, on the best share of `n`.
pub fn found(net: &mut Net, n: usize) -> (Share, Block) {
    let best = net.best(n);
    net.make(n, best, EASY_HEIGHT, 9)
}

/// `pair`, and a third node that knows only the second.
pub fn three(seed: u64) -> (Net, usize, usize, usize) {
    let (mut net, a, b) = pair(seed);
    let config = net.config();
    let c = net.node(config);
    net.introduce(c, b);
    let best = net.best(a);
    net.until(30_000, |n| n.best(c) == best).expect("synced");
    (net, a, b, c)
}
