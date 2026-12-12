//! A local Ethereum chain for the end-to-end tests: anvil from Foundry's pinned release, verified
//! and kept outside the repository (`LTR_ANVIL`, default
//! `~/Downloads/lataris-plans/tools/foundry-1.10.1/anvil`), and the contracts built by
//! `forge build` in `contracts/evm` (`scripts/swap-e2e-eth.sh` builds them).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_swap::eth::abi::{Token, encode, word_u128};
use ltr_swap::eth::keys::EthKey;
use ltr_swap::eth::tx::Eip1559Tx;
use ltr_swap::eth::{Address, keccak256};
use ltr_swap::http::{Http, Request, UreqHttp};
use serde_json::{Value, json};

/// Anvil's first account (the deployer and the test's bank): its well-known private key.
pub const DEPLOYER_KEY: &str = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
/// Anvil's second account (an attacker in the restore test).
pub const OTHER_KEY: &str = "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";

/// Where the verified binary is.
pub fn binary() -> Option<PathBuf> {
    let p = std::env::var_os("LTR_ANVIL")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| Path::new(&h).join("Downloads/lataris-plans/tools/foundry-1.10.1/anvil"))
        })?;
    p.exists().then_some(p)
}

/// The `forge build` output of `contracts/evm`.
pub fn artifacts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/evm/out")
}

/// The creation bytecode of `contract` in `file` (`out/<file>/<contract>.json`).
pub fn bytecode(file: &str, contract: &str) -> Vec<u8> {
    let p = artifacts().join(file).join(format!("{contract}.json"));
    let v: Value = serde_json::from_slice(
        &std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e} (run forge build)", p.display())),
    )
    .unwrap();
    let hex_code = v["bytecode"]["object"].as_str().unwrap();
    hex::decode(hex_code.trim_start_matches("0x")).unwrap()
}

/// A secp256k1 key from hex.
pub fn key(hex_key: &str) -> EthKey {
    EthKey::new(k256::SecretKey::from_slice(&hex::decode(hex_key).unwrap()).unwrap())
}

/// A running anvil; killed (by its own PID) on drop.
pub struct Anvil {
    child: Child,
    pub url: String,
    http: Arc<UreqHttp>,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl Anvil {
    /// Start anvil (chain id 31337, automine: one block per transaction).
    pub fn start(bin: &Path) -> Self {
        let port = free_port();
        let child = Command::new(bin)
            .args([
                "--port",
                &port.to_string(),
                "--chain-id",
                "31337",
                "--host",
                "127.0.0.1",
                "--silent",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start anvil");
        let a = Self {
            child,
            url: format!("http://127.0.0.1:{port}"),
            http: UreqHttp::new(true),
        };
        let start = Instant::now();
        while a.try_rpc("eth_chainId", &json!([])).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "anvil did not start"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        a
    }

    fn try_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        let body =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
                .unwrap();
        let r = self
            .http
            .send(&Request::post(&self.url, &body, "application/json"))
            .map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            return Err(e.to_string());
        }
        Ok(v["result"].clone())
    }

    /// Call `method`; panics on an error. Takes the parameters by value: every caller writes a
    /// `json!(…)` literal.
    #[allow(clippy::needless_pass_by_value)]
    pub fn rpc(&self, method: &str, params: Value) -> Value {
        self.try_rpc(method, &params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// Mine `n` blocks.
    pub fn mine(&self, n: u64) {
        self.rpc("anvil_mine", json!([format!("{n:#x}")]));
    }

    /// The tip's number and timestamp.
    pub fn tip(&self) -> (u64, u64) {
        let b = self.rpc("eth_getBlockByNumber", json!(["latest", false]));
        (q(&b["number"]), q(&b["timestamp"]))
    }

    /// Move the chain's clock forward by `secs` and mine a block.
    pub fn advance(&self, secs: u64) {
        self.rpc("evm_increaseTime", json!([secs]));
        self.mine(1);
    }

    /// Set `address`'s ETH balance.
    pub fn set_balance(&self, address: &Address, wei: u128) {
        self.rpc(
            "anvil_setBalance",
            json!([format!("0x{}", hex::encode(address)), format!("{wei:#x}")]),
        );
    }

    /// `address`'s ETH balance.
    pub fn balance(&self, address: &Address) -> u128 {
        q128(&self.rpc(
            "eth_getBalance",
            json!([format!("0x{}", hex::encode(address)), "latest"]),
        ))
    }

    /// Send a transaction from `key` and wait for it to be mined (automine); its receipt.
    pub fn send(&self, key: &EthKey, to: Option<Address>, value: u128, data: Vec<u8>) -> Value {
        let from = format!("0x{}", hex::encode(key.address()));
        let nonce = q(&self.rpc("eth_getTransactionCount", json!([from, "pending"])));
        let tx = Eip1559Tx {
            chain_id: 31_337,
            nonce,
            max_priority_fee_per_gas: 1_000_000_000,
            max_fee_per_gas: 100_000_000_000,
            gas_limit: 6_000_000,
            to,
            value,
            data,
        };
        let s = tx.sign(key.secret()).unwrap();
        let hash = self.rpc(
            "eth_sendRawTransaction",
            json!([format!("0x{}", hex::encode(&s.raw))]),
        );
        // Automine includes it at once, but the receipt can show a moment later.
        let start = Instant::now();
        let receipt = loop {
            let r = self.rpc("eth_getTransactionReceipt", json!([hash.clone()]));
            if !r.is_null() {
                break r;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no receipt for {hash}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(receipt["status"], "0x1", "transaction reverted: {receipt}");
        receipt
    }

    /// Deploy `code` (creation bytecode and constructor arguments); its address.
    pub fn deploy(&self, key: &EthKey, code: Vec<u8>) -> Address {
        let r = self.send(key, None, 0, code);
        let a = hex::decode(
            r["contractAddress"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
        )
        .unwrap();
        a.try_into().unwrap()
    }

    /// The runtime code hash at `address`.
    pub fn code_hash(&self, address: &Address) -> [u8; 32] {
        let c = self.rpc(
            "eth_getCode",
            json!([format!("0x{}", hex::encode(address)), "latest"]),
        );
        keccak256(&hex::decode(c.as_str().unwrap().trim_start_matches("0x")).unwrap())
    }

    /// A read-only call returning one word.
    pub fn call_u128(&self, to: &Address, data: &[u8]) -> u128 {
        let v = self.rpc(
            "eth_call",
            json!([{"to": format!("0x{}", hex::encode(to)), "data": format!("0x{}", hex::encode(data))}, "latest"]),
        );
        let b = hex::decode(v.as_str().unwrap().trim_start_matches("0x")).unwrap();
        word_u128(&b[..32]).unwrap()
    }

    /// Deploy the test token standing in for USDC (6 decimals) and `SwapLock` allowing ETH
    /// and it, with caps of 100 ETH and 1,000,000 USDC per lock and ten times that in total.
    pub fn deploy_swaplock(&self) -> (Address, Address) {
        let bank = key(DEPLOYER_KEY);
        let mut token_code = bytecode("Tokens.sol", "MockERC20");
        token_code.extend(encode(&[
            Token::Bytes(b"USD Coin".to_vec()),
            Token::Bytes(b"USDC".to_vec()),
            Token::Uint(6),
        ]));
        let usdc = self.deploy(&bank, token_code);
        let mut code = bytecode("SwapLock.sol", "SwapLock");
        let eth = 100_000_000_000_000_000_000u128;
        let usd = 1_000_000_000_000u128;
        code.extend(encode(&[
            Token::AddressArray(vec![[0; 20], usdc]),
            Token::UintArray(vec![eth, usd]),
            Token::UintArray(vec![eth * 10, usd * 10]),
        ]));
        (self.deploy(&bank, code), usdc)
    }

    /// Mint test USDC to `to`.
    pub fn mint(&self, usdc: &Address, to: &Address, amount: u128) {
        let data = ltr_swap::eth::abi::encode_call(
            "mint(address,uint256)",
            &[Token::Address(*to), Token::Uint(amount)],
        );
        self.send(&key(DEPLOYER_KEY), Some(*usdc), 0, data);
    }
}

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A quantity.
pub fn q(v: &Value) -> u64 {
    u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
}

/// A 128-bit quantity.
pub fn q128(v: &Value) -> u128 {
    u128::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
}
