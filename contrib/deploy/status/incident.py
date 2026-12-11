#!/usr/bin/env python3
"""Incident notes for the status page (docs/STATUS.md, "Incident notes").

The operator keeps notes in one JSON file, incidents.json, next to status.json; Caddy serves it
at https://status.<domain>/incidents.json (readable by the website's origin) and the website's
/status page draws it above the live status. The probe never touches it. Standard library only.

  lataris-incident check [FILE]                      validate the file (exit 1 and the reason if it is not valid)
  lataris-incident add --title T [--body B] [--affects NAME]... [--state S]   a new note, printed with its id
  lataris-incident update ID [--body B] [--state S] [--title T]               change a note
  lataris-incident resolve ID [--body B]                                       close a note
  lataris-incident remove ID                                                   delete a note
  lataris-incident list

FILE defaults to /var/lib/lataris-status/public/incidents.json (--file moves it). A change is written
to a temporary file, checked and renamed into place, so a reader never sees half of it, and an
invalid note is refused before anything is written. The directory belongs to lataris-status and root
runs the tool: a symbolic link in place of the file is refused, and the temporary file is set readable
by its descriptor, never by its name. The text is plain: no markup is drawn, and no
URL, address or credential should be in it (the file is public).
"""
import argparse
import errno
import json
import os
import re
import stat
import sys
import tempfile
import time

SCHEMA = 1
STATES = ("investigating", "identified", "monitoring", "resolved")
DEFAULT_FILE = "/var/lib/lataris-status/public/incidents.json"
MAX_NOTES = 50
MAX_TITLE = 120
MAX_BODY = 2000
ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,63}$")


def fail(msg):
    print(f"lataris-incident: {msg}", file=sys.stderr)
    sys.exit(1)


def validate(doc):
    """Raise ValueError naming the first thing wrong with `doc`."""
    if not isinstance(doc, dict) or doc.get("schema") != SCHEMA:
        raise ValueError(f"not a schema {SCHEMA} incidents file")
    if not isinstance(doc.get("updated_at"), int) or isinstance(doc.get("updated_at"), bool):
        raise ValueError("updated_at must be Unix seconds")
    notes = doc.get("notes")
    if not isinstance(notes, list) or len(notes) > MAX_NOTES:
        raise ValueError(f"notes must be a list of at most {MAX_NOTES}")
    seen = set()
    for n in notes:
        if not isinstance(n, dict):
            raise ValueError("a note must be an object")
        nid = n.get("id")
        if not isinstance(nid, str) or not ID_RE.match(nid) or nid in seen:
            raise ValueError(f"note id {nid!r}: lower-case letters, digits and '-', and unique")
        seen.add(nid)
        for key, limit in (("title", MAX_TITLE), ("body", MAX_BODY)):
            v = n.get(key)
            if not isinstance(v, str) or (key == "title" and not v.strip()) or len(v) > limit:
                raise ValueError(f"note {nid}: {key} must be text of at most {limit} characters" + (", not empty" if key == "title" else ""))
            if re.search(r"https?://|[\x00-\x08\x0b-\x1f]", v):
                raise ValueError(f"note {nid}: {key} holds a link or a control character")
        if n.get("state") not in STATES:
            raise ValueError(f"note {nid}: state is one of {', '.join(STATES)}")
        for key in ("started", "updated"):
            if not isinstance(n.get(key), int) or isinstance(n.get(key), bool):
                raise ValueError(f"note {nid}: {key} must be Unix seconds")
        resolved = n.get("resolved")
        if n["state"] == "resolved":
            if not isinstance(resolved, int) or isinstance(resolved, bool):
                raise ValueError(f"note {nid}: a resolved note needs resolved (Unix seconds)")
        elif resolved is not None:
            raise ValueError(f"note {nid}: resolved is set on a note that is not resolved")
        aff = n.get("affects")
        if not isinstance(aff, list) or not all(isinstance(a, str) and 0 < len(a) <= 60 for a in aff):
            raise ValueError(f"note {nid}: affects must be a list of service names")
    return doc


def read_json(path):
    """The JSON in `path`, a regular file and never a symbolic link: root runs this tool in a directory
    another user owns, who could otherwise point the file anywhere."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except OSError as e:
        if e.errno == errno.ELOOP:
            raise ValueError("it is a symbolic link, which is refused") from None
        raise
    with os.fdopen(fd, encoding="utf-8") as f:
        if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
            raise ValueError("it is not a regular file")
        return json.load(f)


def load(path):
    try:
        return validate(read_json(path))
    except FileNotFoundError:
        return {"schema": SCHEMA, "updated_at": int(time.time()), "notes": []}
    except (OSError, ValueError) as e:
        fail(f"{path}: {e}")


def save(path, doc):
    doc["updated_at"] = int(time.time())
    try:
        validate(doc)
    except ValueError as e:
        fail(str(e))
    d = os.path.dirname(os.path.abspath(path))
    fd, tmp = tempfile.mkstemp(dir=d, prefix=".incidents.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(doc, f, indent=2, ensure_ascii=False)
            f.write("\n")
            f.flush()
            # By the descriptor: a name in a directory another user owns may by now be a link.
            os.fchmod(f.fileno(), 0o644)
            mine = os.fstat(f.fileno())
            now = os.lstat(tmp)
            if (now.st_dev, now.st_ino) != (mine.st_dev, mine.st_ino):
                raise OSError(f"{tmp} was replaced while it was written: nothing is published")
        os.replace(tmp, path)
    except OSError as e:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        fail(f"{path}: {e}")


def slug(title, now):
    base = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")[:40] or "note"
    return time.strftime("%Y-%m-%d", time.gmtime(now)) + "-" + base


def main(argv=None):
    p = argparse.ArgumentParser(prog="lataris-incident", description=__doc__.split("\n\n")[0])
    p.add_argument("--file", default=DEFAULT_FILE)
    sub = p.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("check")
    c.add_argument("path", nargs="?")
    a = sub.add_parser("add")
    a.add_argument("--title", required=True)
    a.add_argument("--body", default="")
    a.add_argument("--affects", action="append", default=[])
    a.add_argument("--state", choices=STATES, default="investigating")
    u = sub.add_parser("update")
    u.add_argument("id")
    u.add_argument("--title")
    u.add_argument("--body")
    u.add_argument("--state", choices=STATES)
    r = sub.add_parser("resolve")
    r.add_argument("id")
    r.add_argument("--body")
    rm = sub.add_parser("remove")
    rm.add_argument("id")
    sub.add_parser("list")
    args = p.parse_args(argv)
    path = args.file

    if args.cmd == "check":
        target = args.path or path
        try:
            validate(read_json(target))
        except (OSError, ValueError) as e:
            fail(f"{target}: {e}")
        print(f"{target}: valid")
        return 0
    doc = load(path)
    notes = doc["notes"]
    now = int(time.time())
    if args.cmd == "list":
        for n in notes:
            print(f"{n['id']}  {n['state']:<13} {n['title']}")
        return 0
    if args.cmd == "add":
        nid = slug(args.title, now)
        while any(n["id"] == nid for n in notes):
            nid += "-2"
        notes.insert(0, {"id": nid, "title": args.title, "body": args.body, "state": args.state,
                         "started": now, "updated": now, "resolved": None, "affects": args.affects})
        save(path, doc)
        print(nid)
        return 0
    note = next((n for n in notes if n["id"] == args.id), None)
    if note is None:
        fail(f"no note {args.id}")
    if args.cmd == "remove":
        notes.remove(note)
    elif args.cmd == "resolve":
        note["state"], note["resolved"], note["updated"] = "resolved", now, now
        if args.body is not None:
            note["body"] = args.body
    else:
        if args.title is not None:
            note["title"] = args.title
        if args.body is not None:
            note["body"] = args.body
        if args.state is not None:
            note["state"] = args.state
            note["resolved"] = now if args.state == "resolved" else None
        note["updated"] = now
    save(path, doc)
    return 0


if __name__ == "__main__":
    sys.exit(main())
