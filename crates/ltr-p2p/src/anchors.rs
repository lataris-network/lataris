//! Anchor connections ([P2P-15]): the automatic outbound peers a node had when it stopped,
//! dialled first when it starts again, so an attacker who fills the address manager while the
//! node is down does not choose all of its first connections.

use std::net::SocketAddr;

use ltr_primitives::encode::{DecodeError, Reader, write_vec};

use crate::wire::TimedAddr;

/// File name, in the node's directory.
pub const ANCHORS_FILE: &str = "anchors.dat";
/// How many anchors are kept.
pub const MAX_ANCHORS: usize = 2;
const FILE_MAGIC: &[u8; 8] = b"LTRANCH1";

/// The saved form: the magic, then a list of addresses (the time and services fields are zero).
pub fn serialize(addrs: &[SocketAddr]) -> Vec<u8> {
    let list: Vec<TimedAddr> = addrs
        .iter()
        .take(MAX_ANCHORS)
        .map(|a| TimedAddr {
            time: 0,
            services: 0,
            addr: *a,
        })
        .collect();
    let mut out = FILE_MAGIC.to_vec();
    write_vec(&mut out, &list);
    out
}

/// Load the saved form: at most [`MAX_ANCHORS`] addresses, with time and services zero (one encoding).
pub fn deserialize(bytes: &[u8]) -> Result<Vec<SocketAddr>, DecodeError> {
    let mut r = Reader::new(bytes);
    if r.take(FILE_MAGIC.len())? != FILE_MAGIC {
        return Err(DecodeError::Invalid("not an anchors.dat file"));
    }
    let n = r.length("anchors", MAX_ANCHORS)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let a = <TimedAddr as ltr_primitives::encode::Decode>::decode_from(&mut r)?;
        if a.time != 0 || a.services != 0 {
            return Err(DecodeError::Invalid("anchors carry no time or services"));
        }
        out.push(a.addr);
    }
    r.finish()?;
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_limits() {
        // covers: [P2P-15]
        let a: Vec<SocketAddr> = vec![
            "10.1.2.3:47333".parse().unwrap(),
            "[2001:db8::1]:9".parse().unwrap(),
        ];
        assert_eq!(deserialize(&serialize(&a)).unwrap(), a);
        let three = [a[0], a[1], "10.9.9.9:1".parse().unwrap()];
        assert_eq!(
            deserialize(&serialize(&three)).unwrap(),
            a,
            "only two are kept"
        );
        let mut long = serialize(&a);
        long[8] = 3;
        assert!(
            deserialize(&long).is_err(),
            "a file claiming three is refused"
        );
        assert!(deserialize(b"LTRPEER1\x00").is_err());
        let mut timed = serialize(&a);
        timed[9] = 1;
        assert!(deserialize(&timed).is_err(), "a non-zero time is refused");
        let mut trailing = serialize(&a);
        trailing.push(0);
        assert!(deserialize(&trailing).is_err());
    }
}
