import { describe, expect, it } from "vitest";
import { CAMERA_CONSTRAINTS, cameraFault, openCamera, stopStream } from "./scan";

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

describe("what the camera is asked for", () => {
  it("is a picture large enough for dense codes, never one that rules a camera out", () => {
    expect(CAMERA_CONSTRAINTS).toEqual({
      video: { facingMode: "environment", width: { ideal: 1280 }, height: { ideal: 720 } },
      audio: false,
    });
  });
});

describe("why the camera did not open", () => {
  it("counts a refusal by the person, the settings or the app's rights as refused", () => {
    for (const name of ["NotAllowedError", "SecurityError", "PermissionDeniedError"]) {
      expect(cameraFault(Object.assign(new Error("x"), { name }))).toBe("refused");
    }
  });
  it("counts a missing or busy camera, and anything unknown, as unavailable", () => {
    for (const name of ["NotFoundError", "NotReadableError", "OverconstrainedError", "AbortError"]) {
      expect(cameraFault(Object.assign(new Error("x"), { name }))).toBe("unavailable");
    }
    expect(cameraFault(null)).toBe("unavailable");
    expect(cameraFault("no")).toBe("unavailable");
  });
});
