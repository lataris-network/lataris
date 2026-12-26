"""Tests of the test tooling's own logic (docs/TESTING.md): the SBOM merge, chaos.py's helpers
(ASERT, damage to files, the byzantine peer's messages), propagation.py's network and stale-rate model,
p2pool_rehearsal.py's sums, share files, links and pace, the reproducible-build scripts (release_build's path maps,
repro_containers.sh against a fake docker), and that the tracked documents do not say what stopped being true at the
main network's start (CurrentDocuments).

  python3 -I scripts/assurance_test.py        (check.sh runs it; no node, no network, a few seconds)

The scripts are loaded from their files (python3 -I does not put scripts/ on the path). The ASERT
and compact-bits code of chaos.py is checked against testdata/consensus/consensus.json, which an
independent Python implementation of SPEC §6 generated.
"""
import asyncio
import http.server
import importlib.util
import json
import math
import os
import pathlib
import re
import random
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
import unittest.mock

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


sbom = load("sbom_merge")
chaos = load("chaos")
prop = load("propagation")
rehearsal = load("p2pool_rehearsal")


class SbomJs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.apps, cls.js, cls.graph = sbom.js_components(ROOT)
        cls.by_name = {c["name"]: c for c in cls.js}

    def test_every_shipped_app_is_an_application_component(self):
        names = {a["name"] for a in self.apps}
        for path in sbom.SHIPPED_APPS:
            manifest = json.loads((ROOT / path / "package.json").read_text())
            self.assertIn(manifest["name"], names)
        self.assertTrue(all(a["type"] == "application" for a in self.apps))

    def test_production_dependencies_are_in_and_dev_dependencies_are_not(self):
        lock = sbom.parse_pnpm_lock((ROOT / "pnpm-lock.yaml").read_text())
        for path in sbom.SHIPPED_APPS:
            imp = lock["importers"][path]
            for dep, spec in (imp.get("dependencies") or {}).items():
                if not spec["version"].startswith("link:"):
                    self.assertIn(dep, self.by_name, f"{path}: production dependency {dep} missing")
            for dep in (imp.get("devDependencies") or {}):
                reached = [p for p in sbom.SHIPPED_APPS
                           if dep in ((lock["importers"][p].get("dependencies")) or {})]
                if not reached and dep in self.by_name:
                    # Only acceptable if some production dependency needs it transitively.
                    self.assertIn("lataris:apps", {p["name"] for p in self.by_name[dep]["properties"]})
        for dev_only in ("vite", "typescript", "vitest", "@playwright/test"):
            self.assertNotIn(dev_only, self.by_name, f"{dev_only} is a dev dependency only")

    def test_transitive_dependencies_and_hashes(self):
        # react-dom depends on scheduler: reached only through the lockfile's snapshots.
        self.assertIn("scheduler", self.by_name)
        for c in self.js:
            if c["bom-ref"].startswith("pkg:npm/"):
                self.assertEqual(c["purl"], c["bom-ref"])
                self.assertEqual(len(c["hashes"][0]["content"]), 128, c["name"])   # SHA-512, hex
        self.assertTrue(self.by_name["@tanstack/react-query"]["purl"].startswith("pkg:npm/%40tanstack/"))

    def test_apps_are_tagged_and_workspace_links_followed(self):
        apps_of = {c["name"]: c["properties"][0]["value"].split(",") for c in self.js}
        self.assertIn("wallet-web", apps_of["@zxing/library"])
        self.assertNotIn("explorer-web", apps_of["@zxing/library"])
        self.assertEqual(sorted(apps_of["react"]),
                         sorted(pathlib.PurePosixPath(p).name for p in sbom.SHIPPED_APPS))
        self.assertIn("workspace:apps/ui-kit", self.graph["workspace:apps/wallet-web"])

    def test_optional_only_dependencies_are_marked(self):
        self.assertEqual(self.by_name["@zxing/text-encoding"].get("scope"), "optional")
        self.assertNotIn("scope", self.by_name["react"])

    def test_merge_is_a_function_of_its_inputs(self):
        with tempfile.TemporaryDirectory() as t:
            src = pathlib.Path(t)
            shutil.copy(ROOT / "pnpm-lock.yaml", src / "pnpm-lock.yaml")
            for path in set(sbom.SHIPPED_APPS) | {"apps/ui-kit", "packages/sdk"}:
                (src / path).mkdir(parents=True)
                shutil.copy(ROOT / path / "package.json", src / path / "package.json")
            (src / "crates" / "x").mkdir(parents=True)
            (src / "crates" / "x" / "x.cdx.json").write_text(json.dumps({
                "metadata": {"component": {"name": "x", "version": "0.1.0", "purl": "pkg:cargo/x@0.1.0"}},
                "components": [{"type": "library", "name": "hex", "version": "0.4.3",
                                "purl": "pkg:cargo/hex@0.4.3"}]}))
            one = json.dumps(sbom.merge(src, "ab" * 20, 1796428800, "0.1.0"), sort_keys=True)
            two = json.dumps(sbom.merge(src, "ab" * 20, 1796428800, "0.1.0"), sort_keys=True)
            self.assertEqual(one, two)
            bom = json.loads(one)
            refs = {c.get("purl") or c["bom-ref"] for c in bom["components"]}
            self.assertIn("pkg:cargo/hex@0.4.3", refs)
            self.assertIn("pkg:npm/react@19.3.1", refs)
            meta = {c.get("name") for c in bom["metadata"]["component"]["components"]}
            self.assertIn("x", meta)
            self.assertIn("@ltr/wallet-web", meta)
            self.assertTrue(any(d["ref"] == "workspace:apps/pos" for d in bom["dependencies"]))

    def test_desktop_crates_are_in_and_the_build_path_is_not(self):
        # cargo cyclonedx names workspace crates by their absolute path; two builds in different directories
        # must still give the same SBOM. The desktop app's own workspace is merged in.
        with tempfile.TemporaryDirectory() as t:
            src = pathlib.Path(t)
            shutil.copy(ROOT / "pnpm-lock.yaml", src / "pnpm-lock.yaml")
            for path in set(sbom.SHIPPED_APPS) | {"apps/ui-kit", "packages/sdk"}:
                (src / path).mkdir(parents=True)
                shutil.copy(ROOT / path / "package.json", src / path / "package.json")
            real = str(src.resolve())
            (src / "crates" / "x").mkdir(parents=True)
            (src / "crates" / "x" / "x.cdx.json").write_text(json.dumps({
                "metadata": {"component": {"name": "x", "version": "0.1.0", "purl": "pkg:cargo/x@0.1.0",
                                           "bom-ref": f"path+file://{real}/crates/x#0.1.0"}},
                "components": [{"type": "library", "name": "y", "version": "0.1.0",
                                "bom-ref": f"path+file://{real}/crates/y#0.1.0"}]}))
            (src / sbom.DESKTOP_CRATE).mkdir(parents=True)
            (src / sbom.DESKTOP_CRATE / "lataris-desktop.cdx.json").write_text(json.dumps({
                "metadata": {"component": {"name": "lataris-desktop", "version": "0.1.0",
                                           "purl": "pkg:cargo/lataris-desktop@0.1.0"}},
                "components": [{"type": "library", "name": "tauri", "version": "2.13.0",
                                "purl": "pkg:cargo/tauri@2.13.0"}]}))
            text = json.dumps(sbom.merge(src, "ab" * 20, 1796428800, "0.1.0"), sort_keys=True)
            self.assertNotIn(real, text)
            self.assertIn("path+file:///lataris/crates/y#0.1.0", text)
            bom = json.loads(text)
            self.assertIn("pkg:cargo/tauri@2.13.0", {c.get("purl") for c in bom["components"]})
            self.assertIn("lataris-desktop", {c.get("name") for c in bom["metadata"]["component"]["components"]})

    def test_windows_target_boms_and_installer_tools(self):
        # The release builds Windows programs and the Windows installer too: cargo cyclonedx runs once for the
        # host and once for x86_64-pc-windows-gnu (--target-in-filename), so Windows-only crates are listed,
        # each package once; the installer's NSIS stub and tauri's NSIS plugin are components of their own.
        with tempfile.TemporaryDirectory() as t:
            src = pathlib.Path(t)
            shutil.copy(ROOT / "pnpm-lock.yaml", src / "pnpm-lock.yaml")
            for path in set(sbom.SHIPPED_APPS) | {"apps/ui-kit", "packages/sdk"}:
                (src / path).mkdir(parents=True)
                shutil.copy(ROOT / path / "package.json", src / path / "package.json")
            (src / "crates" / "x").mkdir(parents=True)
            main = {"name": "x", "version": "0.1.0", "purl": "pkg:cargo/x@0.1.0"}
            (src / "crates" / "x" / "x.cdx.json").write_text(json.dumps({
                "metadata": {"component": main},
                "components": [{"type": "library", "name": "libc", "version": "0.2.180",
                                "purl": "pkg:cargo/libc@0.2.180"}]}))
            (src / "crates" / "x" / "x_x86_64-pc-windows-gnu.cdx.json").write_text(json.dumps({
                "metadata": {"component": main},
                "components": [{"type": "library", "name": "windows-sys", "version": "0.61.2",
                                "purl": "pkg:cargo/windows-sys@0.61.2"}]}))
            windows = {"nsis": "3.08-3+deb12u1", "nsis_tauri_utils": "0.6.1",
                       "nsis_tauri_utils_sha256": "fc918620b9b0cf5166bf2d341e961c60a10b27161f668225e6bff41e5371a8b9"}
            bom = sbom.merge(src, "ab" * 20, 1796428800, "0.1.0", windows)
            purls = {c.get("purl") for c in bom["components"]}
            self.assertIn("pkg:cargo/libc@0.2.180", purls)
            self.assertIn("pkg:cargo/windows-sys@0.61.2", purls)
            self.assertIn("pkg:deb/debian/nsis-common@3.08-3%2Bdeb12u1?arch=all&distro=debian-12", purls)
            self.assertIn("pkg:github/tauri-apps/nsis-tauri-utils@nsis_tauri_utils-v0.6.1", purls)
            plugin = next(c for c in bom["components"] if c.get("name") == "nsis_tauri_utils")
            self.assertEqual(plugin["hashes"], [{"alg": "SHA-256", "content": windows["nsis_tauri_utils_sha256"]}])
            names = [c.get("name") for c in bom["metadata"]["component"]["components"]]
            self.assertEqual(names.count("x"), 1)
            # Without the Windows tools (a build on this machine) the merge is as before.
            plain = sbom.merge(src, "ab" * 20, 1796428800, "0.1.0")
            self.assertNotIn("nsis_tauri_utils", {c.get("name") for c in plain["components"]})

    def test_yaml_subset(self):
        doc = sbom.parse_yaml_block([
            "importers:", "", "  apps/a:", "    dependencies:", "      '@s/p':", "        specifier: 1.0.0",
            "        version: 1.0.0(react@19.3.1)", "  .: {}", "packages:", "  x@1:",
            "    resolution: {integrity: sha512-AAAA}", "    cpu: [x64]", "list:", "  - one", "  - two"])
        self.assertEqual(doc["importers"]["apps/a"]["dependencies"]["@s/p"]["version"], "1.0.0(react@19.3.1)")
        self.assertEqual(doc["importers"]["."], "{}")
        self.assertEqual(sbom._integrity(doc["packages"]["x@1"]["resolution"]), "sha512-AAAA")
        self.assertEqual(doc["list"], ["one", "two"])


class ChaosHelpers(unittest.TestCase):
    vectors = json.loads((ROOT / "testdata" / "consensus" / "consensus.json").read_text())

    def test_compact_against_the_reference_vectors(self):
        for v in self.vectors["compact"]:
            if v["target"] is None:
                continue
            self.assertEqual(chaos.target_from_compact(v["bits"]), int(v["target"], 16), v)
            self.assertEqual(chaos.compact_from_target(int(v["target"], 16)), v["recompact"], v)

    def test_asert_against_the_reference_vectors(self):
        n = 0
        for v in self.vectors["asert"]:
            if v["network"] != "devnet":
                continue   # main re-anchors after its launch period; chaos runs devnet
            self.assertEqual(v["anchor_height"], 1)
            self.assertEqual(v["anchor_bits"], chaos.NETWORKS["devnet"]["genesis_bits"])
            if v["parent_height"] == 0:
                continue   # block 1 takes genesis bits by definition
            got = chaos.asert_bits("devnet", v["parent_height"], v["parent_time"], v["anchor_time"])
            self.assertEqual(got, v["bits"], v)
            n += 1
        self.assertGreater(n, 50)

    def test_asert_on_schedule_and_behind(self):
        g = chaos.NETWORKS["devnet"]["genesis_bits"]
        self.assertEqual(chaos.asert_bits("devnet", 11, 1000 + 300, 1000), g)    # 10 blocks, 300 s
        behind = chaos.asert_bits("devnet", 11, 1000 + 300 + 1800, 1000)          # a half-life behind
        self.assertEqual(chaos.target_from_compact(behind), 2 * chaos.target_from_compact(g))
        self.assertEqual(chaos.asert_bits("devnet", 2, 10 ** 9, 0), chaos.NETWORKS["devnet"]["pow_limit_bits"])
        self.assertEqual(chaos.asert_bits("regtest", 5, 1, 0), 0x207FFFFF)

    def test_flip_bytes_changes_exactly_those_bytes(self):
        with tempfile.TemporaryDirectory() as t:
            f = pathlib.Path(t) / "blk00000.dat"
            data = bytes(range(256)) * 8
            f.write_bytes(data)
            flips = chaos.flip_bytes(f, random.Random(1), 5)
            new = f.read_bytes()
            self.assertEqual(len(new), len(data))
            changed = [i for i in range(len(data)) if data[i] != new[i]]
            self.assertEqual(changed, [o for o, _, _ in flips])
            self.assertEqual(len(changed), 5)

    def test_torn_write_cuts_inside_the_last_record_only(self):
        with tempfile.TemporaryDirectory() as t:
            f = pathlib.Path(t) / "blk00000.dat"
            magic = bytes([0xA7, 0x52, 0x45, 0x47])
            recs = [b"a" * 50, b"b" * 300, b"c" * 70]
            f.write_bytes(b"".join(magic + struct.pack("<I", len(p)) + b"ck!!" + p for p in recs))
            self.assertEqual(len(chaos.flat_records(f)), 3)
            last_start = chaos.flat_records(f)[-1][0]
            for seed in range(20):
                f.write_bytes(b"".join(magic + struct.pack("<I", len(p)) + b"ck!!" + p for p in recs))
                old, new = chaos.truncate_last_record(f, random.Random(seed))
                self.assertEqual(old, last_start + 12 + 70)
                self.assertTrue(last_start < new < old)
                self.assertEqual(len(chaos.flat_records(f)), 2)
            f.write_bytes(b"short")
            self.assertIsNone(chaos.truncate_last_record(f, random.Random(0)))

    def tip(self, bits):
        h = bytearray(120)
        struct.pack_into("<I", h, 0, 1)
        struct.pack_into("<Q", h, 100, 1796428800)
        struct.pack_into("<I", h, 108, bits)
        return bytes(h) + b"\x01" + b"coinbase..."

    def test_byzantine_headers_are_invalid_for_the_reason_given(self):
        for net in ("regtest", "devnet"):
            bits = chaos.NETWORKS[net]["genesis_bits"]
            raw = self.tip(bits)
            tip_hash = chaos.sha256d(raw[:120]).hex()
            rng = random.Random(3)
            cmd, p = chaos.byzantine_payload("bad-pow-header", net, raw, tip_hash, bits, rng)
            self.assertEqual((cmd, p[0], len(p)), ("headers", 1, 121))
            self.assertEqual(p[5:37].hex(), tip_hash)
            self.assertGreater(int.from_bytes(chaos.sha256d(p[1:]), "big"), chaos.target_from_compact(bits))
            cmd, p = chaos.byzantine_payload("wrong-bits-header", net, raw, tip_hash, bits, rng)
            own = struct.unpack_from("<I", p, 1 + 108)[0]
            self.assertNotEqual(own, bits)
            self.assertLessEqual(chaos.target_from_compact(own),
                                 chaos.target_from_compact(chaos.NETWORKS[net]["pow_limit_bits"]))
            self.assertLessEqual(int.from_bytes(chaos.sha256d(p[1:]), "big"), chaos.target_from_compact(own))
            cmd, p = chaos.byzantine_payload("not-a-chain", net, raw, tip_hash, bits, rng)
            self.assertEqual(p[0], 2)
            self.assertNotEqual(p[1 + 120 + 4:1 + 120 + 36], chaos.sha256d(p[1:121]))
            cmd, p = chaos.byzantine_payload("too-many-headers", net, raw, tip_hash, bits, rng)
            self.assertEqual((p[0], struct.unpack_from("<H", p, 1)[0]), (0xFD, 2001))
            self.assertLess(len(p), 256 * 1024)
            cmd, p = chaos.byzantine_payload("invalid-block", net, raw, tip_hash, bits, rng)
            self.assertEqual(cmd, "block")
            self.assertEqual(p[120:], raw[120:])          # the tip's transactions, roots unchanged
            self.assertEqual(p[36:100], raw[36:100])

    def test_frame(self):
        f = chaos.frame(b"\xa7REG", "verack", b"")
        self.assertEqual(len(f), 24)
        self.assertEqual(f[4:16], b"verack" + b"\0" * 6)
        self.assertEqual(f[20:24], chaos.sha256d(b"")[:4])
        v = chaos.version_payload(1234)
        self.assertEqual(struct.unpack_from("<I", v, 0)[0], 2)
        self.assertEqual(len(v), 4 + 8 + 8 + 18 + 2 + 8 + 1 + len(b"/chaos-byzantine/") + 4 + 1)



def iter_random(values):
    """A random source returning `values` in turn."""
    it = iter(values)
    return types.SimpleNamespace(random=lambda: next(it))


class _FakeProc:
    """Stands in for chaos.Proc: no process, a fixed exit and log."""

    def __init__(self, code=None, log="", capped=False):
        self.code, self.log, self.capped, self.expected_down = code, log, capped, False
        self.p = type("P", (), {"returncode": code, "pid": -1})()

    def alive(self):
        return self.code is None

    def log_since_start(self):
        return self.log

    def settled_alive(self, secs=5):
        return self.alive()

    stopped_on_full_disk = chaos.Proc.stopped_on_full_disk


class _FakeNode:
    def __init__(self, i, proc=None, damage=None, damaged_round=None):
        self.i, self.proc, self.damage, self.damaged_round = i, proc or _FakeProc(), damage, damaged_round
        self.isolated = False

    def up(self):
        return True


class _RpcNode(_FakeNode):
    """A _FakeNode that answers RPC calls from a table; a value that is an exception is raised."""

    def __init__(self, i, answers, **kw):
        super().__init__(i, **kw)
        self.answers = answers

    def __call__(self, method, *params, timeout=30):
        a = self.answers[method]
        if isinstance(a, BaseException):
            raise a
        return a


def _harness(nodes, rnd=1):
    """A chaos.Chaos with no directory, processes or RPC: only what the judging code reads."""
    c = chaos.Chaos.__new__(chaos.Chaos)
    c.nodes, c.round, c.utxo = nodes, rnd, {}
    c.report = {"violations": [], "damage": [], "faults": {}, "rounds": []}
    c.plan = []
    c.wallet = _FakeProc()
    c.say = lambda text: None
    c.wiped = []
    c.wipe = lambda n, why: (c.wiped.append((n.i, why)), setattr(n, "damage", None), setattr(n, "proc", _FakeProc()))
    return c


class ChaosJudgement(unittest.TestCase):
    """The harness's verdicts on damaged nodes, without starting any node."""

    def test_a_damaged_node_with_another_utxo_set_is_a_violation(self):
        d = {"kind": "corrupt", "file": "chain.redb"}
        c = _harness([_FakeNode(0), _FakeNode(1, damage=d, damaged_round=1)])
        c.utxo = {0: ("tip", "aaaa"), 1: ("tip", "bbbb")}
        c.scan_blocks = lambda n: self.fail("the blocks are not scanned once the UTXO set differs")
        c.check_damaged()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["VIOLATION"])
        self.assertIn("silent wrong state", c.report["damage"][0]["detail"])

    def test_a_damaged_node_with_the_same_state_is_recovered(self):
        d = {"kind": "corrupt", "file": "rev00000.dat"}
        c = _harness([_FakeNode(0), _FakeNode(1, damage=d, damaged_round=1)])
        c.utxo = {0: ("tip", "aaaa"), 1: ("tip", "aaaa")}
        c.scan_blocks = lambda n: ("same", 9)
        c.check_damaged()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["recovered"])

    def test_a_full_disk_stop_of_a_damaged_node_is_not_a_damage_outcome(self):
        d = {"kind": "tornwrite", "file": "rev00000.dat"}
        full = _FakeProc(code=1, capped=True, log="ERROR cannot write the chainstate (File too large)\n")
        c = _harness([_FakeNode(1, proc=full, damage=d, damaged_round=1)])
        c.wait = lambda *a: None
        c.wallet = _FakeProc()
        full.kill = lambda *a, **k: None
        full.start = lambda *a, **k: None
        c._capped = lambda n: False
        c.heal()
        self.assertEqual(c.report["damage"], [])
        self.assertEqual(c.report["violations"], [])

    def test_a_panic_of_a_damaged_node_is_a_violation(self):
        d = {"kind": "corrupt", "file": "chain.redb"}
        dead = _FakeProc(code=1, log="thread 'p2p' panicked at redb\n")
        c = _harness([_FakeNode(1, proc=dead, damage=d, damaged_round=1)])
        c.wait = lambda *a: None
        c.wallet = _FakeProc()
        c.heal()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["VIOLATION"])
        self.assertEqual(len(c.report["violations"]), 1)
        self.assertEqual(c.wiped, [(1, "refused")])

    def damaged_pair(self, proc, scan_error):
        d = {"kind": "tornwrite", "file": "blk00000.dat"}
        c = _harness([_FakeNode(0), _FakeNode(1, proc=proc, damage=d, damaged_round=1)])
        c.utxo = {0: ("tip", "aaaa"), 1: ("tip", "aaaa")}
        c.wait = lambda *a: None
        c.converge = lambda: {}

        def scan(n):
            raise scan_error
        c.scan_blocks = scan
        return c

    def test_no_answer_from_a_running_damaged_node_is_a_hang_not_a_refusal(self):
        c = self.damaged_pair(_FakeProc(), TimeoutError("timed out"))
        c.check_damaged()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["VIOLATION"])
        self.assertEqual(len(c.report["violations"]), 1)
        self.assertIn("hung", c.report["violations"][0])
        self.assertEqual(c.wiped, [(1, "hung")])

    def test_a_damaged_node_killed_by_a_signal_while_scanned_is_a_violation(self):
        c = self.damaged_pair(_FakeProc(code=-11), ConnectionResetError("reset by peer"))
        c.check_damaged()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["VIOLATION"])
        self.assertEqual(len(c.report["violations"]), 1)

    def test_a_damaged_node_that_stops_with_an_error_while_scanned_is_refused(self):
        dead = _FakeProc(code=1, log="ERROR corrupt storage: bad record\n")
        c = self.damaged_pair(dead, ConnectionRefusedError("refused"))
        c.check_damaged()
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["refused (stopped with an error)"])
        self.assertEqual(c.report["violations"], [])
        self.assertEqual(c.wiped, [(1, "refused")])

    def test_an_error_of_node_0_is_not_a_refusal_of_the_damaged_node(self):
        d = {"kind": "corrupt", "file": "blk00000.dat"}
        ref = _RpcNode(0, {"getblock": chaos.RpcError("getblock: node 0 is busy")})
        hurt = _RpcNode(1, {"getblockcount": 0, "getblockhash": "00" * 32, "getblock": "00" * 130},
                        damage=d, damaged_round=1)
        c = _harness([ref, hurt])
        c.utxo = {0: ("tip", "aaaa"), 1: ("tip", "aaaa")}
        with self.assertRaises(chaos.RpcError):
            c.check_damaged()
        self.assertEqual(c.report["damage"], [])

    def test_the_damaged_nodes_own_error_answer_is_a_refusal(self):
        d = {"kind": "corrupt", "file": "blk00000.dat"}
        hurt = _RpcNode(1, {"getblockcount": 0, "getblockhash": "00" * 32,
                            "getblock": chaos.RpcError("getblock: corrupt storage: bad record")},
                        damage=d, damaged_round=1)
        c = _harness([_RpcNode(0, {}), hurt])
        self.assertEqual(c.scan_blocks(hurt)[0], "refused")


class ChaosRounds(unittest.TestCase):
    """run()'s round loop, with setup, faults and rounds stubbed: no process is started."""

    def looped(self, nodes, faults, minutes, plan=(), fault=None, round_body=None):
        c = _harness(nodes, rnd=0)
        c.a = types.SimpleNamespace(minutes=minutes, faults=faults)
        c.rng = random.Random(1)
        c.plan = list(plan)
        c.injected = []
        c.setup = lambda: None
        c.logs_clean = lambda: None
        c.fault = fault or (lambda kind: c.injected.append(kind) or kind)
        c.round_body = round_body or (lambda what: time.sleep(0.2))
        return c

    def test_each_fault_once_runs_every_fault_even_past_the_deadline(self):
        orders = []
        for _ in range(2):
            with tempfile.TemporaryDirectory() as t:
                a = types.SimpleNamespace(network="regtest", seed=1, dir=str(pathlib.Path(t) / "c"), bin=t,
                                          miner_bin=None, nodes=4, base_port=28600, log="info",
                                          faults=list(chaos.ALL_FAULTS), each_fault_once=True, minutes=0)
                c = chaos.Chaos(a)
            c.setup = c.logs_clean = lambda: None
            c.say = lambda text: None
            c.check_exits = lambda *a, **k: None
            c.injected = []
            c.fault = lambda kind: c.injected.append(kind) or kind
            c.round_body = lambda what: None
            self.assertTrue(c.run())
            self.assertEqual(sorted(c.injected), sorted(chaos.ALL_FAULTS))
            self.assertEqual(c.report["faults"], {f: 1 for f in chaos.ALL_FAULTS})
            orders.append(c.injected)
        self.assertEqual(orders[0], orders[1])   # the order is the seed's alone

    def test_without_the_plan_the_deadline_ends_the_run(self):
        c = self.looped([_FakeNode(0)], ["churn"], minutes=0)
        self.assertTrue(c.run())
        self.assertEqual(c.injected, [])

    def test_a_death_between_rounds_is_reported_before_the_next_fault_can_hide_it(self):
        nodes = [_FakeNode(0), _FakeNode(1), _FakeNode(2, proc=_FakeProc(code=-6))]

        def restart_node2(kind):
            nodes[2].proc.expected_down = True   # what Proc.kill does, alive or not
            return "restarted node2"
        c = self.looped(nodes, ["restart"], minutes=0.1 / 60, fault=restart_node2)
        self.assertFalse(c.run())
        self.assertEqual(c.report["violations"], ["node2 died on its own between rounds (exit -6)"])
        self.assertFalse(nodes[2].proc.expected_down)   # reported before any fault touched it

    def test_a_death_in_the_last_round_is_reported(self):
        nodes = [_FakeNode(0), _FakeNode(1), _FakeNode(2)]

        def dies(what):
            time.sleep(0.2)
            nodes[2].proc = _FakeProc(code=-9)
        c = self.looped(nodes, ["churn"], minutes=0.1 / 60, round_body=dies)
        self.assertFalse(c.run())
        self.assertIn("node2 died on its own after the last round", c.report["violations"][0])

    def test_a_damaged_node_dead_between_rounds_is_judged_by_its_exit(self):
        d = {"kind": "corrupt", "file": "rev00000.dat"}
        dead = _FakeProc(code=1, log="ERROR corrupt storage: bad undo record\n")
        c = _harness([_FakeNode(0), _FakeNode(1, proc=dead, damage=d, damaged_round=1)])
        c.check_exits("between rounds")
        self.assertEqual([x["outcome"] for x in c.report["damage"]], ["refused (stopped with an error)"])
        self.assertEqual(c.report["violations"], [])
        self.assertEqual(c.wiped, [(1, "refused")])
        c.wallet = _FakeProc(code=1)
        c.check_exits("after the last round", final=True)
        self.assertEqual(c.report["violations"], ["the wallet service died after the last round"])


class GateConfiguration(unittest.TestCase):
    """What check.sh and the CI workflow run, read from the files themselves."""

    check_sh = (ROOT / "scripts" / "check.sh").read_text()

    def test_the_chaos_gate_injects_every_fault(self):
        joined = self.check_sh.replace("\\\n", " ")
        lines = [l for l in joined.splitlines() if "scripts/chaos.py" in l and not l.lstrip().startswith("#")]
        self.assertEqual(len(lines), 1, lines)
        self.assertIn("--each-fault-once", lines[0].split())
        self.assertNotIn("--faults", lines[0])   # every fault of chaos.ALL_FAULTS

    def test_every_check_sh_step_is_in_ci_or_listed_as_not_in_ci(self):
        import re
        steps = re.findall(r'^step "([^"]+)"', self.check_sh, re.M)
        keys = [re.split(r"[:(]", s)[0].strip().lower() for s in steps]
        self.assertGreater(len(keys), 10)
        workflow = (ROOT / ".github" / "workflows" / "check.yml").read_text()
        in_ci = " ".join(m.lower() for m in re.findall(r"^\s*- name: (.+)$", workflow, re.M))
        doc = (ROOT / "docs" / "TESTING.md").read_text()
        start = doc.index("\n### Not in CI\n") + len("\n### Not in CI\n")
        not_in_ci = doc[start:doc.index("\n\n", start)].lower().replace("\n", " ")
        missing = [k for k in keys if k not in in_ci and k not in not_in_ci]
        self.assertEqual(missing, [], "check.sh steps neither in check.yml nor in TESTING.md's 'Not in CI'")

    def test_a_job_split_by_package_tests_every_workspace_member_once(self):
        # A job of check.yml that runs the workspace's tests in several jobs side by side names its packages
        # in a matrix of `packages: -p … -p …` lists. A new crate is in none of them: this fails until one
        # names it, so it cannot go untested on that platform.
        import re
        cargo_bin = pathlib.Path.home() / ".cargo" / "bin"   # the rustup toolchain, as scripts/env.sh
        env = dict(os.environ, PATH=f"{cargo_bin}{os.pathsep}{os.environ['PATH']}")
        meta = subprocess.run(["cargo", "metadata", "--no-deps", "--offline", "--format-version", "1"], cwd=ROOT,
                              env=env, check=True, capture_output=True, text=True).stdout
        members = sorted(p["name"] for p in json.loads(meta)["packages"])
        self.assertGreater(len(members), 20)
        workflow = (ROOT / ".github" / "workflows" / "check.yml").read_text()
        jobs = re.split(r"^  ([A-Za-z0-9_-]+):\n", workflow[workflow.index("\njobs:\n"):], flags=re.M)
        split = {}
        for name, body in zip(jobs[1::2], jobs[2::2]):
            lists = [l.split() for l in re.findall(r"^ +packages: (.+)$", body, re.M)]
            if lists:
                split[name] = (lists, body)
        self.assertIn("windows", split)
        for job, (lists, body) in split.items():
            self.assertGreater(len(lists), 1, job)
            for l in lists:
                self.assertEqual(l[0::2], ["-p"] * (len(l) // 2), f"{job}: a list is `-p name` pairs")
                self.assertEqual(len(l) % 2, 0, f"{job}: a list is `-p name` pairs")
            named = sorted(n for l in lists for n in l[1::2])
            self.assertEqual(named, members, f"{job}: every workspace member in exactly one `packages` list")
            for command in ("cargo build --locked --all-targets", "cargo test --locked --no-fail-fast"):
                self.assertIn(f"run: {command} ${{{{ matrix.packages }}}}\n", body, job)
            code = "".join(l for l in body.splitlines(True) if not l.lstrip().startswith("#"))
            self.assertNotIn("--workspace", code, job)
            # ltr-light's tests run the latarisd program Cargo built beside them (tests/support/mod.rs):
            # only a job that builds both has it.
            light = next(l for l in lists if "ltr-light" in l)
            self.assertIn("latarisd", light, f"{job}: ltr-light's tests need latarisd built in the same job")


class CurrentDocuments(unittest.TestCase):
    """The tracked current documents do not say what stopped being true on 2026-12-14: that the main network has
    not launched, that no coin has value, that no release exists, that the release keys are missing or that a
    second person approves a release. Release notes are history and are not read; an ADR may keep a sentence
    that was true when it was written (ALLOWED)."""

    # (label, pattern). Matched against one sentence at a time, white space collapsed, case ignored.
    STALE = [
        ("pre-launch", r"pre-?launch"),
        ("main not launched", r"\b(main ?net|main network|main)\b[^.]{0,30}\b(has not|hasn't|is not|isn't|was not) (yet )?(launched|live)"),
        ("has not launched", r"\b(has|have) not (yet )?launched|\bnot (yet )?launched\b"),
        ("no main network", r"\bno main ?net\b|\bno main network\b"),
        ("no release yet", r"no release (has been made|is published)|none has been made"),
        ("release keys missing", r"release-signers[^.]{0,80}\b(is|are) empty|release-signers[^.]{0,40}, which is empty|none (yet )?listed"),
        ("genesis placeholder", r"genesis:? (is )?a placeholder|a placeholder until the launch"),
        ("double SHA-256 proof of work", r"proof of work \(double sha-256\)"),
        ("not for real value", r"not for real value|do not secure real value"),
        ("revised before main", r"revised before any main network"),
        ("explorer read-only", r"ltr-explorer \(read-only\)"),
        ("second person approves", r"prevent self-review\" on|other than the one who pushes release tags"),
        ("miner waits for signing", r"miner stays out of the windows release until|only in a build whose miner is code-signed"),
    ]
    # True of the testnet, regtest or devnet (a sentence that names one is let through), stale of main.
    TESTNET_OK = [
        ("no coin has value", r"\bno coins? (has|have|of)( any)? value|\bcoins?\b[^.]{0,30}\b(has|have) no value"),
    ]
    TESTNET_FILES = ["docs/TESTNET.md"]   # all of it is about the testnet
    TESTNET_WORDS = re.compile(r"testnet|test network|regtest|devnet|demo", re.I)
    # Files that carry a sentence which was true when it was written.
    ALLOWED = {"docs/adr/0010-name-lataris.md": ["no coin has value"]}
    EXTRA_FILES = ["apps/desktop/src-tauri/Cargo.toml", ".github/workflows/release-desktop.yml"]

    @classmethod
    def sentences(cls, text):
        """Paragraphs and table rows, then sentences, each on one line."""
        for para in re.split(r"\n\s*\n|\n(?=\|)", text):
            para = " ".join(re.sub(r"^\s*(#+|[-*]|//!?|///?|\d+\.|>)\s*", "", l) for l in para.splitlines())
            for s in re.split(r"(?<=[.!?])\s+(?=[A-Z`*(\[])", para):
                yield re.sub(r"\s+", " ", s).strip()

    @classmethod
    def stale(cls, text, path=""):
        """The stale statements of one document: [(label, sentence)]."""
        found = []
        allowed = [a.lower() for a in cls.ALLOWED.get(path, [])]
        for s in cls.sentences(text):
            low = s.lower()
            if any(a in low for a in allowed):
                continue
            for label, pat in cls.STALE:
                if re.search(pat, low):
                    found.append((label, s[:160]))
            if path not in cls.TESTNET_FILES and not cls.TESTNET_WORDS.search(s):
                for label, pat in cls.TESTNET_OK:
                    if re.search(pat, low):
                        found.append((f"{label} (not said of a test network)", s[:160]))
        return found

    @classmethod
    def documents(cls):
        out = subprocess.run(["git", "-C", str(ROOT), "ls-files", "-z"], check=True, capture_output=True).stdout
        for raw in out.split(b"\0"):
            p = raw.decode()
            if p.startswith(("docs/release-notes/", "contracts/evm/lib/")) or not (ROOT / p).is_file():
                continue
            if p.endswith(".md") or pathlib.PurePath(p).name.startswith("README") or p in cls.EXTRA_FILES:
                yield p

    def test_the_phrases_catch_what_the_documents_used_to_say(self):
        old = [
            "Lataris is pre-launch software. The main network has not launched, so it must not be used to secure real value.",
            "There is no mainnet, and no coin has value.",
            "There is no main network and no coin\nof value. Integrate on regtest or the devnet; this page will be revised before any main network.",
            "Lataris is pre-launch: no coin has value yet.",
            "Blocks carry proof of work (double SHA-256), nodes follow the chain with the most work.",
            "- [ ] Release signing keys listed: [`contrib/release-signers`](../contrib/release-signers) is empty.",
            "- [ ] The main network's genesis: a placeholder until the launch-day ceremony",
            "browser ──HTTP (untrusted pages)──▶ ltr-walletd (keys) / ltr-explorer (read-only)",
            "Release verification needs two signers, and there are none yet. `release.sh --verify` reads contrib/release-signers, which is empty; no release can be verified, and none has been made.",
            '1. **Required reviewers**: at least one maintainer other than the one who pushes release tags, and "Prevent self-review" on.',
            "The Windows files carry no Authenticode signature (the miner stays out of the Windows release until they are signed)",
            "# The miner is shown on Windows only in a build whose miner is code-signed (docs/DESKTOP.md).",
            "Lataris is pre-launch; so is this SDK. Do not secure real value with it.",
            "- Lataris has not launched. Every release so far has v2 on by default.",
            "No release has been made yet: `contrib/release-signers` lists two keys.",
        ]
        for text in old:
            self.assertTrue(self.stale(text), text)

    def test_what_is_still_true_is_not_flagged(self):
        fine = [
            "The public testnet's coins have no value, and it may be reset.",
            "An explorer of testnet or regtest shows coins that have no value.",
            "The testnet has no coin of value.",
            "The main network is live: it started on 2026-12-14 at 15:14:30 UTC.",
            "Testnet coins have no value.\n\nThe main network's coins may have value to people.",
            "A release needs valid signatures from two distinct keys of `contrib/release-signers`.",
            "One maintainer holds both keys: two signatures protect against one leaked key file.",
            "The main genesis is final.",
        ]
        for text in fine:
            self.assertEqual(self.stale(text), [], text)
        self.assertEqual(self.stale("While no coin has value, the change costs only regeneration.",
                                    "docs/adr/0010-name-lataris.md"), [])

    def test_the_tracked_documents_say_none_of_it(self):
        paths = list(self.documents())
        self.assertGreater(len(paths), 50)
        self.assertIn("docs/SECURITY_MAP.md", paths)
        self.assertIn("SECURITY.md", paths)
        bad = []
        for p in paths:
            for label, s in self.stale((ROOT / p).read_text(encoding="utf-8", errors="replace"), p):
                bad.append(f"{p}: {label}: {s}")
        self.assertEqual(bad, [], "\n".join(bad))


class Propagation(unittest.TestCase):
    def test_six_nodes_keep_the_earlier_layout(self):
        self.assertEqual(prop.continents(6), ["EU", "EU", "US", "US", "AS", "AS"])
        n = 6
        old = [(i, (i + k) % n) for i in range(n) for k in (1, 2)] + [(i, i + n // 2) for i in range(n // 2)]
        self.assertEqual(sorted(prop.topology(6)), sorted(old))

    def test_every_pair_once(self):
        for n in range(2, 13):
            pairs = prop.topology(n)
            self.assertEqual(len(pairs), n * (n - 1) // 2)
            self.assertEqual(len({frozenset(p) for p in pairs}), len(pairs))
            self.assertEqual(len(prop.continents(n)), n)

    def test_losses(self):
        self.assertEqual([prop.losses(0.0, random.Random(1)) for _ in range(5)], [0] * 5)
        rng = random.Random(2)
        n = [prop.losses(0.05, rng) for _ in range(100_000)]
        self.assertTrue(0.04 < sum(1 for x in n if x) / len(n) < 0.06)
        self.assertEqual(prop.losses(1.0, random.Random(3)), 16)

    def test_link_delivers_in_order_and_paced(self):
        link = prop.Link(0.05, 1e6, 0.3, random.Random(4))
        sched = link.schedule(0.0, 100_000)
        self.assertEqual(sched[0][1], 0)
        self.assertEqual(sched[-1][2], 100_000)
        times = link.times()
        self.assertEqual(times, sorted(times))
        self.assertGreaterEqual(times[-1], 0.05 + 0.1)
        plain = prop.Link(0.05, 1e6)
        self.assertEqual(plain.schedule(0.0, 100_000), [(0, 0, 100_000)])
        self.assertEqual(plain.times(), [0.05 + 0.1])

    class _Lose:
        """A random source that loses the segments whose numbers are listed, once each."""

        def __init__(self, lost):
            self.lost, self.k, self.first = set(lost), 0, True

        def random(self):
            if self.first and self.k in self.lost:
                self.first = False
                return 0.0           # lost
            self.first, self.k = True, self.k + 1
            return 0.99              # delivered

    def test_a_loss_at_the_end_of_a_read_is_fast_retransmitted_when_the_stream_goes_on(self):
        # 20 ms round trip: fast retransmit costs about 20 ms, the timeout 200 ms. Segment 1 is the last of
        # the first read; the next read of the same stream comes 1 ms later with four more segments.
        link = prop.Link(0.010, 1e8, 0.01, self._Lose([1]))
        link.schedule(0.0, 2 * prop.MSS)
        base = link.bases[1]
        self.assertIsNone(link.deliver_at(1, 0.001))          # undecided: more may follow
        link.schedule(0.001, 4 * prop.MSS)
        at = link.deliver_at(1, 0.002)
        self.assertLess(at - base, 0.05)
        self.assertGreaterEqual(at - base, 0.020)
        self.assertEqual(link.lost, 1)

    def test_a_loss_at_the_end_of_the_stream_waits_for_the_timeout(self):
        link = prop.Link(0.010, 1e8, 0.01, self._Lose([1]))
        link.schedule(0.0, 2 * prop.MSS)
        base = link.bases[1]
        self.assertIsNone(link.deliver_at(1, base + 0.1))
        self.assertAlmostEqual(link.deliver_at(1, base + 0.2), base + 0.2)
        # More of the stream, but only after the timer fired: still the timeout.
        late = prop.Link(0.010, 1e8, 0.01, self._Lose([1]))
        late.schedule(0.0, 2 * prop.MSS)
        late.schedule(0.5, 4 * prop.MSS)
        self.assertAlmostEqual(late.deliver_at(1, 0.6), late.bases[1] + 0.2)
        # A segment lost twice: the wait doubles.
        twice = prop.Link(0.010, 1e8, 0.5, iter_random([0.99, 0.0, 0.0, 0.99]))
        twice.schedule(0.0, 2 * prop.MSS)
        self.assertAlmostEqual(twice.deliver_at(1, math.inf), twice.bases[1] + 0.2 + 0.4)

    def test_the_proxy_decides_on_the_stream_not_on_one_read(self):
        import asyncio

        async def go():
            link = prop.Link(0.005, 1e8, 0.01, self._Lose([1]))
            reader = asyncio.StreamReader()
            got = []

            class W:
                def write(self, data):
                    got.append((loop.time(), data))

                async def drain(self):
                    pass

                def close(self):
                    pass
            loop = asyncio.get_running_loop()
            t0 = loop.time()
            pump = asyncio.create_task(link.pump(reader, W()))
            reader.feed_data(b"a" * (2 * prop.MSS))           # one read: segment 1 is its last
            await asyncio.sleep(0.003)
            reader.feed_data(b"b" * (4 * prop.MSS))           # the next read, 3 ms later
            reader.feed_eof()
            await asyncio.wait_for(pump, 5)
            return t0, got
        t0, got = asyncio.run(go())
        self.assertEqual(b"".join(d for _, d in got), b"a" * (2 * prop.MSS) + b"b" * (4 * prop.MSS))
        second = got[1][0] - t0
        self.assertLess(second, 0.1, "the lost segment waited for the timeout although the stream went on")
        times = [t for t, _ in got]
        self.assertEqual(times, sorted(times))

    def test_stale_rates(self):
        rounds = [{"miner": m, "delays": {str(i): 0.3 for i in range(4) if i != m}} for m in range(4)]
        equal = prop.stale_equal(rounds, 4, 60)
        w, missing = prop.stale_weighted(rounds, [0.25] * 4, 60)
        self.assertEqual(missing, [])
        self.assertAlmostEqual(w, 1 - math.exp(-0.75 * 0.3 / 60), places=12)
        self.assertAlmostEqual(w, equal, delta=equal * 0.01)   # within 1 % for small delays
        # All the work on node 0: nobody competes with it, and its blocks are all there is.
        w, _ = prop.stale_weighted(rounds, [1.0, 0, 0, 0], 60)
        self.assertEqual(w, 0.0)
        # Unequal shares: node 0 (40 %) is slow to reach; its blocks race 60 % of the work.
        slow = [{"miner": 0, "delays": {"1": 2.0, "2": 2.0, "3": 2.0}},
                {"miner": 1, "delays": {"0": 0.1, "2": 0.1, "3": 0.1}},
                {"miner": 2, "delays": {"0": 0.1, "1": 0.1, "3": 0.1}},
                {"miner": 3, "delays": {"0": 0.1, "1": 0.1, "2": 0.1}}]
        s = prop.parse_shares("40,30,20,10", 4)
        w, _ = prop.stale_weighted(slow, s, 60)
        want = (0.4 * (1 - math.exp(-(0.6 * 2.0) / 60)) + 0.3 * (1 - math.exp(-(0.7 * 0.1) / 60))
                + 0.2 * (1 - math.exp(-(0.8 * 0.1) / 60)) + 0.1 * (1 - math.exp(-(0.9 * 0.1) / 60)))
        self.assertAlmostEqual(w, want, places=12)
        w, missing = prop.stale_weighted(slow[:2], s, 60)
        self.assertEqual(missing, [2, 3])

    def test_parse_shares(self):
        self.assertEqual(prop.parse_shares(None, 4), [0.25] * 4)
        self.assertEqual(prop.parse_shares("40,30,20,10", 4), [0.4, 0.3, 0.2, 0.1])
        for bad in ("1,2,3", "1,-1,1,1", "0,0,0,0"):
            with self.assertRaises(ValueError):
                prop.parse_shares(bad, 4)


# A docker that does nothing: it logs each call, builds and inspects, and fails the `cargo fetch` container
# (the run then stops as an interrupted one would, through the script's EXIT trap).
FAKE_DOCKER = """#!/usr/bin/env bash
printf 'docker-call %s\\n' "$*" >>"$FAKE_DOCKER_LOG"
case "$1" in
  build|rm) exit 0 ;;
  image) [ "$2" = inspect ] && echo sha256:fake; exit 0 ;;
  run) case "$*" in *-fetch*) exit 1 ;; *) exit 0 ;; esac ;;
esac
exit 0
"""

# A pnpm that logs each call beside docker's; its `run build` writes a page of two files.
FAKE_PNPM = """#!/usr/bin/env bash
printf 'pnpm %s\\n' "$*" >>"$FAKE_DOCKER_LOG"
case "$*" in
  *"run build") mkdir -p apps/pay-page/dist/assets && echo page >apps/pay-page/dist/index.html &&
    echo script >apps/pay-page/dist/assets/index-Ab12.js ;;
esac
"""


class PoolRehearsal(unittest.TestCase):
    """p2pool_rehearsal.py's own sums, its reading of the share file, its links and its pace."""

    def test_an_address_of_nobody_is_an_address(self):
        reference = load("vectors/bech32m_ref")
        program = bytes(range(32))
        self.assertEqual(rehearsal.bech32m("rlt", 1, program), reference.encode("rlt", 1, program, reference.BECH32M))

    def block(self, height, pays, txs=()):
        return {"height": height, "coinbase": (f"c{height}", pays), "txs": list(txs)}

    def test_a_unit_too_much_or_a_stranger_in_a_coinbase_is_found(self):
        add_up = lambda chain: rehearsal.Ledger().add_up(chain, {"a", "b"}, {"n"})
        whole = rehearsal.SUBSIDY
        # Block 2 spends block 1's coin and leaves 5 units of fees, which its coinbase pays out.
        spend = ("t", [("c1", 0)], [("n", 100), ("a", whole - 105)])
        good = [self.block(1, [("a", whole)]), self.block(2, [("a", whole), ("b", 5)], [spend]),
                self.block(3, [("n", whole)])]
        coins, paid, fees = add_up(good)
        self.assertEqual(coins, {("c2", 0): ("a", whole), ("c2", 1): ("b", 5), ("t", 0): ("n", 100),
                                 ("t", 1): ("a", whole - 105), ("c3", 0): ("n", whole)})
        self.assertEqual((dict(paid), fees), ({"a": 2 * whole, "b": 5, "n": whole}, 5))
        for bad in ([self.block(1, [("a", whole + 1)])], [self.block(1, [("a", whole - 1)])],
                    [self.block(1, [("a", whole - 1), ("x", 1)])], [self.block(1, [("a", 1), ("n", whole - 1)])],
                    good[:1] + [self.block(2, [("a", whole), ("b", 4)], [spend])]):
            with self.assertRaises(rehearsal.Failed):
                add_up(bad)

    @staticmethod
    def file(shares):
        """A share file of (parent, height, uncles, work): its bytes, the ids, and where each record ends."""
        chain_id = bytes(31) + b"\x07"
        data = b"LTRPSHR1" + chain_id + (1).to_bytes(8, "little") + bytes(8)
        ids, ends = [], []
        for n, (parent, height, uncles, work) in enumerate(shares):
            header = n.to_bytes(120, "little")
            ids.append(rehearsal.sha256d(header))
            parent = chain_id if parent is None else ids[parent]
            body = (b"\x01" + parent + height.to_bytes(8, "little") + bytes([len(uncles)]) +
                    b"".join(ids[u] for u in uncles) + b"\x01\x20" + bytes([n]) * 32 + bytes(28))
            record = b"\x01" + bytes(4) + work.to_bytes(64, "little") + b"\x02" + bytes(2 * 66) + header + body
            at = len(data)
            check = rehearsal.sha256d(chain_id + at.to_bytes(8, "little") + record)[:8]
            data += len(record).to_bytes(4, "little") + record + check
            ends.append(len(data))
        return data, ids, ends

    def read(self, data):
        with tempfile.TemporaryDirectory() as d:
            path = pathlib.Path(d) / "shares.dat"
            path.write_bytes(data)
            return rehearsal.read_shares(path)

    def test_the_share_file_is_read_up_to_the_first_record_that_is_not_whole(self):
        # 0 - 1 - 3 names 2, which lies beside 1; 4 lies beside 3 and came later with the same work.
        data, ids, ends = self.file([(None, 1, [], 1), (0, 2, [], 2), (0, 2, [], 2), (1, 3, [2], 4), (1, 3, [], 4)])
        shares = self.read(data)
        self.assertEqual([s.id for s in shares], ids)
        self.assertEqual([s.end for s in shares], ends)
        self.assertEqual(shares[3].uncles, [ids[2]])
        self.assertEqual(shares[3].payout, b"\x01\x20" + bytes([3]) * 32)
        self.assertEqual(rehearsal.main_line(shares), {1: ids[0], 2: ids[1], 3: ids[3]})
        for torn in (data[:ends[3] - 1], data[:ends[2] + 2], data[:ends[2]],
                     data[:ends[2] + 90] + b"\xff" + data[ends[2] + 91:]):
            self.assertEqual([s.id for s in self.read(torn)], ids[:3])
        self.assertEqual(self.read(b""), [])
        self.assertEqual(rehearsal.main_line([]), {})

    def test_a_share_found_later_is_the_last_of_its_file_and_whole(self):
        data, ids, ends = self.file([(None, 1, [], 1), (0, 2, [], 2), (1, 3, [], 3)])
        shares = self.read(data)
        later = rehearsal.found_later(data, shares[1], 7)
        self.assertEqual((len(later), later[:ends[0]]), (ends[1], data[:ends[0]]))
        first, second = self.read(later)
        self.assertEqual((first, second.height, second.parent), (shares[0], 2, ids[0]))
        at = shares[1].header + 100
        self.assertEqual(int.from_bytes(later[at:at + 8], "little"), int.from_bytes(data[at:at + 8], "little") + 7)
        self.assertEqual(later[at + 8:ends[1] - 8], data[at + 8:ends[1] - 8])

    def test_a_miner_gets_no_work_on_a_new_block_for_a_while(self):
        parent = ["a"]

        class Node(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                call = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                said = {"previousblockhash": parent[0]} if call["method"] == "getblocktemplate" else call["method"]
                out = json.dumps({"id": call["id"], "result": said, "error": None}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

            def log_message(self, *_):
                pass

        node = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Node)
        self.addCleanup(node.server_close)
        threading.Thread(target=node.serve_forever, daemon=True).start()
        self.addCleanup(node.shutdown)
        now, slept = [0.0], []
        pace = rehearsal.Pace(node.server_address[1], 1.0, None)
        pace.wait = lambda p: {"a": 5.0, "b": 9.0}[p] - now[0]

        async def sleep(seconds):
            # While the miner waits for work on "a", somebody finds "b".
            slept.append(seconds)
            now[0] += seconds
            parent[0] = "b"

        def ask(method, *params):
            body = json.dumps({"id": 1, "method": method, "params": list(params)}).encode()
            head = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: %d\r\n\r\n" % len(body)
            with unittest.mock.patch.object(rehearsal.asyncio, "sleep", sleep):
                return json.loads(asyncio.run(pace.answer(head, body)).split(b"\r\n\r\n", 1)[1])

        # With work on another block it hears at once that there is none; nothing else is held back.
        self.assertEqual(ask("getblocktemplate", {"longpollid": "x"})["error"]["message"], pace.NO_WORK)
        self.assertEqual(ask("submitblock", "00")["result"], "submitblock")
        self.assertEqual(slept, [])
        # Without any it waits, and what it gets is the newest.
        self.assertEqual(ask("getblocktemplate", {})["result"]["previousblockhash"], "b")
        # It looks for a new block all the time: the wait on "b" begins with it, not when the one on "a" is over.
        self.assertEqual(slept, [pace.LOOK] * 36)
        self.assertEqual(ask("getblocktemplate", {"longpollid": "x"})["result"]["previousblockhash"], "b")
        # A node that ends may answer with nothing, which goes to the miner as it is.
        self.assertIsNone(pace.result(b""))

    def test_the_last_common_share(self):
        self.assertEqual(rehearsal.common_top([{1: "a", 2: "b", 3: "c"}, {1: "a", 2: "b", 3: "d"}]), 2)
        # Lines that begin late, since the beginning was dropped, or that share nothing.
        self.assertEqual(rehearsal.common_top([{1: "a", 2: "b"}, {2: "b", 3: "c"}]), 2)
        self.assertEqual(rehearsal.common_top([{1: "a"}, {1: "b"}]), 0)

    def test_a_link_delays_can_be_cut_and_heals(self):
        wires = rehearsal.Wires(1)
        echo = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(echo.close)

        def serve():
            while True:
                try:
                    s, _ = echo.accept()
                except OSError:
                    return
                with s:
                    while data := s.recv(100):
                        s.sendall(data)

        threading.Thread(target=serve, daemon=True).start()
        port = wires.route("a", "b", 0.05, echo.getsockname)

        def say(s, data):
            since = time.monotonic()
            s.sendall(data)
            got = s.recv(100)
            return got, time.monotonic() - since

        with socket.create_connection(("127.0.0.1", port), 10) as s:
            got, took = say(s, b"hello")
            self.assertEqual(got, b"hello")
            self.assertGreaterEqual(took, 0.1)
            wires.cut("a", ["b"])
            self.assertEqual(self.ended(s), b"")
        with socket.create_connection(("127.0.0.1", port), 10) as s:
            self.assertEqual(self.ended(s), b"")
        wires.heal("a", ["b"])
        with socket.create_connection(("127.0.0.1", port), 10) as s:
            self.assertEqual(say(s, b"again")[0], b"again")

    @staticmethod
    def ended(s):
        try:
            return s.recv(1)
        except ConnectionError:
            return b""


class ReproScripts(unittest.TestCase):
    """scripts/repro_containers.sh and scripts/release-env.sh, without docker, cargo or network."""

    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp(prefix="repro-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)

    def run_bash(self, script, env=None, args=()):
        return subprocess.run(["bash", "-c", script, "bash", *args], capture_output=True, text=True,
                              env=env, timeout=60, check=False)

    def repro_repo(self):
        """A git repository with the script under test, a stub heavy.sh and a pinned Dockerfile."""
        base = pathlib.Path(tempfile.mkdtemp(dir=self.tmp))
        repo = base / "repo"
        (repo / "scripts").mkdir(parents=True)
        (repo / "contrib" / "build-image").mkdir(parents=True)
        for name in ("repro_containers.sh", "release-env.sh", "env.sh"):
            shutil.copy(ROOT / "scripts" / name, repo / "scripts" / name)
        (repo / "scripts" / "heavy.sh").write_text('#!/usr/bin/env bash\nexec "$@"\n')
        (repo / "scripts" / "heavy.sh").chmod(0o755)
        shutil.copy(ROOT / "contrib" / "build-image" / "Dockerfile", repo / "contrib" / "build-image" / "Dockerfile")
        want = re.search(r"LATARIS_RUST_TOOLCHAIN=(\S+)", (ROOT / "contrib/build-image/Dockerfile").read_text())
        (repo / "rust-toolchain.toml").write_text(f'[toolchain]\nchannel = "{want.group(1)}"\n')
        git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]
        (repo / "apps" / "pay-page").mkdir(parents=True)
        (repo / "apps" / "pay-page" / "package.json").write_text('{"name": "@ltr/pay-page"}\n')
        subprocess.run(git[:3] + ["init", "-q"], check=True)
        subprocess.run(git + ["add", "-A"], check=True)
        subprocess.run(git + ["commit", "-qm", "fixture"], check=True)
        rev = subprocess.run(git[:3] + ["rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout
        bindir = base / "bin"
        bindir.mkdir()
        for name, text in (("docker", FAKE_DOCKER), ("pnpm", FAKE_PNPM)):
            (bindir / name).write_text(text)
            (bindir / name).chmod(0o755)
        log = base / "docker.log"
        env = dict(os.environ, PATH=f"{bindir}:{os.environ['PATH']}", FAKE_DOCKER_LOG=str(log),
                   REPRO_DIR=str(base / "work"), REPRO_UID2=f"{os.getuid() + 1}:{os.getgid() + 1}")
        return repo, rev.strip(), env, log

    def repro(self, *args):
        repo, rev, env, log = self.repro_repo()
        self.work = repo.parent / "work"
        r = subprocess.run(["bash", str(repo / "scripts" / "repro_containers.sh"), *args], capture_output=True,
                           text=True, env=env, timeout=60, check=False)
        return r, rev, (log.read_text() if log.exists() else "")

    def test_pinned_after_the_commit_still_runs_the_pinned_mode(self):
        # Before the fix --pinned counted only as the first argument: `HEAD --pinned` built the two
        # unpinned images (tags lataris-repro:...) and never the pinned one.
        r, rev, calls = self.repro("HEAD", "--pinned")
        self.assertIn(f"build -q -t lataris-build-image:{rev[:12]}", calls, r.stderr)
        self.assertNotIn("lataris-repro:", calls)
        self.assertEqual(r.returncode, 2, r.stderr)        # the fake `cargo fetch` fails

    def test_an_unknown_option_or_a_second_commit_is_refused(self):
        # Before the fix `--pinnd` reached git rev-parse (exit 128) and `HEAD HEAD` ran the unpinned mode.
        for args, msg in ((["--pinnd"], "unknown option"), (["HEAD", "HEAD"], "one commit at most"),
                          (["--pinned", "HEAD", "HEAD~0"], "one commit at most")):
            r, _, calls = self.repro(*args)
            self.assertEqual(r.returncode, 2, (args, r.stderr))
            self.assertIn(msg, r.stderr)
            self.assertEqual(calls, "", args)

    def test_the_programs_are_built_with_the_pay_page_as_a_release_is(self):
        # ltr-walletd embeds apps/pay-page/dist and, without it, is another program than the released one.
        # Two distributions: the page is built once here, before both, and lies in the source they share.
        r, _, calls = self.repro()
        self.assertEqual(r.returncode, 1, r.stderr)        # the fake builds leave no programs to compare
        self.assertLess(calls.index("pnpm -r --filter @ltr/pay-page... --if-present run build"),
                        calls.index("release_build /src /work/target"), calls)
        self.assertIn("-e LTR_PAY_PAGE=required", calls)
        self.assertIn("release_pay_page_check /src /work/target/release/ltr-walletd", calls)
        self.assertTrue((self.work / "src/apps/pay-page/dist/assets/index-Ab12.js").is_file())
        # The pinned image: pnpm's packages come with the crates, then each side builds the page for itself.
        r, _, calls = self.repro("--pinned")
        fetch = next(c for c in calls.split("docker-call ") if "-pinned-1-fetch" in c)
        self.assertIn("pnpm fetch --frozen-lockfile", fetch)
        self.assertIn("-e LTR_PAY_PAGE=required", fetch)
        self.assertIn(f"-v {self.work}/side1/pay-page:/src/apps/pay-page/dist", fetch)
        script = (ROOT / "scripts" / "repro_containers.sh").read_text()
        build = script[script.index("# 2. The pay page, then the release build"):]
        steps = [build.index(s) for s in ('release_pay_page_build "$REPRO_WORK/page-src" --offline', 'cp -R "$REPRO_WORK/page-src',
                                          'release_build "$REPRO_SRC"', 'release_pay_page_check "$REPRO_SRC"')]
        self.assertEqual(steps, sorted(steps))

    def test_a_stopped_pinned_run_opens_the_second_users_files_as_root(self):
        # The container's own trap does not run when `docker rm -f` kills it; before the fix nothing else
        # opened the files of REPRO_UID2, and the next run could not remove them.
        r, rev, calls = self.repro("--pinned")
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn(f"run --rm --network none --user 0:0 -v {self.work}:/w lataris-build-image:{rev[:12]} "
                      "chmod -R a+rwX /w", calls)
        self.assertLess(calls.index("-fetch"), calls.index("chmod -R a+rwX /w"))

    def test_the_toolchain_listing_of_the_image_survives_pipefail(self):
        # The Dockerfile's RUN steps run under `bash -o pipefail`. With `ldd --version | head -1`, glibc's
        # ldd (a bash script that writes three times) died of SIGPIPE and failed the step: on this host in
        # 100 of 100 runs. The listing taken from the Dockerfile is run here as the image runs it.
        text = (ROOT / "contrib/build-image/Dockerfile").read_text()
        self.assertRegex(text, r'SHELL \["/bin/bash", "-o", "pipefail"')
        self.assertNotRegex(text, r"\|\s*head\b", "head closes the pipe early; under pipefail that fails the step")
        group = re.search(r"\{ rustc -vV;.*?\}", text.replace("\\\n", " "), re.S)
        self.assertIsNotNone(group)
        if not shutil.which("ldd") or not shutil.which("cc") or not shutil.which("ld"):
            self.skipTest("ldd, cc or ld not installed")
        stub = self.tmp / "stub"
        stub.mkdir()
        (stub / "rustc").write_text("#!/bin/sh\necho 'rustc 0 (stub)'\n")
        (stub / "rustc").chmod(0o755)
        env = dict(os.environ, PATH=f"{stub}:{os.environ['PATH']}")
        for _ in range(3):
            r = subprocess.run(["bash", "-o", "pipefail", "-c", f"set -eu; {group.group(0)} >/dev/null; echo survived"],
                               capture_output=True, text=True, env=env, timeout=60, check=False)
            self.assertEqual((r.returncode, r.stdout.strip()), (0, "survived"), r.stderr)

    def test_release_build_maps_the_paths_for_the_c_compiler_too(self):
        # ring's build script compiles C and assembly with -g3; RUSTFLAGS' --remap-path-prefix does not
        # reach the C compiler, so the cargo home was in ltr-walletd's debug info. Before the fix CFLAGS
        # carried no map at all.
        src = self.tmp / "src"
        src.mkdir()
        fake = self.tmp / "fakebin"
        fake.mkdir()
        (fake / "cargo").write_text('#!/bin/sh\nprintf "CFLAGS=%s\\nRUSTFLAGS=%s\\nPWD=%s\\n" "$CFLAGS" "$RUSTFLAGS" "$PWD"\n')
        (fake / "cargo").chmod(0o755)
        env = dict(os.environ, PATH=f"{fake}:{os.environ['PATH']}", CARGO_HOME="/x/cargo", CFLAGS="-O1")
        script = f'. "{ROOT}/scripts/release-env.sh"; release_build "$1" "$2"'
        r = self.run_bash(script, env, (str(src), str(self.tmp / "target")))
        self.assertEqual(r.returncode, 0, r.stderr)
        real = os.path.realpath(src)
        self.assertIn(f"CFLAGS=-O1 -ffile-prefix-map={real}=/lataris -ffile-prefix-map=/x/cargo=/cargo\n", r.stdout)
        self.assertIn(f"RUSTFLAGS=--remap-path-prefix={real}=/lataris --remap-path-prefix=/x/cargo=/cargo\n", r.stdout)
        # Both variables are split at white space: such a path is refused, not mapped wrongly.
        spaced = self.tmp / "with space"
        spaced.mkdir()
        r = self.run_bash(script, env, (str(spaced), str(self.tmp / "target")))
        self.assertEqual(r.returncode, 2)
        self.assertIn("white space", r.stderr)
        self.assertNotIn("CFLAGS=", r.stdout)


if __name__ == "__main__":
    result = unittest.main(exit=False, verbosity=1).result
    sys.exit(0 if result.wasSuccessful() else 1)
