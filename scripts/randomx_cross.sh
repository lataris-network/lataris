#!/usr/bin/env bash
# The independent check of RandomX-LTR: go-randomx, a Go implementation that shares no code with the vendored C++
# (crates/ltr-randomx), computes the same answers twice, once with hardware floating point (and its JIT where it has
# one) and once with `purego` (software floating point and AES), and both must equal the files the Rust side checks.
#
#   scripts/randomx_cross.sh                    check testdata/randomx/vectors.json and testdata/consensus/pow_oracle.json
#   scripts/randomx_cross.sh --write-oracle     recompute pow_oracle.json's hashes from its seeds and headers (the file
#                                               the Python rules check reads; only this script writes its hashes)
#
# go-randomx is pinned by version (go.mod), by its module tree hash (go.sum), and here by its commit and the SHA-256
# of its module zip; the script refuses to build if any differs. Needs Go 1.26 or later and the network the first time
# (the modules are cached under target/randomx-cross).
set -euo pipefail
# sha256sum on Linux, shasum on macOS.
sha256_check() { if command -v sha256sum >/dev/null 2>&1; then sha256sum -c -; else shasum -a 256 -c -; fi; }
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

GO_RANDOMX="git.gammaspectra.live/P2Pool/go-randomx/v5"
GO_RANDOMX_VERSION="v5.0.1"
GO_RANDOMX_COMMIT="7c1e2106fc15f20de343fca03efd497d48d1f842"
GO_RANDOMX_ZIP_SHA256="97d7e0893a2fd1ce71f7d3b35f6a6165141c918b45efeeec09d9c1c3121e1456"

WORK="$ROOT/target/randomx-cross"
mkdir -p "$WORK"
export GOPATH="$WORK/gopath" GOFLAGS="-modcacherw -mod=readonly" GOTOOLCHAIN=local GOWORK=off
export GOCACHE="$WORK/gocache"

info="$(cd scripts/randomx_cross && go mod download -json "$GO_RANDOMX@$GO_RANDOMX_VERSION")"
commit="$(python3 -I -c 'import json,sys; print(json.load(sys.stdin)["Origin"]["Hash"])' <<<"$info")"
zip="$(python3 -I -c 'import json,sys; print(json.load(sys.stdin)["Zip"])' <<<"$info")"
[ "$commit" = "$GO_RANDOMX_COMMIT" ] || { echo "randomx_cross.sh: go-randomx is at commit $commit, not $GO_RANDOMX_COMMIT" >&2; exit 1; }
echo "$GO_RANDOMX_ZIP_SHA256  $zip" | sha256_check >/dev/null || {
  echo "randomx_cross.sh: the go-randomx module zip's SHA-256 is not $GO_RANDOMX_ZIP_SHA256" >&2
  exit 1
}

(cd scripts/randomx_cross && go build -trimpath -o "$WORK/randomx-cross" . && go build -trimpath -tags purego -o "$WORK/randomx-cross-purego" .)

compare() { # <what> <file> <command>
  local what="$1" file="$2" cmd="$3"
  for bin in randomx-cross randomx-cross-purego; do
    "$WORK/$bin" "$cmd" "$file" >"$WORK/$bin.$cmd.json"
    python3 -I - "$file" "$WORK/$bin.$cmd.json" "$cmd" "$bin" <<'EOF'
import json, sys
want, got, cmd, binary = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3], sys.argv[4]
key = "vectors" if cmd == "vectors" else "entries"
a, b = want[key], got[key]
if len(a) != len(b):
    sys.exit(f"randomx_cross.sh: {binary}: {len(b)} answers for {len(a)} entries")
bad = [x.get("name", x.get("header", "")[:16]) for x, y in zip(a, b) if x["hash"] != y["hash"]]
if bad:
    sys.exit(f"randomx_cross.sh: {binary} disagrees with {sys.argv[1]} on: {', '.join(bad)}")
print(f"{binary}: {len(a)} {key} agree")
EOF
  done
  echo "randomx_cross.sh: $what: go-randomx (hardware and purego) = the file"
}

if [ "${1:-}" = "--write-oracle" ]; then
  out="testdata/consensus/pow_oracle.json"
  "$WORK/randomx-cross" oracle "$out" >"$WORK/oracle.hw.json"
  "$WORK/randomx-cross-purego" oracle "$out" >"$WORK/oracle.pure.json"
  cmp -s "$WORK/oracle.hw.json" "$WORK/oracle.pure.json" || { echo "randomx_cross.sh: the two Go builds disagree" >&2; exit 1; }
  python3 -I - "$out" "$WORK/oracle.hw.json" <<'EOF'
import json, sys
doc = json.load(open(sys.argv[1]))
doc["entries"] = json.load(open(sys.argv[2]))["entries"]
open(sys.argv[1], "w").write(json.dumps(doc, indent=2) + "\n")
EOF
  echo "randomx_cross.sh: wrote $out"
  exit 0
fi

compare "Lataris vectors" testdata/randomx/vectors.json vectors
if [ -f testdata/consensus/pow_oracle.json ]; then
  compare "consensus oracle" testdata/consensus/pow_oracle.json oracle
fi
