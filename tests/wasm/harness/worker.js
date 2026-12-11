// Gate 0 (ADR 0021): the wallet core in a dedicated Web Worker, as the browser wallet runs it.
import init, {
  open_default,
  pq_round_trip,
  seal_default,
  wallet_methods,
  wasm_memory_pages,
} from "./pkg/ltr_wasm_check.js";

const PASSWORD = "correct horse battery staple";

self.onmessage = async (event) => {
  try {
    const runs = event.data.runs;
    let t = performance.now();
    await init();
    const initMs = performance.now() - t;

    const methods = wallet_methods().length;

    t = performance.now();
    const pq = pq_round_trip();
    const pqMs = performance.now() - t;

    t = performance.now();
    const sealed = seal_default(PASSWORD);
    const sealMs = performance.now() - t;

    // One unlock = one Argon2id run at KdfParams::DEFAULT (64 MiB, t = 3, p = 1) plus the decrypt.
    const unlockMs = [];
    for (let i = 0; i < runs; i++) {
      t = performance.now();
      if (!open_default(sealed, PASSWORD)) throw new Error("the right password was refused");
      unlockMs.push(performance.now() - t);
    }
    const wrongRefused = open_default(sealed, "a wrong password") === false;
    self.postMessage({
      ok: true,
      initMs,
      methods,
      pq,
      pqMs,
      sealMs,
      unlockMs,
      wrongRefused,
      wasmMemoryBytes: wasm_memory_pages() * 65536,
    });
  } catch (err) {
    self.postMessage({ ok: false, error: String(err && err.stack ? err.stack : err) });
  }
};
