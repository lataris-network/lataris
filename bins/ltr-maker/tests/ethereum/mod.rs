//! An operator's answers, as far as a maker's quotes and the gas of its claims need them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ltr_primitives::Network;
use ltr_swap::Result;
use ltr_swap::clock::ManualClock;
use ltr_swap::eth::engine::{EvmEngine, EvmEngineParts};
use ltr_swap::eth::keys::EthKeys;
use ltr_swap::eth::quorum::EthQuorum;
use ltr_swap::eth::rpc::{Block, BlockTag, CallRequest, EthSource, LogFilter, Receipt};
use ltr_swap::eth::store::EvmMemStore;
use ltr_swap::eth::{Address, Deployment, EvmNetwork, Log, keccak256};
use ltr_swap::keys::SwapKeys;
use ltr_swap::lataris::SpecTreeRules;
use ltr_swap::lataris::sim::SimLataris;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::rounds::NeverStill;
use ltr_swap::store::MemStore;

const HEIGHT: u64 = 100;
const CODE: [u8; 4] = [0x60, 0x80, 0x60, 0x40];

/// A chain of [`HEIGHT`] blocks up to now, as one operator shows it.
pub(crate) struct Chain {
    name: &'static str,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    balances: BTreeMap<Address, u128>,
    nonces: BTreeMap<Address, u64>,
    sent: Vec<Vec<u8>>,
}

impl Chain {
    pub(crate) fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            state: Mutex::default(),
        })
    }

    pub(crate) fn set(&self, address: Address, wei: u128) {
        self.state.lock().unwrap().balances.insert(address, wei);
    }

    /// The transaction of `address` at `nonce` is mined.
    pub(crate) fn used(&self, address: Address, nonce: u64) {
        self.state.lock().unwrap().nonces.insert(address, nonce + 1);
    }

    pub(crate) fn sent(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().sent.clone()
    }
}

impl EthSource for Chain {
    fn name(&self) -> &str {
        self.name
    }
    fn chain_id(&self) -> Result<u64> {
        Ok(EvmNetwork::Anvil.chain_id())
    }
    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        let number = match tag {
            BlockTag::Latest | BlockTag::Finalized => HEIGHT,
            BlockTag::Number(n) => n,
        };
        Ok((number <= HEIGHT).then(|| Block {
            number,
            hash: keccak256(&number.to_be_bytes()),
            timestamp: super::T0 + 60 - 12 * (HEIGHT - number),
            base_fee: 1_000_000_000,
        }))
    }
    fn code(&self, _: &Address) -> Result<Vec<u8>> {
        Ok(CODE.to_vec())
    }
    fn logs(&self, _: &LogFilter) -> Result<Vec<Log>> {
        Ok(Vec::new())
    }
    fn call(&self, _: &CallRequest, _: BlockTag) -> Result<std::result::Result<Vec<u8>, String>> {
        Ok(Ok(vec![0; 32]))
    }
    fn estimate_gas(&self, _: &CallRequest) -> Result<std::result::Result<u64, String>> {
        Ok(Ok(21_000))
    }
    fn nonce(&self, a: &Address, _: bool) -> Result<u64> {
        let s = self.state.lock().unwrap();
        Ok(s.nonces.get(a).copied().unwrap_or(0))
    }
    fn balance(&self, a: &Address) -> Result<u128> {
        let s = self.state.lock().unwrap();
        Ok(s.balances.get(a).copied().unwrap_or(0))
    }
    fn receipt(&self, _: &[u8; 32]) -> Result<Option<Receipt>> {
        Ok(None)
    }
    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        self.state.lock().unwrap().sent.push(raw.to_vec());
        Ok(keccak256(raw))
    }
    fn priority_fee(&self) -> Result<u128> {
        Ok(1_000_000_000)
    }
}

/// A maker's engine over `chains`.
pub(crate) fn engine(
    chains: &[Arc<Chain>],
    ltr: &SimLataris,
    clock: &Arc<ManualClock>,
    paused: ltr_swap::engine::PauseFn,
) -> Arc<EvmEngine> {
    let deployment = Deployment {
        network: EvmNetwork::Anvil,
        contract: [0xcc; 20],
        code_hash: keccak256(&CODE),
        tokens: Vec::new(),
    };
    let sources = chains.iter().map(|c| c.clone() as Arc<dyn EthSource>);
    let nets = SwapNetworks {
        lataris: Network::Regtest,
        bitcoin: BtcNetwork::Regtest,
    };
    let engine = EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&[5; 64], nets).unwrap(),
        eth_keys: EthKeys::from_seed(&[5; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: Arc::new(EvmMemStore::default()),
        eth: Arc::new(EthQuorum::new(sources.collect(), deployment).unwrap()),
        ltr: Arc::new(ltr.wallet("maker")),
        rules: Arc::new(SpecTreeRules),
        clock: clock.clone(),
    });
    let rounds = NeverStill::new(clock.clone(), Arc::new(ltr.wallet("maker")));
    Arc::new(engine.unwrap().with_pause(paused).with_rounds(rounds))
}
