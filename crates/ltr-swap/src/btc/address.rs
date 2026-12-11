//! Segwit addresses (BIP173 bech32 for v0, BIP350 bech32m for v1+).

use bech32::{Fe32, Hrp, segwit};

use crate::error::{Result, SwapError};
use crate::net::BtcNetwork;

fn hrp(network: BtcNetwork) -> Result<Hrp> {
    Hrp::parse(network.hrp()).map_err(|e| SwapError::Decode(e.to_string()))
}

/// The address of a segwit `script_pubkey` (`OP_n <program>`) on `network`.
pub fn from_script(script_pubkey: &[u8], network: BtcNetwork) -> Result<String> {
    let bad = || SwapError::Decode("not a segwit output script".into());
    let (&op, rest) = script_pubkey.split_first().ok_or_else(bad)?;
    let (&len, program) = rest.split_first().ok_or_else(bad)?;
    if usize::from(len) != program.len() {
        return Err(bad());
    }
    let version = match op {
        0x00 => 0u8,
        0x51..=0x60 => op - 0x50,
        _ => return Err(bad()),
    };
    let version = Fe32::try_from(version).map_err(|_| bad())?;
    segwit::encode(hrp(network)?, version, program).map_err(|e| SwapError::Decode(e.to_string()))
}

/// The `script_pubkey` of a segwit address of `network`; any other network's address, a legacy
/// address or a malformed one is refused.
pub fn to_script(address: &str, network: BtcNetwork) -> Result<Vec<u8>> {
    // BIP173: all upper case is valid (QR codes); mixed case is not.
    let lower = if address.bytes().any(|b| b.is_ascii_lowercase()) {
        address.to_string()
    } else {
        address.to_ascii_lowercase()
    };
    let (h, version, program) =
        segwit::decode(&lower).map_err(|e| SwapError::Decode(format!("{address}: {e}")))?;
    if h != hrp(network)? {
        return Err(SwapError::Decode(format!(
            "{address} is not a {network:?} address"
        )));
    }
    let v = version.to_u8();
    let op = if v == 0 { 0x00 } else { 0x50 + v };
    let mut s = vec![
        op,
        u8::try_from(program.len()).map_err(|_| SwapError::Decode("program".into()))?,
    ];
    s.extend_from_slice(&program);
    Ok(s)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn bip173_vectors() {
        let s = to_script(
            "BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4",
            BtcNetwork::Main,
        )
        .unwrap();
        assert_eq!(
            hex::encode(&s),
            "0014751e76e8199196d454941c45d1b3a323f1433bd6"
        );
        assert_eq!(
            from_script(&s, BtcNetwork::Main).unwrap(),
            "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
        );
        let s = to_script(
            "tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sl5k7",
            BtcNetwork::Signet,
        )
        .unwrap();
        assert_eq!(
            hex::encode(&s),
            "00201863143c14c5166804bd19203356da136c985678cd4d27a1b8c6329604903262"
        );
    }

    #[test]
    fn taproot_round_trip() {
        let mut s = vec![0x51, 0x20];
        s.extend_from_slice(&[0x42; 32]);
        let a = from_script(&s, BtcNetwork::Regtest).unwrap();
        assert!(a.starts_with("bcrt1p"));
        assert_eq!(to_script(&a, BtcNetwork::Regtest).unwrap(), s);
    }

    #[test]
    fn wrong_network_refused() {
        assert!(
            to_script(
                "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
                BtcNetwork::Signet
            )
            .is_err()
        );
        assert!(to_script("1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2", BtcNetwork::Main).is_err());
        assert!(from_script(&[0x6a, 0x00], BtcNetwork::Main).is_err());
    }
}
