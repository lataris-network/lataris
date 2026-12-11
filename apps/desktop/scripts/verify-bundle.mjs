#!/usr/bin/env node
// Check the desktop app's Linux installers: the last step of scripts/bundle-linux.sh, and `desktop:verify`.
//
// The .deb (unpacked with dpkg-deb):
// - its Depends asks for a libc6 at least as new as the newest glibc symbol version any ELF file in it
//   needs (objdump -T), so apt refuses it on a system where it could not start, and names WebKitGTK 4.1
//   and GTK 3;
// - the app carries Tauri's package mark DEB (APP in the AppImage);
// - /usr/bin holds the app alone: latarisd, ltr-walletd and ltr-wallet-cli are under
//   /usr/lib/Lataris/bin, on no one's PATH (latarisd defaults to the main network, which the app refuses);
// - the programs and the web wallet in it are byte for byte what stage.mjs staged
//   (src-tauri/staged.sha256), and BUILD-INFO.txt is there;
// - with --epoch: every entry of its two archives is owned by 0/0 and dated exactly that time.
// The AppImage (its squashfs image read with unsquashfs, never run):
// - an ELF runtime followed by a squashfs image; with --epoch, the image's own time is that time and every
//   entry in it is owned by 0/0 and dated that time;
// - AppRun, the .desktop file (registering lataris: links) and the icon at the top; the app in usr/bin; the four programs (the miner included), the web
//   wallet and BUILD-INFO.txt in usr/lib/Lataris, byte for byte the staged files; WebKitGTK's helper
//   programs; no glibc library (the user's system provides glibc, so it must be at least as new as the
//   newest glibc symbol version any ELF file in the image needs); no libcups (Debian 12's needs glibc 2.36;
//   GTK's print backend takes the system's), and no ELF file in it needs a glibc newer than
//   APPIMAGE_GLIBC_MAX (2.35: Ubuntu 22.04), whatever --glibc-max says;
// - every library any ELF file in it asks for (NEEDED, objdump -p) is a file in the image or one the
//   system provides (APPIMAGE_HOST_LIBRARIES in stage-lib.mjs); the one exception is libcups.so.2 for GTK's
//   CUPS print backend, a module loaded only for a print dialog. Otherwise the AppImage stops at start on
//   a system without that library ("error while loading shared libraries"). A library is left to the
//   system only where the oldest supported one (Ubuntu 22.04) has it new enough for the bundled libraries:
//   HarfBuzz is not (2.7.4; the bundled pango needs 4.0), so an AppImage without its own libharfbuzz.so.0
//   fails here rather than at start there ("undefined symbol: hb_ot_layout_…").
// Both: with --glibc-max, no ELF file may need a glibc newer than that (2.36: Debian 12).
//
// Usage: node scripts/verify-bundle.mjs [--deb <file.deb>] [--appimage <file.AppImage>]
//                                       [--staged <staged.sha256>] [--epoch <unix time>] [--glibc-max <2.36>]
//   a bare path is a .deb; with neither: src-tauri/target/release/bundle/deb/Lataris_<version>_amd64.deb

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  APPIMAGE_HOST_LIBRARIES,
  appImageOffset,
  checkLibcDepends,
  compareVersions,
  dependsNames,
  glibcFloor,
  listingProblems,
  neededLibraries,
  parseListing,
  squashfsSuperblock,
  unresolvedLibraries,
  utcStamp,
  deepLinkSchemes,
  desktopSchemeProblems,
} from "./stage-lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const app = path.resolve(here, "..");
const tauriDir = path.join(app, "src-tauri");
const PRODUCT = "Lataris";
// The programs the app runs, the CPU miner of "Mine testnet coins" included (stage.mjs).
const PROGRAMS = ["latarisd", "ltr-walletd", "ltr-wallet-cli", "ltr-miner"];
// The URL schemes the app opens (lataris:), which each .desktop file must register.
const SCHEMES = deepLinkSchemes(JSON.parse(fs.readFileSync(path.join(tauriDir, "tauri.conf.json"), "utf8")));
const USAGE =
  "usage: verify-bundle.mjs [--deb <file.deb>] [--appimage <file.AppImage>] [--staged <staged.sha256>] [--epoch <unix time>] [--glibc-max <version>]";
// The C library itself: an AppImage that carried these would start the wrong glibc for the user's system.
const GLIBC_FILES = /^(libc\.so\.6|ld-linux-x86-64\.so\.2|libpthread\.so\.0|libdl\.so\.2|libm\.so\.6|librt\.so\.1)$/;
// The newest glibc the AppImage may need: Ubuntu 22.04's. It runs on the user's own glibc, and with libcups
// left out (bundle-linux.sh) its newest need is WebKitGTK's and cairo's, 2.35.
const APPIMAGE_GLIBC_MAX = "2.35";
// Left out of the AppImage by bundle-linux.sh (LINUXDEPLOY_EXCLUDED_LIBRARIES): libcups and the Avahi
// libraries only it needs.
const APPIMAGE_EXCLUDED = /^(libcups\.so|libavahi-client\.so|libavahi-common\.so)/;
// Libraries the AppImage neither carries nor counts on the system for, and the files that alone may ask for
// them: GTK loads its CUPS print backend only for a print dialog, and without the system's libcups that
// module alone fails (GTK then prints to a file).
const APPIMAGE_OPTIONAL = { "libcups.so.2": /(^|\/)printbackends\/libprintbackend-cups\.so$/ };

const opts = { deb: null, appimage: null, staged: path.join(tauriDir, "staged.sha256"), epoch: null, glibcMax: null };
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i += 1) {
  const a = argv[i];
  const v = argv[i + 1];
  const take = () => {
    if (v === undefined) usage();
    i += 1;
    return v;
  };
  if (a === "--deb") opts.deb = path.resolve(take());
  else if (a === "--appimage") opts.appimage = path.resolve(take());
  else if (a === "--staged") opts.staged = path.resolve(take());
  else if (a === "--epoch") {
    opts.epoch = Number(take());
    if (!Number.isInteger(opts.epoch) || opts.epoch < 0) usage();
  } else if (a === "--glibc-max") {
    opts.glibcMax = take();
    if (!/^\d+(\.\d+)+$/.test(opts.glibcMax)) usage();
  } else if (!a.startsWith("--") && !opts.deb) opts.deb = path.resolve(a);
  else usage();
}
if (!opts.deb && !opts.appimage) {
  const { version } = JSON.parse(fs.readFileSync(path.join(tauriDir, "tauri.conf.json"), "utf8"));
  opts.deb = path.join(tauriDir, `target/release/bundle/deb/${PRODUCT}_${version}_amd64.deb`);
}

function usage() {
  console.error(USAGE);
  process.exit(2);
}

function walk(dir) {
  const files = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) files.push(...walk(p));
    else if (e.isFile()) files.push(p);
  }
  return files;
}

function isElf(p) {
  const b = Buffer.alloc(4);
  const fd = fs.openSync(p, "r");
  try {
    fs.readSync(fd, b, 0, 4, 0);
  } finally {
    fs.closeSync(fd);
  }
  return b.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]));
}

const sha256 = (p) => createHash("sha256").update(fs.readFileSync(p)).digest("hex");
const run = (cmd, args) =>
  execFileSync(cmd, args, { encoding: "utf8", maxBuffer: 256 << 20, env: { ...process.env, TZ: "UTC", LC_ALL: "C" } });

/** The newest glibc version any ELF file under `root` needs, and one line per file. */
function glibcFloors(root) {
  let floor = null;
  const lines = [];
  for (const f of walk(root).filter(isElf)) {
    const v = glibcFloor(run("objdump", ["-T", f]));
    lines.push(`${path.relative(root, f)} ${v ? `GLIBC_${v}` : "(no glibc symbols)"}`);
    if (v && (floor === null || compareVersions(v, floor) > 0)) floor = v;
  }
  return { floor, lines };
}

/** The names of the files under `root`, and of the links that lead to a file under `root`. */
function carriedNames(root) {
  const names = new Set();
  const inside = (p) => fs.realpathSync(p).startsWith(`${root}${path.sep}`);
  const visit = (dir) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isDirectory()) visit(p);
      else if (e.isFile() || (e.isSymbolicLink() && fs.statSync(p, { throwIfNoEntry: false })?.isFile() && inside(p))) names.add(e.name);
    }
  };
  visit(root);
  return names;
}

/**
 * Each library an ELF file under `root` asks for that is neither in the image nor left to the system, as
 * a problem; and a summary line.
 */
function libraryProblems(root) {
  const needs = new Map();
  for (const f of walk(root).filter(isElf)) needs.set(path.relative(root, f), neededLibraries(run("objdump", ["-p", f])));
  const carried = carriedNames(fs.realpathSync(root));
  const names = new Set([...needs.values()].flat());
  const fromHost = [...names].filter((n) => !carried.has(n) && APPIMAGE_HOST_LIBRARIES.has(n)).sort();
  const problems = unresolvedLibraries(needs, carried, APPIMAGE_HOST_LIBRARIES, APPIMAGE_OPTIONAL).map(({ name, files }) => {
    const by = files.length > 3 ? `${files.slice(0, 3).join(", ")} and ${files.length - 3} more` : files.join(", ");
    return `${name} (needed by ${by}) is neither in the AppImage nor a library it leaves to the system (APPIMAGE_HOST_LIBRARIES): it would not start where the system lacks it`;
  });
  const summary = `${needs.size} ELF files ask for ${names.size} libraries; ${fromHost.length} left to the system: ${fromHost.join(" ")}`;
  return { problems, summary };
}

/** Whether the app carries Tauri's mark for this kind of package (tauri-bundler's patch_binary). */
function bundleTypeProblem(app, kind) {
  const data = fs.readFileSync(app);
  const want = `__TAURI_BUNDLE_TYPE_VAR_${kind}`;
  if (data.includes(Buffer.from(want))) return null;
  const other = ["UNK", "DEB", "APP", "RPM", "PAC"].find((k) => data.includes(Buffer.from(`__TAURI_BUNDLE_TYPE_VAR_${k}`)));
  return `${path.basename(app)} is marked ${other ?? "with no bundle type"}, not ${kind}`;
}

/** The checks both installers share: the programs, BUILD-INFO.txt, the staged files, the glibc limit. */
function commonChecks(res, floor, problems) {
  for (const name of PROGRAMS) {
    const st = fs.statSync(path.join(res, "bin", name), { throwIfNoEntry: false });
    if (!st?.isFile() || (st.mode & 0o111) === 0) problems.push(`lib/${PRODUCT}/bin/${name} is missing or not executable`);
  }
  if (!fs.existsSync(path.join(res, "BUILD-INFO.txt"))) problems.push(`lib/${PRODUCT}/BUILD-INFO.txt is missing`);
  if (!fs.existsSync(path.join(res, "wallet-web/index.html"))) problems.push(`lib/${PRODUCT}/wallet-web/index.html is missing`);
  let compared = 0;
  if (fs.existsSync(opts.staged)) {
    for (const line of fs.readFileSync(opts.staged, "utf8").split("\n").filter(Boolean)) {
      const [hash, rel] = line.split(/ {2}/);
      const inPkg = path.join(res, rel.replace(/^resources\//, ""));
      if (!fs.existsSync(inPkg)) problems.push(`${rel} was staged but is not in the package`);
      else if (sha256(inPkg) !== hash) problems.push(`${rel} in the package differs from the staged file`);
      else compared += 1;
    }
  } else {
    problems.push(`${opts.staged} not found: nothing to compare the package with`);
  }
  if (opts.glibcMax && floor && compareVersions(floor, opts.glibcMax) > 0) {
    problems.push(`an ELF file needs glibc ${floor}, newer than ${opts.glibcMax} (--glibc-max): it would not start on such a system`);
  }
  return compared;
}

function checkDeb(deb) {
  const problems = [];
  const depends = run("dpkg-deb", ["-f", deb, "Depends"]).trim();
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ltr-verify-deb-"));
  try {
    execFileSync("dpkg-deb", ["-x", deb, tmp]);
    const { floor, lines } = glibcFloors(tmp);
    const libc = checkLibcDepends(depends, floor);
    if (libc) problems.push(libc);
    const names = dependsNames(depends);
    // libayatana-appindicator3-1: the tray icon loads it at run time, so no ELF file names it.
    for (const need of ["libwebkit2gtk-4.1-0", "libgtk-3-0", "libayatana-appindicator3-1"]) {
      if (!names.includes(need)) problems.push(`Depends does not name ${need}`);
    }
    const mark = bundleTypeProblem(path.join(tmp, "usr/bin/lataris-desktop"), "DEB");
    if (mark) problems.push(mark);
    const onPath = fs.readdirSync(path.join(tmp, "usr/bin")).filter((n) => n !== "lataris-desktop");
    if (onPath.length > 0) problems.push(`/usr/bin holds ${onPath.join(", ")} besides the app: they would be on every user's PATH`);
    const compared = commonChecks(path.join(tmp, "usr/lib", PRODUCT), floor, problems);
    const apps = path.join(tmp, "usr/share/applications");
    const desktops = fs.existsSync(apps) ? fs.readdirSync(apps).filter((n) => n.endsWith(".desktop")) : [];
    if (desktops.length !== 1) problems.push(`expected one .desktop file in /usr/share/applications, found ${desktops.length}`);
    for (const d of desktops) {
      for (const p of desktopSchemeProblems(fs.readFileSync(path.join(apps, d), "utf8"), SCHEMES)) problems.push(`${d}: ${p}`);
    }
    let entries = 0;
    if (opts.epoch !== null) {
      for (const part of ["--fsys-tarfile", "--ctrl-tarfile"]) {
        const listing = parseListing(run("sh", ["-c", `dpkg-deb ${part} "$1" | tar -tv --numeric-owner --full-time -f -`, "sh", deb]));
        if (listing.length === 0) problems.push(`dpkg-deb ${part}: no entries read`);
        problems.push(...listingProblems(listing, opts.epoch, `.deb ${part.slice(2, 6)} archive`));
        entries += listing.length;
      }
    }
    console.log(`verify-bundle: ${path.basename(deb)}, ${fs.statSync(deb).size} bytes, sha256 ${sha256(deb)}`);
    console.log(`  Depends: ${depends}`);
    for (const l of lines) console.log(`  ${l}`);
    console.log(`  newest glibc needed: ${floor ?? "none"}; ${compared} staged files identical in the .deb`);
    if (opts.epoch !== null) console.log(`  ${entries} archive entries, owners and dates checked (${utcStamp(opts.epoch)} UTC)`);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  return problems;
}

function checkAppImage(file) {
  const problems = [];
  const fd = fs.openSync(file, "r");
  let offset;
  let sb;
  try {
    const head = Buffer.alloc(64);
    fs.readSync(fd, head, 0, 64, 0);
    offset = appImageOffset(head);
    const sbBuf = Buffer.alloc(32);
    fs.readSync(fd, sbBuf, 0, 32, offset);
    sb = squashfsSuperblock(sbBuf);
  } finally {
    fs.closeSync(fd);
  }
  if (opts.epoch !== null && sb.mkfsTime !== opts.epoch) {
    problems.push(`the squashfs image was made at ${sb.mkfsTime} (${utcStamp(sb.mkfsTime)} UTC), not at --epoch ${opts.epoch}`);
  }
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ltr-verify-appimage-"));
  try {
    const listing = parseListing(run("unsquashfs", ["-lln", "-o", String(offset), file]));
    if (listing.length === 0) problems.push("unsquashfs -lln listed nothing");
    problems.push(...listingProblems(listing, opts.epoch, "AppImage"));
    const root = path.join(tmp, "root");
    execFileSync("unsquashfs", ["-no-xattrs", "-d", root, "-o", String(offset), file], { stdio: "ignore" });
    const isExec = (p) => (fs.statSync(path.join(root, p), { throwIfNoEntry: false })?.mode ?? 0) & 0o111;
    for (const p of ["AppRun", "usr/bin/lataris-desktop"]) if (!isExec(p)) problems.push(`${p} is missing or not executable`);
    if (isExec("usr/bin/lataris-desktop")) {
      const mark = bundleTypeProblem(path.join(root, "usr/bin/lataris-desktop"), "APP");
      if (mark) problems.push(mark);
    }
    for (const p of [".DirIcon", `${PRODUCT}.desktop`, `${PRODUCT}.png`]) {
      if (!fs.existsSync(path.join(root, p))) problems.push(`${p} is missing at the top of the AppImage`);
    }
    if (fs.existsSync(path.join(root, `${PRODUCT}.desktop`))) {
      const text = fs.readFileSync(path.join(root, `${PRODUCT}.desktop`), "utf8");
      for (const p of desktopSchemeProblems(text, SCHEMES)) problems.push(`${PRODUCT}.desktop: ${p}`);
    }
    const all = walk(path.join(root, "usr"));
    for (const helper of ["WebKitNetworkProcess", "WebKitWebProcess"]) {
      if (!all.some((f) => path.basename(f) === helper)) problems.push(`WebKitGTK's ${helper} is missing`);
    }
    const glibc = all.filter((f) => GLIBC_FILES.test(path.basename(f)));
    if (glibc.length > 0) problems.push(`it carries glibc itself: ${glibc.map((f) => path.relative(root, f)).join(", ")}`);
    const excluded = all.filter((f) => APPIMAGE_EXCLUDED.test(path.basename(f)));
    if (excluded.length > 0) {
      problems.push(`it carries libraries bundle-linux.sh leaves out: ${excluded.map((f) => path.relative(root, f)).join(", ")}`);
    }
    const { floor, lines } = glibcFloors(root);
    if (floor && compareVersions(floor, APPIMAGE_GLIBC_MAX) > 0) {
      const newest = lines.filter((l) => l.endsWith(` GLIBC_${floor}`)).map((l) => l.split(" ")[0]);
      problems.push(
        `the AppImage needs glibc ${floor} (${newest.join(", ")}), newer than ${APPIMAGE_GLIBC_MAX}: it would not start on Ubuntu 22.04`,
      );
    }
    const libs = libraryProblems(root);
    problems.push(...libs.problems);
    const compared = commonChecks(path.join(root, "usr/lib", PRODUCT), floor, problems);
    console.log(`verify-bundle: ${path.basename(file)}, ${fs.statSync(file).size} bytes, sha256 ${sha256(file)}`);
    console.log(
      `  runtime ${offset} bytes; squashfs ${sb.version}, ${sb.compression}, block ${sb.blockSize}, ${sb.inodes} inodes, made ${utcStamp(sb.mkfsTime)} UTC`,
    );
    console.log(`  ${listing.length} entries; ${lines.length} ELF files, newest glibc needed: ${floor ?? "none"}`);
    // The app, its programs, WebKit's helpers, and whatever needs the newest glibc; not every bundled library.
    const shown = (l) => /^(AppRun|usr\/bin\/|usr\/lib\/Lataris\/|usr\/lib\/x86_64-linux-gnu\/webkit2gtk)/.test(l) || (floor && l.endsWith(` GLIBC_${floor}`));
    for (const l of lines.filter(shown)) console.log(`  ${l}`);
    console.log(`  ${libs.summary}`);
    console.log(`  ${compared} staged files identical in the AppImage`);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  return problems;
}

const problems = [];
if (opts.deb) problems.push(...checkDeb(opts.deb));
if (opts.appimage) problems.push(...checkAppImage(opts.appimage));
if (problems.length > 0) {
  for (const p of problems) console.error(`verify-bundle: ${p}`);
  process.exit(1);
}
console.log("verify-bundle: ok");
