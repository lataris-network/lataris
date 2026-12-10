"""Independent reference for the encrypted P2P transport, SPEC [P2P-12]-[P2P-13].

Written from docs/SPEC.md alone, with the Python standard library only: X25519 (RFC 7748), HKDF-SHA256
(RFC 5869) and ChaCha20-Poly1305 (RFC 8439) are implemented here and checked against the RFCs' own test
vectors before use. The standard library has no ML-KEM, so the ML-KEM-768 values for the fixed seeds are
inputs (EK, CT, SS_K below): they come from ltr-crypto's ML-KEM, which is pinned to the NIST ACVP vectors,
and the Rust test recomputes them from the same seeds. Everything else is recomputed here.

Output: testdata/p2p/v2-handshake.json, checked byte-for-byte by crates/ltr-p2p/src/transport.rs
(test handshake_vector). Run with: python3 -I scripts/vectors/transport_ref.py
"""
import hashlib
import hmac
import json
import pathlib
import struct

# ---------------------------------------------------------------- X25519 (RFC 7748 section 5)
P = 2**255 - 19
A24 = 121665


def x25519(k, u):
    k = bytearray(k)
    k[0] &= 248
    k[31] &= 127
    k[31] |= 64
    k = int.from_bytes(k, "little")
    u = int.from_bytes(u, "little") & ((1 << 255) - 1)
    x1, x2, z2, x3, z3, swap = u, 1, 0, u, 1, 0
    for t in reversed(range(255)):
        kt = (k >> t) & 1
        swap ^= kt
        if swap:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = kt
        a, b = (x2 + z2) % P, (x2 - z2) % P
        aa, bb = a * a % P, b * b % P
        e = (aa - bb) % P
        c, d = (x3 + z3) % P, (x3 - z3) % P
        da, cb = d * a % P, c * b % P
        x3 = (da + cb) ** 2 % P
        z3 = x1 * (da - cb) ** 2 % P
        x2 = aa * bb % P
        z2 = e * (aa + A24 * e) % P
    if swap:
        x2, z2 = x3, z3
    return (x2 * pow(z2, P - 2, P) % P).to_bytes(32, "little")


def x25519_base(k):
    return x25519(k, (9).to_bytes(32, "little"))


# ---------------------------------------------------------------- HKDF-SHA256 (RFC 5869)
def hkdf_extract(salt, ikm):
    return hmac.new(salt, ikm, hashlib.sha256).digest()


def hkdf_expand(prk, info, n):
    out, t, i = b"", b"", 1
    while len(out) < n:
        t = hmac.new(prk, t + info + bytes([i]), hashlib.sha256).digest()
        out += t
        i += 1
    return out[:n]


# ---------------------------------------------------------------- ChaCha20-Poly1305 (RFC 8439)
def _rotl(v, c):
    return ((v << c) & 0xFFFFFFFF) | (v >> (32 - c))


def _qr(s, a, b, c, d):
    s[a] = (s[a] + s[b]) & 0xFFFFFFFF; s[d] = _rotl(s[d] ^ s[a], 16)
    s[c] = (s[c] + s[d]) & 0xFFFFFFFF; s[b] = _rotl(s[b] ^ s[c], 12)
    s[a] = (s[a] + s[b]) & 0xFFFFFFFF; s[d] = _rotl(s[d] ^ s[a], 8)
    s[c] = (s[c] + s[d]) & 0xFFFFFFFF; s[b] = _rotl(s[b] ^ s[c], 7)


def chacha20_block(key, counter, nonce):
    s = [0x61707865, 0x3320646E, 0x79622D32, 0x6B206574]
    s += list(struct.unpack("<8I", key)) + [counter] + list(struct.unpack("<3I", nonce))
    w = s[:]
    for _ in range(10):
        _qr(w, 0, 4, 8, 12); _qr(w, 1, 5, 9, 13); _qr(w, 2, 6, 10, 14); _qr(w, 3, 7, 11, 15)
        _qr(w, 0, 5, 10, 15); _qr(w, 1, 6, 11, 12); _qr(w, 2, 7, 8, 13); _qr(w, 3, 4, 9, 14)
    return struct.pack("<16I", *[(a + b) & 0xFFFFFFFF for a, b in zip(w, s)])


def chacha20(key, counter, nonce, data):
    out = bytearray()
    for i in range(0, len(data), 64):
        ks = chacha20_block(key, counter + i // 64, nonce)
        out += bytes(a ^ b for a, b in zip(data[i:i + 64], ks))
    return bytes(out)


def poly1305(key, msg):
    r = int.from_bytes(key[:16], "little") & 0x0FFFFFFC0FFFFFFC0FFFFFFC0FFFFFFF
    s = int.from_bytes(key[16:], "little")
    acc, p = 0, (1 << 130) - 5
    for i in range(0, len(msg), 16):
        n = int.from_bytes(msg[i:i + 16] + b"\x01", "little")
        acc = (acc + n) * r % p
    return ((acc + s) & ((1 << 128) - 1)).to_bytes(16, "little")


def _pad16(b):
    return b"\x00" * (-len(b) % 16)


def aead_seal(key, nonce, aad, msg):
    otk = chacha20_block(key, 0, nonce)[:32]
    ct = chacha20(key, 1, nonce, msg)
    mac = aad + _pad16(aad) + ct + _pad16(ct) + struct.pack("<QQ", len(aad), len(ct))
    return ct + poly1305(otk, mac)


# ---------------------------------------------------------------- self-tests against the RFCs
def self_test():
    h = bytes.fromhex
    # RFC 7748 section 5.2, first vector, and section 6.1 (Alice's public key and the shared secret).
    assert x25519(h("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
                  h("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c")) == \
        h("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552")
    alice = h("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
    bob = h("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
    assert x25519_base(alice) == h("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
    assert x25519(alice, x25519_base(bob)) == \
        h("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742")
    # RFC 5869 test case 1.
    prk = hkdf_extract(h("000102030405060708090a0b0c"), b"\x0b" * 22)
    assert hkdf_expand(prk, h("f0f1f2f3f4f5f6f7f8f9"), 42) == h(
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
    # RFC 8439 sections 2.5.2 (Poly1305) and 2.8.2 (AEAD).
    assert poly1305(h("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b"),
                    b"Cryptographic Forum Research Group") == h("a8061dc1305136c6c22b8baf0c0127a9")
    sealed = aead_seal(bytes(range(0x80, 0xA0)), h("070000004041424344454647"),
                       h("50515253c0c1c2c3c4c5c6c7"),
                       b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip "
                       b"for the future, sunscreen would be it.")
    assert sealed[-16:] == h("1ae10b594f09e26a7e902ecbd0600691"), sealed[-16:].hex()
    assert sealed[:16] == h("d31a8d34648e60db7b86afbc53ef7ec2"), sealed[:16].hex()


# ---------------------------------------------------------------- [P2P-12] and [P2P-13]
MAGIC = bytes.fromhex("a7524547")  # regtest (SPEC §6.1)
X_I_SECRET = bytes([1]) * 32
KEM_SEED = bytes([2]) * 64
X_R_SECRET = bytes([3]) * 32
KEM_M = bytes([4]) * 32
# ML-KEM-768 for KEM_SEED and KEM_M (see the module docstring).
EK = bytes.fromhex("6e0bb707a18db7545d502274f6286e01f13ff642cf2ce838c0359a7ce62850bbba97f9cf28b9632b123a17a63c9600758bfc5f4f089b0c54430b0334c4cc163424af1ed36af4335a54f47d1f8b9f3bd4624b6b37a6bb284402c30c39396044a9c5b6044ae779cc9b9b69068f67bc13dd1c614262367af2876701c432d4b5734676e607a2f006773a4051515aabccc0b0f95c0e7b9815237419698274bb686c37360a26db963ba3ad94078553d408903a0d29b3842ee8a2db610f749915594baef6d0cf8db327aff53fcc0cc635cc6580214ab809b08fb3c8620a9fadc932cbf4698a61338cf26b53b3373637cb8888bc9b84c28bec3992ea79fbd3714f575fa073c8d07859e02bc7b6619a6b98542f5b800215017a074dee62337bf630f4d47d0667abbae11a567c1ea4dc377e205d23312f305cce55567adbf2c435eba573a7abbd80ca3bb770899229a3dcb3b88671879576e4a2568ec3bddc480ac8f8c420c4403ca45dbe12726ce803c4581ab3dc65dfc49a3fa20873fab7feb2a8d9c79431173f58b31834c479f974ad4c8b5578c71af47c1ff3807341400e58a84266ebb220547cfd315fab936d463ac9bdbc6e8321103f38841f658f77a78364cb37d3f3648b29acfac08448c2c8be976c23047fa54ba63b943dceab7e8e9ac1a226860d606497f4510e43159a652bf335811910afa305cc0e0c84e60b8b9974676c0190f3fabd5e962f884bb5bb90a906502c85565148894c8c55a76a724cdab3531e375c5798c55cebcabfa679c6967303f7490f6b407ab84bbf47b088f057b9e29fb82c233a440d277ab7671a9945eb32926b0d6db2b021810341c83a6f781ce34541c80c65ba183beb015429e705b1ec3686759cc7665b17572c3544601078255d16136a1c7a3cc033b3cc4b4d310fb116295cb827bf3b81c9835f4a8253ca2c4066178c3131a398619f58f74f5fea632f4c404598ccba093fe9167f5250b7b0fb22e079a7c9434f95ab41ec0032a8a44acac99515047384fbb7353a4231a6afb7d62cafc11f68cba87cc3c570b108bc26883feaa4fb0845945419e459025dd82e00191dcb00663d5bcb090c354e2994dcab7f87d35cb72a1077ba76dcb7066b0507cafc17fea8cb438b1822386dc0cbbbaebaa249e0b6b89a500460751e0082fbf29759554d05732d418b9223d168cfb227ad210760d91359e1ba23677809932bb7705f7b25c162e2c6e141472000b106cb1c4aeb464fb8955b720b9fc613e2cb04efabbd4921bf04b6821992b90a32a966da0239466be2ac4ae327b87ea523b7939a795b0312575d14c30d35386a0be74b85a5319f582b098380c04a7d3352493634067963c9d4c6add21a32b245710f0b2e236233554abebbf7b123a820ad634586728594553ab3f34ac0f9b408206588969fae14888264a7f7544e96b0453830c8ffc756d3b5018cc7c189b9cfd6fc045df5a6abd5c7f4594d529899fae0377d057cfc50139fb3a040d21a8dc120720c89e00bb61b4bb968c91b6a962b65933850c2c2918ab44d0713ea65725cda702d7b13e90acdb6e12e65b16d3e254e15908aba0c95b0a7185f24a7050c5d4a3a662cb51df9d0161eb024ca9109d097c6dfd5e992eb3083e998b12919a49b7af511c204f7a386f8eb7ac83b6ed595b2df")
CT = bytes.fromhex("9989c14cb67677682d7e4d292ffde065c076e5b9f36e4b67060f3d7fb61d393a5e9dd29682abbf1d1d105c813e2629d5a651c674a5e5b8b58616e2d7a3efd5d4cccc36587351c10778ff00787ea67c9ecf36bd1d357ae7af8d3d7218bb6d86c5401a54b11217925d4b03d56ea0f249931125549f924103de4d458009e9da2679c32bddc6f61e216f7046b679e41527307698ca5fbc49384c9e664d35bf8470b339a1de477cab9634d10b68e959950a8acb9695c33c672b9a83617c158f69179b3358dc5bb7b82832c7b539879c8f7b76403f45658ddcb500bc33c3e5931cbec8d05a08f136c15d16c86ab96b7ada9ea047107f3032c5660ae1f5e4ecda32e621deb71132cf6c5b8d8942e2a38b0e51133a2556fc23f3f6918ef4e3a6776bf389523e5345aa125b7876651198204bbeaa153416e63a760919c7758091399ea66d4495857e99c4039f6c026be304c8837ffb547ffd6fdc32cd3dd4d836d6f49095d6906d50b9c49604eed9efab38ea039f4f2803835bd5781ad896c36a47d494c98e51d7a53f8003ce4fe75d4ca46726c511c4eb321c777683d3a26a935f39604c30f273993d8920ca81548c904feaad74d0a2a969e437c1fcef619e2a698b9ac0298a615b4442730d9146a5d9917ccb0b70d7a38b89232a57ba00f3d1e28cb99623afcbe44617dd84529425ec024f4bcd7036db3fcc2d9da8cf2f32b49e75eb8cf0703e120c95d7d38d13589e8fcc3ccb1a5add906003011671a0e4bbeb622f2617ffdc7a43a3a17def509253e86a5c2206384ff83f294380d3611bbcb68f0173899c0ea9ace6bf2c75ef5a007860b048eec46a2f20492d7650ff9b0fc86567d23032c8cb1171b2efcf8b9ef74c83d7224f73307060b30f25cbae8c4396e664a291ac7fce9a28cddcf827db8e2382fa40a95e3faed4b0df5029738a89396d13f75fffa55601c6a7c8c4aebe384c2964774361cc22fc3e3385b2c8a68254625f9a862bf10a536c3e62a8f9cdb7be19ca64f8caad433d6f131fffa500eb68163824ad2a09f66aa6bb32b53297ef48f2d479fc167e1b27bcddb8651d6055c0931c33e389d908356236fc75dd5a95db99cdac35948167c73f47448427e5c534323d7a5d59cdd642852a203a7870d0969ff86e60fe5c68de2a582943dda170fb2fd6d5129ca990305e5c76133dc6f372bb9e8b91e8400d88014685701a3b2779474f20caa20e4fc6de123dd81ebbeb66dbf8baff173ed004d1d3f73b750c3fdfff047737873cc063aaa4058875a745b7b04750e2e99a002420535bf17b41712f039a514e293d0ed638fdda5f8fc79b56fd411267af6e5845009fdf16f1dbb2bdc11120fc41a2367bff30da8bcde464d2d26d2a1f9d21ee2ff1245de5bb6faef860f158b6d31232cca302b04f01b874847c318714727ac8ff74e6c10600c38250108a9b3747fa411fbedbb0553754e0e5e61e1c176bf6db67df2f7c032437cad490f37b82f8f4b40108c4e0312c93ddedfad497d90610f01de7413cf36cbd889ffae3be")
SS_K = bytes.fromhex("8637cd8c8788757ed08f78f7036de91c500b7d5f1d10b749be2681e4f139a046")


def nonce(kind, index):
    return struct.pack("<IQ", kind, index)


def seal(key, index, contents):
    len_block = aead_seal(key, nonce(0, index), b"", struct.pack("<I", len(contents)))
    return len_block + aead_seal(key, nonce(1, index), len_block, contents)


def main():
    self_test()
    hello = MAGIC + b"v2transport\x00" + x25519_base(X_I_SECRET) + EK
    reply = x25519_base(X_R_SECRET) + CT
    ss_x = x25519(X_R_SECRET, x25519_base(X_I_SECRET))
    assert ss_x == x25519(X_I_SECRET, x25519_base(X_R_SECRET))
    th = hashlib.sha256(hello + reply).digest()
    prk = hkdf_extract(b"LATARIS/p2p/v2", SS_K + ss_x + th)
    k_i = hkdf_expand(prk, b"initiator", 32)
    k_r = hkdf_expand(prk, b"responder", 32)
    session_id = hkdf_expand(prk, b"session id", 32)
    ping = b"ping" + b"\x00" * 8 + struct.pack("<Q", 7)
    # Rekeying: the key for packets 224-447, and the first packet of that epoch.
    k_i_1 = hkdf_expand(k_i, b"rekey", 32)
    out = {
        "magic": MAGIC.hex(),
        "initiator_x25519_secret": X_I_SECRET.hex(),
        "initiator_kem_seed": KEM_SEED.hex(),
        "responder_x25519_secret": X_R_SECRET.hex(),
        "responder_kem_m": KEM_M.hex(),
        "hello": hello.hex(),
        "reply": reply.hex(),
        "ss_x25519": ss_x.hex(),
        "ss_mlkem": SS_K.hex(),
        "transcript_hash": th.hex(),
        "k_initiator": k_i.hex(),
        "k_responder": k_r.hex(),
        "session_id": session_id.hex(),
        "packet_0_initiator_ping_7": seal(k_i, 0, ping).hex(),
        "packet_0_responder_ping_7": seal(k_r, 0, ping).hex(),
        "k_initiator_epoch_1": k_i_1.hex(),
        "packet_224_initiator_ping_7": seal(k_i_1, 0, ping).hex(),
    }
    path = pathlib.Path(__file__).resolve().parents[2] / "testdata" / "p2p" / "v2-handshake.json"
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps(out, indent=1) + "\n")
    print("wrote", path)


if __name__ == "__main__":
    main()
