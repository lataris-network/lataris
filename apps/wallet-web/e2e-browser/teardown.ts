import { existsSync, rmSync } from "node:fs";
import { loadState, STATE_FILE } from "./harness";

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

export default async function teardown() {
  if (!existsSync(STATE_FILE)) return;
  const s = loadState();
  // Only the processes this run started, by PID.
  for (const pid of s.pids.filter((p) => p > 0 && alive(p))) process.kill(pid, "SIGTERM");
  const end = Date.now() + 10_000;
  while (Date.now() < end && s.pids.some((p) => p > 0 && alive(p))) await new Promise((r) => setTimeout(r, 100));
  for (const pid of s.pids.filter((p) => p > 0 && alive(p))) process.kill(pid, "SIGKILL");
  if (process.env.LTR_E2E_KEEP) {
    console.log(`kept ${s.dir}`);
  } else {
    rmSync(s.dir, { recursive: true, force: true });
  }
  rmSync(STATE_FILE, { force: true });
}
