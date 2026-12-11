// Checks shared by stage.mjs and verify-bundle.mjs, kept free of side effects so Vitest can test them
// (scripts/stage-lib.test.mjs).

import fs from "node:fs";

/** Compare two dotted version numbers ("2.39" < "2.4" is false: 39 > 4). */
export function compareVersions(a, b) {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < Math.max(pa.length, pb.length); i += 1) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return Math.sign(d);
  }
  return 0;
}

/**
 * The newest glibc symbol version named in `objdump -T` output (for example "2.39"), or null when
 * none is. That is the oldest glibc the program can start with.
 */
export function glibcFloor(objdumpText) {
  let best = null;
  for (const m of objdumpText.matchAll(/\bGLIBC_(\d+(?:\.\d+)+)\b/g)) {
    if (best === null || compareVersions(m[1], best) > 0) best = m[1];
  }
  return best;
}

/** The version in a `libc6 (>= X)` clause of a Debian `Depends` field, or null. */
export function libcDependency(depends) {
  for (const clause of depends.split(",")) {
    const m = clause.trim().match(/^libc6\s*\(\s*>=\s*([0-9][0-9.]*)\s*\)$/);
    if (m) return m[1];
  }
  return null;
}

/**
 * Whether a .deb's `Depends` keeps it off systems whose glibc is older than `floor`. Returns a
 * problem to report, or null.
 */
export function checkLibcDepends(depends, floor) {
  if (floor === null) return null;
  const declared = libcDependency(depends);
  if (declared === null) {
    return `Depends ("${depends}") has no libc6 (>= ${floor}), but the packaged programs need glibc ${floor}`;
  }
  if (compareVersions(declared, floor) < 0) {
    return `Depends asks for libc6 (>= ${declared}), but the packaged programs need glibc ${floor}: raise it in src-tauri/tauri.bundle.conf.json (bundle.linux.deb.depends)`;
  }
  return null;
}

/**
 * The source files a Cargo dep-info file (`target/release/<bin>.d`) names for its first target.
 * Make syntax: `target: dep dep …`, spaces in names escaped as `\ `.
 */
export function depInfoSources(text) {
  const first = text.split("\n").find((l) => l.trim() !== "") ?? "";
  const colon = first.search(/: /);
  if (colon < 0) return [];
  const rest = first.slice(colon + 2);
  const out = [];
  let cur = "";
  for (let i = 0; i < rest.length; i += 1) {
    const c = rest[i];
    if (c === "\\" && rest[i + 1] === " ") {
      cur += " ";
      i += 1;
    } else if (c === " ") {
      if (cur) out.push(cur);
      cur = "";
    } else {
      cur += c;
    }
  }
  if (cur) out.push(cur);
  return out;
}

/**
 * The files in `sources` changed after `builtMs` (an mtime in ms), newest first. Files that no longer
 * exist count as changed: the build used something that is gone.
 */
export function changedSince(sources, builtMs, stat = (p) => fs.statSync(p, { throwIfNoEntry: false })) {
  const changed = [];
  for (const p of sources) {
    const st = stat(p);
    if (!st) changed.push({ path: p, mtimeMs: Number.POSITIVE_INFINITY });
    else if (st.mtimeMs > builtMs) changed.push({ path: p, mtimeMs: st.mtimeMs });
  }
  return changed.sort((a, b) => b.mtimeMs - a.mtimeMs);
}

/** Whether a source path under apps/wallet-web or apps/ui-kit goes into the built web wallet. */
export function isWebSource(rel) {
  if (/(^|\/)(dist|node_modules|e2e|e2e-devnet|test-results|playwright-report)\//.test(rel)) return false;
  if (/\.(test|spec)\.[cm]?[jt]sx?$/.test(rel)) return false;
  if (/\.md$/i.test(rel)) return false;
  if (/(^|\/)playwright[^/]*\.config\.[cm]?[jt]s$/.test(rel)) return false;
  return true;
}

/** A one-line summary of what changed, for an error message. */
export function describeChanged(changed, root, max = 3) {
  const names = changed.slice(0, max).map((c) => (c.path.startsWith(`${root}/`) ? c.path.slice(root.length + 1) : c.path));
  const more = changed.length > max ? ` and ${changed.length - max} more` : "";
  return `${names.join(", ")}${more}`;
}

// ---- the installers (verify-bundle.mjs) --------------------------------------------------------------

/** The names of the packages a Debian `Depends` field names (alternatives included). */
export function dependsNames(depends) {
  return depends
    .split(/[,|]/)
    .map((c) => c.trim().split(/[\s(]/)[0])
    .filter(Boolean);
}

/**
 * Where an AppImage's file system image starts: the end of its runtime, an ELF file whose section header
 * table comes last (the same rule the runtime and appimagetool use). `head` is the file's first 64 bytes.
 */
export function appImageOffset(head) {
  if (head.length < 64 || head.readUInt32BE(0) !== 0x7f454c46) throw new Error("not an ELF file");
  if (head[4] !== 2 || head[5] !== 1) throw new Error("not a 64-bit little-endian ELF file");
  const shoff = Number(head.readBigUInt64LE(0x28));
  return shoff + head.readUInt16LE(0x3a) * head.readUInt16LE(0x3c);
}

const SQUASHFS_COMPRESSORS = { 1: "gzip", 2: "lzma", 3: "lzo", 4: "xz", 5: "lz4", 6: "zstd" };

/** The fields of a squashfs 4.0 superblock (its first 32 bytes) that the checks read. */
export function squashfsSuperblock(buf) {
  if (buf.length < 32 || buf.readUInt32LE(0) !== 0x73717368) throw new Error("no squashfs image here (magic hsqs)");
  return {
    inodes: buf.readUInt32LE(4),
    mkfsTime: buf.readUInt32LE(8),
    blockSize: buf.readUInt32LE(12),
    compression: SQUASHFS_COMPRESSORS[buf.readUInt16LE(20)] ?? `unknown (${buf.readUInt16LE(20)})`,
    version: `${buf.readUInt16LE(28)}.${buf.readUInt16LE(30)}`,
  };
}

/**
 * The entries of a long listing with numeric owners: GNU `tar -tv --numeric-owner --full-time` or
 * `unsquashfs -lln`. Each is { type, owner, date, path } (`date` as printed, "YYYY-MM-DD HH:MM[:SS]";
 * a link's target is cut off its path).
 */
export function parseListing(text) {
  const out = [];
  for (const line of text.split("\n")) {
    const m = line.match(/^([-dlcbps])\S*\s+(\d+\/\d+)\s+\d+(?:,\s*\d+)?\s+(\d{4}-\d\d-\d\d \d\d:\d\d(?::\d\d)?)\s(.*)$/);
    if (!m) continue;
    const [, type, owner, date, rest] = m;
    out.push({ type, owner, date, path: type === "l" ? rest.replace(/ -> .*$/, "") : rest });
  }
  return out;
}

/** The NEEDED entries of `objdump -p` output: the libraries an ELF file asks the dynamic loader for. */
export function neededLibraries(objdumpText) {
  return [...objdumpText.matchAll(/^\s+NEEDED\s+(\S+)\s*$/gm)].map((m) => m[1]);
}

/**
 * The libraries an AppImage leaves to the user's system, by file name: those linuxdeploy's own excludelist
 * (the pinned build, tauri-apps linuxdeploy-07333c6) leaves out because every Linux desktop that can show a
 * GTK window has them, and a bundled copy would clash with the system's: glibc itself, the compiler's
 * runtime, the graphics driver (OpenGL, EGL, GBM, DRM), the display server's client libraries (X11, xcb,
 * Wayland) and the font stack (fontconfig, FreeType, FriBidi, expat, zlib), and three base libraries every
 * distribution installs (com_err, gpg-error, GMP). Not here although the excludelist names them:
 * - libasound.so.2 and libjack.so.0. It leaves the sound libraries out so a bundled copy cannot miss the
 *   system's sound setup, not because every system has them: a desktop without sound packages or a
 *   container lacks libasound.so.2, so the AppImage carries it (bundle-linux.sh, --library).
 * - libharfbuzz.so.0. Every desktop has it, but not always new enough: the bundled pango (Debian 12's 1.50)
 *   calls functions of HarfBuzz 3.3 and 4.0, and Ubuntu 22.04 has 2.7.4, where the AppImage stopped at start
 *   (undefined symbol hb_ot_layout_get_horizontal_baseline_tag_for_script). The AppImage carries Debian
 *   12's (bundle-linux.sh, --library); HarfBuzz keeps its ABI backwards compatible.
 * A library stays here only while the bundled ones need nothing newer of it than the oldest supported
 * system (Ubuntu 22.04) has: checked there with `ldd -r` over every ELF file, with the AppImage's library
 * path, for the font stack (fontconfig 2.13, FreeType 2.11, FriBidi 1.0.8, expat 2.4, zlib 1.2.11).
 */
export const APPIMAGE_HOST_LIBRARIES = new Set([
  // glibc
  "ld-linux-x86-64.so.2",
  "libc.so.6",
  "libm.so.6",
  "libdl.so.2",
  "libpthread.so.0",
  "librt.so.1",
  "libresolv.so.2",
  "libutil.so.1",
  "libmvec.so.1",
  "libanl.so.1",
  "libthread_db.so.1",
  "libnss_files.so.2",
  "libnss_dns.so.2",
  // the compiler's runtime
  "libgcc_s.so.1",
  "libstdc++.so.6",
  // the graphics driver
  "libGL.so.1",
  "libEGL.so.1",
  "libGLX.so.0",
  "libGLdispatch.so.0",
  "libgbm.so.1",
  "libdrm.so.2",
  // the display server's client libraries
  "libX11.so.6",
  "libX11-xcb.so.1",
  "libxcb.so.1",
  "libwayland-client.so.0",
  // the font stack
  "libfontconfig.so.1",
  "libfreetype.so.6",
  "libfribidi.so.0",
  "libexpat.so.1",
  "libz.so.1",
  // base libraries
  "libcom_err.so.2",
  "libgpg-error.so.0",
  "libgmp.so.10",
]);

/**
 * The libraries ELF files ask for that resolve neither to a file the package carries nor to a library
 * the system provides: [{ name, files }], by name. `needs` maps each ELF file's path in the package to its
 * NEEDED names; `carried` holds the names of the files and links in the package; `host` the names left to
 * the system; `optional` maps a name to a pattern of the files that may ask for it although the system may
 * lack it (a module loaded only on demand, which then fails alone).
 */
export function unresolvedLibraries(needs, carried, host, optional = {}) {
  const missing = new Map();
  for (const [file, names] of needs) {
    for (const name of names) {
      if (carried.has(name) || host.has(name) || optional[name]?.test(file)) continue;
      if (!missing.has(name)) missing.set(name, []);
      missing.get(name).push(file);
    }
  }
  return [...missing.keys()].sort().map((name) => ({ name, files: missing.get(name).sort() }));
}

/** A Unix time as such listings print it in UTC: "YYYY-MM-DD HH:MM:SS", or to the minute. */
export function utcStamp(epoch, seconds = true) {
  const iso = new Date(epoch * 1000).toISOString();
  return `${iso.slice(0, 10)} ${iso.slice(11, seconds ? 19 : 16)}`;
}

/** Listing entries not owned by 0/0 or not dated `epoch`, as messages (at most `max`). */
export function listingProblems(entries, epoch, what, max = 5) {
  const problems = [];
  const bad = entries.filter((e) => e.owner !== "0/0");
  if (bad.length > 0) problems.push(`${what}: ${bad.length} entries not owned by 0/0 (${bad.slice(0, max).map((e) => `${e.path} ${e.owner}`).join(", ")})`);
  if (epoch !== null) {
    const wanted = (e) => utcStamp(epoch, e.date.length > 16);
    const late = entries.filter((e) => e.date !== wanted(e));
    if (late.length > 0) problems.push(`${what}: ${late.length} entries not dated ${utcStamp(epoch)} UTC (${late.slice(0, max).map((e) => `${e.path} ${e.date}`).join(", ")})`);
  }
  return problems;
}

// ---- lataris: links (tauri-plugin-deep-link) ------------------------------------------------------------

/**
 * The URL schemes the app registers: tauri.conf.json's plugins.deep-link.desktop.schemes, where `desktop` is
 * one protocol or a list of them. The Tauri bundler registers them in each installer (the .desktop file's
 * MimeType, the macOS Info.plist's CFBundleURLTypes, the Windows registry under Software\Classes).
 */
export function deepLinkSchemes(conf) {
  const desktop = conf?.plugins?.["deep-link"]?.desktop;
  const protocols = Array.isArray(desktop) ? desktop : desktop ? [desktop] : [];
  return protocols.flatMap((p) => p.schemes ?? []);
}

/** What a freedesktop .desktop file lacks to open links of `schemes`, as messages (none: []). */
export function desktopSchemeProblems(text, schemes) {
  const problems = [];
  const mime = (text.match(/^MimeType=(.*)$/m)?.[1] ?? "").split(";").map((m) => m.trim()).filter(Boolean);
  for (const s of schemes) {
    if (!mime.includes(`x-scheme-handler/${s}`)) problems.push(`MimeType does not name x-scheme-handler/${s}`);
  }
  if (schemes.length > 0 && !/^Exec=.*\s%[uU](\s|$)/m.test(text)) problems.push("Exec does not take the link (%u or %U)");
  return problems;
}
