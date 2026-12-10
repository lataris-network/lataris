//! The wallet file's header, read before any password is tried. The Argon2 parameters come from
//! the file, so they must be bounded before key derivation (a hostile file must not exhaust
//! memory). Decryption itself is not fuzzed: every attempt costs a full Argon2 run.
#![no_main]
use ltr_wallet::file::{KdfParams, read_params};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(p) = read_params(data) {
        assert!(p.m_kib <= KdfParams::MAX_M_KIB);
        assert!(p.t <= KdfParams::MAX_T_P && p.p <= KdfParams::MAX_T_P);
    }
});
