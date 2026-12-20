#!/usr/bin/env bash
# lataris-restore: put a snapshot back (contrib/deploy/README.md, "Restoring"). Installed as
# /usr/local/sbin/lataris-restore by provision.sh.
#
#   lataris-restore ARCHIVE.tar.zst
#   lataris-restore --check ARCHIVE.tar.zst     only check the archive (no root needed); prints its directory
#
# ARCHIVE is a snapshot from lataris-snapshot, already decrypted on the operator's machine
# (age -d -i key.txt X.tar.zst.age > X.tar.zst: the private key never comes to the server) and copied
# here. It holds one state directory (lataris-faucet, lataris-pool or lataris), or the node's identity keys
# (lataris-identity/<network>/p2pidentity.key, 32 bytes each: see below). Every entry is checked
# before anything is unpacked, as GNU tar (which unpacks it) lists it: each must be a plain file or a
# directory inside that one directory (no absolute path, no "..", no link, device or pipe). The archive is unpacked once into a staging directory
# under /var/lib (files owned by root, never by the archive's owners), the services using the state are
# stopped, the current directory is kept as <dir>.before-restore-<time>, the staged copy takes its place
# with its owner set again, and the services start.
#
# An identity archive replaces only the keys it holds: /var/lib/lataris/<network>/p2pidentity.key, owned by
# the node's user, mode 0600, the key it replaces kept as p2pidentity.key.before-restore-<time>, the node
# stopped meanwhile (it reads its key at start). A node whose key comes back proves the identity the light
# clients pin again (docs/INCIDENT_RESPONSE.md).
set -euo pipefail
die() { echo "lataris-restore: $*" >&2; exit 1; }

# place_key NODE_DIR NETWORK KEY UID GID STAMP: put the 32-byte KEY at NODE_DIR/NETWORK/p2pidentity.key, owned by
# UID:GID, mode 0600, a different key there kept as p2pidentity.key.before-restore-STAMP. NODE_DIR belongs to the
# node's user, who could have put links in it: every step goes through descriptors opened without following a link
# (O_NOFOLLOW, each name relative to its directory's descriptor), so a link at NODE_DIR, at NETWORK or at the key is
# refused and nothing outside NODE_DIR is written; a NETWORK folder that exists is used as it is. An existing key is
# opened without blocking and checked by fstat (a FIFO or anything but a plain file is refused); the same key is
# given its owner and mode 0600 through its descriptor; a failure after the temporary file was made removes it.
place_key() {
  python3 -I - "$@" <<'PY'
import os, stat, sys
node_dir, net, key, uid, gid, stamp = sys.argv[1:7]
uid, gid = int(uid), int(gid)
NAME, TMP = "p2pidentity.key", ".p2pidentity.restore"
where = "%s/%s/%s" % (node_dir, net, NAME)
data = open(key, "rb").read()
if len(data) != 32:
    sys.exit("lataris-restore: %s is not 32 bytes: nothing was changed" % key)
DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
try:
    top = os.open(node_dir, DIR)
except OSError as e:
    sys.exit("lataris-restore: %s is a link or not a directory (%s): nothing was changed" % (node_dir, e.strerror))
try:
    try:
        d = os.open(net, DIR, dir_fd=top)
    except FileNotFoundError:
        os.mkdir(net, 0o700, dir_fd=top)
        d = os.open(net, DIR, dir_fd=top)
        os.fchown(d, uid, gid)
        os.fchmod(d, 0o700)
    except OSError as e:
        sys.exit("lataris-restore: %s/%s is a link or not a directory (%s): nothing was changed" % (node_dir, net, e.strerror))
    try:
        try:
            st = os.stat(NAME, dir_fd=d, follow_symlinks=False)
        except FileNotFoundError:
            st = None
        if st is not None:
            if not stat.S_ISREG(st.st_mode):
                sys.exit("lataris-restore: %s is a link or not a plain file: nothing was changed" % where)
            try:
                old = os.open(NAME, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=d)
            except OSError as e:
                sys.exit("lataris-restore: %s could not be opened as a plain file (%s): nothing was changed" % (where, e.strerror))
            try:
                if not stat.S_ISREG(os.fstat(old).st_mode):
                    sys.exit("lataris-restore: %s is not a plain file: nothing was changed" % where)
                if os.read(old, 33) == data:
                    os.fchown(old, uid, gid)
                    os.fchmod(old, 0o600)
                    print("lataris-restore: %s is already this key (owner and mode 0600 set)" % where)
                    sys.exit(0)
            finally:
                os.close(old)
        try:
            os.unlink(TMP, dir_fd=d)
        except FileNotFoundError:
            pass
        fd = os.open(TMP, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=d)
        placed = False
        try:
            try:
                view = memoryview(data)
                while view:
                    view = view[os.write(fd, view):]
                os.fchown(fd, uid, gid)
                os.fchmod(fd, 0o600)
                os.fsync(fd)
            finally:
                os.close(fd)
            if st is not None:
                os.rename(NAME, NAME + ".before-restore-" + stamp, src_dir_fd=d, dst_dir_fd=d)
                print("lataris-restore: the current %s is now %s.before-restore-%s" % (where, where, stamp))
            os.rename(TMP, NAME, src_dir_fd=d, dst_dir_fd=d)
            placed = True
            os.fsync(d)
            print("lataris-restore: restored %s" % where)
        except OSError as e:
            sys.exit("lataris-restore: %s was not restored (%s)" % (where, e.strerror))
        finally:
            if not placed:
                try:
                    os.unlink(TMP, dir_fd=d)
                except FileNotFoundError:
                    pass
    finally:
        os.close(d)
finally:
    os.close(top)
PY
}

check_only=0
if [ "${1:-}" = --check ]; then check_only=1; shift; fi
[ $# -eq 1 ] || { echo "usage: lataris-restore [--check] ARCHIVE.tar.zst" >&2; exit 2; }
archive="$1"
[ -f "$archive" ] || die "no file $archive"

# tar_top TARFILE LIST: the one state directory every entry of TARFILE lies in, printed; exit 1 (with the
# reason) when an entry is outside it, absolute, climbs with "..", or is not a plain file or directory.
# The entries are listed by GNU tar itself, the program that unpacks them, with names exactly as stored
# (--absolute-names) and C-quoted, so no other reader's idea of the archive is trusted: an archive that
# GNU tar reads with any complaint (a damaged block it would skip, a lone zero block) is refused too.
tar_top() {
  if ! LC_ALL=C tar --list --verbose --numeric-owner --quoting-style=c --absolute-names -f "$1" > "$2" 2> "$2.err" \
     || [ -s "$2.err" ]; then
    echo "not an archive GNU tar reads without complaint: $(head -c 300 "$2.err")" >&2
    return 1
  fi
  python3 -I - "$2" <<'PY'
import re, sys
TOPS = ("lataris-faucet", "lataris-pool", "lataris", "lataris-identity")
# An identity archive: the keys alone, 32 bytes each, under a network's folder.
IDENTITY_DIR = re.compile(r"^lataris-identity(/[a-z]+)?$")
IDENTITY_KEY = re.compile(r"^lataris-identity/[a-z]+/p2pidentity\.key$")
# GNU tar's verbose listing: mode (its first letter the type), owner, size, date, time, "name", and for a
# link `-> "target"` or `link to "target"`.
LINE = re.compile(r'^(?P<type>\S)\S*\s+\S+\s+(?P<size>\S+)\s+\S+\s+\S+\s+"(?P<name>(?:[^"\\]|\\.)*)"(?P<rest>.*)$')
def unquote(s):
    return s.encode("ascii", "backslashreplace").decode("unicode_escape").encode("latin-1").decode("utf-8", "surrogateescape")
top = None
for raw in open(sys.argv[1], encoding="ascii", errors="replace").read().split("\n"):
    if raw == "":
        continue
    m = LINE.match(raw)
    if m is None:
        sys.exit("an entry GNU tar lists as %r, not understood" % raw)
    name, kind = unquote(m.group("name")), m.group("type")
    if not name or name.startswith("/") or "\\" in name:
        sys.exit("entry %r: an absolute or odd path" % name)
    parts = [p for p in name.split("/") if p not in ("", ".")]
    if not parts or ".." in parts:
        sys.exit("entry %r: climbs out with '..'" % name)
    if top is None:
        if parts[0] not in TOPS:
            sys.exit("holds %s, not a Lataris state directory" % parts[0])
        top = parts[0]
    elif parts[0] != top:
        sys.exit("entry %r: outside %s (an archive holds one state directory)" % (name, top))
    if kind not in ("-", "d") or m.group("rest").strip():
        sys.exit("entry %r: not a plain file or directory (a link, device or pipe)" % name)
    if top == "lataris-identity":
        path = "/".join(parts)
        if kind == "d" and not IDENTITY_DIR.match(path):
            sys.exit("entry %r: an identity archive holds a network's folder and its key only" % name)
        if kind == "-" and (not IDENTITY_KEY.match(path) or m.group("size") != "32"):
            sys.exit("entry %r: not a node identity key (<network>/p2pidentity.key, 32 bytes)" % name)
if top is None:
    sys.exit("the archive is empty")
print(top)
PY
}

if [ "$check_only" = 1 ]; then
  tmp="$(mktemp)"
  trap 'rm -f "$tmp" "$tmp.list" "$tmp.list.err"' EXIT
  zstd -q -dc "$archive" > "$tmp" || die "$archive is not a zstd archive"
  top="$(tar_top "$tmp" "$tmp.list")" || die "$archive refused"
  echo "$top"
  exit 0
fi

[ "$(id -u)" = 0 ] || die "run as root"
# Unpacked once, into a directory only root can enter on the same file system as the state directories,
# and checked there: what is checked is what is unpacked.
stage="$(mktemp -d /var/lib/.lataris-restore.XXXXXX)"
# The services stopped for the restore (was) are started again however the script ends: done, failed or
# interrupted (INT and TERM end it, and the EXIT trap runs).
was=()
restarted=0
restart_services() {
  if [ "$restarted" = 0 ] && [ ${#was[@]} -gt 0 ]; then
    restarted=1
    systemctl start "${was[@]}" || echo "lataris-restore: could not start ${was[*]} again: start them by hand" >&2
  fi
  rm -rf "$stage"
}
trap 'restart_services' EXIT
trap 'exit 1' INT TERM
chmod 0700 "$stage"
zstd -q -dc "$archive" > "$stage/archive.tar" || die "$archive is not a zstd archive"
top="$(tar_top "$stage/archive.tar" "$stage/list")" || die "$archive refused: nothing was changed"
if [ "$top" = lataris-identity ]; then
  node_dir=/var/lib/lataris
  [ ! -L "$node_dir" ] || die "$node_dir is a link: nothing was changed"
  [ -d "$node_dir" ] || die "no $node_dir: the node does not run on this machine; nothing was changed"
  uid="$(stat -c %u "$node_dir")"
  gid="$(stat -c %g "$node_dir")"
  mkdir "$stage/x"
  LC_ALL=C tar -C "$stage/x" --no-same-owner --numeric-owner --no-overwrite-dir -xf "$stage/archive.tar"
  [ -z "$(find "$stage/x" -mindepth 1 ! -type f ! -type d -print -quit)" ] || die "$archive unpacked something other than files and directories"
  keys=()
  for key in "$stage/x/lataris-identity"/*/p2pidentity.key; do
    [ -f "$key" ] || continue
    [ "$(stat -c %s "$key")" = 32 ] || die "$key is not 32 bytes: nothing was changed"
    net="$(basename "$(dirname "$key")")"
    # Checked again, without following links, as each key is put in place (place_key).
    [ ! -L "$node_dir/$net" ] && [ ! -L "$node_dir/$net/p2pidentity.key" ] || die "$node_dir/$net or its key is a link: nothing was changed"
    keys+=("$key")
  done
  [ ${#keys[@]} -gt 0 ] || die "$archive holds no identity key: nothing was changed"
  units=(lataris-explorer.service lataris-faucet.service lataris-miner.service lataris-walletd.service lataris-pool.service lataris-node.service)
  for u in "${units[@]}"; do systemctl is-active --quiet "$u" && was+=("$u"); done
  [ ${#was[@]} -eq 0 ] || systemctl stop "${was[@]}"
  stamp="$(date -u +%Y%m%dT%H%M%SZ)"
  failed=0
  for key in "${keys[@]}"; do
    net="$(basename "$(dirname "$key")")"
    place_key "$node_dir" "$net" "$key" "$uid" "$gid" "$stamp" || failed=1
  done
  # The services start again either way; a key that was refused was left as it was.
  restart_services
  [ "$failed" = 0 ] || die "a key was not restored (above)"
  exit 0
fi
case "$top" in
  lataris-faucet) owner=lataris-faucet; units=(lataris-faucet.service lataris-miner.service lataris-walletd.service) ;;
  lataris-pool) owner=lataris-pool; units=(lataris-pool.service) ;;
  lataris) owner=lataris; units=(lataris-explorer.service lataris-faucet.service lataris-miner.service lataris-walletd.service lataris-pool.service lataris-node.service) ;;
  *) die "$archive holds $top, not a Lataris state directory" ;;
esac
mkdir "$stage/x"
# The same GNU tar, into the empty staging directory: files owned by root, an existing directory's own
# metadata kept, and any complaint fatal (set -e).
LC_ALL=C tar -C "$stage/x" --no-same-owner --numeric-owner --no-overwrite-dir -xf "$stage/archive.tar"
rm -f "$stage/archive.tar" "$stage/list" "$stage/list.err"
# What was unpacked, checked again: the one directory, and nothing in it but files and directories.
[ "$(find "$stage/x" -mindepth 1 -maxdepth 1 -printf '%f\n')" = "$top" ] || die "$archive did not unpack to $top alone"
[ -d "$stage/x/$top" ] && [ ! -L "$stage/x/$top" ] || die "$archive did not unpack to $top"
[ -z "$(find "$stage/x" -mindepth 1 ! -type f ! -type d -print -quit)" ] || die "$archive unpacked something other than files and directories"
chown -R "$owner:$owner" "$stage/x/$top"
chmod 0700 "$stage/x/$top"

dir="/var/lib/$top"
for u in "${units[@]}"; do systemctl is-active --quiet "$u" && was+=("$u"); done
[ ${#was[@]} -eq 0 ] || systemctl stop "${was[@]}"
if [ -e "$dir" ]; then
  keep="$dir.before-restore-$(date -u +%Y%m%dT%H%M%SZ)"
  mv "$dir" "$keep"
  echo "lataris-restore: the current $dir is now $keep"
fi
mv "$stage/x/$top" "$dir"
echo "lataris-restore: restored $dir from $archive"
restart_services
