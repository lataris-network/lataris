//! Addresses and amounts typed by people (RPC params, the web wallet, payment links).
#![no_main]
use ltr_primitives::{Address, Amount, Network};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        if let Ok(a) = Address::parse_for(s, net) {
            // Bech32m allows one case; the canonical form is lowercase.
            assert_eq!(a.to_string(), s.to_ascii_lowercase());
            assert_eq!(Address::parse_for(&a.to_string(), net).ok(), Some(a));
        }
    }
    let _ = s.parse::<Address>();
    if let Ok(amount) = s.parse::<Amount>() {
        // The display form parses back to the same amount.
        assert_eq!(amount.to_string().parse::<Amount>().ok(), Some(amount));
    }
});
