"""The LIP index (docs/lips/index.json): every LIP file's header, as JSON, for the website's
/upgrades/<number> pages and its LIP list.

  python3 -I scripts/lips_index.py            write docs/lips/index.json
  python3 -I scripts/lips_index.py --check    exit 1 if the index does not match the files

The header is the bullet list under a LIP's title (docs/LIP.md, "A LIP contains"):
`- **Number:** …`, `- **Title:** …`, `- **Status:** `Draft`. …`, `- **Type:** …`, `- **Created:** …`,
each continued on lines indented by two spaces or more; apps/website/src/lips.ts reads the same
fields. The status word must be one of docs/LIP.md's "## Status" section. An optional
`- **Activation:** …` field and the "## Deployment" section are carried over as written. Nothing
is added that the files do not say: no LIP is Final yet, so `final` is empty and `note` says so.
The index has no timestamp, so the same files always give the same bytes.

docs/lips/index.json (schema 1):
  schema      1; a change that removes or renames a field raises it
  sources     the files it was read from
  statuses    docs/LIP.md's status words, in its order
  counts      LIPs per status word (every word present, 0 included)
  final       numbers of the Final LIPs, ascending: the only ones with an /upgrades/<number> page
  note        a sentence while `final` is empty, else null
  lips[]      one per docs/lips/*.md, by path:
    path          repository path
    number        integer (`LIP-7` or `7` in the Number field), or null
    number_note   the Number field's text when it is not a number (for example "none yet (...)"), else null
    title         the Title field, or the first heading without "LIP draft: "
    status        the status word, one of `statuses`
    status_note   the rest of the Status field, or null
    type          the Type field, or null
    created       the YYYY-MM-DD the Created field starts with, or null
    created_note  the rest of the Created field (outer parentheses removed), or null
    activation    the Activation field, or null (no LIP has one yet)
    deployment    the "## Deployment" section as plain text, or null
Text fields have Markdown's ` and * removed and whitespace collapsed, as apps/website/src/lips.ts does.
"""
import argparse
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCHEMA = 1
INDEX = "docs/lips/index.json"


class LipError(Exception):
    """A LIP file or docs/LIP.md that the index cannot describe honestly."""


def plain(text):
    """Markdown's code and emphasis marks removed, whitespace collapsed (as lips.ts does)."""
    return re.sub(r"\s+", " ", re.sub(r"[`*]", "", text)).strip()


def field(md, name):
    """The raw text of header field `name`, with its continuation lines, or None."""
    lines = md.split("\n")
    prefix = f"- **{name}:**"
    for i, line in enumerate(lines):
        if line.startswith(prefix):
            parts = [line[len(prefix):]]
            for more in lines[i + 1:]:
                if not re.match(r"^\s{2,}\S", more):
                    break
                parts.append(more)
            return re.sub(r"\s+", " ", " ".join(parts)).strip()
    return None


def section(md, heading):
    """The text of the `## heading` section up to the next `## `, or None."""
    m = re.search(rf"^## {re.escape(heading)}[ \t]*\n(.*?)(?=^## |\Z)", md, re.M | re.S)
    return m.group(1).strip() if m else None


def statuses(lip_md):
    """The status words docs/LIP.md defines: the words in backticks of its "## Status" section."""
    text = section(lip_md, "Status")
    if text is None:
        raise LipError("docs/LIP.md has no '## Status' section")
    words = []
    for w in re.findall(r"`([A-Za-z]+)`", text):
        if w not in words:
            words.append(w)
    if "Final" not in words:
        raise LipError("docs/LIP.md's status section does not define Final")
    return words


def parse_number(text):
    """`LIP-7` or `7` as 7; anything else (for example "none yet (…)") as None."""
    m = re.fullmatch(r"(?:LIP-)?(\d+)", plain(text or ""))
    return int(m.group(1)) if m else None


def parse(path, md, vocabulary):
    """One LIP's index entry."""
    status_raw = field(md, "Status")
    if status_raw is None:
        raise LipError(f"{path}: no '- **Status:**' header field")
    m = re.match(r"`([A-Za-z]+)`\.?", status_raw)
    if not m:
        raise LipError(f"{path}: the status field does not start with a word in backticks")
    status = m.group(1)
    if status not in vocabulary:
        raise LipError(f"{path}: status {status!r} is not one of docs/LIP.md's: {', '.join(vocabulary)}")
    heading = re.search(r"^# (.*)$", md, re.M)
    title = field(md, "Title") or re.sub(r"^LIP draft:\s*", "", heading.group(1) if heading else "", flags=re.I)
    if not plain(title):
        raise LipError(f"{path}: no title")
    number_raw = field(md, "Number")
    created_raw = plain(field(md, "Created") or "")
    created = re.match(r"(\d{4}-\d{2}-\d{2})\b\s*(.*)$", created_raw)
    activation = field(md, "Activation")
    deployment = section(md, "Deployment")
    return {
        "path": path,
        "number": parse_number(number_raw),
        "number_note": plain(number_raw) if number_raw is not None and parse_number(number_raw) is None else None,
        "title": plain(title),
        "status": status,
        "status_note": plain(status_raw[m.end():]) or None,
        "type": plain(field(md, "Type") or "") or None,
        "created": created.group(1) if created else None,
        "created_note": (re.sub(r"^\((.*)\)$", r"\1", created.group(2)) or None) if created else (created_raw or None),
        "activation": plain(activation) if activation else None,
        "deployment": plain(deployment) if deployment else None,
    }


def build(root):
    """The index of the LIPs under `root`."""
    vocabulary = statuses((root / "docs/LIP.md").read_text(encoding="utf-8"))
    lips = []
    for f in sorted((root / "docs/lips").glob("*.md")):
        rel = f.relative_to(root).as_posix()
        lips.append(parse(rel, f.read_text(encoding="utf-8"), vocabulary))
    numbers = [lip["number"] for lip in lips if lip["number"] is not None]
    dupes = sorted({n for n in numbers if numbers.count(n) > 1})
    if dupes:
        raise LipError(f"LIP numbers used twice: {dupes}")
    final = [lip for lip in lips if lip["status"] == "Final"]
    for lip in final:
        if lip["number"] is None:
            raise LipError(f"{lip['path']}: Final without a number (its page is /upgrades/<number>)")
    return {
        "schema": SCHEMA,
        "sources": ["docs/LIP.md", "docs/lips/*.md"],
        "statuses": vocabulary,
        "counts": {s: sum(1 for lip in lips if lip["status"] == s) for s in vocabulary},
        "final": sorted(lip["number"] for lip in final),
        "note": None if final else "No LIP is Final yet, so there is no /upgrades/<number> page.",
        "lips": lips,
    }


def render(index):
    return json.dumps(index, indent=2, ensure_ascii=False) + "\n"


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--check", action="store_true", help="exit 1 if docs/lips/index.json is not current")
    ap.add_argument("--root", type=pathlib.Path, default=ROOT, help=argparse.SUPPRESS)
    args = ap.parse_args(argv)
    try:
        text = render(build(args.root))
    except LipError as e:
        print(f"lips_index: {e}", file=sys.stderr)
        return 2
    out = args.root / INDEX
    if args.check:
        if not out.is_file() or out.read_text(encoding="utf-8") != text:
            print(f"lips_index: {INDEX} does not match docs/lips/*.md; run scripts/lips_index.py", file=sys.stderr)
            return 1
        return 0
    out.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
