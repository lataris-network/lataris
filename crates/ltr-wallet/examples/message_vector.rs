//! Generates `testdata/wallet/message.json`, the message-signature vector of SPEC [WAL-11]:
//!
//! ```text
//! cargo run -p ltr-wallet --example message_vector > testdata/wallet/message.json
//! ```
//!
//! The signature is deterministic ML-DSA (`rnd = 0`), so the file is the same on every run; the
//! wallet itself signs hedged. `crates/ltr-wallet/src/message.rs` checks the file equals this
//! output, and `scripts/vectors/message_ref.py` verifies it independently (plain-Python ML-DSA).

#![allow(clippy::print_stdout)]

use std::process::ExitCode;

fn main() -> ExitCode {
    match ltr_wallet::message::vector_json() {
        Ok(v) => match serde_json::to_string_pretty(&v) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(_) => ExitCode::FAILURE,
        },
        Err(_) => ExitCode::FAILURE,
    }
}
