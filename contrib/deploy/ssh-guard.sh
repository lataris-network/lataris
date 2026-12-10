#!/usr/bin/env bash
# The checks provision.sh makes before it turns off password logins or limits SSH to ADMIN_SOURCES, so
# that it never locks the operator out (contrib/deploy/README.md, "SSH").
#
#   ssh-guard.sh keys [USER[:HOME] ...]
#       Exit 0 when at least one of the users (default: root, and the user who ran sudo) has a public key
#       sshd would accept: in a file sshd reads for that user (AuthorizedKeysFile, from `sshd -T` when
#       run as root, else .ssh/authorized_keys and .ssh/authorized_keys2), holding a key ssh-keygen reads,
#       and passing sshd's StrictModes (the file and each directory up to the home owned by the user or
#       root, none writable by group or others). Prints each key file found; exit 1 when there is none.
#   ssh-guard.sh session SOURCES [ADDRESS]
#       Exit 0 when ADDRESS (default: this SSH session's, from SSH_CONNECTION or `who -m`) is inside
#       SOURCES (comma-separated addresses or networks), or SOURCES is empty; 1 when it is not; 3 when
#       the session's address cannot be told (not over SSH).
set -euo pipefail

die() { echo "ssh-guard.sh: $*" >&2; exit 2; }

# key_files USER HOME: the files sshd reads USER's keys from.
key_files() {
  local user="$1" home="$2" spec="" f
  local -a files
  if [ "$(id -u)" = 0 ] && command -v sshd >/dev/null; then
    spec="$(sshd -T -C "user=$user,host=localhost,addr=127.0.0.1" 2>/dev/null \
      | awk 'tolower($1) == "authorizedkeysfile" { $1 = ""; print }')" || spec=""
  fi
  [ -n "$spec" ] || spec=".ssh/authorized_keys .ssh/authorized_keys2"
  read -r -a files <<< "$spec"
  for f in "${files[@]}"; do
    [ "$f" != none ] || continue
    f="${f//%h/$home}"; f="${f//%u/$user}"; f="${f//%%/%}"
    case "$f" in /*) ;; *) f="$home/$f" ;; esac
    printf '%s\n' "$f"
  done
}

# strict_ok USER HOME FILE: sshd's StrictModes would accept FILE for USER.
strict_ok() {
  local uid p owner mode
  uid="$(id -u "$1" 2>/dev/null)" || return 1
  p="$3"
  while :; do
    owner="$(stat -c %u "$p")" mode="$(stat -c %a "$p")"
    [ "$owner" = 0 ] || [ "$owner" = "$uid" ] || return 1
    (( (8#$mode & 8#022) == 0 )) || return 1
    [ "$p" != "$2" ] && [ "$p" != / ] || break
    p="$(dirname "$p")"
  done
}

case "${1:-}" in
  keys)
    shift
    users=("$@")
    if [ ${#users[@]} -eq 0 ]; then
      users=(root)
      if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then users+=("$SUDO_USER"); fi
    fi
    found=0
    for u in "${users[@]}"; do
      user="${u%%:*}" home=""
      [[ "$u" == *:* ]] && home="${u#*:}"
      [ -n "$home" ] || home="$(getent passwd "$user" | cut -d: -f6)" || true
      [ -n "$home" ] || { echo "ssh-guard.sh: no user $user" >&2; continue; }
      while IFS= read -r f; do
        [ -f "$f" ] && [ -s "$f" ] || continue
        n="$(ssh-keygen -l -f "$f" 2>/dev/null | grep -c . || true)"
        if [ "${n:-0}" -gt 0 ] && strict_ok "$user" "$home" "$f"; then
          echo "ssh-guard.sh: $user: $f ($n key(s))"
          found=1
        elif [ "${n:-0}" -gt 0 ]; then
          echo "ssh-guard.sh: $user: $f has keys, but sshd would ignore them (owner or group/other write permission on it or a directory above it)" >&2
        fi
      done < <(key_files "$user" "$home")
    done
    [ "$found" = 1 ]
    ;;
  session)
    [ $# -ge 2 ] || die "session SOURCES [ADDRESS]"
    sources="$2" addr="${3:-}"
    [ -n "$sources" ] || exit 0
    if [ -z "$addr" ]; then
      # sudo drops SSH_CONNECTION; then the login record of this terminal says where it comes from.
      addr="${SSH_CONNECTION:-}"; addr="${addr%% *}"
      [ -n "$addr" ] || addr="$(who -m 2>/dev/null | sed -n 's/.*(\([0-9a-fA-F:.]*\)).*/\1/p' | head -1)"
    fi
    [ -n "$addr" ] || exit 3
    python3 -I -c '
import ipaddress, sys
try:
    a = ipaddress.ip_address(sys.argv[1].split("%")[0])
except ValueError:
    print("ssh-guard.sh: cannot tell the session address (%s is not an IP address)" % sys.argv[1])
    sys.exit(3)
a = getattr(a, "ipv4_mapped", None) or a
nets = [ipaddress.ip_network(n.strip(), strict=False) for n in sys.argv[2].split(",") if n.strip()]
ok = any(a.version == n.version and a in n for n in nets)
print("ssh-guard.sh: this session comes from %s, %s ADMIN_SOURCES" % (a, "inside" if ok else "OUTSIDE"))
sys.exit(0 if ok else 1)
' "$addr" "$sources"
    ;;
  -h|--help|*) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; [ "${1:-}" = -h ] || [ "${1:-}" = --help ] ;;
esac
