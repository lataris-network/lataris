//! File stamps (docs/WALLET.md, "File stamps"): a data-carrier output (version 0x00, SPEC §4)
//! that commits to a file by its hash, so anyone holding the file can later show that it existed
//! when the block holding the stamp was made. Not consensus: to the chain a stamp is a data
//! carrier like any other, inside the [LOCK-1] and [POL-2] limits (value 0, at most 80 bytes, one
//! per standard transaction).
//!
//! The program is 37 bytes:
//!
//! ```text
//! "LTRS" ‖ 0x01 ‖ TaggedHash("LTR/stamp", file)
//! ```
//!
//! where `TaggedHash(tag, x) = SHA256(SHA256(tag) ‖ SHA256(tag) ‖ x)` is [HASH-1]'s construction.
//! The four-byte marker and the version byte tell stamps from other data; the tag keeps the
//! digest apart from every other hash. Only the digest is ever sent or published, never the file.
//! Vectors: `testdata/wallet/stamp.json` (`scripts/vectors/stamp_ref.py`), checked here and by
//! the explorer's page.

pub use ltr_crypto::Hash256;
use ltr_crypto::{Sha256Writer, sha256};

use crate::lock::{LockKind, OutputLock};
use crate::transaction::Transaction;

/// The tag of a stamp's digest.
pub const TAG: &str = "LTR/stamp";
/// The first four bytes of a stamp's program.
pub const MARKER: [u8; 4] = *b"LTRS";
/// The format version that follows the marker.
pub const VERSION: u8 = 1;
/// A stamp's program length: marker, version, digest.
pub const PAYLOAD_LEN: usize = MARKER.len() + 1 + 32;

/// The digest of a file, fed in pieces (a file is read in chunks, never whole).
#[derive(Clone)]
pub struct StampHasher(Sha256Writer);

impl StampHasher {
    /// Start a digest.
    pub fn new() -> Self {
        let t = sha256(TAG.as_bytes());
        let mut w = Sha256Writer::new();
        w.update(t.as_bytes());
        w.update(t.as_bytes());
        Self(w)
    }

    /// Absorb the next bytes of the file.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The digest.
    pub fn finalize(self) -> Hash256 {
        self.0.finalize()
    }
}

impl Default for StampHasher {
    fn default() -> Self {
        Self::new()
    }
}

/// The digest of `file`, whole.
pub fn digest(file: &[u8]) -> Hash256 {
    let mut h = StampHasher::new();
    h.update(file);
    h.finalize()
}

/// The digest of everything `r` yields, read in 64 KiB pieces.
pub fn digest_reader(mut r: impl std::io::Read) -> std::io::Result<Hash256> {
    let mut h = StampHasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(h.finalize()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        h.update(buf.get(..n).unwrap_or_default());
    }
}

/// The program of the stamp of `digest`.
pub fn payload(digest: &Hash256) -> [u8; PAYLOAD_LEN] {
    let mut out = [0u8; PAYLOAD_LEN];
    let (head, rest) = out.split_at_mut(MARKER.len());
    head.copy_from_slice(&MARKER);
    let (version, tail) = rest.split_at_mut(1);
    version.copy_from_slice(&[VERSION]);
    tail.copy_from_slice(digest.as_bytes());
    out
}

/// The data-carrier lock of the stamp of `digest`.
pub fn lock(digest: &Hash256) -> OutputLock {
    OutputLock {
        version: crate::lock::VERSION_DATA,
        program: payload(digest).to_vec(),
    }
}

/// The digest a data-carrier program stamps, if it is a stamp: exactly [`PAYLOAD_LEN`] bytes,
/// [`MARKER`], then [`VERSION`].
pub fn parse(program: &[u8]) -> Option<Hash256> {
    if program.len() != PAYLOAD_LEN {
        return None;
    }
    let (head, rest) = program.split_at(MARKER.len());
    let (version, digest) = rest.split_first()?;
    (head == MARKER && *version == VERSION)
        .then(|| Hash256::from_slice(digest))
        .flatten()
}

/// The digest `lock` stamps, if it is a stamp's data carrier.
pub fn of_lock(lock: &OutputLock) -> Option<Hash256> {
    match lock.kind() {
        LockKind::DataCarrier(program) => parse(program),
        _ => None,
    }
}

/// The first stamp output of `tx`: its index and the digest. One per transaction is all that is
/// read (a standard transaction carries at most one data carrier, [POL-2]).
pub fn first_in(tx: &Transaction) -> Option<(u32, Hash256)> {
    tx.outputs.iter().enumerate().find_map(|(n, o)| {
        let d = of_lock(&o.lock)?;
        Some((u32::try_from(n).ok()?, d))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::amount::Amount;
    use crate::transaction::TxOut;

    const VECTORS: &str = include_str!("../../../testdata/wallet/stamp.json");

    fn file_of(v: &serde_json::Value) -> Vec<u8> {
        if let Some(t) = v["text"].as_str() {
            return t.as_bytes().to_vec();
        }
        if let Some(h) = v["hex"].as_str() {
            return hex::decode(h).unwrap();
        }
        let one = hex::decode(v["repeat_hex"].as_str().unwrap()).unwrap();
        one.repeat(usize::try_from(v["count"].as_u64().unwrap()).unwrap())
    }

    #[test]
    fn the_format_matches_the_shared_vectors() {
        let v: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
        assert_eq!(v["tag"], TAG);
        assert_eq!(v["marker_hex"], hex::encode(MARKER));
        assert_eq!(v["version"], VERSION);
        assert_eq!(v["payload_len"], PAYLOAD_LEN);
        let files = v["files"].as_array().unwrap();
        assert!(files.len() >= 10);
        for f in files {
            let name = f["name"].as_str().unwrap();
            let file = file_of(f);
            let d = digest(&file);
            assert_eq!(d.to_string(), f["digest"].as_str().unwrap(), "{name}");
            let p = payload(&d);
            assert_eq!(hex::encode(p), f["payload"].as_str().unwrap(), "{name}");
            assert_eq!(parse(&p), Some(d), "{name}");
            // In uneven pieces, as a file is read.
            let mut h = StampHasher::new();
            for piece in file.chunks(7) {
                h.update(piece);
            }
            assert_eq!(h.finalize(), d, "{name} in pieces");
            assert_eq!(digest_reader(file.as_slice()).unwrap(), d, "{name} read");
        }
        for n in v["not_stamps"].as_array().unwrap() {
            let program = hex::decode(n["program"].as_str().unwrap()).unwrap();
            assert_eq!(parse(&program), None, "{}", n["name"]);
        }
    }

    #[test]
    fn a_stamp_is_a_data_carrier_within_the_size_limit() {
        // A stamp is a data carrier under [LOCK-1] and the 80-byte program limit of SPEC §4.
        let d = digest(b"x");
        let l = lock(&d);
        assert!(l.is_unspendable());
        assert!(l.program.len() <= crate::lock::MAX_PROGRAM_LEN);
        assert_eq!(OutputLock::data(&payload(&d)), Some(l.clone()));
        assert_eq!(of_lock(&l), Some(d));
        // The same bytes under another version are not a stamp.
        let other = OutputLock {
            version: crate::lock::VERSION_P2PQH,
            program: l.program.clone(),
        };
        assert_eq!(of_lock(&other), None);
    }

    #[test]
    fn the_first_stamp_of_a_transaction_is_found() {
        let (a, b) = (digest(b"a"), digest(b"b"));
        let out = |lock: OutputLock| TxOut {
            value: Amount::ZERO,
            lock,
        };
        let tx = Transaction {
            version: 2,
            inputs: Vec::new(),
            outputs: vec![
                out(OutputLock::data(b"LTRS").unwrap()),
                out(lock(&a)),
                out(lock(&b)),
            ],
            lock_time: 0,
        };
        assert_eq!(first_in(&tx), Some((1, a)));
        let none = Transaction {
            outputs: vec![out(OutputLock::data(&[0; 37]).unwrap())],
            ..tx
        };
        assert_eq!(first_in(&none), None);
    }
}
