//! The signed maker list (design §5.1): `contrib/makers/<net>.json`, added to by pull request,
//! signed by both release SSH keys and fetched as a static file; built into the app until the
//! release keys exist. Users can add makers of their own.
//!
//! ```json
//! {"format": "lataris-makers", "version": 1, "network": "devnet",
//!  "issued": 1800000000, "expires": 1807776000,
//!  "makers": [{"name": "…", "url": "https://…", "key_hash": "<SHA-256 of the identity key, hex>",
//!              "pairs": ["sell_ltr_for_btc", "sell_btc_for_ltr"]}]}
//! ```
//!
//! A fetched list counts only with a valid signature from **every** release key in
//! `contrib/release-signers` (namespace `lataris-makers`); the signature check is SSHSIG, done by
//! the release-signature code ([`ListVerifier`]). While no release key exists, fetched lists are
//! refused and the built-in list is used.

use ltr_crypto::mldsa::PublicKey;
use ltr_primitives::Network;

use crate::error::{Result, SwapError};
use crate::terms::{Direction, key_hash};

/// The list's `format`.
pub const FORMAT: &str = "lataris-makers";
/// The list's `version`.
pub const VERSION: u32 = 1;
/// The SSHSIG namespace of maker-list signatures.
pub const NAMESPACE: &str = "lataris-makers";

/// One maker.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MakerEntry {
    /// Display name.
    pub name: String,
    /// HTTPS base URL.
    pub url: String,
    /// SHA-256 of its ML-DSA-65 identity key, hex.
    pub key_hash: String,
    /// The directions it trades.
    pub pairs: Vec<Direction>,
}

/// A maker list.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MakerList {
    /// [`FORMAT`].
    pub format: String,
    /// [`VERSION`].
    pub version: u32,
    /// `main`, `devnet` or `regtest`.
    pub network: String,
    /// Unix time it was made.
    pub issued: u64,
    /// Unix time after which it is not used.
    pub expires: u64,
    /// The makers.
    pub makers: Vec<MakerEntry>,
}

/// Checks a detached SSHSIG signature (the release-signature code implements it).
pub trait ListVerifier {
    /// Whether `signature` (armored SSHSIG) is `signer`'s (an allowed-signers line) over
    /// `message` in `namespace`.
    fn verify(&self, message: &[u8], signature: &str, signer: &str, namespace: &str) -> bool;
}

/// Parse and check a list for `network` at `now`.
pub fn parse(bytes: &[u8], network: Network, now: u64) -> Result<MakerList> {
    let list: MakerList =
        serde_json::from_slice(bytes).map_err(|e| SwapError::Decode(format!("maker list: {e}")))?;
    let bad = |why: &str| Err(SwapError::Refused(format!("maker list: {why}")));
    if list.format != FORMAT || list.version != VERSION {
        return bad("unknown format or version");
    }
    if list.network != network.to_string() {
        return bad("for another network");
    }
    if list.issued > list.expires || now > list.expires {
        return bad("expired");
    }
    for m in &list.makers {
        let hash_ok = m.key_hash.len() == 64 && m.key_hash.bytes().all(|b| b.is_ascii_hexdigit());
        if m.name.is_empty() || !m.url.starts_with("https://") || !hash_ok || m.pairs.is_empty() {
            return bad(&format!("bad entry {:?}", m.name));
        }
    }
    Ok(list)
}

/// The list built into this release for `network` (from `contrib/makers/`); none for main.
pub fn builtin(network: Network, now: u64) -> Result<MakerList> {
    let bytes: &[u8] = match network {
        Network::Devnet => include_bytes!("../../../contrib/makers/devnet.json"),
        Network::Regtest => include_bytes!("../../../contrib/makers/regtest.json"),
        Network::Main => return Err(SwapError::Network("no maker list on main".into())),
    };
    parse(bytes, network, now)
}

/// The allowed-signers lines of `contrib/release-signers` (comments and blank lines dropped).
pub fn release_signers(file: &str) -> Vec<&str> {
    file.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// A fetched list, accepted only with a valid signature from every release signer.
pub fn load_fetched(
    bytes: &[u8],
    signatures: &[String],
    signers: &[&str],
    verifier: &dyn ListVerifier,
    network: Network,
    now: u64,
) -> Result<MakerList> {
    if signers.is_empty() {
        return Err(SwapError::Refused(
            "no release keys yet: the built-in maker list is used".into(),
        ));
    }
    for signer in signers {
        if !signatures
            .iter()
            .any(|s| verifier.verify(bytes, s, signer, NAMESPACE))
        {
            return Err(SwapError::Refused(
                "the maker list is not signed by every release key".into(),
            ));
        }
    }
    parse(bytes, network, now)
}

/// Whether `pk` is the identity key `entry` names.
pub fn identity_matches(entry: &MakerEntry, pk: &PublicKey) -> bool {
    hex::decode(&entry.key_hash).is_ok_and(|h| h == key_hash(pk))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn list(expires: u64) -> String {
        format!(
            r#"{{"format":"lataris-makers","version":1,"network":"devnet","issued":100,"expires":{expires},
            "makers":[{{"name":"demo","url":"https://maker.example","key_hash":"{}","pairs":["sell_ltr_for_btc"]}}]}}"#,
            "ab".repeat(32)
        )
    }

    struct Always(bool);
    impl ListVerifier for Always {
        fn verify(&self, _: &[u8], _: &str, _: &str, _: &str) -> bool {
            self.0
        }
    }

    #[test]
    fn expired_refused() {
        assert!(parse(list(1_000).as_bytes(), Network::Devnet, 500).is_ok());
        assert!(parse(list(1_000).as_bytes(), Network::Devnet, 1_001).is_err());
        assert!(
            parse(list(1_000).as_bytes(), Network::Regtest, 500).is_err(),
            "other network"
        );
        let http = list(1_000).replace("https://", "http://");
        assert!(
            parse(http.as_bytes(), Network::Devnet, 500).is_err(),
            "https only"
        );
    }

    #[test]
    fn unsigned_fetched_refused() {
        let b = list(1_000);
        let sigs = vec!["sig".to_string()];
        assert!(
            load_fetched(
                b.as_bytes(),
                &sigs,
                &[],
                &Always(true),
                Network::Devnet,
                500
            )
            .is_err(),
            "no keys yet"
        );
        assert!(
            load_fetched(
                b.as_bytes(),
                &sigs,
                &["a", "b"],
                &Always(false),
                Network::Devnet,
                500
            )
            .is_err()
        );
        assert!(
            load_fetched(
                b.as_bytes(),
                &sigs,
                &["a", "b"],
                &Always(true),
                Network::Devnet,
                500
            )
            .is_ok()
        );
        assert_eq!(
            release_signers("# c\n\nalice namespaces=\"x\" ssh-ed25519 AAAA\n"),
            vec!["alice namespaces=\"x\" ssh-ed25519 AAAA"]
        );
    }

    #[test]
    fn builtin_parses() {
        assert!(builtin(Network::Devnet, 1_800_000_000).is_ok());
        assert!(builtin(Network::Regtest, 1_800_000_000).is_ok());
        assert!(builtin(Network::Main, 0).is_err());
    }
}
