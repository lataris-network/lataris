//! Bech32m addresses ([ADDR-1], BIP350), checked in full.
//!
//! What is accepted is decided by `ltr-primitives` (`Address::parse_for_active`), the node's own
//! parser, so the address versions it knows, and the savings versions of ADR 0020 when the caller
//! says they are active, arrive here with it. Before that, the text is checked here in the order of
//! `packages/sdk/src/address.ts` and `packages/sdk-python/lataris_sdk/address.py` (length and
//! characters, case, separator, checksum and its variant, version, padding, program length, prefix,
//! network), so a refused address names the same reason in all three SDKs.

pub use ltr_primitives::{ActiveVersions, Address, AddressKind};
use ltr_primitives::{AddressError as PrimitivesError, Network, OutputLock};

use crate::error::{AddressError, AddressErrorReason as Reason};

const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GENERATOR: [u32; 5] = [
    0x3b6a_57b2,
    0x2650_8e6d,
    0x1ea1_19fa,
    0x3d42_33dd,
    0x2a14_62b3,
];
const BECH32_CONST: u32 = 1;
const BECH32M_CONST: u32 = 0x2bc8_30a3;
/// The longest segwit-style string BIP173 allows.
pub const MAX_LENGTH: usize = 90;
/// Checksum symbols at the end of the data part.
const CHECKSUM_LEN: usize = 6;

fn polymod(values: impl IntoIterator<Item = u8>) -> u32 {
    let mut chk: u32 = 1;
    for v in values {
        let top = chk >> 25;
        chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(v);
        for (i, g) in GENERATOR.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                chk ^= g;
            }
        }
    }
    chk
}

fn hrp_expand(hrp: &[u8]) -> impl Iterator<Item = u8> + '_ {
    hrp.iter()
        .map(|c| c >> 5)
        .chain(std::iter::once(0))
        .chain(hrp.iter().map(|c| c & 31))
}

/// 5-bit groups as bytes; `None` when the padding is 5 bits or more, or not zero.
fn to_eight(groups: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(groups.len() * 5 / 8);
    let mut acc: u32 = 0;
    let mut bits = 0_u32;
    for g in groups {
        acc = ((acc << 5) | u32::from(*g)) & 0x1fff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xff).unwrap_or_default());
        }
    }
    if bits >= 5 || (acc << (8 - bits)) & 0xff != 0 {
        return None;
    }
    Some(out)
}

/// `ltr-primitives`' refusal as this SDK's reason.
fn from_primitives(e: &PrimitivesError) -> AddressError {
    let message = e.to_string();
    match *e {
        PrimitivesError::Encoding(_) => AddressError::new(Reason::Encoding, message),
        PrimitivesError::UnknownHrp(_) => AddressError::new(Reason::Prefix, message),
        PrimitivesError::WrongNetwork { expected, found } => AddressError {
            reason: Reason::Network,
            message,
            expected: Some(expected),
            found: Some(found),
        },
        PrimitivesError::UnsupportedVersion(_) => AddressError::new(Reason::Version, message),
        PrimitivesError::NotActive { .. } => AddressError::new(Reason::Inactive, message),
        PrimitivesError::ProgramLength(_) => AddressError::new(Reason::Length, message),
    }
}

/// Parse an address with versions 1 and 2 only (savings versions are refused with reason
/// `inactive`) and, when `network` is given, require it to be for that network. See
/// [`parse_address_with`].
pub fn parse_address(text: &str, network: Option<Network>) -> Result<Address, AddressError> {
    parse_address_with(text, network, ActiveVersions::NONE)
}

/// Parse an address and, when `network` is given, require it to be for that network. `active` says
/// which savings versions (3 and 4, ADR 0020) the caller knows to be active; versions 1 and 2 are
/// always accepted. Whether savings outputs are active on a network is a consensus fact the caller
/// must know: this SDK never assumes it.
///
/// Upper-case addresses (as QR codes carry them) are accepted; mixed case is not. The text is taken
/// as it is: surrounding spaces make it invalid. The canonical (lowercase) form is the returned
/// address's `to_string()`.
pub fn parse_address_with(
    text: &str,
    network: Option<Network>,
    active: ActiveVersions,
) -> Result<Address, AddressError> {
    let (lower, hrp_len, payload) = decode(text)?;
    let hrp = lower.get(..hrp_len).unwrap_or_default();
    let Some((&version, groups)) = payload.split_first() else {
        return Err(AddressError::new(
            Reason::Version,
            "unsupported address version (none)",
        ));
    };
    // `ltr-primitives` says which versions have addresses at all, and which of those need the
    // caller's word that they are active.
    // Version 5 (a policy tree) is not a savings version: where the caller has not enabled it,
    // it stays an unsupported version, as the shared vectors say.
    let known = AddressKind::from_version(version);
    if known.is_none() || (known.is_some_and(|k| !k.is_savings()) && !active.contains(version)) {
        return Err(AddressError::new(
            Reason::Version,
            format!("unsupported address version {version}"),
        ));
    }
    if !active.contains(version) {
        return Err(AddressError::new(
            Reason::Inactive,
            format!(
                "address version {version} (a savings address, ADR 0020) is not active: pass it \
                 in the active versions only where it is"
            ),
        ));
    }
    let Some(program) = to_eight(groups) else {
        return Err(AddressError::new(
            Reason::Padding,
            "the address has invalid padding",
        ));
    };
    if program.len() != 32 {
        return Err(AddressError::new(
            Reason::Length,
            format!(
                "the address program must be 32 bytes, got {}",
                program.len()
            ),
        ));
    }
    let Some(found) = Network::from_hrp(hrp) else {
        return Err(AddressError::new(
            Reason::Prefix,
            format!("unknown address prefix {hrp:?}"),
        ));
    };
    if let Some(expected) = network
        && expected != found
    {
        return Err(AddressError {
            reason: Reason::Network,
            message: format!("address is for {found}, expected {expected}"),
            expected: Some(expected),
            found: Some(found),
        });
    }
    // The node's parser has the last word.
    Address::parse_for_active(&lower, found, active).map_err(|e| from_primitives(&e))
}

/// The format checks, in the other SDKs' order: length and characters, case, separator, checksum
/// and its variant. The lowercase text, the length of its prefix, and the data symbols without the
/// checksum.
fn decode(text: &str) -> Result<(String, usize, Vec<u8>), AddressError> {
    if text.is_empty() {
        return Err(AddressError::new(Reason::Encoding, "no address given"));
    }
    if text.len() > MAX_LENGTH {
        return Err(AddressError::new(
            Reason::Encoding,
            "too long to be an address",
        ));
    }
    if text.bytes().any(|b| !(33..=126).contains(&b)) {
        return Err(AddressError::new(
            Reason::Encoding,
            "an address holds only letters and digits",
        ));
    }
    let lower = text.to_ascii_lowercase();
    if text != lower && text != text.to_ascii_uppercase() {
        return Err(AddressError::new(
            Reason::Case,
            "an address is all lowercase or all uppercase, never mixed",
        ));
    }
    let (hrp, data_part) = match lower.rfind('1') {
        Some(sep) if sep >= 1 && lower.len() - sep > CHECKSUM_LEN => (
            lower.get(..sep).unwrap_or_default(),
            lower.get(sep + 1..).unwrap_or_default(),
        ),
        _ => {
            return Err(AddressError::new(
                Reason::Encoding,
                "not a bech32m address (no separator or too short)",
            ));
        }
    };
    let mut data = Vec::with_capacity(data_part.len());
    for c in data_part.bytes() {
        let Some(v) = CHARSET.iter().position(|x| *x == c) else {
            return Err(AddressError::new(
                Reason::Encoding,
                format!("the character {:?} is not used in addresses", char::from(c)),
            ));
        };
        data.push(u8::try_from(v).unwrap_or(u8::MAX));
    }
    let pm = polymod(hrp_expand(hrp.as_bytes()).chain(data.iter().copied()));
    if pm == BECH32_CONST {
        return Err(AddressError::new(
            Reason::Variant,
            "the address has a plain Bech32 checksum; Lataris addresses use Bech32m",
        ));
    }
    if pm != BECH32M_CONST {
        return Err(AddressError::new(
            Reason::Checksum,
            "the address checksum is wrong (a typo?)",
        ));
    }
    data.truncate(data.len() - CHECKSUM_LEN);
    let hrp_len = hrp.len();
    Ok((lower, hrp_len, data))
}

/// True when `text` is a valid address for `network` (versions 1 and 2).
pub fn is_valid_address(text: &str, network: Network) -> bool {
    parse_address(text, Some(network)).is_ok()
}

/// True when `text` is a valid address for `network`, with the savings versions in `active`.
pub fn is_valid_address_with(text: &str, network: Network, active: ActiveVersions) -> bool {
    parse_address_with(text, Some(network), active).is_ok()
}

/// The address of a 32-byte program, for any kind that has addresses (savings kinds included: the
/// caller already holds the program; whether a payer's wallet accepts it is its own check).
pub fn encode_address(
    network: Network,
    kind: AddressKind,
    program: &[u8],
) -> Result<String, AddressError> {
    if program.len() != 32 {
        return Err(AddressError::new(
            Reason::Length,
            format!("the program must be 32 bytes, got {}", program.len()),
        ));
    }
    let lock = OutputLock {
        version: kind.version(),
        program: program.to_vec(),
    };
    Address::from_lock_active(
        &lock,
        network,
        ActiveVersions::SAVINGS.with_policy_tree(true),
    )
    .as_ref()
    .map(ToString::to_string)
    .ok_or_else(|| AddressError::new(Reason::Version, format!("no addresses for {}", kind.name())))
}

/// The versions a caller says are active, from a list such as `[3, 4]` or `[3, 4, 5]`: the savings
/// versions (ADR 0020) and the policy tree, version 5 (ADR 0019, opt-in: without it an address of
/// version 5 is an unsupported version). 1 and 2 are always active and may be listed. Any other
/// version is refused with reason `version`.
pub fn active_versions(versions: &[u8]) -> Result<ActiveVersions, AddressError> {
    let policy_tree = versions.contains(&5);
    let rest: Vec<u8> = versions.iter().copied().filter(|v| *v != 5).collect();
    ActiveVersions::from_versions(&rest)
        .map(|a| a.with_policy_tree(policy_tree))
        .map_err(|e| from_primitives(&e))
}

/// The output version of an address: 1 (P2PQH), 2 (P2PQMS), 3 (P2SLH), 4 (hybrid) or 5 (policy tree).
pub fn version_of(address: &Address) -> u8 {
    address.kind().version()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_the_node() {
        // covers: [ADDR-1]
        for network in Network::ALL {
            for kind in [AddressKind::P2pqh, AddressKind::P2pqms] {
                let text = encode_address(network, kind, &[9; 32]).expect("encodes");
                let parsed = parse_address(&text, Some(network)).expect("parses");
                assert_eq!(parsed.to_string(), text);
                assert_eq!(parsed.kind(), kind);
                assert_eq!(parsed.program(), &[9; 32]);
            }
        }
    }

    #[test]
    fn savings_addresses_need_the_callers_word() {
        // covers: [ADDR-1]
        for (kind, version) in [(AddressKind::P2slh, 3), (AddressKind::P2hyb, 4)] {
            let text = encode_address(Network::Regtest, kind, &[7; 32]).expect("encodes");
            let refused = parse_address(&text, Some(Network::Regtest)).expect_err("inactive");
            assert_eq!(refused.reason, Reason::Inactive, "{text}");
            let only_other = if version == 3 { [4] } else { [3] };
            let other = active_versions(&only_other).expect("3 or 4");
            assert_eq!(
                parse_address_with(&text, None, other).map_err(|e| e.reason),
                Err(Reason::Inactive)
            );
            let on = active_versions(&[3, 4]).expect("3 and 4");
            let parsed = parse_address_with(&text, Some(Network::Regtest), on).expect("active");
            assert_eq!((parsed.kind(), version_of(&parsed)), (kind, version));
            assert_eq!(parsed.to_string(), text);
        }
        for bad in [[0_u8], [6], [16]] {
            let e = active_versions(&bad).expect_err("not an opt-in version");
            assert_eq!(e.reason, Reason::Version);
        }
    }

    #[test]
    fn a_policy_tree_address_needs_the_callers_word() {
        // covers: [ADDR-1], [PT-TREE]
        for network in Network::ALL {
            let text = encode_address(network, AddressKind::PolicyTree, &[7; 32]).expect("encodes");
            for active in [&[][..], &[3, 4][..]] {
                let on = active_versions(active).expect("savings");
                let refused =
                    parse_address_with(&text, Some(network), on).expect_err("unsupported");
                assert_eq!(refused.reason, Reason::Version, "{text}");
            }
            let on = active_versions(&[3, 4, 5]).expect("3, 4 and 5");
            let parsed = parse_address_with(&text, Some(network), on).expect("active");
            assert_eq!(parsed.kind(), AddressKind::PolicyTree);
            assert_eq!((version_of(&parsed), parsed.to_string()), (5, text));
        }
    }

    #[test]
    fn padding_rules() {
        assert_eq!(to_eight(&[0; 52]).map(|v| v.len()), Some(32));
        assert_eq!(to_eight(&[0, 1]), None, "a padding bit set");
        assert_eq!(to_eight(&[0; 9]), None, "5 bits of padding");
    }
}
