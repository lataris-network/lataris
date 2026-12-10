#!/usr/bin/env bash
# Install-and-run smoke test of the desktop app's Linux installers, each in a clean container
# (docs/DESKTOP.md, "Smoke test of the installers"). For every image (default debian:12 and ubuntu:24.04)
# and every installer:
#   deb       `apt-get install ./Lataris_<v>_amd64.deb`: apt must resolve its Depends from the distribution
#   appimage  the AppImage, run extracted (APPIMAGE_EXTRACT_AND_RUN=1: a container has no FUSE), on a system
#             with what every desktop has and an AppImage leaves to it (X11, OpenGL, fontconfig: the test
#             installs libgtk-3-0, libgl1, libegl1 and libgbm1 to stand for that)
# then, as an unprivileged user, in a D-Bus session under xvfb-run, with a regtest settings.json so the
# first-run screen is skipped:
#   1. start the app;
#   2. latarisd and ltr-walletd run, both children of the app;
#   3. the wallet service answers on 127.0.0.1:47574 (regtest's wallet port for the app) with the web wallet;
#   4. the wallet window ("Lataris Wallet") opens;
#   5. close the main window ("Lataris") with WM_DELETE_WINDOW, which is what the app treats as Quit;
#   6. within SMOKE_QUIT_TIMEOUT seconds the app, latarisd, ltr-walletd and WebKit's helper processes have
#      all exited, and the app's exit status is 0.
#
#   scripts/desktop_smoke.sh [DIST]                default DIST: dist/ (Lataris_*_amd64.deb and .AppImage)
#   SMOKE_IMAGES="debian:12 ubuntu:24.04 ubuntu:22.04"  the systems to try
#   SMOKE_KINDS="deb appimage"                    the installers to try
#   SMOKE_TIMEOUT=180  SMOKE_QUIT_TIMEOUT=120     seconds to wait for start and for exit
#   SMOKE_DIR=target/desktop-smoke                logs of each run and report.txt
#
# Needs docker and network (apt-get in the containers); each container runs under scripts/heavy.sh. Only for
# these containers, WebKit's own sandbox is switched off (WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1:
# bubblewrap cannot make namespaces in an unprivileged container) and rendering is in software; an installed
# app on a desktop runs with neither. Exit status: 0 when every combination passed, 1 otherwise, 2 on a usage
# error.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
dist="$(cd "${1:-$ROOT/dist}" && pwd)"
read -r -a images <<<"${SMOKE_IMAGES:-debian:12 ubuntu:24.04 ubuntu:22.04}"
read -r -a kinds <<<"${SMOKE_KINDS:-deb appimage}"
timeout_s="${SMOKE_TIMEOUT:-180}" quit_s="${SMOKE_QUIT_TIMEOUT:-120}"
out="${SMOKE_DIR:-$ROOT/target/desktop-smoke}"
command -v docker >/dev/null || { echo "desktop_smoke.sh: docker is needed" >&2; exit 2; }
deb="$(cd "$dist" && ls Lataris_*_amd64.deb 2>/dev/null | head -1)"
appimage="$(cd "$dist" && ls Lataris_*_amd64.AppImage 2>/dev/null | head -1)"
rm -rf "$out"
mkdir -p "$out/scripts"
report="$out/report.txt"
echo "desktop_smoke.sh: $dist (deb: ${deb:-none}, AppImage: ${appimage:-none}), started $(date -u +%FT%TZ)" >"$report"

# ---- run in the container as root: install, make the user, start the session ---------------------------
cat >"$out/scripts/inner.sh" <<'INNER'
#!/usr/bin/env bash
set -euo pipefail
kind="$1" file="$2" timeout_s="$3" quit_s="$4"
export DEBIAN_FRONTEND=noninteractive
echo "== $(. /etc/os-release && echo "$PRETTY_NAME"), $kind $file"
apt-get update -qq
tools=(xvfb xauth xdotool x11-utils procps curl python3 dbus ca-certificates)
if [ "$kind" = deb ]; then
  apt-get install -y -qq --no-install-recommends "${tools[@]}" >/dev/null
  echo "== apt-get install /dist/$file"
  apt-get install -y --no-install-recommends "/dist/$file" | grep -E '^(Setting up|The following NEW|  )' || true
  dpkg -s lataris | sed -n 's/^\(Version\|Depends\): /  &/p'
  app=/usr/bin/lataris-desktop
else
  apt-get install -y -qq --no-install-recommends "${tools[@]}" libgtk-3-0 libgl1 libegl1 libgbm1 >/dev/null
  app=/opt/Lataris.AppImage
  install -m 0755 "/dist/$file" "$app"
fi
useradd -m -s /bin/bash smoke
conf=/home/smoke/.config/org.lataris.desktop
mkdir -p "$conf"
printf '{"network": "regtest", "datadir": "/home/smoke/.lataris-desktop", "mode": "local"}\n' >"$conf/settings.json"
chmod 0700 /home/smoke/.config "$conf"
chmod 0600 "$conf/settings.json"
chown -R smoke:smoke /home/smoke/.config
status=0
runuser -u smoke -- env -i HOME=/home/smoke USER=smoke PATH=/usr/local/bin:/usr/bin:/bin LANG=C.UTF-8 \
  APPIMAGE_EXTRACT_AND_RUN=1 WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 \
  LIBGL_ALWAYS_SOFTWARE=1 \
  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" \
  bash /smoke/session.sh "$app" "$timeout_s" "$quit_s" || status=$?
echo "== the app's log (last 40 lines)"
tail -40 /home/smoke/app.log 2>/dev/null | sed 's/^/  /' || true
exit "$status"
INNER

# ---- run as the user inside the X and D-Bus session: the test itself ------------------------------------
cat >"$out/scripts/session.sh" <<'SESSION'
#!/usr/bin/env bash
set -uo pipefail
app="$1" timeout_s="$2" quit_s="$3"
fails=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
# pid=,ppid=,comm= of this user's processes (comm is cut at 15 characters by the kernel).
procs() { ps -u "$(id -u)" -o pid=,ppid=,comm=; }
pid_of() { procs | awk -v n="$1" '$3 == n { print $1; exit }'; }
until_true() {   # until_true SECONDS COMMAND…: retry every second
  local end=$((SECONDS + $1))
  shift
  while [ "$SECONDS" -lt "$end" ]; do "$@" && return 0; sleep 1; done
  return 1
}

"$app" >"$HOME/app.log" 2>&1 &
launcher=$!
echo "started $app (pid $launcher) on display $DISPLAY"

children_up() {
  local a n w
  a="$(pid_of lataris-desktop)"
  [ -n "$a" ] || return 1
  n="$(procs | awk -v p="$a" '$2 == p && $3 == "latarisd" { print $1 }')"
  w="$(procs | awk -v p="$a" '$2 == p && $3 == "ltr-walletd" { print $1 }')"
  [ -n "$n" ] && [ -n "$w" ] && echo "app $a, latarisd $n, ltr-walletd $w"
}
if line="$(until_true "$timeout_s" children_up)"; then
  pass "latarisd and ltr-walletd run as children of the app ($line)"
else
  fail "latarisd and ltr-walletd did not both start under the app within ${timeout_s}s"
  procs | sed 's/^/    /'
fi

wallet_page() { curl -fsS --max-time 3 http://127.0.0.1:47574/ 2>/dev/null | grep -qi '<html'; }
if until_true "$timeout_s" wallet_page; then pass "the wallet service serves the web wallet on 127.0.0.1:47574"; else fail "no web wallet on 127.0.0.1:47574"; fi

wallet_window() { xdotool search --name '^Lataris Wallet$' >/dev/null 2>&1; }
if until_true "$timeout_s" wallet_window; then pass "the wallet window is open"; else fail "no window named 'Lataris Wallet'"; xwininfo -root -tree | grep -E '"[^"]+"' | sed 's/^/    /' | head -20; fi

main="$(xdotool search --onlyvisible --name '^Lataris$' 2>/dev/null | head -1)"
if [ -z "$main" ]; then
  fail "no visible window named 'Lataris' to close"
else
  # WM_DELETE_WINDOW, as a window manager sends it when the window's close button is pressed.
  python3 -I - "$main" <<'PY'
import ctypes, ctypes.util, sys
x = ctypes.cdll.LoadLibrary(ctypes.util.find_library("X11") or "libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
x.XOpenDisplay.argtypes = [ctypes.c_char_p]
x.XInternAtom.restype = ctypes.c_ulong
x.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
x.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.c_void_p]
x.XFlush.argtypes = [ctypes.c_void_p]
class ClientMessage(ctypes.Structure):
    _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong), ("send_event", ctypes.c_int),
                ("display", ctypes.c_void_p), ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
                ("format", ctypes.c_int), ("data", ctypes.c_long * 5)]
class XEvent(ctypes.Union):
    _fields_ = [("xclient", ClientMessage), ("pad", ctypes.c_long * 24)]
d = x.XOpenDisplay(None)
if not d:
    sys.exit("cannot open the display")
win = int(sys.argv[1])
ev = XEvent()
ev.xclient.type = 33  # ClientMessage
ev.xclient.window = win
ev.xclient.message_type = x.XInternAtom(d, b"WM_PROTOCOLS", 0)
ev.xclient.format = 32
ev.xclient.data[0] = x.XInternAtom(d, b"WM_DELETE_WINDOW", 0)
ev.xclient.data[1] = 0  # CurrentTime
if not x.XSendEvent(d, win, 0, 0, ctypes.byref(ev)):
    sys.exit("XSendEvent failed")
x.XFlush(d)
PY
  echo "sent WM_DELETE_WINDOW to the main window ($main)"
fi

leftovers() { procs | awk '$3 ~ /^(lataris-deskto|latarisd|ltr-walletd|WebKit)/'; }
gone() { [ -z "$(leftovers)" ]; }
if until_true "$quit_s" gone; then
  pass "after the window closed, no app, latarisd, ltr-walletd or WebKit process remains"
else
  fail "processes remain ${quit_s}s after the main window closed:"
  leftovers | sed 's/^/    /'
fi
if gone; then
  wait "$launcher"
  st=$?
  [ "$st" = 0 ] && pass "the app exited with status 0" || fail "the app exited with status $st"
fi
echo "session: $fails failed"
exit $((fails > 0))
SESSION
chmod 0755 "$out/scripts/"*.sh

status=0
for image in "${images[@]}"; do
  for kind in "${kinds[@]}"; do
    case "$kind" in
      deb) file="$deb" ;;
      appimage) file="$appimage" ;;
      *) echo "desktop_smoke.sh: unknown kind $kind (deb, appimage)" >&2; exit 2 ;;
    esac
    tag="$(echo "$image-$kind" | tr -c 'a-zA-Z0-9.\n' '-')"
    if [ -z "$file" ]; then
      echo "SKIP $image $kind: no installer in $dist" | tee -a "$report"
      status=1
      continue
    fi
    echo "==> $image, $kind ($file); log: $out/$tag.log"
    st=0
    HEAVY_LABEL="desktop-smoke-$tag" scripts/heavy.sh docker run --rm --init --shm-size 1g \
      --name "lataris-smoke-$$-$tag" -v "$dist:/dist:ro" -v "$out/scripts:/smoke:ro" \
      "$image" bash /smoke/inner.sh "$kind" "$file" "$timeout_s" "$quit_s" >"$out/$tag.log" 2>&1 || st=$?
    grep -E '^(PASS|FAIL)' "$out/$tag.log" | sed "s|^|$image $kind: |" | tee -a "$report"
    if [ "$st" = 0 ]; then
      echo "ok   $image $kind" | tee -a "$report"
    else
      echo "FAILED $image $kind (exit $st): $out/$tag.log" | tee -a "$report"
      status=1
    fi
  done
done
echo "finished $(date -u +%FT%TZ)" >>"$report"
[ "$status" = 0 ] && echo "desktop_smoke.sh: all passed" || echo "desktop_smoke.sh: FAILED; see $report"
exit "$status"
