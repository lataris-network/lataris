// Computes the proof-of-work stamp off the main thread, so the page stays responsive. The page
// stops it with terminate().

import { type SolveMessage, type SolveRequest, StampSearch } from "./pow";

const SLICE = 1 << 16;

const post = (m: SolveMessage) => (self as unknown as Worker).postMessage(m);

self.onmessage = (e: MessageEvent<SolveRequest>) => {
  const { challenge, address, bits } = e.data;
  let search: StampSearch;
  try {
    search = new StampSearch(challenge, address, bits);
  } catch (err) {
    post({ type: "error", message: err instanceof Error ? err.message : String(err) });
    return;
  }
  const run = () => {
    const nonce = search.step(SLICE);
    if (nonce !== null) {
      post({ type: "done", nonce, tried: search.tried });
      return;
    }
    post({ type: "progress", tried: search.tried });
    // Yield between slices (lets terminate() and messages through promptly).
    setTimeout(run, 0);
  };
  run();
};
