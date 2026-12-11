// The rows buffer between the worker and the wallet core (crates/ltr-wallet-web/src/wasm.rs): for each row
// `u32 LE key length, key, u32 LE value length, value`; a value length of 0xFFFF_FFFF deletes the row. The
// core's changes start with the wallet file: `u8 1, u32 LE length, file` or `u8 0`.

const DELETE = 0xffff_ffff;

export interface Row {
  key: Uint8Array;
  /** `null`: delete the row. */
  value: Uint8Array | null;
}

export interface Changes {
  ltw: Uint8Array | null;
  rows: Row[];
}

function u32(view: DataView, at: number): number {
  if (at + 4 > view.byteLength) throw new RangeError("rows");
  return view.getUint32(at, true);
}

/** Read the core's changes. */
export function decodeChanges(buf: Uint8Array): Changes {
  const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  let at = 0;
  const bytes = (n: number) => {
    if (at + n > buf.byteLength) throw new RangeError("rows");
    const out = buf.slice(at, at + n);
    at += n;
    return out;
  };
  let ltw: Uint8Array | null = null;
  const flag = buf[at++];
  if (flag === 1) {
    const n = u32(view, at);
    at += 4;
    ltw = bytes(n);
  } else if (flag !== 0) throw new RangeError("rows");
  const rows: Row[] = [];
  while (at < buf.byteLength) {
    const kn = u32(view, at);
    at += 4;
    const key = bytes(kn);
    const vn = u32(view, at);
    at += 4;
    rows.push({ key, value: vn === DELETE ? null : bytes(vn) });
  }
  return { ltw, rows };
}

/** The rows of a stored vault, for the core to open. */
export function encodeRows(rows: { key: Uint8Array; value: Uint8Array }[]): Uint8Array {
  let size = 0;
  for (const r of rows) size += 8 + r.key.byteLength + r.value.byteLength;
  const out = new Uint8Array(size);
  const view = new DataView(out.buffer);
  let at = 0;
  for (const r of rows) {
    view.setUint32(at, r.key.byteLength, true);
    out.set(r.key, at + 4);
    at += 4 + r.key.byteLength;
    view.setUint32(at, r.value.byteLength, true);
    out.set(r.value, at + 4);
    at += 4 + r.value.byteLength;
  }
  return out;
}

export function toHex(b: Uint8Array): string {
  let s = "";
  for (const x of b) s += x.toString(16).padStart(2, "0");
  return s;
}

export function fromHex(s: string): Uint8Array {
  if (s.length % 2 !== 0 || /[^0-9a-f]/i.test(s)) throw new RangeError("hex");
  const out = new Uint8Array(s.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(s.slice(i * 2, i * 2 + 2), 16);
  return out;
}
