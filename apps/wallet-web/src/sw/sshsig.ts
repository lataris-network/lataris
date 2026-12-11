// SSH signatures (`ssh-keygen -Y sign`, OpenSSH's PROTOCOL.sshsig), checked with WebCrypto's Ed25519.
// The service worker uses this to check that a release's SHA256SUMS was signed by the release keys built
// into it (docs/RELEASE.md, "Signing"). Plain functions, no DOM: the service worker, the page and the
// tests (Node) all run it.
//
// The armored blob:
//   byte[6] "SSHSIG"; uint32 version (1); string publickey; string namespace; string reserved;
//   string hash_algorithm ("sha512" or "sha256"); string signature
// where publickey is the SSH wire form of an ssh-ed25519 key (string "ssh-ed25519", string key[32]) and
// signature is string "ssh-ed25519", string sig[64]. The Ed25519 signature covers:
//   byte[6] "SSHSIG"; string namespace; string reserved; string hash_algorithm; string H(data)
// Every string is a uint32 big-endian length and that many bytes.

/** WebCrypto cannot do Ed25519 here: callers fail closed (no release is ever taken for signed). */
export class Unsupported extends Error {
  readonly code = "unsupported";
  constructor() {
    super("ed25519");
    this.name = "Unsupported";
  }
}

const MAGIC = new TextEncoder().encode("SSHSIG");
const ED25519 = "ssh-ed25519";
const HASHES = new Map<string, "SHA-512" | "SHA-256">([
  ["sha512", "SHA-512"],
  ["sha256", "SHA-256"],
]);
/** The armor around the base64 blob, as ssh-keygen writes it. */
const ARMOR = /^\s*-----BEGIN SSH SIGNATURE-----\r?\n([A-Za-z0-9+/=\s]+?)-----END SSH SIGNATURE-----\s*$/;

type Bytes = Uint8Array<ArrayBuffer>;

/** Reads SSH wire data; any read past the end throws. */
class Reader {
  private at = 0;
  constructor(private readonly buf: Bytes) {}
  bytes(n: number): Bytes {
    if (n < 0 || this.at + n > this.buf.length) throw new RangeError("short");
    const out = this.buf.subarray(this.at, this.at + n);
    this.at += n;
    return out;
  }
  u32(): number {
    const b = this.bytes(4);
    return new DataView(b.buffer, b.byteOffset, 4).getUint32(0);
  }
  string(): Bytes {
    return this.bytes(this.u32());
  }
  text(): string {
    return new TextDecoder("utf-8", { fatal: true }).decode(this.string());
  }
  get done(): boolean {
    return this.at === this.buf.length;
  }
}

function base64(text: string): Bytes | null {
  try {
    return Uint8Array.from(atob(text.replace(/\s+/g, "")), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

function equal(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

function sshString(b: Uint8Array): Bytes {
  const out = new Uint8Array(4 + b.length);
  new DataView(out.buffer).setUint32(0, b.length);
  out.set(b, 4);
  return out;
}

function concat(parts: Uint8Array[]): Bytes {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/** The 32-byte key of an SSH wire ssh-ed25519 public key, or null when it is not one. */
function ed25519Key(blob: Bytes): Bytes | null {
  try {
    const r = new Reader(blob);
    if (r.text() !== ED25519) return null;
    const key = r.string();
    return key.length === 32 && r.done ? key : null;
  } catch {
    return null;
  }
}

/**
 * The SSH wire blob of an OpenSSH key line: `ssh-ed25519 AAAA… comment`, or an allowed-signers line
 * (`name [options] ssh-ed25519 AAAA…`). Null when the line holds no ssh-ed25519 key.
 */
export function keyBlob(line: string): Bytes | null {
  const fields = line.trim().split(/\s+/);
  const at = fields.indexOf(ED25519);
  const blob = at < 0 ? null : base64(fields[at + 1] ?? "");
  return blob !== null && ed25519Key(blob) !== null ? blob : null;
}

async function importEd25519(raw: Bytes): Promise<CryptoKey> {
  const subtle = globalThis.crypto?.subtle;
  if (subtle === undefined) throw new Unsupported();
  try {
    return await subtle.importKey("raw", raw, { name: "Ed25519" }, false, ["verify"]);
  } catch {
    // The keys given are well formed (32 bytes, checked above), so a refusal means no Ed25519 here.
    throw new Unsupported();
  }
}

/**
 * Throws {@link Unsupported} unless WebCrypto can import the first ssh-ed25519 key of `keys` for
 * verifying. Lets a caller tell "this browser cannot verify" from "nothing was signed".
 */
export async function assertEd25519(keys: string[]): Promise<void> {
  for (const line of keys) {
    const blob = keyBlob(line);
    const raw = blob === null ? null : ed25519Key(blob);
    if (raw !== null) {
      await importEd25519(raw);
      return;
    }
  }
}

interface Parsed {
  publickey: Bytes;
  namespace: Bytes;
  reserved: Bytes;
  hashAlgorithm: string;
  signature: Bytes;
}

function parse(armored: string): Parsed | null {
  const body = ARMOR.exec(armored)?.[1];
  const blob = body === undefined ? null : base64(body);
  if (blob === null) return null;
  try {
    const r = new Reader(blob);
    if (!equal(r.bytes(MAGIC.length), MAGIC) || r.u32() !== 1) return null;
    const publickey = r.string();
    const namespace = r.string();
    const reserved = r.string();
    const hashAlgorithm = r.text();
    const sig = new Reader(r.string());
    if (!r.done || sig.text() !== ED25519) return null;
    const signature = sig.string();
    if (signature.length !== 64 || !sig.done) return null;
    return { publickey, namespace, reserved, hashAlgorithm, signature };
  } catch {
    return null;
  }
}

/**
 * Checks an armored SSH signature (`-----BEGIN SSH SIGNATURE-----`) of `data`: version 1, the
 * `namespace` given, hash sha512 or sha256, an ssh-ed25519 key that is one of `keys` (OpenSSH key lines,
 * or allowed-signers lines) and a valid Ed25519 signature. Returns the line of `keys` that signed (the
 * first line holding that key), or null. Throws {@link Unsupported} when WebCrypto has no Ed25519.
 */
export async function verifySshsig(armored: string, data: Uint8Array, namespace: string, keys: string[]): Promise<string | null> {
  const sig = parse(armored);
  if (sig === null) return null;
  const hash = HASHES.get(sig.hashAlgorithm);
  if (hash === undefined || !equal(sig.namespace, new TextEncoder().encode(namespace))) return null;
  const raw = ed25519Key(sig.publickey);
  if (raw === null) return null;
  const line = keys.find((k) => {
    const blob = keyBlob(k);
    return blob !== null && equal(blob, sig.publickey);
  });
  if (line === undefined) return null;
  const key = await importEd25519(raw);
  const digest = new Uint8Array(await crypto.subtle.digest(hash, new Uint8Array(data)));
  const signed = concat([
    MAGIC,
    sshString(sig.namespace),
    sshString(sig.reserved),
    sshString(new TextEncoder().encode(sig.hashAlgorithm)),
    sshString(digest),
  ]);
  try {
    return (await crypto.subtle.verify({ name: "Ed25519" }, key, sig.signature, signed)) ? line : null;
  } catch {
    return null;
  }
}
