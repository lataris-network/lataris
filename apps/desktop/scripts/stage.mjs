#!/usr/bin/env node
// Stage what the installers carry besides the app itself, for `tauri build` with
// src-tauri/tauri.bundle.conf.json (`pnpm --filter @ltr/desktop run desktop:bundle`):
//
//   src-tauri/resources/bin/{latarisd,ltr-walletd,ltr-wallet-cli,ltr-miner}
//                                                    Tauri `resources`: installed in /usr/lib/Lataris/bin
//                                                    (not /usr/bin, so they are on no one's PATH);
//                                                    ltr-wallet-cli is the offline signer's program,
//                                                    ltr-miner the CPU miner of "Mine testnet coins"
//                                                    (Linux and macOS only: on Windows an unsigned miner
//                                                    is quarantined, so it is never staged there)
//   src-tauri/resources/wallet-web/                  the built web wallet (/usr/lib/Lataris/wallet-web)
//   src-tauri/resources/BUILD-INFO.txt               where the inputs came from: commit, dirty or not,
//                                                    current or not, and their SHA-256 (installed too)
//   src-tauri/staged.sha256                          what was staged, for the record
//
// It copies; it does not build. Two sources:
//
// 1. A release tarball from scripts/release.sh (--from-release dist/lataris-VERSION-TARGET.tar.gz):
//    the programs and the web wallet of one commit, built reproducibly. The programs are staged
//    unchanged, so they are byte for byte the tarball's; the web wallet is web/walletd, the pages
//    ltr-walletd serves (web/wallet is the browser build, not the app's). With a SHA256SUMS beside the tarball, the
//    tarball's hash must be in it. For Windows (--target x86_64-pc-windows-gnu) the release archive is
//    the zip lataris-VERSION-x86_64-pc-windows-gnu.zip (bundle-windows.sh), unpacked with python3.
// 2. The working tree (default): <repo>/target/release and apps/wallet-web/dist. Build first (each
//    through scripts/heavy.sh, which runs one heavy job at a time):
//      cargo build --release --locked -p latarisd -p ltr-walletd -p ltr-miner   (no ltr-miner for Windows)
//      pnpm --filter @ltr/wallet-web build
//    Then it refuses inputs that are older than their sources (a program older than a file its
//    Cargo dep-info `target/release/<name>.d` lists; the web wallet older than a source file of
//    apps/wallet-web or apps/ui-kit), so a new web wallet is never packaged with an old ltr-walletd,
//    and a tree with uncommitted changes under bins/, crates/, Cargo.toml, Cargo.lock, apps/wallet-web
//    or apps/ui-kit. --allow-stale and --allow-dirty stage anyway, and say so in BUILD-INFO.txt.
//
// From the working tree, the staged Linux programs have their debug information removed (`strip
// --strip-debug`: the workspace's release profile keeps line tables, which make them about five times
// larger). Symbols stay, so a crash still names its functions. --no-strip copies them unchanged;
// --strip strips a release tarball's programs too (they then differ from the tarball's). Programs for
// macOS or Windows are never stripped.
//
// --target <triple> stages programs built for another target (`cargo build --target <triple>`, as
// .github/workflows/release-desktop.yml does on its macOS and Windows runners): they and their dep-info
// files are then looked for in <repo>/target/<triple>/release, are checked for that system's program
// format (ELF, Mach-O or PE), and on Windows carry their .exe names (latarisd.exe, …), which
// src-tauri/tauri.bundle.windows.conf.json installs. Without it the target is this machine's (rustc -vV)
// and the programs are in <repo>/target/release, as before.
//
// Usage: node scripts/stage.mjs [--from-release <tar.gz> | --bin-dir <dir> --web-dir <dir>]
//                               [--target <triple>] [--allow-stale] [--allow-dirty] [--strip | --no-strip]
//                               [--check] [--out <dir>]
//   --bin-dir  where latarisd, ltr-walletd and ltr-wallet-cli are (default: <repo>/target/release, or
//              <repo>/target/<triple>/release with --target)
//   --web-dir  the built web wallet (default: <repo>/apps/wallet-web/dist)
//   --check    run every check and print the result; stage nothing
//   --out      stage into <dir> instead of src-tauri (for tests)

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { changedSince, depInfoSources, describeChanged, isWebSource } from "./stage-lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const app = path.resolve(here, "..");
const repo = path.resolve(app, "../..");
// `cargo build -p ltr-walletd` builds ltr-wallet-cli too (same package).
const PROGRAMS = ["latarisd", "ltr-walletd", "ltr-wallet-cli"];
// The CPU miner the app runs for "Mine testnet coins": Linux and macOS only.
const MINER = "ltr-miner";
/** The system a target triple is for: linux, macos or windows. */
function targetSystem(triple) {
  if (/-linux-/.test(triple)) return "linux";
  if (/-apple-darwin$/.test(triple)) return "macos";
  if (/-windows-/.test(triple)) return "windows";
  return null;
}
// What the programs and the web wallet are built from, for the dirty-tree check.
const SOURCE_PATHS = ["bins", "crates", "Cargo.toml", "Cargo.lock", "apps/wallet-web", "apps/ui-kit"];
const WEB_SOURCE_DIRS = ["apps/wallet-web", "apps/ui-kit"];
const USAGE =
  "usage: stage.mjs [--from-release <tar.gz> | --bin-dir <dir> --web-dir <dir>] [--target <triple>] [--allow-stale] [--allow-dirty] [--strip | --no-strip] [--check] [--out <dir>]";

function fail(msg) {
  console.error(`stage: ${msg}`);
  process.exit(1);
}

function parseArgs(argv) {
  const opts = {
    binDir: null,
    webDir: null,
    release: null,
    strip: null,
    target: null,
    allowStale: false,
    allowDirty: false,
    check: false,
    out: path.join(app, "src-tauri"),
  };
  const withValue = { "--bin-dir": "binDir", "--web-dir": "webDir", "--from-release": "release", "--out": "out" };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    const v = argv[i + 1];
    if (a === "--no-strip" || a === "--strip") opts.strip = a === "--strip";
    else if (a === "--allow-stale") opts.allowStale = true;
    else if (a === "--allow-dirty") opts.allowDirty = true;
    else if (a === "--check") opts.check = true;
    else if (a === "--target" && v !== undefined) {
      if (!targetSystem(v)) fail(`--target ${v}: not a Linux, macOS or Windows target`);
      opts.target = v;
      i += 1;
    } else if (withValue[a] && v !== undefined) {
      opts[withValue[a]] = path.resolve(v);
      i += 1;
    } else fail(`unknown argument '${a}' (${USAGE})`);
  }
  if (opts.release && (opts.binDir || opts.webDir)) fail("--from-release takes the programs and the web wallet from the tarball: drop --bin-dir and --web-dir");
  return opts;
}

function hostTriple() {
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const line = out.split("\n").find((l) => l.startsWith("host: "));
  if (!line) fail("rustc -vV printed no 'host:' line");
  return line.slice("host: ".length).trim();
}

function sha256(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

/** The program format each system runs. */
const FORMAT = { linux: "ELF", macos: "Mach-O", windows: "PE" };

/** A file's program format from its first bytes: ELF, Mach-O (thin or universal) or PE, else null. */
function programFormat(file) {
  const fd = fs.openSync(file, "r");
  try {
    const b = Buffer.alloc(4);
    fs.readSync(fd, b, 0, 4, 0);
    if (b.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]))) return "ELF";
    const be = b.readUInt32BE(0);
    if ([0xfeedface, 0xfeedfacf, 0xcefaedfe, 0xcffaedfe, 0xcafebabe].includes(be)) return "Mach-O";
    if (b[0] === 0x4d && b[1] === 0x5a) return "PE";
    return null;
  } finally {
    fs.closeSync(fd);
  }
}

function walk(dir, base = dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    if (e.isSymbolicLink()) fail(`${p} is a symbolic link: the web wallet must be plain files`);
    return e.isDirectory() ? walk(p, base) : [path.relative(base, p)];
  });
}

function git(args) {
  return execFileSync("git", ["-C", repo, ...args], { encoding: "utf8" });
}

/**
 * Take the programs and the web wallet out of a release archive (scripts/release.sh): the tarball of a
 * Linux or macOS target, or the zip of the Windows one (lataris-VERSION-x86_64-pc-windows-gnu.zip).
 */
function fromRelease(tarball, triple) {
  if (!fs.statSync(tarball, { throwIfNoEntry: false })?.isFile()) fail(`${tarball} not found: scripts/release.sh writes dist/lataris-VERSION-TARGET.tar.gz`);
  const name = path.basename(tarball);
  const ext = targetSystem(triple) === "windows" ? ".zip" : ".tar.gz";
  if (!name.endsWith(`-${triple}${ext}`)) fail(`${name} is not a release for this machine (${triple})`);
  const hash = sha256(tarball);
  const sums = path.join(path.dirname(tarball), "SHA256SUMS");
  let listed = "no SHA256SUMS beside it: not checked";
  if (fs.existsSync(sums)) {
    const line = fs
      .readFileSync(sums, "utf8")
      .split("\n")
      .find((l) => l.trim().endsWith(` ${name}`) || l.trim().endsWith(`*${name}`));
    if (!line) fail(`${name} is not listed in ${sums}`);
    if (line.split(/\s+/)[0] !== hash) fail(`${name} does not match ${sums} (its SHA-256 is ${hash})`);
    listed = "matches the SHA256SUMS beside it";
  } else {
    console.warn(`stage: warning: ${sums} not found; the tarball's hash is recorded but not checked`);
  }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ltr-stage-"));
  if (ext === ".zip") {
    // Python's zipfile, which refuses names that would leave the directory; GNU tar reads no zip.
    execFileSync("python3", ["-I", "-c", "import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])", tarball, tmp], { stdio: "inherit" });
  } else {
    execFileSync("tar", ["-xzf", tarball, "-C", tmp, "--no-same-owner"], { stdio: "inherit" });
  }
  const top = path.join(tmp, name.slice(0, -ext.length));
  if (!fs.statSync(top, { throwIfNoEntry: false })?.isDirectory()) fail(`${name} has no ${path.basename(top)}/ directory`);
  const kind = ext === ".zip" ? "zip" : "tarball";
  return {
    tmp,
    binDir: path.join(top, "bin"),
    webDir: path.join(top, "web", "walletd"),
    info: [`source: release ${kind} ${name}`, `${kind} sha256: ${hash} (${listed})`],
  };
}

/** Check that the working tree's programs and web wallet are current, and whether the tree is clean. */
function treeChecks(binDir, webDir, opts) {
  const problems = [];
  for (const name of programs) {
    const bin = path.join(binDir, programFile(name));
    const dep = path.join(binDir, `${name}.d`);
    if (!fs.existsSync(dep)) {
      problems.push(`${name}: no ${dep}, so it cannot be told whether ${bin} is current`);
      continue;
    }
    const changed = changedSince(depInfoSources(fs.readFileSync(dep, "utf8")), fs.statSync(bin).mtimeMs);
    if (changed.length > 0) {
      problems.push(`${name} is older than ${changed.length} of its sources (${describeChanged(changed, repo)}): ${buildHint}`);
    }
  }
  const webSources = git(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", ...WEB_SOURCE_DIRS])
    .split("\0")
    .filter((p) => p && isWebSource(p))
    .map((p) => path.join(repo, p));
  const changed = changedSince(webSources, fs.statSync(path.join(webDir, "index.html")).mtimeMs);
  if (changed.length > 0) {
    problems.push(`the web wallet in ${webDir} is older than ${changed.length} of its sources (${describeChanged(changed, repo)}): pnpm --filter @ltr/wallet-web build`);
  }
  const dirty = git(["status", "--porcelain=v1", "--untracked-files=all", "--", ...SOURCE_PATHS])
    .split("\n")
    .filter(Boolean);
  const commit = git(["rev-parse", "HEAD"]).trim();
  for (const p of problems) {
    if (opts.allowStale) console.warn(`stage: warning (--allow-stale): ${p}`);
    else console.error(`stage: ${p}`);
  }
  if (dirty.length > 0) {
    const msg = `${dirty.length} uncommitted changes under ${SOURCE_PATHS.join(", ")} (git status), so the staged files match no commit`;
    if (opts.allowDirty) console.warn(`stage: warning (--allow-dirty): ${msg}`);
    else console.error(`stage: ${msg}`);
  }
  if ((problems.length > 0 && !opts.allowStale) || (dirty.length > 0 && !opts.allowDirty)) {
    fail("refused (--allow-stale, --allow-dirty stage anyway, and BUILD-INFO.txt then says so; or stage a release tarball with --from-release)");
  }
  return [
    `source: working tree ${repo}`,
    `commit: ${commit}`,
    dirty.length > 0
      ? `dirty: YES, ${dirty.length} uncommitted changes under ${SOURCE_PATHS.join(", ")} (staged with --allow-dirty)`
      : "dirty: no",
    problems.length > 0
      ? `current: NO, staged with --allow-stale: ${problems.join("; ")}`
      : "current: yes (no program older than its dep-info sources, no web wallet older than its sources)",
  ];
}

const opts = parseArgs(process.argv.slice(2));
const triple = opts.target ?? hostTriple();
const system = targetSystem(triple);
if (!system) fail(`this machine's target ${triple} is not Linux, macOS or Windows: name one with --target`);
/** A program's file name on the target: latarisd, or latarisd.exe on Windows. */
const programFile = (name) => (system === "windows" ? `${name}.exe` : name);
/** What the app carries: the three programs, and the miner except on Windows. */
const programs = system === "windows" ? PROGRAMS : [...PROGRAMS, MINER];
const buildHint = `cargo build --release --locked${opts.target ? ` --target ${opts.target}` : ""} ${programs.filter((p) => p !== "ltr-wallet-cli").map((p) => `-p ${p}`).join(" ")}`;
if (opts.strip === true && system !== "linux") fail("--strip: only Linux programs are stripped");

let input;
if (opts.release) {
  input = fromRelease(opts.release, triple);
} else {
  input = {
    tmp: null,
    binDir: opts.binDir ?? path.join(repo, opts.target ? `target/${opts.target}/release` : "target/release"),
    webDir: opts.webDir ?? path.join(repo, "apps/wallet-web/dist"),
    info: null,
  };
}
// `strip` is binutils' and knows ELF only: programs for macOS and Windows are staged unchanged.
const strip = system === "linux" && process.platform === "linux" && (opts.strip ?? !opts.release);
// Windows has no execute bit (and a file system on a Windows runner reports none).
const checkExecBit = system !== "windows" && process.platform !== "win32";

for (const name of programs) {
  const src = path.join(input.binDir, programFile(name));
  const st = fs.statSync(src, { throwIfNoEntry: false });
  if (!st?.isFile()) fail(`${src} not found: ${buildHint}`);
  if ((checkExecBit && (st.mode & 0o111) === 0) || programFormat(src) !== FORMAT[system]) {
    fail(`${src} is not an executable ${FORMAT[system]} program (for ${triple})`);
  }
}
if (!opts.release && path.basename(input.binDir) !== "release") {
  console.warn(`stage: warning: ${input.binDir} is not a release directory`);
}
if (!fs.statSync(path.join(input.webDir, "index.html"), { throwIfNoEntry: false })?.isFile()) {
  fail(`${input.webDir}/index.html not found: pnpm --filter @ltr/wallet-web build`);
}
const info = input.info ?? treeChecks(input.binDir, input.webDir, opts);

if (opts.check) {
  console.log(info.map((l) => `stage: ${l}`).join("\n"));
  console.log("stage: --check: nothing staged");
  process.exit(0);
}

const resOut = path.join(opts.out, "resources");
const binOut = path.join(resOut, "bin");
const webOut = path.join(resOut, "wallet-web");
// `binaries/` held the programs when they were Tauri sidecars (installed in /usr/bin); remove it so
// no stale copy is left to pick up.
for (const d of [path.join(opts.out, "binaries"), binOut, webOut]) fs.rmSync(d, { recursive: true, force: true });
fs.mkdirSync(binOut, { recursive: true });
fs.mkdirSync(webOut, { recursive: true });

const record = [];
for (const name of programs) {
  const src = path.join(input.binDir, programFile(name));
  const dst = path.join(binOut, programFile(name));
  fs.copyFileSync(src, dst);
  if (strip) execFileSync("strip", ["--strip-debug", dst], { stdio: "inherit" });
  fs.chmodSync(dst, 0o755);
  const note = `${fs.statSync(dst).size} bytes${strip ? ", debug info stripped" : ", unchanged"}`;
  record.push([sha256(dst), `bin/${programFile(name)}`, note]);
}
for (const rel of walk(input.webDir).sort()) {
  const dst = path.join(webOut, rel);
  fs.mkdirSync(path.dirname(dst), { recursive: true });
  fs.copyFileSync(path.join(input.webDir, rel), dst);
  fs.chmodSync(dst, 0o644);
  record.push([sha256(dst), `wallet-web/${rel}`, ""]);
}
if (input.tmp) fs.rmSync(input.tmp, { recursive: true, force: true });

const sums = record.map(([h, p]) => `${h}  ${p}`);
const buildInfo = [
  "Lataris desktop package: what scripts/stage.mjs staged (paths relative to this file's directory)",
  ...info,
  `target: ${triple}`,
  `programs: ${strip ? "debug info removed (strip --strip-debug)" : "unchanged"}`,
  "",
  ...sums,
  "",
].join("\n");
const infoFile = path.join(resOut, "BUILD-INFO.txt");
fs.writeFileSync(infoFile, buildInfo, { mode: 0o644 });
fs.writeFileSync(
  path.join(opts.out, "staged.sha256"),
  `${[...record.map(([h, p]) => `${h}  resources/${p}`), `${sha256(infoFile)}  resources/BUILD-INFO.txt`].join("\n")}\n`,
);
console.log(`stage: target ${triple}`);
for (const l of info) console.log(`stage: ${l}`);
for (const [h, p, note] of record) console.log(`  ${h.slice(0, 16)}…  ${p}${note ? `  (${note})` : ""}`);
console.log(`stage: ${record.length} files staged into ${resOut}; list in ${path.join(opts.out, "staged.sha256")}`);
