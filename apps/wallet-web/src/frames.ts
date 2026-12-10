import { t as tr } from "./i18n/t";
// The animated-QR transport of PSLTs (SPEC [WAL-10]): frames `LTRP/<seq>/<total>/<checksum8>/<base32>`.
// The browser only collects frames (any order, copies ignored) and shows its progress; the wallet
// service joins them and checks the checksum over the whole PSLT (`decodepsltframes`), so the
// rule has one implementation (crates/ltr-wallet/src/frames.rs).

export const FRAME_PREFIX = "LTRP";
/** The most frames one PSLT may take. */
export const MAX_FRAMES = 4096;
/** The most PSLT bytes one frame may carry. */
export const MAX_FRAME_BYTES = 2500;
/** The most PSLT bytes a reader holds (1 MiB), as `MAX_TRANSPORT_BYTES` in frames.rs. */
export const MAX_TRANSPORT_BYTES = 1 << 20;

export interface Frame {
  seq: number;
  total: number;
  /** 8 uppercase hex digits: the first 4 bytes of SHA-256 over the whole PSLT. */
  checksum: string;
  /** Base32 (RFC 4648, uppercase, no padding). */
  payload: string;
}

const B32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/** Strict base32 decoding, as the wallet does it: `A–Z 2–7`, no padding, no stray bits. */
export function base32Decode(text: string): Uint8Array | null {
  if ([1, 3, 6].includes(text.length % 8)) return null;
  const out: number[] = [];
  let buffer = 0;
  let bits = 0;
  for (const c of text) {
    const v = B32.indexOf(c);
    if (v < 0) return null;
    buffer = (buffer << 5) | v;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      out.push((buffer >> bits) & 0xff);
    }
    buffer &= (1 << bits) - 1;
  }
  return buffer === 0 ? Uint8Array.from(out) : null;
}

function count(s: string, max: number): number | null {
  if (!/^[1-9][0-9]{0,3}$/.test(s)) return null;
  const n = Number(s);
  return n <= max ? n : null;
}

/** Parse one frame; a reason when it is not one. */
export function parseFrame(text: string): Frame | { error: string } {
  const parts = text.trim().split("/");
  if (parts.length !== 5) return { error: tr("frames.not_a_payment_frame_ltrp") };
  const [prefix, seqText, totalText, checksum, payload] = parts as [string, string, string, string, string];
  if (prefix !== FRAME_PREFIX) return { error: tr("frames.not_a_payment_frame_ltrp") };
  const total = count(totalText, MAX_FRAMES);
  if (total === null) return { error: tr("frames.the_frame_count_is_not_a", { MAX_FRAMES }) };
  const seq = count(seqText, total);
  if (seq === null) return { error: tr("frames.the_frame_number_is_not_a", { total }) };
  if (!/^[0-9A-F]{8}$/.test(checksum)) return { error: tr("frames.the_frame_s_checksum_is_not") };
  const bytes = base32Decode(payload);
  if (!bytes || bytes.length === 0 || bytes.length > MAX_FRAME_BYTES) return { error: tr("frames.the_frame_s_data_is_damaged") };
  return { seq, total, checksum, payload };
}

export type Added = "new" | "duplicate";

/** Frames read so far toward one PSLT, in any order. */
export class FrameCollector {
  private of: { total: number; checksum: string } | null = null;
  private parts = new Map<number, string>();
  /** PSLT bytes held so far. */
  private size = 0;

  /** Read one frame. A frame of another PSLT, one that differs from an earlier copy, or one that
   * would take what is held past 1 MiB is refused (an `Error`) and what was read stays. */
  add(text: string): Added {
    const f = parseFrame(text);
    if ("error" in f) throw new Error(f.error);
    if (this.of && (this.of.total !== f.total || this.of.checksum !== f.checksum)) {
      throw new Error(tr("frames.that_frame_belongs_to_another_payment"));
    }
    const seen = this.parts.get(f.seq);
    if (seen !== undefined) {
      if (seen === f.payload) return "duplicate";
      throw new Error(tr("frames.frame_seq_differs_from_an_earlier", { seq: f.seq }));
    }
    // Strict base32 without padding: every 8 characters carry 5 bytes, a shorter end the rest.
    const bytes = Math.floor((f.payload.length * 5) / 8);
    if (this.size + bytes > MAX_TRANSPORT_BYTES) {
      throw new Error(tr("frames.these_frames_carry_more_data_than"));
    }
    this.of = { total: f.total, checksum: f.checksum };
    this.parts.set(f.seq, f.payload);
    this.size += bytes;
    return "new";
  }

  get read(): number {
    return this.parts.size;
  }

  get total(): number | null {
    return this.of?.total ?? null;
  }

  missing(): number[] {
    if (!this.of) return [];
    const out: number[] = [];
    for (let i = 1; i <= this.of.total; i++) if (!this.parts.has(i)) out.push(i);
    return out;
  }

  complete(): boolean {
    return this.of !== null && this.parts.size === this.of.total;
  }

  /** The frames read, in order, as text (for the wallet service to join and check). */
  frames(): string[] {
    const of = this.of;
    if (!of) return [];
    return [...this.parts.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([seq, payload]) => `${FRAME_PREFIX}/${seq}/${of.total}/${of.checksum}/${payload}`);
  }

  /** The PSLT bytes, joined in order (no checksum check: the wallet service does that). */
  bytes(): Uint8Array | null {
    if (!this.complete()) return null;
    const chunks = this.frames().map((f) => base32Decode(f.split("/")[4] ?? "") ?? new Uint8Array());
    const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
    let at = 0;
    for (const c of chunks) {
      out.set(c, at);
      at += c.length;
    }
    return out;
  }
}

/** Pasted text: frames (one per line, or separated by spaces), or `null` when it holds none. */
export function framesIn(text: string): string[] | null {
  const list = text.split(/\s+/).filter((t) => t.length > 0);
  if (list.length === 0 || !list.every((t) => t.startsWith(`${FRAME_PREFIX}/`))) return null;
  return list;
}
