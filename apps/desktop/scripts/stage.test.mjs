// Tests for scripts/stage-lib.mjs, and for stage.mjs run as a program on scratch directories (it
// stages into --out, never into src-tauri).

import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";

import {
  APPIMAGE_HOST_LIBRARIES,
  appImageOffset,
  changedSince,
  checkLibcDepends,
  compareVersions,
  deepLinkSchemes,
  desktopSchemeProblems,
  dependsNames,
  depInfoSources,
  glibcFloor,
  isWebSource,
  libcDependency,
  listingProblems,
  neededLibraries,
  parseListing,
  squashfsSuperblock,
  unresolvedLibraries,
  utcStamp,
} from "./stage-lib.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const STAGE = path.join(here, "stage.mjs");
const PROGRAMS = ["latarisd", "ltr-walletd", "ltr-wallet-cli"];
// The CPU miner the app's "Mine testnet coins" runs: staged for Linux and macOS, never for Windows (an
// unsigned miner is quarantined there).
const MINER = "ltr-miner";
const UNIX_PROGRAMS = [...PROGRAMS, MINER];

describe("glibc floor and the .deb's libc6 dependency", () => {
  it("compares versions numerically", () => {
    expect(compareVersions("2.39", "2.4")).toBe(1);
    expect(compareVersions("2.34", "2.39")).toBe(-1);
    expect(compareVersions("2.3.4", "2.3.4")).toBe(0);
    expect(compareVersions("2.3", "2.3.0")).toBe(0);
  });

  it("finds the newest GLIBC_ version in objdump -T output", () => {
    const text = [
      "0000000000000000      DF *UND*  0000000000000000 (GLIBC_2.2.5) malloc",
      "0000000000000000      DF *UND*  0000000000000000 (GLIBC_2.39) pidfd_spawnp",
      "0000000000000000      DF *UND*  0000000000000000 (GLIBC_2.4)  __stack_chk_fail",
      "0000000000000000  w   D  *UND*  0000000000000000  GLIBC_PRIVATE __libc_x",
    ].join("\n");
    expect(glibcFloor(text)).toBe("2.39");
    expect(glibcFloor("no versions here")).toBeNull();
  });

  it("refuses a Depends without libc6, or with one older than the floor", () => {
    // The .deb the reviewer checked: no libc6 at all, while lataris-desktop needs GLIBC_2.39.
    expect(checkLibcDepends("libwebkit2gtk-4.1-0, libgtk-3-0", "2.39")).toMatch(/no libc6 \(>= 2\.39\)/);
    expect(checkLibcDepends("libwebkit2gtk-4.1-0, libgtk-3-0, libc6 (>= 2.34)", "2.39")).toMatch(/raise it/);
    expect(checkLibcDepends("libwebkit2gtk-4.1-0, libgtk-3-0, libc6 (>= 2.39)", "2.39")).toBeNull();
    expect(checkLibcDepends("libc6 (>= 2.40), libgtk-3-0", "2.39")).toBeNull();
    expect(checkLibcDepends("libgtk-3-0", null)).toBeNull();
    expect(libcDependency("libc6-dev (>= 2.39), libc6 (>= 2.36)")).toBe("2.36");
  });

  it("the bundle config makes the .deb only, with the programs as resources", () => {
    const conf = JSON.parse(fs.readFileSync(path.join(here, "../src-tauri/tauri.bundle.conf.json"), "utf8"));
    // bundle-linux.sh packs the .deb again (Depends from dpkg-shlibdeps) and makes the AppImage itself.
    expect(conf.bundle.targets).toEqual(["deb"]);
    expect(conf.bundle.linux?.deb?.depends).toBeUndefined();
    // The children are resources (under /usr/lib/Lataris/bin), not sidecars in /usr/bin.
    expect(conf.bundle.externalBin).toBeUndefined();
    expect(conf.bundle.resources["resources/bin/"]).toBe("bin/");
  });
});

describe("lataris: links in every installer", () => {
  it("reads the URL schemes of tauri.conf.json's deep-link plugin, one protocol or a list", () => {
    expect(deepLinkSchemes({ plugins: { "deep-link": { desktop: { schemes: ["lataris"] } } } })).toEqual(["lataris"]);
    expect(deepLinkSchemes({ plugins: { "deep-link": { desktop: [{ schemes: ["a"] }, { schemes: ["b", "c"] }] } } })).toEqual(["a", "b", "c"]);
    expect(deepLinkSchemes({})).toEqual([]);
  });

  it("the app's own config asks for lataris:", () => {
    const conf = JSON.parse(fs.readFileSync(path.join(here, "../src-tauri/tauri.conf.json"), "utf8"));
    expect(deepLinkSchemes(conf)).toContain("lataris");
  });

  it("finds a .desktop file that does not open lataris: links", () => {
    const good = "[Desktop Entry]\nExec=lataris-desktop %U\nMimeType=x-scheme-handler/lataris\n";
    expect(desktopSchemeProblems(good, ["lataris"])).toEqual([]);
    expect(desktopSchemeProblems(good.replace("MimeType=x-scheme-handler/lataris", "MimeType=x-scheme-handler/lataris;"), ["lataris"])).toEqual([]);
    expect(desktopSchemeProblems("[Desktop Entry]\nExec=lataris-desktop\n", ["lataris"])).toEqual([
      "MimeType does not name x-scheme-handler/lataris",
      "Exec does not take the link (%u or %U)",
    ]);
    expect(desktopSchemeProblems("[Desktop Entry]\nExec=x %U\nMimeType=x-scheme-handler/latarisx\n", ["lataris"])).toEqual([
      "MimeType does not name x-scheme-handler/lataris",
    ]);
  });
});

describe("installer checks", () => {
  it("reads the package names of a Depends field", () => {
    expect(dependsNames("libc6 (>= 2.34), libgtk-3-0 (>= 3.21.4), libwebkit2gtk-4.1-0 (>= 2.40.0) | foo, bar")).toEqual([
      "libc6",
      "libgtk-3-0",
      "libwebkit2gtk-4.1-0",
      "foo",
      "bar",
    ]);
    expect(dependsNames("")).toEqual([]);
  });

  it("finds where an AppImage's squashfs image starts: after the runtime's section headers", () => {
    const head = Buffer.alloc(64);
    head.writeUInt32BE(0x7f454c46, 0);
    head[4] = 2;
    head[5] = 1;
    head.writeBigUInt64LE(940000n, 0x28);
    head.writeUInt16LE(64, 0x3a);
    head.writeUInt16LE(30, 0x3c);
    expect(appImageOffset(head)).toBe(940000 + 64 * 30);
    expect(() => appImageOffset(Buffer.from("#!/bin/sh\n".padEnd(64)))).toThrow(/not an ELF/);
  });

  it("reads a squashfs superblock", () => {
    const sb = Buffer.alloc(32);
    sb.writeUInt32LE(0x73717368, 0);
    sb.writeUInt32LE(812, 4);
    sb.writeUInt32LE(1795392000, 8);
    sb.writeUInt32LE(1 << 20, 12);
    sb.writeUInt16LE(6, 20);
    sb.writeUInt16LE(4, 28);
    expect(squashfsSuperblock(sb)).toEqual({ inodes: 812, mkfsTime: 1795392000, blockSize: 1 << 20, compression: "zstd", version: "4.0" });
    expect(() => squashfsSuperblock(Buffer.alloc(32))).toThrow(/no squashfs/);
  });

  it("reads tar and unsquashfs listings and finds entries with the wrong owner or date", () => {
    const tar = [
      "drwxr-xr-x 0/0               0 2026-11-23 00:00:00 ./usr/",
      "-rwxr-xr-x 0/0        14206168 2026-11-23 00:00:00 ./usr/bin/lataris-desktop",
      "-rw-r--r-- 1000/1000       219 2026-12-07 11:58:02 ./usr/share/applications/Lataris.desktop",
    ].join("\n");
    const entries = parseListing(tar);
    expect(entries.map((e) => e.path)).toEqual(["./usr/", "./usr/bin/lataris-desktop", "./usr/share/applications/Lataris.desktop"]);
    expect(utcStamp(1795392000)).toBe("2026-11-23 00:00:00");
    const problems = listingProblems(entries, 1795392000, ".deb");
    expect(problems).toHaveLength(2);
    expect(problems[0]).toMatch(/1 entries not owned by 0\/0 \(\.\/usr\/share\/applications\/Lataris\.desktop 1000\/1000\)/);
    expect(problems[1]).toMatch(/1 entries not dated 2026-11-23 00:00:00 UTC/);
    expect(listingProblems(entries.slice(0, 2), 1795392000, ".deb")).toEqual([]);

    const sq = [
      "Parallel unsquashfs: Using 12 processors",
      "drwxr-xr-x 0/0                  64 2026-11-23 00:00 squashfs-root",
      "lrwxrwxrwx 0/0                  11 2026-11-23 00:00 squashfs-root/.DirIcon -> Lataris.png",
    ].join("\n");
    const sqEntries = parseListing(sq);
    expect(sqEntries.map((e) => [e.type, e.path])).toEqual([
      ["d", "squashfs-root"],
      ["l", "squashfs-root/.DirIcon"],
    ]);
    expect(listingProblems(sqEntries, 1795392000, "AppImage")).toEqual([]);
    expect(listingProblems(sqEntries, 1795392060, "AppImage")[0]).toMatch(/2 entries not dated/);
  });

  it("reads NEEDED from objdump -p and finds libraries neither carried nor left to the system", () => {
    const dump = [
      "usr/lib/libflite.so.1:     file format elf64-x86-64",
      "",
      "Dynamic Section:",
      "  RUNPATH              $ORIGIN",
      "  NEEDED               libm.so.6",
      "  NEEDED               libasound.so.2",
      "  NEEDED               libc.so.6",
      "  SONAME               libflite.so.1",
    ].join("\n");
    expect(neededLibraries(dump)).toEqual(["libm.so.6", "libasound.so.2", "libc.so.6"]);
    expect(neededLibraries("no dynamic section\n")).toEqual([]);

    // The failure the AppImage had: libflite.so.1 asked for libasound.so.2, which linuxdeploy left out.
    const needs = new Map([
      ["usr/bin/lataris-desktop", ["libgtk-3.so.0", "libc.so.6", "libgcc_s.so.1"]],
      ["usr/lib/libflite.so.1", neededLibraries(dump)],
      ["usr/lib/gtk-3.0/3.0.0/printbackends/libprintbackend-cups.so", ["libcups.so.2", "libc.so.6"]],
    ]);
    const optional = { "libcups.so.2": /(^|\/)printbackends\/libprintbackend-cups\.so$/ };
    const carried = new Set(["libgtk-3.so.0", "libflite.so.1"]);
    expect(unresolvedLibraries(needs, carried, APPIMAGE_HOST_LIBRARIES, optional)).toEqual([
      { name: "libasound.so.2", files: ["usr/lib/libflite.so.1"] },
    ]);
    carried.add("libasound.so.2");
    expect(unresolvedLibraries(needs, carried, APPIMAGE_HOST_LIBRARIES, optional)).toEqual([]);
    // libcups is optional for the print backend only, not for the app.
    needs.set("usr/bin/lataris-desktop", ["libcups.so.2", "libgtk-3.so.0"]);
    expect(unresolvedLibraries(needs, carried, APPIMAGE_HOST_LIBRARIES, optional)).toEqual([
      { name: "libcups.so.2", files: ["usr/bin/lataris-desktop"] },
    ]);
    // Sound and other libraries a system may lack are never left to it; glibc and the driver stack are.
    for (const n of ["libasound.so.2", "libjack.so.0", "libcups.so.2", "libglib-2.0.so.0"]) expect(APPIMAGE_HOST_LIBRARIES.has(n)).toBe(false);
    // Nor HarfBuzz, which Ubuntu 22.04 has too old for the bundled pango: an AppImage without its own copy fails.
    expect(APPIMAGE_HOST_LIBRARIES.has("libharfbuzz.so.0")).toBe(false);
    const pango = new Map([["usr/lib/libpango-1.0.so.0", ["libharfbuzz.so.0", "libfribidi.so.0", "libglib-2.0.so.0"]]]);
    const withPango = new Set(["libpango-1.0.so.0", "libglib-2.0.so.0"]);
    expect(unresolvedLibraries(pango, withPango, APPIMAGE_HOST_LIBRARIES, optional)).toEqual([
      { name: "libharfbuzz.so.0", files: ["usr/lib/libpango-1.0.so.0"] },
    ]);
    withPango.add("libharfbuzz.so.0");
    expect(unresolvedLibraries(pango, withPango, APPIMAGE_HOST_LIBRARIES, optional)).toEqual([]);
    for (const n of ["libc.so.6", "ld-linux-x86-64.so.2", "libGL.so.1", "libEGL.so.1", "libgbm.so.1", "libdrm.so.2"]) {
      expect(APPIMAGE_HOST_LIBRARIES.has(n)).toBe(true);
    }
  });
});

describe("freshness inputs", () => {
  it("reads Cargo dep-info, escaped spaces included", () => {
    const text = "/r/target/release/latarisd: /r/bins/latarisd/src/main.rs /r/my\\ dir/x.rs /r/crates/a/src/lib.rs\n\n/r/bins/latarisd/src/main.rs:\n";
    expect(depInfoSources(text)).toEqual(["/r/bins/latarisd/src/main.rs", "/r/my dir/x.rs", "/r/crates/a/src/lib.rs"]);
    expect(depInfoSources("")).toEqual([]);
  });

  it("lists sources changed after the build, and missing ones", () => {
    const stats = { "/a": { mtimeMs: 10 }, "/b": { mtimeMs: 30 }, "/c": { mtimeMs: 20 } };
    const changed = changedSince(["/a", "/b", "/c", "/gone"], 15, (p) => stats[p]);
    expect(changed.map((c) => c.path)).toEqual(["/gone", "/b", "/c"]);
    expect(changedSince(["/a"], 15, (p) => stats[p])).toEqual([]);
  });

  it("counts only what goes into the built web wallet", () => {
    expect(isWebSource("apps/wallet-web/src/pages/Send.tsx")).toBe(true);
    expect(isWebSource("apps/ui-kit/src/tokens.css")).toBe(true);
    expect(isWebSource("apps/wallet-web/index.html")).toBe(true);
    expect(isWebSource("apps/wallet-web/src/dust.test.ts")).toBe(false);
    expect(isWebSource("apps/wallet-web/e2e/send.spec.ts")).toBe(false);
    expect(isWebSource("apps/wallet-web/dist/index.html")).toBe(false);
    expect(isWebSource("apps/wallet-web/playwright.devnet.config.ts")).toBe(false);
    expect(isWebSource("apps/wallet-web/README.md")).toBe(false);
  });
});

const ELF = Buffer.concat([Buffer.from([0x7f, 0x45, 0x4c, 0x46]), Buffer.from("fake program\n")]);
const sha = (b) => createHash("sha256").update(b).digest("hex");
// PARENT NAME OUT: PARENT/NAME as a zip (as scripts/release-env.sh's release_zip writes one).
const ZIP_DIR = `import os, sys, zipfile
parent, name, out = sys.argv[1:4]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for top, dirs, files in os.walk(os.path.join(parent, name)):
        for f in files:
            p = os.path.join(top, f)
            z.write(p, os.path.relpath(p, parent))`;
const triple = () =>
  execFileSync("rustc", ["-vV"], { encoding: "utf8" })
    .split("\n")
    .find((l) => l.startsWith("host: "))
    .slice(6)
    .trim();

describe("stage.mjs", () => {
  const dirs = [];
  const scratch = () => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "ltr-stage-test-"));
    dirs.push(d);
    return d;
  };
  afterEach(() => {
    for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
  });
  const stage = (...args) => spawnSync(process.execPath, [STAGE, ...args], { encoding: "utf8" });

  /** A fake target/release and web wallet; `newer` sources are written after the programs. */
  function fakeTree(root, { staleBin = false, staleWeb = false } = {}) {
    const bin = path.join(root, "release");
    const web = path.join(root, "dist");
    const src = path.join(root, "src.rs");
    fs.mkdirSync(bin, { recursive: true });
    fs.mkdirSync(web, { recursive: true });
    fs.writeFileSync(src, "fn main() {}\n");
    for (const name of UNIX_PROGRAMS) {
      fs.writeFileSync(path.join(bin, name), ELF, { mode: 0o755 });
      fs.writeFileSync(path.join(bin, `${name}.d`), `${path.join(bin, name)}: ${src}\n`);
    }
    fs.writeFileSync(path.join(web, "index.html"), "<!doctype html>");
    const old = new Date(Date.now() - 60_000);
    const now = new Date();
    fs.utimesSync(src, old, old);
    for (const name of UNIX_PROGRAMS) fs.utimesSync(path.join(bin, name), now, now);
    if (staleBin) {
      const later = new Date(Date.now() + 60_000);
      fs.utimesSync(src, later, later);
    }
    if (staleWeb) {
      // Older than every source file of the repository's web wallet.
      fs.utimesSync(path.join(web, "index.html"), new Date(0), new Date(0));
    }
    return { bin, web };
  }

  it("refuses a program older than its sources, and says so when allowed", () => {
    const root = scratch();
    const { bin, web } = fakeTree(root, { staleBin: true });
    const out = path.join(root, "out");
    const r = stage("--bin-dir", bin, "--web-dir", web, "--out", out, "--no-strip", "--allow-dirty");
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/latarisd is older than 1 of its sources/);
    expect(fs.existsSync(path.join(out, "resources"))).toBe(false);

    const ok = stage("--bin-dir", bin, "--web-dir", web, "--out", out, "--no-strip", "--allow-dirty", "--allow-stale");
    expect(ok.status, ok.stderr).toBe(0);
    const info = fs.readFileSync(path.join(out, "resources/BUILD-INFO.txt"), "utf8");
    expect(info).toMatch(/^current: NO, staged with --allow-stale/m);
    expect(info).toMatch(/^commit: [0-9a-f]{40}$/m);
  });

  it("refuses a web wallet older than its sources", () => {
    const root = scratch();
    const { bin, web } = fakeTree(root, { staleWeb: true });
    const r = stage("--bin-dir", bin, "--web-dir", web, "--out", path.join(root, "out"), "--no-strip", "--allow-dirty", "--check");
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/the web wallet in .* is older than \d+ of its sources/);
  });

  it("refuses a tree without ltr-wallet-cli, the offline signer's program", () => {
    const root = scratch();
    const { bin, web } = fakeTree(root);
    fs.rmSync(path.join(bin, "ltr-wallet-cli"));
    const r = stage("--bin-dir", bin, "--web-dir", web, "--out", path.join(root, "out"), "--no-strip", "--allow-dirty", "--allow-stale");
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/ltr-wallet-cli not found/);
  });

  it("refuses a Linux tree without ltr-miner, which the app's mining runs", () => {
    const root = scratch();
    const { bin, web } = fakeTree(root);
    fs.rmSync(path.join(bin, MINER));
    const r = stage("--bin-dir", bin, "--web-dir", web, "--out", path.join(root, "out"), "--no-strip", "--allow-dirty", "--allow-stale");
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/ltr-miner not found: cargo build --release --locked -p latarisd -p ltr-walletd -p ltr-miner/);
  });

  it("refuses a program with no dep-info to check it against", () => {
    const root = scratch();
    const { bin, web } = fakeTree(root);
    fs.rmSync(path.join(bin, "ltr-walletd.d"));
    const r = stage("--bin-dir", bin, "--web-dir", web, "--out", path.join(root, "out"), "--no-strip", "--allow-dirty", "--check");
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/ltr-walletd: no .*ltr-walletd\.d/);
  });

  it("stages a release tarball unchanged, after checking it against SHA256SUMS", () => {
    const root = scratch();
    const name = `lataris-0.1.0-${triple()}`;
    const top = path.join(root, "build", name);
    fs.mkdirSync(path.join(top, "bin"), { recursive: true });
    fs.mkdirSync(path.join(top, "web/walletd/assets"), { recursive: true });
    fs.mkdirSync(path.join(top, "web/wallet"), { recursive: true });
    for (const p of UNIX_PROGRAMS) fs.writeFileSync(path.join(top, "bin", p), ELF, { mode: 0o755 });
    fs.writeFileSync(path.join(top, "web/walletd/index.html"), "<!doctype html>");
    fs.writeFileSync(path.join(top, "web/walletd/assets/app.js"), "1");
    // The browser build (wallet.<domain>) is not the app's: the app stages ltr-walletd's pages.
    fs.writeFileSync(path.join(top, "web/wallet/index.html"), "browser build");
    const dist = path.join(root, "dist");
    fs.mkdirSync(dist);
    const tarball = path.join(dist, `${name}.tar.gz`);
    execFileSync("tar", ["-czf", tarball, "-C", path.join(root, "build"), name]);
    const hash = sha(fs.readFileSync(tarball));

    fs.writeFileSync(path.join(dist, "SHA256SUMS"), `${"0".repeat(64)}  ${name}.tar.gz\n`);
    const out = path.join(root, "out");
    const bad = stage("--from-release", tarball, "--out", out);
    expect(bad.status).toBe(1);
    expect(bad.stderr).toMatch(/does not match/);

    fs.writeFileSync(path.join(dist, "SHA256SUMS"), `${hash}  ${name}.tar.gz\n`);
    const ok = stage("--from-release", tarball, "--out", out);
    expect(ok.status, ok.stderr).toBe(0);
    expect(fs.readFileSync(path.join(out, "resources/bin/latarisd"))).toEqual(ELF);
    expect(fs.statSync(path.join(out, "resources/bin/latarisd")).mode & 0o777).toBe(0o755);
    expect(fs.readFileSync(path.join(out, "resources/wallet-web/assets/app.js"), "utf8")).toBe("1");
    const info = fs.readFileSync(path.join(out, "resources/BUILD-INFO.txt"), "utf8");
    expect(info).toContain(`tarball sha256: ${hash} (matches the SHA256SUMS beside it)`);
    expect(info).toContain(`${sha(ELF)}  bin/latarisd`);
    const sums = fs.readFileSync(path.join(out, "staged.sha256"), "utf8");
    expect(sums).toContain(`${sha(ELF)}  resources/bin/ltr-walletd`);
    // The offline signer's program is installed with the others, and the CPU miner.
    expect(sums).toContain(`${sha(ELF)}  resources/bin/ltr-wallet-cli`);
    expect(sums).toContain(`${sha(ELF)}  resources/bin/ltr-miner`);
    expect(fs.readFileSync(path.join(out, "resources/wallet-web/index.html"), "utf8")).toBe("<!doctype html>");
    expect(sums).toMatch(/ {2}resources\/BUILD-INFO\.txt\n$/);
  });

  it("stages Windows programs with --target: .exe names, PE checked, never stripped", () => {
    const root = scratch();
    const bin = path.join(root, "target/x86_64-pc-windows-msvc/release");
    const web = path.join(root, "dist");
    fs.mkdirSync(bin, { recursive: true });
    fs.mkdirSync(web, { recursive: true });
    const src = path.join(root, "main.rs");
    fs.writeFileSync(src, "fn main() {}\n");
    fs.utimesSync(src, new Date(Date.now() - 60_000), new Date(Date.now() - 60_000));
    const PE = Buffer.concat([Buffer.from("MZ"), Buffer.from("fake windows program\n")]);
    for (const p of PROGRAMS) {
      fs.writeFileSync(path.join(bin, `${p}.exe`), PE, { mode: 0o644 });
      // Cargo names the dep-info after the binary without .exe.
      fs.writeFileSync(path.join(bin, `${p}.d`), `${path.join(bin, `${p}.exe`)}: ${src}\n`);
    }
    fs.writeFileSync(path.join(web, "index.html"), "<!doctype html>");
    const out = path.join(root, "out");
    const r = stage("--target", "x86_64-pc-windows-msvc", "--bin-dir", bin, "--web-dir", web, "--out", out, "--allow-dirty", "--allow-stale");
    expect(r.status, r.stderr).toBe(0);
    expect(fs.readFileSync(path.join(out, "resources/bin/latarisd.exe"))).toEqual(PE);
    expect(fs.existsSync(path.join(out, "resources/bin/latarisd"))).toBe(false);
    const info = fs.readFileSync(path.join(out, "resources/BUILD-INFO.txt"), "utf8");
    expect(info).toMatch(/^target: x86_64-pc-windows-msvc$/m);
    expect(info).toMatch(/^programs: unchanged$/m);
    expect(fs.readFileSync(path.join(out, "staged.sha256"), "utf8")).toContain(`${sha(PE)}  resources/bin/ltr-wallet-cli.exe`);

    // An ELF program is not a Windows program; --strip is for Linux programs only.
    fs.writeFileSync(path.join(bin, "ltr-walletd.exe"), ELF);
    const elf = stage("--target", "x86_64-pc-windows-msvc", "--bin-dir", bin, "--web-dir", web, "--out", out, "--allow-dirty", "--allow-stale");
    expect(elf.status).toBe(1);
    expect(elf.stderr).toMatch(/ltr-walletd\.exe is not an executable PE program/);
    const s = stage("--target", "aarch64-apple-darwin", "--strip", "--bin-dir", bin, "--web-dir", web, "--out", out);
    expect(s.status).toBe(1);
    expect(s.stderr).toMatch(/only Linux programs are stripped/);
  });

  it("checks macOS programs for Mach-O, and refuses an unknown target", () => {
    const root = scratch();
    const bin = path.join(root, "bin");
    const web = path.join(root, "dist");
    fs.mkdirSync(bin, { recursive: true });
    fs.mkdirSync(web, { recursive: true });
    const MACHO = Buffer.concat([Buffer.from([0xcf, 0xfa, 0xed, 0xfe]), Buffer.from("fake mac program\n")]);
    for (const p of UNIX_PROGRAMS) fs.writeFileSync(path.join(bin, p), MACHO, { mode: 0o755 });
    fs.writeFileSync(path.join(web, "index.html"), "<!doctype html>");
    const ok = stage("--target", "aarch64-apple-darwin", "--bin-dir", bin, "--web-dir", web, "--out", path.join(root, "out"), "--allow-dirty", "--allow-stale");
    expect(ok.status, ok.stderr).toBe(0);
    expect(fs.readFileSync(path.join(root, "out/resources/bin/latarisd"))).toEqual(MACHO);
    expect(fs.readFileSync(path.join(root, "out/resources/bin/ltr-miner"))).toEqual(MACHO);
    const bad = stage("--target", "wasm32-unknown-unknown", "--bin-dir", bin, "--web-dir", web);
    expect(bad.status).toBe(1);
    expect(bad.stderr).toMatch(/not a Linux, macOS or Windows target/);
  });

  it("stages the Windows release zip with --target, after checking it against SHA256SUMS", () => {
    const root = scratch();
    const triple = "x86_64-pc-windows-gnu";
    const name = `lataris-0.1.0-${triple}`;
    const top = path.join(root, "build", name);
    fs.mkdirSync(path.join(top, "bin"), { recursive: true });
    fs.mkdirSync(path.join(top, "web/walletd/assets"), { recursive: true });
    const PE = Buffer.concat([Buffer.from("MZ"), Buffer.from("fake windows program\n")]);
    for (const p of [...PROGRAMS, "lataris-cli", MINER]) fs.writeFileSync(path.join(top, "bin", `${p}.exe`), PE);
    fs.writeFileSync(path.join(top, "web/walletd/index.html"), "<!doctype html>");
    fs.writeFileSync(path.join(top, "web/walletd/assets/app.js"), "1");
    const dist = path.join(root, "dist");
    fs.mkdirSync(dist);
    const zip = path.join(dist, `${name}.zip`);
    execFileSync("python3", ["-I", "-c", ZIP_DIR, path.join(root, "build"), name, zip]);
    fs.writeFileSync(path.join(dist, "SHA256SUMS"), `${sha(fs.readFileSync(zip))}  ${name}.zip\n`);
    const out = path.join(root, "out");
    const ok = stage("--target", triple, "--from-release", zip, "--out", out);
    expect(ok.status, ok.stderr).toBe(0);
    expect(fs.readFileSync(path.join(out, "resources/bin/ltr-walletd.exe"))).toEqual(PE);
    // The desktop app runs three of the zip's programs; lataris-cli stays in the zip.
    expect(fs.existsSync(path.join(out, "resources/bin/lataris-cli.exe"))).toBe(false);
    // Never the miner on Windows, even when one is at hand.
    expect(fs.existsSync(path.join(out, "resources/bin/ltr-miner.exe"))).toBe(false);
    expect(fs.readFileSync(path.join(out, "resources/wallet-web/assets/app.js"), "utf8")).toBe("1");
    const info = fs.readFileSync(path.join(out, "resources/BUILD-INFO.txt"), "utf8");
    expect(info).toContain(`source: release zip ${name}.zip`);
    expect(info).toMatch(/^target: x86_64-pc-windows-gnu$/m);

    // A zip is a Windows release only; a tarball is not one.
    const linux = stage("--from-release", zip, "--out", out);
    expect(linux.status).toBe(1);
    expect(linux.stderr).toMatch(/not a release for this machine/);
    fs.writeFileSync(path.join(dist, "SHA256SUMS"), `${"0".repeat(64)}  ${name}.zip\n`);
    const bad = stage("--target", triple, "--from-release", zip, "--out", out);
    expect(bad.status).toBe(1);
    expect(bad.stderr).toMatch(/does not match/);
  });

  it("refuses a release built for another machine", () => {
    const root = scratch();
    const tarball = path.join(root, "lataris-0.1.0-riscv64gc-unknown-linux-gnu.tar.gz");
    fs.writeFileSync(tarball, "");
    const r = stage("--from-release", tarball, "--out", path.join(root, "out"));
    expect(r.status).toBe(1);
    expect(r.stderr).toMatch(/not a release for this machine/);
  });
});
