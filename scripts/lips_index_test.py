"""Tests of scripts/lips_index.py: the committed docs/lips/index.json matches the LIP files, and the
parser keeps to docs/LIP.md's header and status vocabulary.

  python3 -I scripts/lips_index_test.py        (no network, under a second)
"""
import importlib.util
import json
import pathlib
import shutil
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


lips = load("lips_index")

LIP_MD = """# LIPs
## Status
`Draft` → `Proposed` → `Final`. Also `Rejected`, `Withdrawn` and `Replaced`.

## Next
`Ignored` is not a status.
"""

FINAL = """# LIP-7: Something
- **Number:** LIP-7
- **Title:** Something *activated*
- **Type:** consensus (soft fork)
- **Status:** `Final`. Active on main.
- **Created:** 2027-01-02
- **Activation:** height 100,000 on main

## Deployment
By height.
"""


class Tree:
    """A repository root in a temporary directory with docs/LIP.md and the given LIP files."""

    def __init__(self, files, lip_md=LIP_MD):
        self.dir = tempfile.mkdtemp()
        self.root = pathlib.Path(self.dir)
        (self.root / "docs/lips").mkdir(parents=True)
        (self.root / "docs/LIP.md").write_text(lip_md, encoding="utf-8")
        for name, text in files.items():
            (self.root / "docs/lips" / name).write_text(text, encoding="utf-8")

    def __enter__(self):
        return self.root

    def __exit__(self, *exc):
        shutil.rmtree(self.dir)


class TheCommittedIndex(unittest.TestCase):
    def test_matches_the_files(self):
        committed = (ROOT / lips.INDEX).read_text(encoding="utf-8")
        self.assertEqual(committed, lips.render(lips.build(ROOT)),
                         "run python3 -I scripts/lips_index.py")
        self.assertEqual(lips.main(["--check"]), 0)

    def test_lists_every_lip_file_once(self):
        index = json.loads((ROOT / lips.INDEX).read_text(encoding="utf-8"))
        files = sorted(f"docs/lips/{f.name}" for f in (ROOT / "docs/lips").glob("*.md"))
        self.assertEqual([lip["path"] for lip in index["lips"]], files)
        self.assertEqual(sum(index["counts"].values()), len(files))

    def test_says_whether_any_lip_is_final(self):
        index = json.loads((ROOT / lips.INDEX).read_text(encoding="utf-8"))
        finals = [lip["number"] for lip in index["lips"] if lip["status"] == "Final"]
        self.assertEqual(index["final"], sorted(finals))
        self.assertEqual(index["counts"]["Final"], len(finals))
        # The note is there exactly while nothing is Final.
        self.assertEqual(index["note"] is not None, not finals)

    def test_reads_the_drafts_header(self):
        index = json.loads((ROOT / lips.INDEX).read_text(encoding="utf-8"))
        rescue = next(lip for lip in index["lips"] if lip["path"] == "docs/lips/draft-rescue.md")
        self.assertEqual(rescue["status"], "Draft")
        self.assertIsNone(rescue["number"])
        self.assertTrue(rescue["number_note"].startswith("none yet"))
        self.assertEqual(rescue["created"], "2026-12-06")
        self.assertIn("Not reviewed by an external cryptographer.", rescue["status_note"])
        self.assertIsNone(rescue["activation"])
        self.assertTrue(rescue["deployment"].startswith("Only on public evidence of a break"))


class Parsing(unittest.TestCase):
    def test_the_vocabulary_is_docs_lip_md_s(self):
        self.assertEqual(lips.statuses(LIP_MD),
                         ["Draft", "Proposed", "Final", "Rejected", "Withdrawn", "Replaced"])
        with self.assertRaises(lips.LipError):
            lips.statuses("# LIPs\n## Status\n`Draft` only.\n")

    def test_a_final_lip_is_listed_with_its_activation(self):
        with Tree({"lip-7.md": FINAL}) as root:
            index = lips.build(root)
        self.assertEqual(index["final"], [7])
        self.assertIsNone(index["note"])
        lip = index["lips"][0]
        self.assertEqual(lip["number"], 7)
        self.assertIsNone(lip["number_note"])
        self.assertEqual(lip["title"], "Something activated")
        self.assertEqual(lip["status_note"], "Active on main.")
        self.assertEqual(lip["activation"], "height 100,000 on main")
        self.assertEqual(lip["created"], "2027-01-02")
        self.assertIsNone(lip["created_note"])

    def test_continuation_lines_belong_to_their_field(self):
        md = ("# LIP draft: Thing\n- **Number:** none yet\n- **Status:** `Draft`. One\n"
              "  two `three`.\n- **Created:** 2026-12-07 (ADR 0019)\n")
        with Tree({"d.md": md}) as root:
            lip = lips.build(root)["lips"][0]
        self.assertEqual(lip["title"], "Thing")
        self.assertEqual(lip["status_note"], "One two three.")
        self.assertEqual(lip["created_note"], "ADR 0019")
        self.assertIsNone(lip["type"])
        self.assertIsNone(lip["deployment"])

    def test_refuses_what_it_cannot_describe(self):
        bad = {
            "unknown status": "# X\n- **Status:** `Ignored`.\n",
            "no status": "# X\n- **Title:** X\n",
            "status without backticks": "# X\n- **Status:** Draft\n",
            "final without a number": "# X\n- **Number:** none\n- **Status:** `Final`.\n",
        }
        for why, md in bad.items():
            with self.subTest(why), Tree({"x.md": md}) as root, self.assertRaises(lips.LipError):
                lips.build(root)
        with Tree({"a.md": FINAL, "b.md": FINAL}) as root, self.assertRaises(lips.LipError):
            lips.build(root)

    def test_check_finds_a_stale_index(self):
        with Tree({"lip-7.md": FINAL}) as root:
            self.assertEqual(lips.main(["--root", str(root), "--check"]), 1, "no index yet")
            self.assertEqual(lips.main(["--root", str(root)]), 0)
            self.assertEqual(lips.main(["--root", str(root), "--check"]), 0)
            p = root / "docs/lips/lip-7.md"
            p.write_text(p.read_text().replace("`Final`", "`Replaced`"))
            self.assertEqual(lips.main(["--root", str(root), "--check"]), 1)
            p.write_text("# X\n- **Status:** `Nope`.\n")
            self.assertEqual(lips.main(["--root", str(root), "--check"]), 2)


if __name__ == "__main__":
    unittest.main()
