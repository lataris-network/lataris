#!/usr/bin/env bash
# The whole release, built twice in the pinned image and compared byte for byte (docs/TESTING.md, "The
# whole release in the pinned image"). scripts/repro_containers.sh --pinned compares the six binaries only;
# this compares every file `scripts/release.sh --in-image` writes: the program tarball, the website, the
# point of sale, the Windows program zip, the .deb, the AppImage, the Windows installer, the SBOM,
# latest.json and SHA256SUMS.
#
#   scripts/repro_release.sh [COMMIT]          (default HEAD; uncommitted changes are not built)
#   REPRO_DIR=target/repro-release             the two builds' work and dist directories, and report.txt
#   RELEASE_JOBS, RELEASE_MEMORY, RELEASE_CACHE   as for scripts/release.sh
#
# The two builds are separate runs of release.sh --in-image, each from an empty work directory: they differ
# in their work directories on this machine, in where that directory is mounted in the container (/work,
# then /build/second/w, so every source and build path differs) and in host name. They share
# RELEASE_CACHE, which holds downloaded crates and npm packages only (checked against Cargo.lock and
# pnpm-lock.yaml), never build output. For each file that differs the report lists, where it can, which
# members differ (inside a tar.gz or a zip, a .deb's data archive, an AppImage's squashfs image, or the
# Windows installer, which 7-Zip unpacks when it is installed on this machine).
#
# Exit status: 0 if every file is identical, 1 if any differs, 2 if a build fails. Each build takes the
# machine-wide lock step by step (scripts/heavy.sh): do not run this under heavy.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
[ $# -le 1 ] || { echo "usage: scripts/repro_release.sh [COMMIT]" >&2; exit 2; }
rev="$(git rev-parse "${1:-HEAD}^{commit}")"
work="${REPRO_DIR:-$ROOT/target/repro-release}"
report="$work/report.txt"
rm -rf "$work"
mkdir -p "$work"
{
  echo "repro_release.sh: commit $rev"
  echo "started: $(date -u +%FT%TZ)"
} >"$report"

cdirs=(/work /build/second/w)
hosts=(lataris-release-1 lataris-release-2)
for side in 1 2; do
  i=$((side - 1))
  echo "==> release $side of ${rev:0:12} (mounted at ${cdirs[$i]}, host name ${hosts[$i]}); log: $work/side$side.log"
  if ! RELEASE_CONTAINER_DIR="${cdirs[$i]}" RELEASE_HOSTNAME="${hosts[$i]}" \
    scripts/release.sh --in-image --work "$work/work$side" --dist "$work/dist$side" "$rev" >"$work/side$side.log" 2>&1; then
    echo "repro_release.sh: release $side failed: $work/side$side.log" | tee -a "$report" >&2
    tail -30 "$work/side$side.log" >&2
    exit 2
  fi
  {
    echo
    echo "side $side: $work/work$side mounted at ${cdirs[$i]}, host name ${hosts[$i]}, finished $(date -u +%FT%TZ)"
    sed 's/^/  /' "$work/work$side/logs/image.txt"
  } >>"$report"
done

echo >>"$report"
status=0
while IFS= read -r name; do
  a="$work/dist1/$name" b="$work/dist2/$name"
  if [ ! -f "$a" ] || [ ! -f "$b" ]; then
    echo "MISSING   $name (only in $([ -f "$a" ] && echo build 1 || echo build 2))" | tee -a "$report"
    status=1
  elif cmp -s "$a" "$b"; then
    echo "same      $(sha256sum <"$a" | cut -d' ' -f1)  $name ($(stat -c %s "$a") bytes)" | tee -a "$report"
  else
    echo "DIFFERENT $(sha256sum <"$a" | cut -d' ' -f1) $(sha256sum <"$b" | cut -d' ' -f1)  $name" | tee -a "$report"
    status=1
    python3 -I - "$a" "$b" >>"$report" 2>&1 <<'EOF' || true
# Which members of two archives differ: tar.gz, zip, .deb (its data archive), AppImage (its squashfs image),
# the Windows installer (unpacked by 7-Zip).
import hashlib, io, os, shutil, struct, subprocess, sys, tarfile, tempfile

def tar_members(data):
    out = {}
    with tarfile.open(fileobj=io.BytesIO(data)) as t:
        for m in t.getmembers():
            body = t.extractfile(m).read() if m.isfile() else b""
            out[m.name] = (m.mode, m.uid, m.gid, m.mtime, m.linkname, hashlib.sha256(body).hexdigest())
    return out

def tree_members(root):
    out = {}
    for top, dirs, files in os.walk(root):
        for f in files:
            p = os.path.join(top, f)
            out[os.path.relpath(p, root)] = hashlib.sha256(open(p, "rb").read()).hexdigest()
    return out

def members(path):
    if path.endswith(".tar.gz"):
        return tar_members(open(path, "rb").read())
    if path.endswith(".zip"):
        import zipfile
        with zipfile.ZipFile(path) as z:
            return {i.filename: (i.date_time, i.external_attr, i.compress_type, hashlib.sha256(z.read(i)).hexdigest())
                    for i in z.infolist()}
    if path.endswith("-setup.exe"):
        # The NSIS installer, unpacked by 7-Zip: the files it installs, its plugins and its script.
        if not shutil.which("7z"):
            return None
        d = tempfile.mkdtemp()
        try:
            subprocess.run(["7z", "x", "-y", "-bd", "-o" + d, path], check=True, capture_output=True)
            return tree_members(d)
        finally:
            shutil.rmtree(d, ignore_errors=True)
    if path.endswith(".deb"):
        return tar_members(subprocess.run(["dpkg-deb", "--fsys-tarfile", path], check=True, capture_output=True).stdout)
    if path.endswith(".AppImage"):
        head = open(path, "rb").read(64)
        shoff, = struct.unpack_from("<Q", head, 0x28)
        size, num = struct.unpack_from("<HH", head, 0x3A)
        d = tempfile.mkdtemp()
        try:
            root = os.path.join(d, "r")
            subprocess.run(["unsquashfs", "-no-xattrs", "-d", root, "-o", str(shoff + size * num), path],
                           check=True, capture_output=True)
            out = {}
            for top, dirs, files in os.walk(root):
                for f in files + dirs:
                    p = os.path.join(top, f)
                    st = os.lstat(p)
                    body = open(p, "rb").read() if os.path.isfile(p) and not os.path.islink(p) else b""
                    link = os.readlink(p) if os.path.islink(p) else ""
                    out[os.path.relpath(p, root)] = (st.st_mode, link, hashlib.sha256(body).hexdigest())
            return out
        finally:
            shutil.rmtree(d, ignore_errors=True)
    return None

a, b = sys.argv[1:3]
ma, mb = members(a), members(b)
if ma is None:
    print("  (no member comparison for this kind of file)")
    sys.exit(0)
diff = sorted(n for n in set(ma) | set(mb) if ma.get(n) != mb.get(n))
print(f"  {len(diff)} of {len(set(ma) | set(mb))} members differ" + (":" if diff else
      " (the members are the same: the difference is in the container: order, dates, compression)"))
for n in diff[:40]:
    print(f"    {n}: {ma.get(n)} vs {mb.get(n)}")
EOF
  fi
done < <({ ls "$work/dist1"; ls "$work/dist2"; } | LC_ALL=C sort -u)
echo "finished: $(date -u +%FT%TZ)" >>"$report"
if [ "$status" = 0 ]; then
  echo "repro_release.sh: every file of the release of ${rev:0:12} is identical in two builds" | tee -a "$report"
else
  echo "repro_release.sh: the two builds DIFFER; see $report" | tee -a "$report"
fi
exit "$status"
