//! A node's long-term identity and optional peer authentication ([P2P-16]).
//!
//! The identity is an ML-DSA-65 key. Its fingerprint is what an operator pins
//! (`--addnode <addr>#<fingerprint>`). A pinned peer must sign the v2 session id
//! ([P2P-12]); an attacker in the middle has a different session id with each side, so it
//! cannot pass on a valid signature. The request hides the fingerprint it asks for, so the
//! answer tells nothing to anyone who does not already know it.

use std::fs;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use ltr_crypto::hash::{Tag, TaggedHasher, tagged_hash};
use ltr_crypto::mldsa::{self, PUBLIC_KEY_LEN, PublicKey, SecretKey, Signature};
use zeroize::Zeroizing;

/// File name of the identity seed, in the node's directory.
pub const IDENTITY_FILE: &str = "p2pidentity.key";
/// FIPS 204 context string of the authentication signature.
pub const AUTH_CONTEXT: &[u8] = b"LATARIS/p2p/auth/v1";

/// A fingerprint: `TaggedHash("LTR/p2pid", public key)`.
pub type Fingerprint = [u8; 32];

/// The fingerprint of `pk`.
pub fn fingerprint_of(pk: &PublicKey) -> Fingerprint {
    tagged_hash(Tag::P2pId, pk.as_bytes()).to_bytes()
}

/// The `authreq` payload asking for `fingerprint` on the connection with `session_id`.
pub fn request_for(session_id: &[u8; 32], fingerprint: &Fingerprint) -> [u8; 32] {
    let mut h = TaggedHasher::new(Tag::P2pAuth);
    h.update(session_id);
    h.update(fingerprint);
    h.finalize().to_bytes()
}

/// Parse a fingerprint written as 64 hex digits.
pub fn parse_fingerprint(s: &str) -> Result<Fingerprint, String> {
    let bytes = hex::decode(s).map_err(|e| format!("fingerprint {s}: {e}"))?;
    bytes
        .try_into()
        .map_err(|_| format!("fingerprint {s}: must be 32 bytes (64 hex digits)"))
}

/// This node's identity.
pub struct Identity {
    key: SecretKey,
    public: PublicKey,
    fingerprint: Fingerprint,
}

impl Identity {
    /// The identity with seed `seed`.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let key = SecretKey::from_seed(seed);
        let public = key.public_key();
        let fingerprint = fingerprint_of(&public);
        Self {
            key,
            public,
            fingerprint,
        }
    }

    /// Load `<dir>/p2pidentity.key`, creating it (mode 0600; on Windows an owner-only ACL) with a
    /// random seed if missing. An existing file readable by others is made private first.
    pub fn load_or_create(dir: &Path) -> io::Result<Self> {
        let path = dir.join(IDENTITY_FILE);
        let mut seed = Zeroizing::new([0u8; 32]);
        match fs::File::open(&path) {
            Ok(mut f) => {
                let mut bytes = Zeroizing::new(Vec::new());
                f.read_to_end(&mut bytes)?;
                if bytes.len() != 32 {
                    return Err(io::Error::other(format!(
                        "{} must hold exactly 32 bytes",
                        path.display()
                    )));
                }
                seed.copy_from_slice(&bytes);
                make_private(&path);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                getrandom::fill(seed.as_mut()).map_err(|e| io::Error::other(e.to_string()))?;
                let tmp = dir.join(".p2pidentity.tmp");
                // A temporary file left by a crash keeps its mode when opened again: start a new one.
                match fs::remove_file(&tmp) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                {
                    #[cfg(unix)]
                    let mut f = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)?;
                    #[cfg(windows)]
                    let mut f = ltr_windows::private::create_file(
                        &tmp,
                        ltr_windows::private::Create::Truncate,
                    )?;
                    f.write_all(seed.as_ref())?;
                    f.sync_all()?;
                }
                fs::rename(&tmp, &path)?;
            }
            Err(e) => return Err(e),
        }
        Ok(Self::from_seed(&seed))
    }

    /// The fingerprint operators pin.
    pub fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    /// Whether `request` asks this node, on the connection with `session_id`, for the proof of its identity
    /// (one hash: no signing).
    pub fn is_asked(&self, session_id: &[u8; 32], request: &[u8; 32]) -> bool {
        request_for(session_id, &self.fingerprint) == *request
    }

    /// The `auth` payload for `request` on the connection with `session_id`: the public key and a
    /// signature of the session id if the request names this node, otherwise empty.
    pub fn answer(&self, session_id: &[u8; 32], request: &[u8; 32]) -> Vec<u8> {
        if !self.is_asked(session_id, request) {
            return Vec::new();
        }
        match self.key.sign(session_id, AUTH_CONTEXT) {
            Ok(sig) => [self.public.as_bytes().as_slice(), sig.as_bytes().as_slice()].concat(),
            Err(e) => {
                tracing::error!(error = %e, "cannot sign an authentication answer");
                Vec::new()
            }
        }
    }
}

/// Make an existing identity file readable by this user only, as the node creates it (as the wallet does
/// with its files, `ltr_wallet::perms`): a copy restored from a backup or written by hand may be readable
/// by other users, and whoever reads it can pass as this node to every operator who pinned it. Unix: the
/// group and others lose every permission; Windows: the owner-only ACL unless the file has it. A file
/// this user may not change (another user's) is left as it is, with a warning, rather than stop the node.
fn make_private(path: &Path) {
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).and_then(|m| {
            let mode = m.permissions().mode() & 0o7777;
            let group_and_others = mode & 0o077;
            if group_and_others == 0 {
                return Ok(false);
            }
            fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700)).map(|()| true)
        })
    };
    #[cfg(windows)]
    let changed = ltr_windows::private::is_owner_only(path).and_then(|private| {
        if private {
            Ok(false)
        } else {
            ltr_windows::private::restrict(path).map(|()| true)
        }
    });
    #[cfg(not(any(unix, windows)))]
    let changed: io::Result<bool> = Ok(false);
    match changed {
        Ok(false) => {}
        Ok(true) => tracing::warn!(
            file = %path.display(),
            "the identity file was readable by other users and is now private; if someone may have copied it, \
             delete it (a new identity is made at the next start) and give the new fingerprint to everyone who pinned this node"
        ),
        Err(e) => tracing::warn!(
            file = %path.display(),
            error = %e,
            "the identity file may be readable by other users and could not be made private"
        ),
    }
}

/// Why an `auth` answer is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The peer does not have the pinned identity (or does not support authentication).
    #[error("the peer does not have the pinned identity")]
    NotThatPeer,
    /// The key is not the pinned one.
    #[error("the peer's key is not the pinned one")]
    WrongKey,
    /// The signature over the session id fails: an attacker in the middle, or a broken peer.
    #[error("the peer's signature over the session id fails")]
    BadSignature,
}

/// Check an `auth` payload from the peer pinned to `fingerprint`.
pub fn check_answer(
    session_id: &[u8; 32],
    fingerprint: &Fingerprint,
    payload: &[u8],
) -> Result<(), AuthError> {
    if payload.is_empty() {
        return Err(AuthError::NotThatPeer);
    }
    let (pk, sig) = payload
        .split_at_checked(PUBLIC_KEY_LEN)
        .ok_or(AuthError::WrongKey)?;
    let pk = PublicKey::from_slice(pk).map_err(|_| AuthError::WrongKey)?;
    if fingerprint_of(&pk) != *fingerprint {
        return Err(AuthError::WrongKey);
    }
    let sig = Signature::from_slice(sig).map_err(|_| AuthError::BadSignature)?;
    if mldsa::verify(&pk, session_id, AUTH_CONTEXT, &sig) {
        Ok(())
    } else {
        Err(AuthError::BadSignature)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_node_proves_itself_and_nobody_else_can() {
        // covers: [P2P-16]
        let node = Identity::from_seed(&[7; 32]);
        let other = Identity::from_seed(&[8; 32]);
        let (sid, sid2) = ([1u8; 32], [2u8; 32]);
        let fp = *node.fingerprint();

        // The right request gets a key and a signature that check.
        let answer = node.answer(&sid, &request_for(&sid, &fp));
        assert_eq!(answer.len(), crate::wire::AUTH_ANSWER_LEN);
        assert_eq!(check_answer(&sid, &fp, &answer), Ok(()));
        // A request for another fingerprint, or for another session, gets nothing.
        assert_eq!(
            node.answer(&sid, &request_for(&sid, other.fingerprint())),
            Vec::<u8>::new()
        );
        assert_eq!(
            node.answer(&sid, &request_for(&sid2, &fp)),
            Vec::<u8>::new()
        );
        assert_eq!(check_answer(&sid, &fp, &[]), Err(AuthError::NotThatPeer));
        // Another node's genuine answer is not the pinned key.
        let theirs = other.answer(&sid, &request_for(&sid, other.fingerprint()));
        assert_eq!(check_answer(&sid, &fp, &theirs), Err(AuthError::WrongKey));
        // A man in the middle: the pinned node signed its own session id, not ours.
        assert_eq!(
            check_answer(&sid2, &fp, &answer),
            Err(AuthError::BadSignature)
        );
        // Any changed byte of the signature fails.
        let mut bad = answer.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_ne!(check_answer(&sid, &fp, &bad), Ok(()));
    }

    #[test]
    fn the_identity_file_is_created_once_and_kept_private() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap();
        let b = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(
            a.fingerprint(),
            b.fingerprint(),
            "the same identity after a restart"
        );
        #[cfg(unix)]
        {
            let meta = fs::metadata(dir.path().join(IDENTITY_FILE)).unwrap();
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777,
                0o600
            );
        }
        #[cfg(windows)]
        assert!(ltr_windows::private::is_owner_only(&dir.path().join(IDENTITY_FILE)).unwrap());
        fs::write(dir.path().join(IDENTITY_FILE), [0u8; 31]).unwrap();
        assert!(Identity::load_or_create(dir.path()).is_err());
        assert!(parse_fingerprint(&hex::encode(a.fingerprint())).is_ok());
        assert!(parse_fingerprint("abcd").is_err());
    }

    #[test]
    fn a_copied_identity_file_readable_by_others_is_made_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(IDENTITY_FILE);
        // A copy restored from a backup, or written by hand: an ordinary file.
        fs::write(&path, [9u8; 32]).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        let id = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(
            id.fingerprint(),
            Identity::from_seed(&[9; 32]).fingerprint()
        );
        #[cfg(unix)]
        {
            let meta = fs::metadata(&path).unwrap();
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777,
                0o600
            );
        }
        #[cfg(windows)]
        assert!(ltr_windows::private::is_owner_only(&path).unwrap());
    }
}
