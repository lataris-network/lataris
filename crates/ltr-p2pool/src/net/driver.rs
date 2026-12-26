//! The engine with real sockets, a real clock and a real main chain. It decides nothing: every rule is in
//! [`super::engine`].
//!
//! The engine has a thread of its own, since it computes proofs of work; so have the questions to the main chain, which
//! block for as long as a node takes to answer ([`MainChain`]). Each connection is a task that reads into the engine's
//! queue and writes from one of its own. The queue has a limit, so peers are read no faster than their messages are
//! handled, and a message's room ([`Gate`]) is given back only then.

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as sync_mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_consensus::pow::PowHasher;
use ltr_p2p::addrman::{AddrMan, group};
use ltr_p2p::anchors::{self, ANCHORS_FILE};
use ltr_p2p::banlist::{BanList, ban_key};
use ltr_p2p::util::{PeerId, Rng};
use ltr_primitives::{BlockHash, BlockHeader, Network};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle as Runtime;
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval, timeout};

use super::conn::{self, ConnError, Gate, Receiver, Sender, contents};
use super::engine::{Clock, Config, Engine, Input, Memory, Output, sent_size};
use super::message::{Message, RawBlock};
use super::side::SideHeaders;
use crate::ShareId;
use crate::chain::ShareChain;
use crate::disk::{self, RefusedBlocks, ShareFile};
use crate::fork::Past;
use crate::main_chain::{MainChain, Newest, Submitted, commits_to_a_share};
use crate::params::ChainParams;

/// How long a dial may take.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the engine is told that time has passed.
const TICK: Duration = Duration::from_millis(100);
/// How often the main chain is asked for its tip.
const TIP_POLL: Duration = Duration::from_secs(1);
/// Events that wait for the engine.
const QUEUE: usize = 256;
/// Inbound connections that may be setting up at once, if the process may have enough files open, and at least.
const SETTING_UP: usize = 512;
const SETTING_UP_LEAST: usize = 32;
/// How many of them from one host.
const SETTING_UP_PER_HOST: usize = 4;
/// Open files left for everything but inbound connections: outbound ones, the questions to the main chain, the disk.
const OTHER_FILES: usize = 128;

/// The shares' file.
const SHARES_FILE: &str = "shares.dat";
/// The addresses' and the discouraged addresses' files, beside [`ANCHORS_FILE`].
const PEERS_FILE: &str = "peers.dat";
const BANS_FILE: &str = "bans.dat";
/// What the share chain was worth (§5.5).
const PAST_FILE: &str = "past.dat";
/// Main headers that peers gave (§8.2).
const HEADERS_FILE: &str = "headers.dat";
/// New shares are written this often; after a failure, everything this much later.
const SAVE_SHARES: Duration = Duration::from_secs(1);
const SAVE_AFTER_ERROR: Duration = Duration::from_mins(1);
/// The rest is written this often, and when the node stops.
const SAVE_MEMORY: Duration = Duration::from_mins(10);

/// The file that whoever uses the directory holds locked.
const LOCK_FILE: &str = ".lock";

/// What a node keeps on disk between runs, in a directory of its own that the program has locked.
pub struct Files {
    shares: ShareFile,
    /// Held until the last write is done.
    #[allow(dead_code, reason = "it is there to be dropped")]
    lock: Option<File>,
    dir: PathBuf,
    next_shares: Instant,
    next_memory: Instant,
}

impl Files {
    /// Open the directory `dir`, which must exist: its files, the share chain and the rest of what a node remembers.
    /// Addresses, bans and anchors that cannot be read are begun anew; the shares' file, and what the main chain's
    /// `newest` block is good for, see [`ShareFile::open_at`].
    pub fn open(
        dir: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
        rng: &mut Rng,
        newest: Newest<'_>,
    ) -> io::Result<(Self, ShareChain, Memory)> {
        let now = clock().unix;
        let (shares, chain) =
            ShareFile::open_at(&dir.join(SHARES_FILE), params, network_genesis, now, newest)?;
        let read = |name| std::fs::read(dir.join(name)).unwrap_or_default();
        let mut key = [0u8; 32];
        for chunk in key.as_chunks_mut::<8>().0 {
            *chunk = rng.next_u64().to_le_bytes();
        }
        let memory = Memory {
            addresses: AddrMan::deserialize(&read(PEERS_FILE), now)
                .unwrap_or_else(|_| AddrMan::new(key)),
            bans: BanList::deserialize(&read(BANS_FILE)).unwrap_or_default(),
            anchors: anchors::deserialize(&read(ANCHORS_FILE)).unwrap_or_default(),
            past: Past::deserialize(&read(PAST_FILE), &chain).unwrap_or_default(),
            side: SideHeaders::deserialize(&read(HEADERS_FILE), chain.chain_id())
                .unwrap_or_default(),
        };
        let now = Instant::now();
        let files = Self {
            shares,
            lock: None,
            dir: dir.to_owned(),
            next_shares: now,
            next_memory: now + SAVE_MEMORY,
        };
        Ok((files, chain, memory))
    }

    /// How many shares were left out since they are ahead of the clock ([`ShareFile::left_out`]).
    pub const fn left_out(&self) -> usize {
        self.shares.left_out()
    }

    /// Write what is due, or everything.
    fn save(&mut self, engine: &mut Engine, all: bool) -> io::Result<()> {
        let now = Instant::now();
        if all || now >= self.next_shares {
            self.next_shares = now + SAVE_AFTER_ERROR;
            self.shares.save(engine.chain_mut())?;
            // With the shares: one that names such a header is no use without it.
            if engine.memory().side.is_changed() {
                let side = (engine.memory().side).serialize(engine.chain().chain_id());
                disk::replace(&self.dir.join(HEADERS_FILE), &side)?;
                engine.side_saved();
            }
            self.next_shares = now + SAVE_SHARES;
        }
        if all || now >= self.next_memory {
            self.next_memory = now + SAVE_MEMORY;
            let memory = engine.memory();
            disk::replace(&self.dir.join(PEERS_FILE), &memory.addresses.serialize())?;
            disk::replace(&self.dir.join(BANS_FILE), &memory.bans.serialize())?;
            let past = memory.past.serialize(engine.chain());
            disk::replace(&self.dir.join(PAST_FILE), &past)?;
            let anchors = engine.anchors();
            // A node that stops without a peer keeps the anchors it had.
            if !anchors.is_empty() {
                disk::replace(&self.dir.join(ANCHORS_FILE), &anchors::serialize(&anchors))?;
            }
        }
        Ok(())
    }
}

/// Open a node's own directory `dir`, made if it is not there, for this program alone, and an engine that goes on from
/// what it holds. An error of the kind [`io::ErrorKind::WouldBlock`] says that another program has it open; one that is
/// [`disk::Ahead`], that the shares are ahead of the clock, and what `newest` does about it ([`ShareFile::open_at`]).
pub fn open(
    dir: &Path,
    config: Config,
    network_genesis: &BlockHash,
    pow: Arc<dyn PowHasher>,
    newest: Newest<'_>,
) -> io::Result<(Engine, Files)> {
    std::fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let why = "another program has this share chain open";
            return Err(io::Error::new(io::ErrorKind::WouldBlock, why));
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let mut rng = Rng::new();
    let params = config.chain.clone();
    let (mut files, chain, memory) = Files::open(dir, params, network_genesis, &mut rng, newest)?;
    files.lock = Some(lock);
    let engine = Engine::new(config, chain, pow, memory, rng, clock());
    Ok((engine, files))
}

type Call = Box<dyn FnOnce(&mut Engine) + Send>;

enum Event {
    Input(Input),
    Open(u64, SocketAddr, bool, PeerHandle),
    Call(Call),
    Stop,
}

/// The engine's end of a connection. Dropping it ends the connection.
struct PeerHandle {
    out: mpsc::UnboundedSender<Message>,
    _open: oneshot::Sender<()>,
}

/// What the main chain's thread is asked.
enum Question {
    Main(BlockHash),
    Branch(BlockHash, Vec<BlockHeader>),
    Headers(PeerId, BlockHash, u8),
    Block(BlockHash),
    Active(u32, u32),
}

/// The two threads to the main chain.
struct Lines {
    ask: sync_mpsc::Sender<Question>,
    hand_in: sync_mpsc::Sender<(BlockHash, RawBlock)>,
}

/// What every connection needs.
#[derive(Clone)]
struct Shared {
    events: mpsc::Sender<Event>,
    chain_id: ShareId,
    network: Network,
    next: Arc<AtomicU64>,
}

/// A running node, for whoever works with it.
#[derive(Clone)]
pub struct Handle {
    events: mpsc::Sender<Event>,
    best: watch::Receiver<ShareId>,
}

impl Handle {
    /// The best share, and every change of it.
    pub fn best(&self) -> watch::Receiver<ShareId> {
        self.best.clone()
    }

    /// Hand in what a miner found, or anything else that happened.
    pub async fn input(&self, input: Input) {
        // It fails only when the node has stopped.
        let _ = self.events.send(Event::Input(input)).await;
    }

    /// Run `f` on the engine's thread; `None` once the node has stopped.
    pub async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Engine) -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        let call: Call = Box::new(move |e| {
            let _ = tx.send(f(e));
        });
        self.events.send(Event::Call(call)).await.ok()?;
        rx.await.ok()
    }
}

/// A running share-chain node.
pub struct Node {
    handle: Handle,
    disk_error: watch::Receiver<Option<String>>,
    engine: JoinHandle<Engine>,
    tasks: Vec<AbortHandle>,
    address: Option<SocketAddr>,
}

impl Node {
    /// Run `engine` over `main`, accepting peers on `listener` if there is one, and keeping its shares in `files` if there
    /// are any. Must be called within a Tokio runtime.
    pub fn start(
        mut engine: Engine,
        files: Option<Files>,
        main: Arc<dyn MainChain>,
        listener: Option<TcpListener>,
        network: Network,
        inbound: usize,
    ) -> io::Result<Self> {
        let runtime = Runtime::try_current().map_err(io::Error::other)?;
        let (events, queue) = mpsc::channel(QUEUE);
        let shared = Shared {
            events: events.clone(),
            chain_id: *engine.chain().chain_id(),
            network,
            next: Arc::new(AtomicU64::new(1)),
        };
        let address = listener.as_ref().map(TcpListener::local_addr).transpose()?;
        if let Some(a) = address {
            engine.listens_on(a.port());
        }
        let (tell_best, best) = watch::channel(engine.chain().best());
        let (tell_error, disk_error) = watch::channel(None);
        let (ask, questions) = sync_mpsc::channel();
        let (hand_in, found) = sync_mpsc::channel();
        let (answers, verdicts, chain) = (events.clone(), events.clone(), Arc::clone(&main));
        let refused = files.as_ref().map(|f| RefusedBlocks::new(&f.dir));
        let keep = refused.clone();
        std::thread::Builder::new()
            .name("p2pool-main".into())
            .spawn(move || ask_main(&*main, refused.as_ref(), &questions, &answers))?;
        // A found block waits for no question.
        std::thread::Builder::new()
            .name("p2pool-found".into())
            .spawn(move || hand_in_blocks(&*chain, keep.as_ref(), &found, &verdicts))?;
        let lines = Lines { ask, hand_in };
        let mut tasks = vec![runtime.spawn(tick(events.clone())).abort_handle()];
        if let Some(l) = listener {
            #[cfg(unix)]
            raise_open_files(inbound);
            tasks.push(
                runtime
                    .spawn(accept(l, shared.clone(), inbound))
                    .abort_handle(),
            );
        }
        let engine = std::thread::Builder::new()
            .name("p2pool".into())
            .spawn(move || {
                let mut keep = Keep {
                    files,
                    error: tell_error,
                };
                run(
                    engine, queue, &mut keep, &runtime, &shared, &lines, &tell_best,
                )
            })?;
        Ok(Self {
            handle: Handle { events, best },
            disk_error,
            engine,
            tasks,
            address,
        })
    }

    /// The address it accepts peers on.
    pub const fn address(&self) -> Option<SocketAddr> {
        self.address
    }

    /// What a miner beside it needs.
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// [`Handle::best`].
    pub fn best(&self) -> watch::Receiver<ShareId> {
        self.handle.best()
    }

    /// Why the last write to the disk failed; `None` while all is well. The node goes on without the disk and tries again.
    pub fn disk_error(&self) -> watch::Receiver<Option<String>> {
        self.disk_error.clone()
    }

    /// [`Handle::input`].
    pub async fn input(&self, input: Input) {
        self.handle.input(input).await;
    }

    /// [`Handle::with`].
    pub async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Engine) -> T + Send + 'static,
    ) -> Option<T> {
        self.handle.with(f).await
    }

    /// Close every connection, write everything to the disk and give the engine back.
    pub async fn stop(self) -> Option<Engine> {
        for t in &self.tasks {
            t.abort();
        }
        let _ = self.handle.events.send(Event::Stop).await;
        drop(self.handle);
        tokio::task::spawn_blocking(move || self.engine.join().ok())
            .await
            .ok()?
    }
}

fn clock() -> Clock {
    Clock {
        at: Instant::now(),
        unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    }
}

async fn tick(events: mpsc::Sender<Event>) {
    let mut every = interval(TICK);
    every.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        every.tick().await;
        if events.send(Event::Input(Input::Tick)).await.is_err() {
            return;
        }
    }
}

/// The files, and who hears when they cannot be written.
struct Keep {
    files: Option<Files>,
    error: watch::Sender<Option<String>>,
}

impl Keep {
    fn save(&mut self, engine: &mut Engine, all: bool) {
        let Some(files) = &mut self.files else {
            return;
        };
        let was = files.next_shares;
        match files.save(engine, all) {
            Err(e) => {
                self.error.send_replace(Some(e.to_string()));
            }
            // Good news only from a write.
            Ok(()) if files.next_shares != was => {
                self.error.send_if_modified(|e| e.take().is_some());
            }
            Ok(()) => {}
        }
    }
}

/// The engine's thread.
fn run(
    mut engine: Engine,
    mut queue: mpsc::Receiver<Event>,
    keep: &mut Keep,
    runtime: &Runtime,
    shared: &Shared,
    lines: &Lines,
    best: &watch::Sender<ShareId>,
) -> Engine {
    let mut peers: HashMap<u64, PeerHandle> = HashMap::new();
    loop {
        keep.save(&mut engine, false);
        // Shares that wait to be checked go on between events, not instead of them.
        let event = if engine.busy() {
            match queue.try_recv() {
                Ok(e) => e,
                Err(mpsc::error::TryRecvError::Empty) => Event::Input(Input::Tick),
                Err(mpsc::error::TryRecvError::Disconnected) => Event::Stop,
            }
        } else {
            queue.blocking_recv().unwrap_or(Event::Stop)
        };
        let input = match event {
            Event::Input(i) => i,
            Event::Open(peer, addr, inbound, handle) => {
                peers.insert(peer, handle);
                Input::Connected {
                    peer,
                    addr,
                    inbound,
                }
            }
            Event::Call(f) => {
                f(&mut engine);
                continue;
            }
            Event::Stop => {
                keep.save(&mut engine, true);
                return engine;
            }
        };
        if let Input::Closed(p) = &input {
            peers.remove(p);
        }
        for out in engine.handle(clock(), input) {
            match out {
                Output::Dial(addr) => {
                    runtime.spawn(dial(addr, shared.clone()));
                }
                Output::Send(p, m) => {
                    if let Some(h) = peers.get(&p) {
                        // It fails only when the connection has ended, which the engine is told.
                        let _ = h.out.send(m);
                    }
                }
                Output::Disconnect(p, _) => {
                    peers.remove(&p);
                }
                Output::Best(id) => {
                    best.send_replace(id);
                }
                Output::FindMain(id) => {
                    let _ = lines.ask.send(Question::Main(id));
                }
                Output::PlaceBranch(id, headers) => {
                    let _ = lines.ask.send(Question::Branch(id, headers));
                }
                Output::ReadHeaders(peer, last, most) => {
                    let _ = lines.ask.send(Question::Headers(peer, last, most));
                }
                Output::FindBlock(id) => {
                    let _ = lines.ask.send(Question::Block(id));
                }
                Output::Submit(id, b) => {
                    let _ = lines.hand_in.send((id, b));
                }
                Output::ReadActive(from, most) => {
                    let _ = lines.ask.send(Question::Active(from, most));
                }
            }
        }
    }
}

/// The main chain's thread: answers questions in turn and looks at the tip every [`TIP_POLL`]. An answer it cannot give
/// is `None`, which the engine asks for again.
fn ask_main(
    main: &dyn MainChain,
    refused: Option<&RefusedBlocks>,
    questions: &sync_mpsc::Receiver<Question>,
    answers: &mpsc::Sender<Event>,
) {
    let mut look = Instant::now();
    loop {
        if Instant::now() >= look {
            look = Instant::now() + TIP_POLL;
            if let Ok(tip) = main.tip()
                && answers
                    .blocking_send(Event::Input(Input::Tip(tip)))
                    .is_err()
            {
                return;
            }
        }
        let wait = look.saturating_duration_since(Instant::now());
        let input = match questions.recv_timeout(wait) {
            Ok(Question::Main(id)) => Input::Main(id, main.main_parent(&id).ok().flatten()),
            Ok(Question::Branch(id, headers)) => {
                Input::Placed(id, main.branch(&headers).ok().flatten())
            }
            Ok(Question::Headers(peer, last, most)) => {
                Input::Headers(peer, last, main.headers(&last, most.into()).ok())
            }
            Ok(Question::Block(id)) => {
                let block = main.block(&id).ok().flatten();
                let block = block.or_else(|| refused?.find(&id));
                Input::Block(id, block.map(Arc::new))
            }
            Ok(Question::Active(from, most)) => {
                Input::Active(from, main.active(from, most).unwrap_or_default())
            }
            Err(sync_mpsc::RecvTimeoutError::Timeout) => continue,
            Err(sync_mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if answers.blocking_send(Event::Input(input)).is_err() {
            return;
        }
    }
}

/// The other thread to the main chain: it hands in blocks and does nothing else.
fn hand_in_blocks(
    main: &dyn MainChain,
    refused: Option<&RefusedBlocks>,
    found: &sync_mpsc::Receiver<(BlockHash, RawBlock)>,
    verdicts: &mpsc::Sender<Event>,
) {
    while let Ok((id, block)) = found.recv() {
        let read = block.read();
        let verdict = read.as_ref().and_then(|b| main.submit(b).ok());
        if matches!(verdict, Some(Submitted::Refused(_)))
            && read.as_ref().is_some_and(commits_to_a_share)
            && let Some(refused) = refused
        {
            // If it fails, other nodes have the block, and the shares' file fails too and says so.
            let _ = refused.keep(&id, block.bytes());
        }
        let input = Input::Submitted(id, verdict);
        if verdicts.blocking_send(Event::Input(input)).is_err() {
            return;
        }
    }
}

/// An inbound connection that is setting up. Told to, or dropped, it ends.
struct Setup {
    id: u64,
    host: IpAddr,
    group: Vec<u8>,
    end: oneshot::Sender<()>,
}

/// The inbound connections that are setting up.
#[derive(Clone)]
struct SettingUp {
    list: Arc<Mutex<Vec<Setup>>>,
    most: usize,
}

/// How many files this process may have open; `None` where there is no such limit.
fn open_files() -> Option<usize> {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, getrlimit};
        let limit = getrlimit(Resource::Nofile).current?;
        usize::try_from(limit).ok()
    }
    #[cfg(not(unix))]
    None
}

/// Let this process have as many files open as `inbound` connections and all that may be setting up beside them take, as
/// far as the system lets it by itself: macOS begins with 256 and many Linux systems with 1,024. Where that fails, there
/// are fewer places.
#[cfg(unix)]
fn raise_open_files(inbound: usize) {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    let wanted = inbound.saturating_add(SETTING_UP + OTHER_FILES) as u64;
    let current = raised(limit.current, limit.maximum, wanted);
    if current.is_some() {
        let _ = setrlimit(Resource::Nofile, Rlimit { current, ..limit });
    }
}

/// The limit to set instead of `now`, if it is to be `wanted` at least and may be `most`.
#[cfg(unix)]
fn raised(now: Option<u64>, most: Option<u64>, wanted: u64) -> Option<u64> {
    let to = most.map_or(wanted, |m| m.min(wanted));
    now.is_some_and(|n| n < to).then_some(to)
}

/// Places for connections that are setting up, beside `inbound` that are, if the process may have `files` open.
fn places(files: Option<usize>, inbound: usize) -> usize {
    files.map_or(SETTING_UP, |f| {
        f.saturating_sub(inbound.saturating_add(OTHER_FILES))
            .clamp(SETTING_UP_LEAST, SETTING_UP)
    })
}

/// One of them; dropped, its place is free again.
struct Place {
    all: SettingUp,
    id: u64,
}

impl SettingUp {
    fn new(most: usize) -> Self {
        let list = Arc::default();
        Self { list, most }
    }

    fn list(&self) -> MutexGuard<'_, Vec<Setup>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for the connection `id` from `ip`, and what tells it to end; `None` if its host has
    /// [`SETTING_UP_PER_HOST`]. If all places are taken, another connection ends for it: any one of those of the host with
    /// the most, in the group with the most. The oldest would be the wrong one: whoever opens connections fast enough
    /// makes every honest one the oldest.
    fn enter(&self, id: u64, ip: IpAddr, rng: &mut Rng) -> Option<(Place, oneshot::Receiver<()>)> {
        let (host, group) = (ban_key(ip), group(&ip));
        let mut list = self.list();
        if list.iter().filter(|s| s.host == host).count() >= SETTING_UP_PER_HOST {
            return None;
        }
        if list.len() >= self.most
            && let Some(i) = one_of_the_most(&list, rng)
        {
            let _ = list.swap_remove(i).end.send(());
        }
        let (end, ended) = oneshot::channel();
        list.push(Setup {
            id,
            host,
            group,
            end,
        });
        let all = self.clone();
        Some((Place { all, id }, ended))
    }
}

/// Any one of the connections of the host with the most, in the group with the most.
fn one_of_the_most(list: &[Setup], rng: &mut Rng) -> Option<usize> {
    let (mut groups, mut hosts) = (HashMap::new(), HashMap::new());
    for s in list {
        *groups.entry(&s.group).or_insert(0_usize) += 1;
        *hosts.entry(&s.host).or_insert(0_usize) += 1;
    }
    let of = |s: &Setup| (groups.get(&s.group), hosts.get(&s.host));
    let most = list.iter().map(of).max()?;
    let those = list.iter().enumerate().filter(|(_, s)| of(s) == most);
    let those: Vec<usize> = those.map(|(i, _)| i).collect();
    those.get(rng.below(those.len())).copied()
}

impl Place {
    /// It is set up; false if it was told to end before.
    fn leave(self) -> bool {
        let mut list = self.all.list();
        let at = list.iter().position(|s| s.id == self.id);
        at.map(|i| list.swap_remove(i)).is_some()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.all.list().retain(|s| s.id != self.id);
    }
}

async fn accept(listener: TcpListener, shared: Shared, inbound: usize) {
    // All connections: those that are set up, those that are not, and the one that takes the place of one of these.
    let most = places(open_files(), inbound);
    let slots = Arc::new(Semaphore::new(inbound.saturating_add(most + 1)));
    let setting_up = SettingUp::new(most);
    let mut rng = Rng::new();
    for id in 0.. {
        // With no slot free, one more waits in the system's own queue.
        let Ok(slot) = Arc::clone(&slots).acquire_owned().await else {
            return;
        };
        match listener.accept().await {
            Ok((stream, addr)) => {
                let Some((place, ended)) = setting_up.enter(id, addr.ip(), &mut rng) else {
                    continue; // closed
                };
                let shared = shared.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    tokio::select! {
                        _ = connection(stream, addr, Some(place), &shared) => {}
                        Ok(()) = ended => {}
                    }
                });
            }
            // Out of file handles, or a connection gone before it was accepted: neither lasts.
            Err(_) => tokio::time::sleep(TICK).await,
        }
    }
}

async fn dial(addr: SocketAddr, shared: Shared) {
    let opened = match timeout(DIAL_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => connection(stream, addr, None, &shared).await.is_ok(),
        _ => false,
    };
    if !opened {
        let _ = shared
            .events
            .send(Event::Input(Input::DialFailed(addr)))
            .await;
    }
}

/// One connection from its key exchange to its end; an error only if it was never set up. `place`: the one an inbound
/// connection has while it is setting up.
async fn connection(
    stream: TcpStream,
    addr: SocketAddr,
    place: Option<Place>,
    shared: &Shared,
) -> Result<(), ConnError> {
    let inbound = place.is_some();
    // Shares are small and wanted at once.
    stream.set_nodelay(true)?;
    let (r, w) = stream.into_split();
    let (reader, writer) = if inbound {
        conn::answer(r, w, &shared.chain_id, shared.network).await?
    } else {
        conn::initiate(r, w, &shared.chain_id, shared.network).await?
    };
    if place.is_some_and(|p| !p.leave()) {
        return Ok(()); // another one has its place
    }
    let peer = shared.next.fetch_add(1, Ordering::Relaxed);
    let (out, queue) = mpsc::unbounded_channel();
    let (open, closed) = oneshot::channel::<()>();
    let handle = PeerHandle { out, _open: open };
    let opened = Event::Open(peer, addr, inbound, handle);
    if shared.events.send(opened).await.is_err() {
        return Ok(());
    }
    let gate = Gate::new(shared.network, inbound);
    let end = tokio::select! {
        e = read(peer, reader, &gate, &shared.events) => e,
        e = write(peer, writer, queue, &shared.events) => e,
        _ = closed => return Ok(()),
    };
    let last = match end {
        Err(e) if e.is_malformed() => Input::Malformed(peer),
        _ => Input::Closed(peer),
    };
    let _ = shared.events.send(Event::Input(last)).await;
    Ok(())
}

async fn read<R: tokio::io::AsyncRead + Unpin>(
    peer: u64,
    mut from: Receiver<R>,
    gate: &Gate,
    events: &mpsc::Sender<Event>,
) -> Result<(), ConnError> {
    loop {
        if let Some((m, room)) = from.read(gate).await? {
            let input = Input::Message(peer, m, Some(room));
            if events.send(Event::Input(input)).await.is_err() {
                return Ok(());
            }
        }
    }
}

async fn write<W: tokio::io::AsyncWrite + Unpin>(
    peer: u64,
    mut to: Sender<W>,
    mut queue: mpsc::UnboundedReceiver<Message>,
    events: &mpsc::Sender<Event>,
) -> Result<(), ConnError> {
    while let Some(m) = queue.recv().await {
        let sent = Input::Sent(peer, sent_size(&m));
        let contents = contents(&m);
        drop(m);
        to.write(contents).await?;
        if events.send(Event::Input(sent)).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::chain::MainParent;
    use crate::main_chain::{MainError, MainState, MainTemplate, MainTip};
    use crate::share::WITNESS_TAG;
    use ltr_consensus::params::build_genesis;
    use ltr_primitives::Block;

    fn hosts(n: u8, group: u8) -> Vec<IpAddr> {
        (1..=n).map(|i| IpAddr::from([group, 1, 0, i])).collect()
    }

    /// Hosts with four silent connections each beside `most` places, then one connection from elsewhere: how many of the
    /// silent ones have to come after it, one of each host in turn, until it is told to end; 2,000 at most.
    fn lasts(most: usize, silent: &[IpAddr], honest: IpAddr, rng: &mut Rng) -> u32 {
        let all = SettingUp::new(most);
        let mut places = Vec::new();
        let mut from = silent.iter().cycle();
        let mut id = 0;
        let mut silent_one = |places: &mut Vec<_>, rng: &mut Rng| {
            id += 1;
            places.extend(all.enter(id, *from.next().unwrap(), rng));
            assert!(all.list().len() <= most);
        };
        for _ in 0..most + 100 {
            silent_one(&mut places, rng);
        }
        assert_eq!(
            all.list().len(),
            most.min(silent.len() * SETTING_UP_PER_HOST)
        );
        let (_place, mut ended) = all.enter(0, honest, rng).unwrap();
        for i in 0..2_000 {
            if ended.try_recv().is_ok() {
                return i;
            }
            silent_one(&mut places, rng);
        }
        2_000
    }

    #[test]
    fn silent_connections_do_not_keep_an_honest_one_out() {
        let mut rng = Rng::from_seed(5);
        let honest = IpAddr::from([9, 9, 9, 9]);
        // Few hosts, or many of one group: never.
        for silent in [hosts(1, 1), hosts(8, 1), hosts(31, 1), hosts(200, 1)] {
            let lasts = lasts(32, &silent, honest, &mut rng);
            assert_eq!(lasts, 2_000, "{}", silent.len());
        }
        // Of 200 groups with one host each it is one among 32: the oldest would always go after 32.
        let far: Vec<IpAddr> = (1..=200).map(|i| IpAddr::from([i, 1, 0, 1])).collect();
        let long = (0..200).filter(|_| lasts(32, &far, honest, &mut rng) > 32);
        let long = long.count();
        assert!((50..100).contains(&long), "{long} of 200, 74 expected");
    }

    #[test]
    fn a_hundred_hosts_of_as_many_groups_do_not_keep_a_newcomer_out() {
        let mut rng = Rng::from_seed(7);
        let honest = IpAddr::from([9, 9, 9, 9]);
        let far: Vec<IpAddr> = (100..200).map(|i| IpAddr::from([i, 1, 0, 1])).collect();
        // As many files as most systems let a process have open.
        let most = places(Some(1_024), 64);
        assert_eq!(lasts(most, &far, honest, &mut rng), 2_000);
        assert_eq!((most, places(None, 64)), (512, 512));
        assert_eq!((places(Some(256), 64), places(Some(0), 64)), (64, 32));
    }

    #[cfg(unix)]
    #[test]
    fn the_limit_of_open_files_goes_up_as_far_as_it_may_and_never_down() {
        assert_eq!(raised(Some(256), None, 704), Some(704));
        assert_eq!(raised(Some(256), Some(4_096), 704), Some(704));
        assert_eq!(raised(Some(256), Some(500), 704), Some(500));
        assert_eq!(raised(Some(256), Some(256), 704), None);
        assert_eq!(raised(Some(704), Some(4_096), 704), None);
        assert_eq!(raised(Some(1_024), Some(4_096), 704), None);
        assert_eq!(raised(None, None, 704), None);
    }

    #[test]
    fn a_connection_that_is_set_up_is_not_told_to_end() {
        let mut rng = Rng::from_seed(6);
        let all = SettingUp::new(32);
        let (place, mut ended) = all.enter(0, IpAddr::from([9, 9, 9, 9]), &mut rng).unwrap();
        assert!(place.leave());
        let more: Vec<_> = (1..200u8)
            .map(|i| all.enter(i.into(), IpAddr::from([i, 1, 0, 1]), &mut rng))
            .collect();
        assert!(ended.try_recv().is_err());
        let told = more.into_iter().flatten().filter_map(|(p, mut e)| {
            let told = e.try_recv().is_ok();
            assert_eq!(p.leave(), !told);
            told.then_some(())
        });
        assert_eq!(told.count(), 199 - 32);
        assert!(all.list().is_empty());
    }

    /// A main chain that gives each block the next of its answers.
    struct Answers(Mutex<Vec<Result<Submitted, MainError>>>);

    impl MainChain for Answers {
        fn tip(&self) -> Result<MainTip, MainError> {
            unreachable!()
        }
        fn state(&self) -> Result<MainState, MainError> {
            unreachable!()
        }
        fn active(&self, _: u32, _: u32) -> Result<Vec<BlockHash>, MainError> {
            unreachable!()
        }
        fn main_parent(&self, _: &BlockHash) -> Result<Option<MainParent>, MainError> {
            unreachable!()
        }
        fn headers(&self, _: &BlockHash, _: usize) -> Result<Vec<BlockHeader>, MainError> {
            unreachable!()
        }
        fn branch(&self, _: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
            unreachable!()
        }
        fn block(&self, _: &BlockHash) -> Result<Option<Block>, MainError> {
            unreachable!()
        }
        fn template(&self, _: Option<&str>) -> Result<MainTemplate, MainError> {
            unreachable!()
        }
        fn submit(&self, _: &Block) -> Result<Submitted, MainError> {
            self.0.lock().unwrap().remove(0)
        }
    }

    /// The disk has room for 64 MiB of them, and a block that the main chain took is there.
    #[test]
    fn only_a_share_that_the_main_chain_refused_is_kept_on_disk() {
        let no = || Submitted::Refused("bad-prevblk".into());
        let answers = [
            Ok(Submitted::Tip),
            Ok(Submitted::Stored),
            Ok(Submitted::Known),
            Ok(Submitted::NoParent),
            Ok(Submitted::NotYet("time-too-new".into())),
            Err(MainError("away".into())),
            Ok(no()),
            Ok(no()),
        ];
        let n = answers.len();
        let main = Answers(Mutex::new(answers.into()));
        let dir = tempfile::tempdir().unwrap();
        let refused = RefusedBlocks::new(dir.path());
        let (found, blocks) = sync_mpsc::channel();
        let ids: Vec<BlockHash> = (0..n)
            .map(|i| {
                let mut b = build_genesis(Network::Regtest, 0x207F_FFFF, i as u64);
                // The last one is no share.
                if i + 1 < n {
                    b.txs[0].inputs[0].witness.0[0] = WITNESS_TAG.to_vec();
                }
                b.header.witness_root = b.compute_witness_root().unwrap();
                let id = b.header.hash();
                found.send((id, RawBlock::new(&b))).unwrap();
                id
            })
            .collect();
        drop(found);
        let (verdicts, _told) = mpsc::channel(n);
        hand_in_blocks(&main, Some(&refused), &blocks, &verdicts);
        let kept: Vec<bool> = ids.iter().map(|id| refused.find(id).is_some()).collect();
        let wanted: Vec<bool> = (0..n).map(|i| i + 2 == n).collect();
        assert_eq!(kept, wanted);
    }
}
