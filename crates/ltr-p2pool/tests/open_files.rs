//! A node that takes connections raises the process's limit of open files. The limit holds for a whole process, so this test
//! has one of its own.

#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::missing_panics_doc)]

use std::sync::Arc;
use std::time::Instant;

use ltr_consensus::testkit::Sha256dPow;
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::util::Rng;
use ltr_p2pool::fork::Past;
use ltr_p2pool::main_chain::{MainChain, MainError, MainState, MainTemplate, MainTip, Submitted};
use ltr_p2pool::net::driver::Node;
use ltr_p2pool::net::engine::{Clock, Config, Engine, Memory, UPLOAD, desktop_budgets};
use ltr_p2pool::net::side::SideHeaders;
use ltr_p2pool::{ChainParams, MainParent, ShareChain};
use ltr_primitives::{Block, BlockHash, BlockHeader, Network};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use tokio::net::TcpListener;

/// A Lataris node that never answers.
struct Away;

fn away<T>() -> Result<T, MainError> {
    Err(MainError("away".into()))
}

impl MainChain for Away {
    fn tip(&self) -> Result<MainTip, MainError> {
        away()
    }
    fn state(&self) -> Result<MainState, MainError> {
        away()
    }
    fn active(&self, _: u32, _: u32) -> Result<Vec<BlockHash>, MainError> {
        away()
    }
    fn main_parent(&self, _: &BlockHash) -> Result<Option<MainParent>, MainError> {
        away()
    }
    fn headers(&self, _: &BlockHash, _: usize) -> Result<Vec<BlockHeader>, MainError> {
        away()
    }
    fn branch(&self, _: &[BlockHeader]) -> Result<Option<Vec<MainParent>>, MainError> {
        away()
    }
    fn block(&self, _: &BlockHash) -> Result<Option<Block>, MainError> {
        away()
    }
    fn template(&self, _: Option<&str>) -> Result<MainTemplate, MainError> {
        away()
    }
    fn submit(&self, _: &Block) -> Result<Submitted, MainError> {
        away()
    }
}

#[tokio::test]
async fn a_node_that_takes_connections_raises_the_limit_of_open_files() {
    let before = getrlimit(Resource::Nofile);
    let low = Rlimit {
        current: Some(200),
        ..before
    };
    setrlimit(Resource::Nofile, low).unwrap();
    let genesis = ltr_consensus::params(Network::Regtest).genesis_hash;
    // Only one that takes connections needs more.
    for (listens, wanted) in [(false, 200), (true, 64 + 128 + 512)] {
        let chain = ShareChain::new(ChainParams::testnet(), &genesis);
        let config = Config {
            chain: ChainParams::testnet(),
            network: Network::Regtest,
            outbound: 8,
            inbound: 64,
            listen_port: 0,
            user_agent: "/test/".into(),
            budgets: desktop_budgets(1),
            hear: 0,
            upload: UPLOAD,
        };
        let memory = Memory {
            addresses: AddrMan::new([1; 32]),
            bans: BanList::default(),
            anchors: Vec::new(),
            past: Past::default(),
            side: SideHeaders::default(),
        };
        let clock = Clock {
            at: Instant::now(),
            unix: 1,
        };
        let rng = Rng::from_seed(1);
        let engine = Engine::new(config, chain, Arc::new(Sha256dPow), memory, rng, clock);
        let listener = if listens {
            Some(TcpListener::bind("127.0.0.1:0").await.unwrap())
        } else {
            None
        };
        let node =
            Node::start(engine, None, Arc::new(Away), listener, Network::Regtest, 64).unwrap();
        let now = getrlimit(Resource::Nofile);
        let most = before.maximum.map_or(wanted, |m| m.min(wanted));
        assert_eq!((now.current, now.maximum), (Some(most), before.maximum));
        node.stop().await.unwrap();
    }
}
