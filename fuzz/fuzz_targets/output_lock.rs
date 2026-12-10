//! Output locks and multisig policies (witness items), from untrusted bytes.
#![no_main]
use ltr_primitives::lock::MultisigPolicy;
use ltr_primitives::{Address, Network, OutputLock};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(lock) = ltr_fuzz::round_trip::<OutputLock>(data) {
        for net in [Network::Main, Network::Devnet, Network::Regtest] {
            if let Some(a) = Address::from_lock(&lock, net) {
                let back = Address::parse_for(&a.to_string(), net).expect("own address parses");
                assert_eq!(back, a);
            }
        }
    }
    if let Ok(policy) = MultisigPolicy::from_bytes(data) {
        assert_eq!(policy.to_bytes(), data, "policy encoding is exact");
    }
});
