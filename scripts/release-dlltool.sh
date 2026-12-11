#!/usr/bin/env bash
# The dlltool rustc runs for the Windows release (-C dlltool=…, scripts/release-env.sh): MinGW-w64's
# x86_64-w64-mingw32-dlltool, with each import library named after the crate that needs it instead of
# after a random directory.
#
# A crate that links a DLL with `kind = "raw-dylib"` (windows-sys and windows through windows-link,
# getrandom) gets its import library from rustc when its rlib is written: rustc makes a directory with a
# random name beside the rlib, DIR = …/build/<package>/<unit hash>/out/rustcXXXXXX, and runs there
#   dlltool -d DIR/LIB_imports.def -D LIB -l DIR/LIB_imports.lib -m i386:x86-64 -f --64 --no-leading-underscore --temp-prefix LIB
# dlltool names the library's symbols after its -l argument (_head_<path> and <path>_iname, every
# character of the path that is not a letter or a digit made '_'), and the linker copies them into the
# program's symbol table: the program held the build directory and the random name. The names must stay
# distinct between the import libraries of one program (two libraries with one name share one head and
# one tail, and their import table comes out right only by chance), so this names the library
# <package>-<unit hash>-LIB_imports.lib: cargo's directory for that one unit of that package, the same on
# every machine. Any other call (another layout of cargo's build directory, rustc run by hand) runs
# dlltool unchanged. rustc takes any output on stderr as a failure, so this prints nothing of its own.
set -euo pipefail

dlltool=x86_64-w64-mingw32-dlltool
args=("$@")
out=""
for ((i = 0; i + 1 < ${#args[@]}; i++)); do
  if [ "${args[i]}" = -l ]; then
    out="${args[i + 1]}"
    at=$((i + 1))
  fi
done

# rustc runs dlltool in DIR (the -l file's directory); DIR's parent is the unit's out/ directory.
if [ -n "$out" ] && [ "$(dirname "$out")" -ef . ] &&
  [[ "$(dirname "$(dirname "$out")")" =~ /build/([A-Za-z0-9_-]+)/([0-9a-f]{16})/out$ ]]; then
  name="${BASH_REMATCH[1]}-${BASH_REMATCH[2]}-$(basename "$out")"
  args[at]="$name"
  "$dlltool" "${args[@]}"
  mv -f -- "$name" "$out"
else
  exec "$dlltool" "$@"
fi
