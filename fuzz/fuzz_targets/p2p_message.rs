//! Every P2P message: the first byte picks the command, the rest is its payload. Plus the
//! 24-byte frame header.
#![no_main]
use ltr_p2p::wire::{HEADER_LEN, Message, parse_header};
use libfuzzer_sys::fuzz_target;

const COMMANDS: [&str; 28] = [
    "version", "verack", "ping", "pong", "getaddr", "addr", "inv", "getdata", "notfound",
    "getheaders", "headers", "block", "tx", "authreq", "auth", "sendcmpct", "cmpctblock",
    "getblocktxn", "blocktxn", "getcfilters", "cfilter", "getcfheaders", "cfheaders",
    "getcfcheckpt", "cfcheckpt", "sendaddrnet", "addrnet", "unknown",
];

fuzz_target!(|data: &[u8]| {
    if let Ok(h) = <[u8; HEADER_LEN]>::try_from(data.get(..HEADER_LEN).unwrap_or_default()) {
        let _ = parse_header(&h, [0xA7, 0x44, 0x45, 0x56]);
    }
    let Some((sel, payload)) = ltr_fuzz::select(data) else { return };
    let command = COMMANDS[usize::from(sel) % COMMANDS.len()];
    if let Ok(Some(msg)) = Message::decode(command, payload) {
        assert_eq!(msg.command(), command);
        if command == "addrnet" {
            // Entries of unknown networks are skipped by design ([P2P-22]): the decoded message,
            // not the bytes, must survive a round trip.
            let again = Message::decode(command, &msg.payload()).ok().flatten();
            assert_eq!(again.as_ref(), Some(&msg), "addrnet does not round-trip");
        } else {
            assert_eq!(msg.payload(), payload, "non-canonical {command} payload accepted");
        }
    }
});
