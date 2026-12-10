import { describe, expect, it } from "vitest";
import { openCamera, stopStream } from "./scan";

// A stand-in for a MediaStream: tracks that record whether they were stopped.
function fakeStream() {
  const tracks = [{ stopped: false }, { stopped: false }].map((t) => ({
    ...t,
    stop() {
      this.stopped = true;
    },
  }));
  return { tracks, getTracks: () => tracks as unknown as MediaStreamTrack[] };
}

describe("the camera", () => {
  it("is stopped when the scanner closed while permission was being asked", async () => {
    const stream = fakeStream();
    let closed = false;
    let grant: (s: typeof stream) => void = () => undefined;
    const opening = openCamera(
      () =>
        new Promise<typeof stream>((resolve) => {
          grant = resolve;
        }),
      () => closed,
    );
    // The scanner closes, then the user allows the camera.
    closed = true;
    grant(stream);
    expect(await opening).toBeNull();
    expect(stream.tracks.every((t) => t.stopped)).toBe(true);
  });

  it("stays on while the scanner is open, until stopped", async () => {
    const stream = fakeStream();
    const opened = await openCamera(() => Promise.resolve(stream), () => false);
    expect(opened).toBe(stream);
    expect(stream.tracks.some((t) => t.stopped)).toBe(false);
    stopStream(opened);
    expect(stream.tracks.every((t) => t.stopped)).toBe(true);
    stopStream(null);
  });
});
