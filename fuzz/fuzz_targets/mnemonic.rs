//! A recovery phrase typed by a person (restore, `createwallet` with a mnemonic).
#![no_main]
use ltr_wallet::Mnemonic;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    if let Ok(m) = Mnemonic::parse(s) {
        let again = Mnemonic::parse(&m.phrase()).expect("own phrase parses");
        assert_eq!(again.phrase(), m.phrase());
    }
});
