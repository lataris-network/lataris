//! Bech32m addresses ([ADDR-1]).
//!
//! Versions 0x01 (P2PQH) and 0x02 (P2PQMS) have addresses everywhere. Versions 0x03 (P2SLH,
//! `lt1r…`) and 0x04 (hybrid, `lt1y…`) have addresses only where savings outputs are active
//! (ADR 0020, option A): this crate knows no chain state, so the caller says which of them are
//! active ([`ActiveVersions`]). Version 0x05 (policy tree, `lt19…`, [PT-TREE]) likewise, only
//! where the caller says [PT-TREE] is active; otherwise it is refused as an unsupported version.
//! [`Address::from_str`], [`Address::parse_for`] and [`Address::from_lock`] take none of them as
//! active. Every other version is refused.

use std::fmt;
use std::str::FromStr;

use bech32::{Fe32, Hrp, segwit};

use crate::lock::{
    LockKind, OutputLock, VERSION_P2HYB, VERSION_P2PQH, VERSION_P2PQMS, VERSION_P2SLH,
    VERSION_POLICY_TREE,
};
use crate::network::Network;

/// What an address pays to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AddressKind {
    /// Single ML-DSA-65 key (version 1).
    P2pqh,
    /// M-of-N policy (version 2).
    P2pqms,
    /// Single SLH-DSA-SHA2-128s key (version 3, [LOCK-6]); only where savings outputs are active.
    P2slh,
    /// ML-DSA-65 and SLH-DSA-SHA2-128s keys, both required (version 4, [LOCK-7]); only where
    /// savings outputs are active.
    P2hyb,
    /// The root of a policy tree (version 5, [PT-TREE]); only where policy trees are active.
    PolicyTree,
}

impl AddressKind {
    /// Every kind, in version order.
    pub const ALL: [Self; 5] = [
        Self::P2pqh,
        Self::P2pqms,
        Self::P2slh,
        Self::P2hyb,
        Self::PolicyTree,
    ];

    /// The output version.
    pub const fn version(self) -> u8 {
        match self {
            Self::P2pqh => VERSION_P2PQH,
            Self::P2pqms => VERSION_P2PQMS,
            Self::P2slh => VERSION_P2SLH,
            Self::P2hyb => VERSION_P2HYB,
            Self::PolicyTree => VERSION_POLICY_TREE,
        }
    }

    /// The kind of an output version that has an address form on some network.
    pub const fn from_version(v: u8) -> Option<Self> {
        match v {
            VERSION_P2PQH => Some(Self::P2pqh),
            VERSION_P2PQMS => Some(Self::P2pqms),
            VERSION_P2SLH => Some(Self::P2slh),
            VERSION_P2HYB => Some(Self::P2hyb),
            VERSION_POLICY_TREE => Some(Self::PolicyTree),
            _ => None,
        }
    }

    /// The name the APIs and the SDKs use: `p2pqh`, `p2pqms`, `p2slh`, `p2hyb` or `p2pt`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::P2pqh => "p2pqh",
            Self::P2pqms => "p2pqms",
            Self::P2slh => "p2slh",
            Self::P2hyb => "p2hyb",
            Self::PolicyTree => "p2pt",
        }
    }

    /// A savings kind (version 3 or 4), whose address exists only where it is active.
    pub const fn is_savings(self) -> bool {
        matches!(self, Self::P2slh | Self::P2hyb)
    }

    /// A kind whose address exists only where the caller says it is active: the savings kinds
    /// and the policy tree.
    pub const fn needs_activation(self) -> bool {
        matches!(self, Self::P2slh | Self::P2hyb | Self::PolicyTree)
    }
}

/// Which savings versions (0x03, 0x04) the caller says are active on the address's network
/// (ADR 0020). Versions 0x01 and 0x02 are always accepted and no other version ever is. A caller
/// with chain state passes the activation of the next block ([LOCK-6], [LOCK-7]); one without
/// passes what it was told, and [`Self::NONE`] by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ActiveVersions {
    p2slh: bool,
    p2hyb: bool,
    policy_tree: bool,
}

impl ActiveVersions {
    /// Versions 1 and 2 only: savings and policy-tree addresses are refused.
    pub const NONE: Self = Self {
        p2slh: false,
        p2hyb: false,
        policy_tree: false,
    };
    /// Versions 1 to 4: savings outputs are active (policy trees are not).
    pub const SAVINGS: Self = Self {
        p2slh: true,
        p2hyb: true,
        policy_tree: false,
    };

    /// [`Self::SAVINGS`] when `active`, else [`Self::NONE`].
    pub const fn savings(active: bool) -> Self {
        if active { Self::SAVINGS } else { Self::NONE }
    }

    /// These versions, with version 5 (policy tree, [PT-TREE]) accepted or not: a caller with
    /// chain state passes whether [PT-TREE] is active for the next block.
    #[must_use]
    pub const fn with_policy_tree(self, active: bool) -> Self {
        Self {
            policy_tree: active,
            ..self
        }
    }

    /// From a list of versions: 3 and 4 make those active; 1 and 2 (always active) are allowed;
    /// any other version is refused with [`AddressError::UnsupportedVersion`].
    pub fn from_versions(versions: &[u8]) -> Result<Self, AddressError> {
        let mut out = Self::NONE;
        for &v in versions {
            match v {
                VERSION_P2PQH | VERSION_P2PQMS => {}
                VERSION_P2SLH => out.p2slh = true,
                VERSION_P2HYB => out.p2hyb = true,
                other => return Err(AddressError::UnsupportedVersion(other)),
            }
        }
        Ok(out)
    }

    /// Whether addresses of output version `v` are accepted.
    pub const fn contains(self, v: u8) -> bool {
        match v {
            VERSION_P2PQH | VERSION_P2PQMS => true,
            VERSION_P2SLH => self.p2slh,
            VERSION_P2HYB => self.p2hyb,
            VERSION_POLICY_TREE => self.policy_tree,
            _ => false,
        }
    }

    const fn allows(self, kind: AddressKind) -> bool {
        self.contains(kind.version())
    }
}

/// A Lataris address: network, kind and 32-byte program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    network: Network,
    kind: AddressKind,
    program: [u8; 32],
}

/// Errors parsing an address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// Bad Bech32m string (checksum, characters, case, padding or variant).
    #[error("not a valid bech32m address: {0}")]
    Encoding(String),
    /// The prefix names no known network.
    #[error("unknown address prefix {0:?}")]
    UnknownHrp(String),
    /// The address belongs to another network.
    #[error("address is for {}, expected {}", .found.user_name(), .expected.user_name())]
    WrongNetwork {
        /// Network the caller expected.
        expected: Network,
        /// Network the address is for.
        found: Network,
    },
    /// The version has no address form.
    #[error("unsupported address version {0}")]
    UnsupportedVersion(u8),
    /// A savings address (version 3 or 4) where the caller did not say savings outputs are
    /// active (ADR 0020).
    #[error(
        "savings address (version {version}) refused: savings outputs are not active on \
         {network} for this software"
    )]
    NotActive {
        /// The address's version.
        version: u8,
        /// The address's network.
        network: Network,
    },
    /// The program is not 32 bytes.
    #[error("address program must be 32 bytes, got {0}")]
    ProgramLength(usize),
}

impl Address {
    /// An address for `lock` on `network`, taking no savings version as active. `None` for locks
    /// without an address form there.
    pub fn from_lock(lock: &OutputLock, network: Network) -> Option<Self> {
        Self::from_lock_active(lock, network, ActiveVersions::NONE)
    }

    /// An address for `lock` on `network`, where `active` says which savings versions have
    /// addresses. `None` for locks without an address form there: data carriers, malformed
    /// locks, reserved versions, and savings locks that are not active (a reserved 0x03 or 0x04
    /// output on a network without them gets no address).
    pub fn from_lock_active(
        lock: &OutputLock,
        network: Network,
        active: ActiveVersions,
    ) -> Option<Self> {
        let (kind, program) = match lock.kind() {
            LockKind::P2pqh(p) => (AddressKind::P2pqh, *p),
            LockKind::P2pqms(p) => (AddressKind::P2pqms, *p),
            LockKind::Reserved => {
                let kind =
                    AddressKind::from_version(lock.version).filter(|k| k.needs_activation())?;
                (kind, <[u8; 32]>::try_from(lock.program.as_slice()).ok()?)
            }
            _ => return None,
        };
        active.allows(kind).then_some(Self {
            network,
            kind,
            program,
        })
    }

    /// The output lock this address pays to.
    pub fn lock(&self) -> OutputLock {
        OutputLock {
            version: self.kind.version(),
            program: self.program.to_vec(),
        }
    }

    /// The network.
    pub const fn network(&self) -> Network {
        self.network
    }

    /// The kind.
    pub const fn kind(&self) -> AddressKind {
        self.kind
    }

    /// The 32-byte program.
    pub const fn program(&self) -> &[u8; 32] {
        &self.program
    }

    /// Parse an address and require it to be for `network`, taking no savings version as
    /// active.
    pub fn parse_for(s: &str, network: Network) -> Result<Self, AddressError> {
        Self::parse_for_active(s, network, ActiveVersions::NONE)
    }

    /// Parse any network's address, accepting the savings versions `active` names.
    pub fn parse_active(s: &str, active: ActiveVersions) -> Result<Self, AddressError> {
        Self::decode(s)?.gate(active)
    }

    /// Parse an address, require it to be for `network`, and accept the savings versions
    /// `active` names. The network is checked first, so another network's savings address
    /// reports [`AddressError::WrongNetwork`].
    pub fn parse_for_active(
        s: &str,
        network: Network,
        active: ActiveVersions,
    ) -> Result<Self, AddressError> {
        let addr = Self::decode(s)?;
        if addr.network != network {
            return Err(AddressError::WrongNetwork {
                expected: network,
                found: addr.network,
            });
        }
        addr.gate(active)
    }

    /// `self` if its kind is accepted under `active`.
    fn gate(self, active: ActiveVersions) -> Result<Self, AddressError> {
        if active.allows(self.kind) {
            Ok(self)
        } else if !self.kind.is_savings() {
            // Version 5 where the caller did not say policy trees are active: refused as
            // before [PT-TREE], an unsupported version.
            Err(AddressError::UnsupportedVersion(self.kind.version()))
        } else {
            Err(AddressError::NotActive {
                version: self.kind.version(),
                network: self.network,
            })
        }
    }

    /// Decode any network's address of any kind, before the activation check. `segwit::decode`
    /// enforces the checksum variant (Bech32m for versions ≥ 1), single case and zero padding;
    /// the rest is checked here.
    fn decode(s: &str) -> Result<Self, AddressError> {
        let (hrp, version, program) =
            segwit::decode(s).map_err(|e| AddressError::Encoding(e.to_string()))?;
        let hrp_lower = hrp.to_lowercase();
        let network = Network::from_hrp(&hrp_lower).ok_or(AddressError::UnknownHrp(hrp_lower))?;
        let v = version.to_u8();
        let kind = AddressKind::from_version(v).ok_or(AddressError::UnsupportedVersion(v))?;
        let program = <[u8; 32]>::try_from(program.as_slice())
            .map_err(|_| AddressError::ProgramLength(program.len()))?;
        Ok(Self {
            network,
            kind,
            program,
        })
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hrp = Hrp::parse(self.network.hrp()).map_err(|_| fmt::Error)?;
        let version = Fe32::try_from(self.kind.version()).map_err(|_| fmt::Error)?;
        let s = segwit::encode(hrp, version, &self.program).map_err(|_| fmt::Error)?;
        f.write_str(&s)
    }
}

impl FromStr for Address {
    type Err = AddressError;

    /// Parse any network's address, taking no savings version as active
    /// ([`Address::parse_active`] with [`ActiveVersions::NONE`]).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_active(s, ActiveVersions::NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: AddressKind, network: Network) -> Address {
        Address {
            network,
            kind,
            program: core::array::from_fn(|i| u8::try_from(i).expect("< 32")),
        }
    }

    #[test]
    fn round_trip_every_network_and_kind() {
        for network in Network::ALL {
            for kind in AddressKind::ALL {
                let a = sample(kind, network);
                let s = a.to_string();
                assert!(s.starts_with(&format!("{}1", network.hrp())), "{s}");
                let active = ActiveVersions::SAVINGS.with_policy_tree(true);
                assert_eq!(Address::parse_active(&s, active), Ok(a));
                assert_eq!(
                    Address::parse_active(&s.to_uppercase(), active),
                    Ok(a),
                    "uppercase is valid"
                );
                assert_eq!(
                    Address::from_lock_active(&a.lock(), network, active),
                    Some(a)
                );
                assert_eq!(AddressKind::from_version(kind.version()), Some(kind));
                // Without the caller's word, only versions 1 and 2 have addresses.
                assert_eq!(
                    s.parse::<Address>().is_ok(),
                    !kind.needs_activation(),
                    "{s}"
                );
                assert_eq!(
                    Address::from_lock(&a.lock(), network).is_some(),
                    !kind.needs_activation()
                );
            }
        }
    }

    /// Vectors from the independent BIP350 reference in `scripts/vectors/bech32m_ref.py`.
    #[test]
    fn reference_vectors() {
        // covers: [ADDR-1]
        assert_eq!(
            sample(AddressKind::P2pqh, Network::Main).to_string(),
            "lt1pqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s3um0hy"
        );
        assert_eq!(
            sample(AddressKind::P2pqms, Network::Devnet).to_string(),
            "tlt1zqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sccs8gq"
        );
        let sevens = Address {
            network: Network::Regtest,
            kind: AddressKind::P2pqh,
            program: [7; 32],
        };
        assert_eq!(
            sevens.to_string(),
            "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz"
        );
        // ADR 0020, option A: versions 3 and 4 in the data part, same HRPs.
        let active = ActiveVersions::SAVINGS;
        for (kind, network, text) in [
            (
                AddressKind::P2slh,
                Network::Main,
                "lt1rqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sx2j9y3",
            ),
            (
                AddressKind::P2hyb,
                Network::Main,
                "lt1yqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sfje79e",
            ),
            (
                AddressKind::P2slh,
                Network::Regtest,
                "rlt1rqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0szm9g7f",
            ),
            (
                AddressKind::P2hyb,
                Network::Devnet,
                "tlt1yqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sgtte5k",
            ),
        ] {
            assert_eq!(sample(kind, network).to_string(), text);
            assert_eq!(
                Address::parse_for_active(text, network, active),
                Ok(sample(kind, network))
            );
        }
        // Same payload with the plain Bech32 checksum: BIP350 requires rejecting it.
        assert!(
            "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurscfejvq"
                .parse::<Address>()
                .is_err()
        );
    }

    #[test]
    fn non_zero_padding_is_rejected() {
        // covers: [ADDR-1]
        // Found in review: untested. A hand-rolled Bech32m encoder (BIP350), so the
        // padding bits can be set; with zero padding it must agree with the real one.
        const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
        fn polymod(values: &[u8]) -> u32 {
            const GEN: [u32; 5] = [
                0x3b6a_57b2,
                0x2650_8e6d,
                0x1ea1_19fa,
                0x3d42_33dd,
                0x2a14_62b3,
            ];
            let mut chk = 1u32;
            for v in values {
                let top = chk >> 25;
                chk = ((chk & 0x01ff_ffff) << 5) ^ u32::from(*v);
                for (i, g) in GEN.iter().enumerate() {
                    if (top >> i) & 1 == 1 {
                        chk ^= g;
                    }
                }
            }
            chk
        }
        fn encode(hrp: &str, data: &[u8]) -> String {
            let mut values: Vec<u8> = hrp.bytes().map(|c| c >> 5).collect();
            values.push(0);
            values.extend(hrp.bytes().map(|c| c & 31));
            values.extend_from_slice(data);
            values.extend_from_slice(&[0; 6]);
            let m = polymod(&values) ^ 0x2bc8_30a3;
            let mut out = format!("{hrp}1");
            for &d in data {
                out.push(char::from(CHARSET[usize::from(d)]));
            }
            for i in 0..6 {
                out.push(char::from(CHARSET[((m >> (5 * (5 - i))) & 31) as usize]));
            }
            out
        }
        // Version 1, then 32 zero bytes as 52 five-bit groups: the last 4 bits are padding.
        let mut data = vec![1u8];
        data.extend_from_slice(&[0; 52]);
        let zero_pad = encode("rlt", &data);
        let real = Address {
            network: Network::Regtest,
            kind: AddressKind::P2pqh,
            program: [0; 32],
        }
        .to_string();
        assert_eq!(zero_pad, real, "the test encoder matches");
        assert!(zero_pad.parse::<Address>().is_ok());
        *data.last_mut().expect("data") = 1; // a padding bit set
        let bad = encode("rlt", &data);
        assert!(
            matches!(bad.parse::<Address>(), Err(AddressError::Encoding(_))),
            "{bad}"
        );
    }

    #[test]
    fn rejections() {
        // covers: [ADDR-1]
        let good = sample(AddressKind::P2pqh, Network::Regtest).to_string();
        // Wrong network.
        assert!(matches!(
            Address::parse_for(&good, Network::Main),
            Err(AddressError::WrongNetwork { .. })
        ));
        // The message names the public test network as people know it.
        let testnet = sample(AddressKind::P2pqh, Network::Devnet).to_string();
        assert_eq!(
            Address::parse_for(&testnet, Network::Main)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Err("address is for testnet, expected main".to_owned())
        );
        // Checksum error.
        let mut bad = good.clone().into_bytes();
        let last = bad.len() - 1;
        bad[last] = if bad[last] == b'q' { b'p' } else { b'q' };
        assert!(
            String::from_utf8(bad)
                .expect("ascii")
                .parse::<Address>()
                .is_err()
        );
        // Mixed case.
        let mixed = format!("{}{}", good[..5].to_uppercase(), &good[5..]);
        assert!(mixed.parse::<Address>().is_err());
        // Unknown HRP.
        let hrp = Hrp::parse("rlt").expect("hrp");
        let other = segwit::encode(Hrp::parse("bc").expect("hrp"), Fe32::P, &[0; 32]).expect("enc");
        assert!(matches!(
            other.parse::<Address>(),
            Err(AddressError::UnknownHrp(_))
        ));
        // Wrong program length (20 bytes), also for a savings version that is active.
        let short = segwit::encode(hrp, Fe32::P, &[0; 20]).expect("enc");
        assert!(matches!(
            short.parse::<Address>(),
            Err(AddressError::ProgramLength(20))
        ));
        let short4 = segwit::encode(hrp, Fe32::Y, &[0; 20]).expect("enc");
        assert_eq!(
            Address::parse_active(&short4, ActiveVersions::SAVINGS),
            Err(AddressError::ProgramLength(20))
        );
        // Unsupported version (5): refused whatever the caller says is active (ADR 0020).
        let v5 = segwit::encode(hrp, Fe32::_9, &[0; 32]).expect("enc");
        assert_eq!(
            Address::parse_active(&v5, ActiveVersions::SAVINGS),
            Err(AddressError::UnsupportedVersion(5))
        );
        for v in [5u8, 6, 16] {
            let s = segwit::encode(hrp, Fe32::try_from(v).expect("fe"), &[0; 32]).expect("enc");
            assert_eq!(
                Address::parse_for_active(&s, Network::Regtest, ActiveVersions::SAVINGS),
                Err(AddressError::UnsupportedVersion(v)),
                "{s}"
            );
        }
    }

    #[test]
    fn policy_tree_addresses_only_where_the_caller_says_they_are_active() {
        // covers: [ADDR-1] [PT-TREE]
        let a = sample(AddressKind::PolicyTree, Network::Regtest);
        let s = a.to_string();
        assert!(s.starts_with("rlt19"), "{s}");
        assert_eq!(AddressKind::from_version(5), Some(AddressKind::PolicyTree));
        assert_eq!(AddressKind::PolicyTree.name(), "p2pt");
        assert!(!AddressKind::PolicyTree.is_savings());
        let on = ActiveVersions::NONE.with_policy_tree(true);
        assert!(on.contains(5) && !on.contains(3) && !on.contains(4));
        assert_eq!(Address::parse_for_active(&s, Network::Regtest, on), Ok(a));
        assert_eq!(a.lock().version, 5);
        let lock = OutputLock::policy_tree(&ltr_crypto::Hash256::from_bytes(*a.program()));
        assert_eq!(
            Address::from_lock_active(&lock, Network::Regtest, on),
            Some(a)
        );
        // Not told: refused as an unsupported version, as before (the vectors of
        // packages/sdk/vectors/wal8.json keep their reason), even with savings active.
        for active in [ActiveVersions::NONE, ActiveVersions::SAVINGS] {
            assert_eq!(
                Address::parse_for_active(&s, Network::Regtest, active),
                Err(AddressError::UnsupportedVersion(5))
            );
            assert_eq!(
                Address::from_lock_active(&lock, Network::Regtest, active),
                None
            );
        }
        assert_eq!(
            s.parse::<Address>(),
            Err(AddressError::UnsupportedVersion(5))
        );
        // A version 5 lock that is not 32 bytes has no address, active or not.
        let short = OutputLock {
            version: 5,
            program: vec![0; 31],
        };
        assert_eq!(
            Address::from_lock_active(&short, Network::Regtest, on),
            None
        );
        // The savings switch does not turn the tree on, nor the reverse.
        assert_eq!(
            ActiveVersions::SAVINGS.with_policy_tree(false),
            ActiveVersions::SAVINGS
        );
        assert!(!ActiveVersions::SAVINGS.contains(5));
        // `from_versions` names savings versions only: 5 is turned on by `with_policy_tree`.
        assert_eq!(
            ActiveVersions::from_versions(&[5]),
            Err(AddressError::UnsupportedVersion(5))
        );
    }

    #[test]
    fn savings_addresses_only_where_the_caller_says_they_are_active() {
        // covers: [ADDR-1]
        for kind in [AddressKind::P2slh, AddressKind::P2hyb] {
            let a = sample(kind, Network::Main);
            let s = a.to_string();
            let v = kind.version();
            let refused = Err(AddressError::NotActive {
                version: v,
                network: Network::Main,
            });
            // Inactive (the default): refused by every entry point, saying why.
            assert_eq!(s.parse::<Address>(), refused);
            assert_eq!(Address::parse_for(&s, Network::Main), refused);
            assert_eq!(
                Address::parse_for_active(&s, Network::Main, ActiveVersions::NONE),
                refused
            );
            assert!(
                refused
                    .clone()
                    .unwrap_err()
                    .to_string()
                    .contains("savings outputs are not active on main")
            );
            // A reserved 0x03/0x04 output where savings are inactive gets no address.
            assert_eq!(Address::from_lock(&a.lock(), Network::Main), None);
            // Active: accepted, and it pays the version-3/4 lock with the same program.
            let got = Address::parse_for_active(&s, Network::Main, ActiveVersions::SAVINGS)
                .expect("active");
            assert_eq!(got.kind(), kind);
            assert_eq!(got.lock().version, v);
            assert_eq!(got.lock().program, a.program().to_vec());
            // The network is checked before activation.
            assert!(matches!(
                Address::parse_for_active(&s, Network::Regtest, ActiveVersions::SAVINGS),
                Err(AddressError::WrongNetwork { .. })
            ));
        }
        // One version active, the other not.
        let only_hybrid = ActiveVersions::from_versions(&[4]).expect("4");
        assert!(only_hybrid.contains(4) && !only_hybrid.contains(3));
        let p2slh = sample(AddressKind::P2slh, Network::Regtest).to_string();
        let hybrid = sample(AddressKind::P2hyb, Network::Regtest).to_string();
        assert!(Address::parse_active(&hybrid, only_hybrid).is_ok());
        assert!(matches!(
            Address::parse_active(&p2slh, only_hybrid),
            Err(AddressError::NotActive { version: 3, .. })
        ));
        // The list names savings versions only: 1 and 2 are always on, others are refused.
        assert_eq!(
            ActiveVersions::from_versions(&[1, 2, 3, 4]),
            Ok(ActiveVersions::SAVINGS)
        );
        assert_eq!(ActiveVersions::from_versions(&[]), Ok(ActiveVersions::NONE));
        assert_eq!(
            ActiveVersions::from_versions(&[3, 5]),
            Err(AddressError::UnsupportedVersion(5))
        );
        assert_eq!(ActiveVersions::default(), ActiveVersions::NONE);
        assert_eq!(ActiveVersions::savings(true), ActiveVersions::SAVINGS);
        for v in [0u8, 5, 16, 255] {
            assert!(!ActiveVersions::SAVINGS.contains(v));
        }
        // A data carrier or a lock of the wrong length never has an address.
        for lock in [
            OutputLock {
                version: 0,
                program: vec![0; 32],
            },
            OutputLock {
                version: 4,
                program: vec![0; 31],
            },
            OutputLock {
                version: 5,
                program: vec![0; 32],
            },
        ] {
            assert_eq!(
                Address::from_lock_active(&lock, Network::Regtest, ActiveVersions::SAVINGS),
                None,
                "{lock:?}"
            );
        }
    }
}
