//! An PSLT (partially signed transaction) from another machine: binary and base64.
#![no_main]
use ltr_wallet::Pslt;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(f) = ltr_fuzz::round_trip::<Pslt>(data) {
        assert_eq!(Pslt::from_base64(&f.to_base64()).ok().map(|g| g.to_base64()), Some(f.to_base64()));
    }
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = Pslt::from_base64(s);
    }
});
