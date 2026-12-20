#!/usr/bin/env bash
# Provision one machine of a Lataris network (main or the public testnet) on a fresh Debian 12 or 13 server (contrib/deploy/README.md).
# Run as root on the server, from a copy of the repository (it uses contrib/deploy and scripts/), after
# rendering this machine's configuration with contrib/deploy/render.sh. Running it again is safe: it
# brings the machine to the same state, and with a newer --release it upgrades (contrib/deploy/README.md).
#
#   contrib/deploy/provision.sh --rendered DIR --release DIR [options]       (native: systemd units)
#   contrib/deploy/provision.sh --rendered DIR [--metrics-password-file F]   (rendered with --target docker)
#
#   --rendered DIR       this machine's output of render.sh (contrib/deploy/out/<machine>); its target
#                        (native or docker) decides what is installed
#   --release DIR        a downloaded release: the server tarball, SHA256SUMS and its signatures,
#                        checked with scripts/release.sh --verify before anything is installed
#   --signers FILE       allowed release signers (default: contrib/release-signers of this copy)
#   --min-signers N      distinct signatures required (default 2)
#   --tarball NAME       the server tarball in --release (default: lataris-*-<arch>-unknown-linux-gnu.tar.gz)
#   --skip-release       keep the installed programs; apply configuration only
#   --metrics-password-file FILE   the metrics password, the same on every machine (needed when
#                        MONITOR_SOURCES is set): Caddy keeps its hash, Prometheus the password
#   --smtp-password-file FILE      the status machine's SMTP password (with ALERT_SMTP_USER)
#   --heartbeat-url-file FILE      the status machine's heartbeat: a file with one https:// URL of a monitor
#                        that expects a ping (README.md, "The heartbeat"); kept root-only. Without it no
#                        heartbeat is sent (and a URL set earlier is removed)
#   --caddy-key-fingerprint FPR[,FPR…]   the fingerprints Caddy's apt signing key must have (its primary
#                        key and every subkey), in place of the set this script carries: for when Caddy
#                        publishes a new key. The key is always checked; nothing skips the check
#   --yes                do not stop to confirm an ADMIN_SOURCES list applied from a session that is not
#                        over SSH
#
# What it does, in order: checks (Debian 12 or 13, root, the rendered files, sshd's port against the
# firewall's, a public key sshd accepts for root or the user who ran sudo), packages (nftables, chrony,
# unattended-upgrades, sshguard, Caddy from its own apt repository, its signing key checked against the
# fingerprints below and the repository pinned to the caddy package, Prometheus' node exporter; Prometheus
# and Alertmanager on the status machine), the check that ADMIN_SOURCES lets this SSH session's address
# back in, the firewall, SSH with keys only and sshguard, automatic security updates, journald limits,
# time sync, the system users, the release (verified, then installed under /opt/lataris/<release> with
# /usr/local/bin links), the configuration and its secrets (each service's own RPC user), the units, and
# the faucet's wallet on first run. It never prints a secret, except the faucet wallet's 24 words, which go
# to a root-only file for the operator to take offline (lataris-take-faucet-words; README.md, "Backups").
# shellcheck disable=SC2086,SC2206 # $etc, $lib, $srv and $sfx are paths this script builds from fixed names: no space, no glob
set -euo pipefail

# Caddy's apt signing key, as https://dl.cloudsmith.io/public/caddy/stable/gpg.key serves it: the primary
# key ("Caddy Web Server") and each of its subkeys. The key downloaded, and the keyring an earlier run
# installed, must hold exactly these.
caddy_fprs_default="65760C51EDEA2017CEA2CA15155B6D79CA56EA34,15136FB52CCAE0C37FD951B45884A18B779C85D1,D59FC5219C50B989D95FCE4E531A6B20FA058A70,2F5C3BE9886ACD2913299EFBABA1F9B8875A6661"

kit="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$kit/../.." && pwd)"
rendered="" release="" signers="$repo/contrib/release-signers" min_signers=2 tarball="" skip_release=0
metrics_pw_file="" smtp_pw_file="" caddy_fprs="$caddy_fprs_default" assume_yes=0 heartbeat_file=""

say() { printf '==> %s\n' "$*"; }
die() { printf 'provision.sh: %s\n' "$*" >&2; exit 1; }

# fingerprints_ok FILE FPR,FPR…: FILE (an armoured key or a keyring) holds exactly the keys and subkeys
# with these fingerprints: none missing, none added.
fingerprints_ok() {
  local got want
  got="$(gpg --batch --show-keys --with-colons "$1" 2>/dev/null | awk -F: '$1 == "fpr" { print toupper($10) }' | LC_ALL=C sort -u)"
  want="$(tr ',' '\n' <<< "$2" | tr -d ' ' | sed '/^$/d' | tr '[:lower:]' '[:upper:]' | LC_ALL=C sort -u)"
  [ -n "$want" ] && [ "$got" = "$want" ]
}

# sshd_effective_ok USER…: sshd's effective settings for each user (a Match block can change them for one
# user alone) are the drop-in's. SSHD_CONFIG names another main file (the kit's check uses it).
sshd_effective_ok() {
  local u effective want
  for u in "$@"; do
    effective="$(sshd -T ${SSHD_CONFIG:+-f "$SSHD_CONFIG"} -C "user=$u,host=localhost,addr=127.0.0.1")" || return 1
    for want in 'passwordauthentication no' 'kbdinteractiveauthentication no' 'permitrootlogin (without|prohibit)-password' \
                'maxauthtries 3' 'logingracetime 30' 'x11forwarding no' 'allowagentforwarding no'; do
      grep -qixE "$want" <<< "$effective" || { echo "sshd's effective setting for $u is not '$want'" >&2; return 1; }
    done
  done
}

# new_words FILE COMMAND…: run COMMAND (it creates a wallet and prints its recovery words) and keep its
# output in FILE (mode 0600). A FILE that is not empty is never touched: it may hold the only copy of words
# not yet taken offline. The output goes to a new file first, so a failing COMMAND empties nothing.
new_words() {
  local file="$1" tmp
  shift
  if [ -s "$file" ]; then
    echo "$file already holds recovery words: it is never overwritten" >&2
    return 1
  fi
  tmp="$(umask 077; mktemp "$(dirname "$file")/.words.XXXXXX")" || return 1
  if ! "$@" > "$tmp" || ! [ -s "$tmp" ]; then
    rm -f "$tmp"
    echo "creating the wallet failed; $file is unchanged" >&2
    return 1
  fi
  mv -f "$tmp" "$file"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --rendered) rendered="${2:?}"; shift 2 ;;
    --release) release="${2:?}"; shift 2 ;;
    --signers) signers="${2:?}"; shift 2 ;;
    --min-signers) min_signers="${2:?}"; shift 2 ;;
    --tarball) tarball="${2:?}"; shift 2 ;;
    --skip-release) skip_release=1; shift ;;
    --metrics-password-file) metrics_pw_file="${2:?}"; shift 2 ;;
    --smtp-password-file) smtp_pw_file="${2:?}"; shift 2 ;;
    --heartbeat-url-file) heartbeat_file="${2:?}"; shift 2 ;;
    --caddy-key-fingerprint) caddy_fprs="${2:?}"; shift 2 ;;
    --yes) assume_yes=1; shift ;;
    -h|--help) sed -n '2,36p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1 (--help)" ;;
  esac
done

# --- Checks before changing anything. -------------------------------------------------------------
[ "$(id -u)" = 0 ] || die "run as root"
# shellcheck source=/dev/null
. /etc/os-release
# Debian 12 (bookworm) and 13 (trixie): the packages, Caddy's repository, OpenSSH, sshguard and systemd units of both
# are checked (contrib/deploy/README.md, "Requirements").
case "${ID:-}:${VERSION_ID:-}" in
  debian:12 | debian:13) ;;
  *) die "this is for Debian 12 or 13 (found ${PRETTY_NAME:-unknown})" ;;
esac
[ -n "$rendered" ] && [ -f "$rendered/machine.env" ] && [ -f "$rendered/roles" ] \
  || die "--rendered needs a machine's directory from contrib/deploy/render.sh"

declare -A M=()
while IFS= read -r line; do
  [[ "$line" =~ ^([A-Z][A-Z0-9_]*)=(.*)$ ]] && M[${BASH_REMATCH[1]}]="${BASH_REMATCH[2]}"
done < "$rendered/machine.env"
docker_mode=0
if [ "${M[TARGET]}" = docker ]; then
  docker_mode=1
  docker compose version >/dev/null 2>&1 \
    || die "the Docker variant needs Docker Engine with the compose plugin (https://docs.docker.com/engine/install/debian/)"
else
  case "${M[NETWORK]}" in main|devnet) ;; *) die "the native units run main or the testnet (devnet), not ${M[NETWORK]}" ;; esac
  [ "$skip_release" = 1 ] || [ -n "$release" ] || die "--release DIR is needed (or --skip-release)"
fi
# The names of this deployment: the plain ones, or "-testnet" ones for the testnet on main's machines (render.sh's
# xf, INSTANCE=testnet): $sfx follows "lataris" in every unit, user and directory.
instance="${M[INSTANCE]:-}"; sfx=""; base=1
if [ -n "$instance" ]; then sfx="-$instance"; base=0; fi
etc="/etc/lataris$sfx" lib="/var/lib/lataris$sfx" srv="/srv/lataris$sfx" net_flag="${M[NET_FLAG]:-devnet}"
case "$net_flag" in main) net_base=473 ;; devnet) net_base=474 ;; *) net_base=475 ;; esac
mapfile -t roles < "$rendered/roles"
has() { [[ " ${roles[*]} " == *" $1 "* ]]; }
has_seed() { has seed1 || has seed2 || has seed3; }
has_node() { has_seed || has explorer || has faucet || has pool; }
say "machine ${M[MACHINE]} (${M[MACHINE_HOST]}): ${roles[*]}"

# The machine's own setup (packages, firewall, SSH, updates, time): once per machine, by main's provisioning (or the
# testnet's when it has the machine alone). A testnet instance on main's machines leaves it as main made it.
base_setup() {
if [ "${M[METRICS]}" = yes ]; then
  [ -n "$metrics_pw_file" ] && [ -s "$metrics_pw_file" ] \
    || die "MONITOR_SOURCES is set: give --metrics-password-file (the same password on every machine)"
fi

ssh_present=0
if command -v sshd >/dev/null; then
  ssh_present=1
  # The firewall must leave sshd's own port open, or this session is the last one.
  ssh_ports="$(sshd -T 2>/dev/null | awk 'tolower($1) == "port" { print $2 }' | sort -u | tr '\n' ' ')"
  [[ " $ssh_ports " == *" ${M[SSH_PORT]} "* ]] \
    || die "sshd listens on port(s) ${ssh_ports:-unknown}, but the firewall opens SSH_PORT=${M[SSH_PORT]}: fix site.env and render again"
  # Password logins are turned off below: only once a key sshd accepts is in place for someone.
  "$kit/ssh-guard.sh" keys \
    || die "no public key that sshd would accept for root${SUDO_USER:+ or $SUDO_USER} (~/.ssh/authorized_keys, owned by the user, not group- or world-writable). This run turns password logins off, so nobody could log in again: add your key (ssh-copy-id), check that a key login works, then run provision.sh again"
fi

# --- Packages. ------------------------------------------------------------------------------------
export DEBIAN_FRONTEND=noninteractive
say "packages"
apt-get update -q
# p7zip-full: release.sh --verify reads the app out of the Windows installer, to check that it takes the miner's zip.
pkgs=(nftables chrony unattended-upgrades apt-listchanges ca-certificates curl gnupg openssh-client p7zip-full
      zstd age python3 sshguard debian-keyring debian-archive-keyring)
if [ "$docker_mode" = 0 ]; then
  pkgs+=(prometheus-node-exporter)
  has status && pkgs+=(prometheus prometheus-alertmanager)
fi
apt-get install -y -q --no-install-recommends "${pkgs[@]}"

if [ "$docker_mode" = 0 ]; then
  say "Caddy's apt repository (https://caddyserver.com/docs/install#debian-ubuntu-raspbian)"
  keyring=/usr/share/keyrings/caddy-stable-archive-keyring.gpg
  # Checked on every run, the keyring of an earlier run too; --yes does not skip it.
  if [ -f "$keyring" ]; then
    fingerprints_ok "$keyring" "$caddy_fprs" \
      || die "$keyring holds other keys than Caddy's ($caddy_fprs): remove it and run again"
  else
    tmpkey="$(mktemp)"
    curl -fsSL --proto '=https' --tlsv1.2 https://dl.cloudsmith.io/public/caddy/stable/gpg.key -o "$tmpkey"
    if ! fingerprints_ok "$tmpkey" "$caddy_fprs"; then
      gpg --batch --show-keys --with-colons "$tmpkey" 2>/dev/null | awk -F: '$1 == "fpr" { print "    found " $10 }' >&2
      rm -f "$tmpkey"
      die "Caddy's key does not have exactly the fingerprints $caddy_fprs: not installed (if Caddy published a new key, give its fingerprints with --caddy-key-fingerprint)"
    fi
    gpg --dearmor < "$tmpkey" > "$keyring.new"
    mv -f "$keyring.new" "$keyring"
    rm -f "$tmpkey"
  fi
  echo "deb [signed-by=$keyring] https://dl.cloudsmith.io/public/caddy/stable/deb/debian any-version main" \
    > /etc/apt/sources.list.d/caddy-stable.list
  # The repository supplies the caddy package and nothing else: a package of another name offered there
  # (a newer openssh, say) is never installed from it.
  cat > /etc/apt/preferences.d/caddy-stable.pref <<'EOF'
# Written by contrib/deploy/provision.sh: Caddy's repository supplies the caddy package only.
Package: caddy
Pin: origin dl.cloudsmith.io
Pin-Priority: 600

Package: *
Pin: origin dl.cloudsmith.io
Pin-Priority: -1
EOF
  apt-get update -q
fi
[ "$docker_mode" = 1 ] || apt-get install -y -q --no-install-recommends caddy

# ADMIN_SOURCES limits SSH to its addresses: never from a session whose own address it leaves out.
if [ -n "${M[ADMIN_SOURCES]:-}" ]; then
  st=0
  "$kit/ssh-guard.sh" session "${M[ADMIN_SOURCES]}" || st=$?
  case "$st" in
    0) ;;
    1) die "ADMIN_SOURCES (${M[ADMIN_SOURCES]}) leaves out this session's address: once the firewall is applied, the next SSH login from it would be refused. Add it to ADMIN_SOURCES in site.env and render again" ;;
    3) if [ "$assume_yes" != 1 ]; then
         read -r -p "This session is not over SSH, so its address is unknown. SSH will be open to ${M[ADMIN_SOURCES]} only. Continue? [y/N] " ok
         [ "$ok" = y ] || [ "$ok" = Y ] || die "stopped: ADMIN_SOURCES not confirmed"
       fi ;;
    *) die "ssh-guard.sh session failed (exit $st)" ;;
  esac
fi

# --- Firewall first, so nothing installed below is ever reachable unintended. -----------------------
say "firewall (nftables)"
nft -c -f "$rendered/etc/nftables.conf"
install -m 0755 "$rendered/etc/nftables.conf" /etc/nftables.conf
systemctl enable nftables.service
nft -f /etc/nftables.conf

# --- SSH: keys only, and sshguard. ----------------------------------------------------------------------
if [ "$ssh_present" = 1 ]; then
  say "SSH: keys only (/etc/ssh/sshd_config.d/10-lataris.conf)"
  grep -qE '^[[:space:]]*Include[[:space:]]+/etc/ssh/sshd_config\.d/\*\.conf' /etc/ssh/sshd_config \
    || die "/etc/ssh/sshd_config does not include /etc/ssh/sshd_config.d/*.conf (Debian 12's and 13's do, at its top): add that line first"
  dropin=/etc/ssh/sshd_config.d/10-lataris.conf
  before="$(mktemp)" had=0
  if [ -f "$dropin" ]; then cp -p "$dropin" "$before"; had=1; fi
  undo_dropin() { if [ "$had" = 1 ]; then cp -p "$before" "$dropin"; else rm -f "$dropin"; fi; rm -f "$before"; }
  install -d -m 0755 /etc/ssh/sshd_config.d
  install -m 0644 "$kit/ssh/10-lataris.conf" "$dropin"
  sshd -t || { undo_dropin; die "sshd -t refuses the configuration with $dropin: left as it was, sshd not reloaded"; }
  # What sshd will really do: it keeps the first value it reads, so a file sorting before ours would win.
  # (sshd -T prints the keywords in lower case before OpenSSH 10, as written after.)
  # For root and for the user who ran sudo: a Match block can set something else for one user alone.
  ssh_users=(root)
  if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then ssh_users+=("$SUDO_USER"); fi
  sshd_effective_ok "${ssh_users[@]}" \
    || { undo_dropin; die "a file read before $dropin, or a Match block in one, sets the value above. Fix that file, then run again"; }
  rm -f "$before"
  # A reload makes the listening sshd read its settings again; sessions already open, this one too, stay.
  if systemctl is-active --quiet ssh.service; then systemctl reload ssh.service; fi
  echo "    Password logins are off. Before closing this session, check in a second one that a key login works."
fi
say "sshguard (failed SSH logins block their source; IPv6 per /64)"
{
  echo "# Written by contrib/deploy/provision.sh: addresses sshguard never blocks (loopback, ADMIN_SOURCES)."
  echo 127.0.0.0/8
  echo ::1/128
  tr ',' '\n' <<< "${M[ADMIN_SOURCES]:-}" | sed '/^$/d'
} > /etc/sshguard/lataris.whitelist
install -d /etc/systemd/system/sshguard.service.d
install -m 0644 "$kit/systemd/sshguard-lataris.conf" /etc/systemd/system/sshguard.service.d/lataris.conf
systemctl daemon-reload
systemctl enable sshguard.service
systemctl restart sshguard.service

# --- Automatic security updates, journald, time. ------------------------------------------------------
say "automatic security updates"
cat > /etc/apt/apt.conf.d/20auto-upgrades <<'EOF'
APT::Periodic::Update-Package-Lists "1";
APT::Periodic::Unattended-Upgrade "1";
APT::Periodic::AutocleanInterval "7";
EOF
cat > /etc/apt/apt.conf.d/52lataris-unattended-upgrades <<'EOF'
// Debian's security updates and Caddy's releases install by themselves; the machine is not rebooted
// automatically (a kernel update waits for the operator: contrib/deploy/README.md, "Upgrades").
Unattended-Upgrade::Origins-Pattern {
        "origin=Debian,codename=${distro_codename},label=Debian-Security";
        "origin=Debian,codename=${distro_codename}-security,label=Debian-Security";
        "origin=cloudsmith/caddy/stable";
};
Unattended-Upgrade::Automatic-Reboot "false";
Unattended-Upgrade::Remove-Unused-Dependencies "true";
EOF
systemctl enable --now unattended-upgrades.service
# One service cannot read another's memory, and kernel addresses stay out of /proc.
printf '%s\n' '# Written by contrib/deploy/provision.sh' 'kernel.yama.ptrace_scope = 1' 'kernel.kptr_restrict = 1' \
  > /etc/sysctl.d/60-lataris.conf
sysctl -q -p /etc/sysctl.d/60-lataris.conf

say "journald limits"
install -d /etc/systemd/journald.conf.d
cat > /etc/systemd/journald.conf.d/lataris.conf <<'EOF'
# The journal keeps at most 1 GiB and four weeks (contrib/deploy/README.md). No service here writes
# visitors' addresses to it: Caddy keeps no access log, the explorer and the faucet none either.
[Journal]
SystemMaxUse=1G
SystemKeepFree=2G
MaxRetentionSec=4week
EOF
systemctl restart systemd-journald

say "time sync (chrony)"
systemctl disable --now systemd-timesyncd.service 2>/dev/null || true
systemctl enable --now chrony.service
}
if [ "$base" = 1 ]; then
  base_setup
else
  # The instance is added to a machine main has provisioned: Caddy reads conf.d, and main's firewall has its ports.
  grep -q 'import /etc/caddy/conf.d/' /etc/caddy/Caddyfile 2>/dev/null \
    || die "this machine has no main provisioning (no /etc/caddy/Caddyfile importing conf.d): provision main first, with TESTNET_ALONGSIDE=yes"
  if has_seed; then
    grep -q "tcp dport $((net_base * 100 + 33)) " /etc/nftables.conf \
      || die "main's firewall does not open the testnet's P2P port $((net_base * 100 + 33)): TESTNET_ALONGSIDE=yes in main's site.env, render and provision main again"
  fi
  if has pool; then
    grep -q "tcp dport $((net_base * 100 + 50)) " /etc/nftables.conf \
      || die "main's firewall does not open the testnet's pool port $((net_base * 100 + 50)): TESTNET_ALONGSIDE=yes in main's site.env, render and provision main again"
  fi
fi

# --- The Docker variant: its secrets, then the containers. ------------------------------------------------
if [ "$docker_mode" = 1 ]; then
  sec="$(sed -n 's/^LTR_SECRETS_DIR=//p' "$rendered/compose.env")"
  [[ "$sec" == /* ]] || die "DOCKER_SECRETS_DIR must be an absolute path on the server (compose.env says '$sec')"
  say "secrets for the containers in $sec (contrib/deploy/docker-secrets.sh)"
  install -d -m 0755 "$(dirname "$sec")"
  args=(--rendered "$rendered" --sec "$sec")
  [ -z "$metrics_pw_file" ] || args+=(--metrics-password-file "$metrics_pw_file")
  [ -z "$smtp_pw_file" ] || args+=(--smtp-password-file "$smtp_pw_file")
  "$kit/docker-secrets.sh" "${args[@]}"
  say "starting the containers (the first build compiles everything: it takes a while)"
  docker compose --env-file "$rendered/compose.env" -f "$kit/roles.compose.yml" up -d --build --wait --wait-timeout 600
  say "done. Check this machine as contrib/deploy/README.md says for its roles: ${roles[*]}"
  if has faucet; then
    project="$(sed -n 's/^COMPOSE_PROJECT_NAME=//p' "$rendered/compose.env")"
    cat <<EOF

==> TO DO NOW: the faucet wallet's 24 recovery words are in the Docker volume ${project}_recovery
    (wallet.created.json; only the one-shot faucet-init mounts it). Copy them offline, then delete them:
      docker run --rm -it -v ${project}_recovery:/r:ro alpine cat /r/wallet.created.json
      docker run --rm -v ${project}_recovery:/r alpine shred -u /r/wallet.created.json
    (contrib/deploy/README.md, "Backups"; whoever has the words can spend the faucet's coins)
EOF
  fi
  exit 0
fi

# --- Users, programs. ------------------------------------------------------------------------------
words="/root/lataris$sfx-faucet-recovery.json"
say "system users"
install -D -m 0644 "$rendered/etc/sysusers.d/lataris$sfx.conf" "/etc/sysusers.d/lataris$sfx.conf"   # -D: a minimal image has no /etc/sysusers.d
systemd-sysusers

if [ "$skip_release" != 1 ]; then
  say "release: verifying $release"
  # Never with --legacy: a release is installed only when SHA256SUMS names its macOS and Android lists and
  # RELEASE.txt (docs/RELEASE.md, "Assembling").
  "$repo/scripts/release.sh" --verify "$release" --signers "$signers" --min-signers "$min_signers" ||
    die "$release did not verify (the reason is above), so nothing is installed. If it says that SHA256SUMS does not name a list or that there is no RELEASE.txt, the release was assembled before those were named: assemble it (scripts/release.sh --assemble DIR COMMIT), sign SHA256SUMS again with both keys, and run this again (docs/RELEASE.md, \"Assembling\"). If a signature or a file does not match, download the release again and check where it came from."
  if [ -z "$tarball" ]; then
    arch="$(uname -m)"
    mapfile -t found < <(cd "$release" && ls -1 lataris-*-"$arch"-unknown-linux-gnu.tar.gz 2>/dev/null)
    [ ${#found[@]} -eq 1 ] || die "expected one lataris-*-$arch-unknown-linux-gnu.tar.gz in $release (found ${#found[@]}); give --tarball"
    tarball="${found[0]}"
  fi
  name="${tarball%.tar.gz}"
  say "installing $name in /opt/lataris/$name"
  install -d -m 0755 /opt/lataris
  if [ ! -d "/opt/lataris/$name" ]; then
    tmp="$(mktemp -d /opt/lataris/.unpack.XXXXXX)"
    tar -xzf "$release/$tarball" -C "$tmp" --no-same-owner
    [ -d "$tmp/$name/bin" ] || die "$tarball has no $name/bin"
    chmod -R go-w "$tmp/$name"
    mv "$tmp/$name" "/opt/lataris/$name"
    rmdir "$tmp"
  fi
  ln -sfn "/opt/lataris/$name" /opt/lataris/current.new && mv -T /opt/lataris/current.new /opt/lataris/current
fi
[ -d /opt/lataris/current/bin ] || die "no release installed yet (/opt/lataris/current): give --release"
for b in /opt/lataris/current/bin/*; do ln -sfn "$b" "/usr/local/bin/$(basename "$b")"; done

# A web build in the release, under the first of the given names that exists.
web_dir() {
  local d
  for d in "$@"; do [ -d "/opt/lataris/current/$d" ] && { echo "/opt/lataris/current/$d"; return 0; }; done
  die "the release has none of: $*"
}
install -d -m 0755 /usr/local/share/lataris "$srv"
has explorer && ln -sfn "$(web_dir web/explorer explorer-web)" /usr/local/share/lataris/explorer-web
# The web wallet's browser build of the network this machine serves (apps/wallet-web, VITE_WALLET_BACKEND=browser),
# served by WALLET_HOST: web/wallet-testnet on the testnet (testnet-wallet.<domain>), web/wallet on main
# (wallet.<domain>). Each build holds that network's wallet core only.
wallet_name=wallet-testnet
[ "${M[NETWORK]}" != main ] || wallet_name=wallet
has explorer && ln -sfn "$(web_dir "web/$wallet_name")" $srv/wallet
# The browser wallet's service worker checks a new build against /release/SHA256SUMS and one signature of it per
# maintainer, SHA256SUMS.<name>.sig (docs/RELEASE.md, "The browser wallet"). The release holds the signatures as
# SHA256SUMS.<wallet_name>.<name>.sig, which --verify checked against SHA256SUMS.<wallet_name>, the very bytes of
# web/<wallet_name>/release/SHA256SUMS: they go beside it, in the installed release (nothing else of it changes).
if has explorer && [ "$skip_release" != 1 ] && [ -f "$release/SHA256SUMS.$wallet_name" ]; then
  wallet_root="$(web_dir "web/$wallet_name")"
  cmp -s "$release/SHA256SUMS.$wallet_name" "$wallet_root/release/SHA256SUMS" ||
    die "$release/SHA256SUMS.$wallet_name is not $wallet_root/release/SHA256SUMS"
  rm -f "$wallet_root"/release/SHA256SUMS.*.sig
  for sig in "$release"/SHA256SUMS."$wallet_name".*.sig; do
    [ -e "$sig" ] || continue
    signer="${sig##*/SHA256SUMS."$wallet_name".}"
    signer="${signer%.sig}"
    [[ "$signer" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || die "a signer's name with other characters: ${sig##*/}"
    install -m 0644 "$sig" "$wallet_root/release/SHA256SUMS.$signer.sig"
  done
fi
has faucet && ln -sfn "$(web_dir web/faucet faucet-web)" /usr/local/share/lataris/faucet-web
has website && ln -sfn "$(web_dir web/website website site)" $srv/website
# The desktop app's update notice (apps/desktop/src-tauri/src/update.rs) reads https://<website>/latest.json and
# https://<website>/latest.json.<name>.sig for each signer, at the website's root (docs/RELEASE.md, "The update
# notice"). The release holds them beside the tarball; --verify checked the signatures (namespace lataris-update)
# when there are any. They go into the installed release's website directory, which $srv/website points
# at, replacing the signatures of an earlier provisioning of this release (nothing else of it changes).
if has website && [ "$skip_release" != 1 ] && [ -f "$release/latest.json" ]; then
  site_root="$(web_dir web/website website site)"
  install -m 0644 "$release/latest.json" "$site_root/latest.json"
  rm -f "$site_root"/latest.json.*.sig
  nsig=0
  for sig in "$release"/latest.json.*.sig; do
    [ -e "$sig" ] || continue
    signer="${sig##*/latest.json.}"
    signer="${signer%.sig}"
    [[ "$signer" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || die "a signer's name with other characters: ${sig##*/}"
    install -m 0644 "$sig" "$site_root/latest.json.$signer.sig"
    nsig=$((nsig + 1))
  done
  [ "$nsig" -ge "$min_signers" ] ||
    say "WARNING: latest.json has $nsig signature file(s), $min_signers needed: the desktop app ignores the notice until it has them"
  say "website: latest.json and $nsig signature file(s) at the site's root"
fi
if has status && [ "$base" = 1 ]; then
  install -m 0644 "$repo/scripts/status_probe.py" /usr/local/share/lataris/status_probe.py
  install -m 0755 "$kit/status/incident.py" /usr/local/sbin/lataris-incident
  install -m 0755 "$kit/status/heartbeat.sh" /usr/local/sbin/lataris-status-heartbeat
fi
# The scripts as this deployment names them (render.sh's xf: they hold its paths and units).
has explorer && install -m 0755 "$rendered/usr/local/sbin/lataris$sfx-region-refresh" /usr/local/sbin/
install -m 0755 "$rendered/usr/local/sbin/lataris$sfx-snapshot" "$rendered/usr/local/sbin/lataris$sfx-restore" /usr/local/sbin/
has faucet && install -m 0755 "$rendered/usr/local/sbin/lataris$sfx-backup-secrets" /usr/local/sbin/
# Shows the faucet's or the demo maker's recovery words once (the file is named on its command line).
if has faucet || has maker; then
  install -m 0755 "$rendered/usr/local/sbin/lataris$sfx-take-faucet-words" /usr/local/sbin/
fi

# --- Configuration and secrets. ------------------------------------------------------------------------
say "configuration"
install -d -m 0755 "$etc"
for f in explorer.env faucet.env pool.env backup.env maker.toml status-probe.json; do
  [ -f "$rendered/etc/lataris/$f" ] && install -m 0644 "$rendered/etc/lataris/$f" "$etc/$f"
done
# A secret: drawn once, kept (root-only), never printed.
draw() { printf 'ltr-%s' "$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
# Earlier versions of this kit shared the node's one RPC password with every service (node-client.env):
# that file goes, and the administrator's password, which every service could read, is drawn again.
if [ -e $etc/node-client.env ]; then
  shred -u $etc/node-client.env
  rm -f $etc/node-rpc.env
  say "retired the RPC password the services shared; the administrator's is drawn again"
fi
# The node's administrator: a fixed user and password, root-only (systemd hands it to the node; the
# operator uses it with lataris-cli as root). No service has it.
if has_node && [ ! -s $etc/node-rpc.env ]; then
  ( umask 077; printf 'LTR_RPCUSER=lataris\nLTR_RPCPASSWORD=%s\n' "$(draw)" > $etc/node-rpc.env )
fi
# Each service that calls the node: an RPC user of its own with the least role that works, its password
# in $etc/rpc/<name> (root, 0600: systemd's LoadCredential hands it to that service alone), the
# node's settings only the salted hashes ($etc/lataris.toml, root:lataris, 0640).
if has_node; then
  clients=()
  # The explorer reads with role read; its wallet service broadcasts with a credential of its own, role wallet.
  has explorer && clients+=(explorer:read explorer-wallet:wallet)
  has faucet && clients+=(walletd:wallet)
  if has faucet && [ "${M[MINER_THREADS]:-0}" != 0 ]; then clients+=(miner:mining); fi
  has pool && clients+=(pool:mining)
  # The demo maker reads the chain and broadcasts its swap transactions: role wallet, like the wallet service.
  has maker && clients+=(maker:wallet)
  say "RPC users: ${clients[*]:-none}"
  "$kit/rpc-credentials.sh" --dir $etc/rpc --conf-in "$rendered/etc/lataris/lataris.toml" \
    --conf-out $etc/lataris.toml --conf-group "lataris$sfx" "${clients[@]}"
fi
if has faucet && [ ! -s $etc/faucet-wallet.password ]; then
  ( umask 077; draw > $etc/faucet-wallet.password )
fi
for f in node-rpc.env faucet-wallet.password caddy.env miner.env; do
  if [ -e "$etc/$f" ]; then chown root:root "$etc/$f"; chmod 0600 "$etc/$f"; fi
done

say "Caddy"
hash=""
if [ "$base" = 1 ]; then
  install -m 0644 "$rendered/etc/caddy/Caddyfile" /etc/caddy/Caddyfile
  # The testnet instance's sites (conf.d) are imported; the directory is never empty, so the import always matches.
  install -d /etc/caddy/conf.d
  [ -e /etc/caddy/conf.d/00-lataris.caddy ] || echo "# Sites of other networks on this machine are added here (contrib/deploy/README.md)." > /etc/caddy/conf.d/00-lataris.caddy
  install -d /etc/systemd/system/caddy.service.d
  install -m 0644 "$kit/systemd/caddy-lataris.conf" /etc/systemd/system/caddy.service.d/lataris.conf
  if [ "${M[METRICS]}" = yes ]; then
    # bcrypt: "$2a$14$…". Single quotes keep systemd (and anything else) from reading the "$" signs.
    hash="$(tr -d '\r\n' < "$metrics_pw_file" | caddy hash-password)"
    [[ "$hash" =~ ^\$2[aby]\$[0-9]{2}\$[./A-Za-z0-9]{53}$ ]] || die "caddy hash-password gave no bcrypt hash"
    ( umask 077; printf "LTR_METRICS_HASH='%s'\n" "$hash" > /etc/lataris/caddy.env )
  fi
else
  # The instance adds its sites to main's Caddy; main's own settings stay as main wrote them.
  install -m 0644 "$rendered/etc/caddy/conf.d/lataris$sfx.caddy" "/etc/caddy/conf.d/lataris$sfx.caddy"
  hash="$(sed -n "s/^LTR_METRICS_HASH='\(.*\)'\$/\1/p" /etc/lataris/caddy.env 2>/dev/null || true)"
fi
LTR_METRICS_HASH="$hash" caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null

if [ "$base" = 1 ]; then
say "node exporter"
textfile=/var/lib/prometheus/node-exporter
has status && textfile=/var/lib/lataris-status/metrics
cat > /etc/default/prometheus-node-exporter <<EOF
# Written by contrib/deploy/provision.sh: on loopback only (Caddy's metrics site passes it on).
ARGS="--web.listen-address=127.0.0.1:9100 --collector.textfile.directory=$textfile"
EOF
fi

if has status && [ "$base" = 1 ]; then
  say "Prometheus and Alertmanager (status machine)"
  install -d /etc/prometheus/rules
  install -m 0644 "$rendered/etc/prometheus/prometheus.yml" /etc/prometheus/prometheus.yml
  install -m 0644 "$rendered/etc/prometheus/rules/lataris.rules.yml" /etc/prometheus/rules/lataris.rules.yml
  if [ -n "$metrics_pw_file" ]; then
    install -o root -g prometheus -m 0640 "$metrics_pw_file" /etc/prometheus/lataris-metrics.password
  fi
  am="$(mktemp)"
  cp "$rendered/etc/prometheus/alertmanager.yml" "$am"
  if grep -q 'auth_password: "@SMTP_PASSWORD@"' "$am"; then
    [ -s "$smtp_pw_file" ] || die "ALERT_SMTP_USER is set: give --smtp-password-file"
    pw="$(tr -d '\r\n' < "$smtp_pw_file")"
    case "$pw" in *'"'* | *\\*) die "the SMTP password may not contain a double quote or a backslash" ;; esac
    PW="$pw" python3 -I -c 'import os,sys; p=sys.argv[1]; s=open(p).read().replace("@SMTP_PASSWORD@", os.environ["PW"]); open(p,"w").write(s)' "$am"
  fi
  install -o root -g prometheus -m 0640 "$am" /etc/prometheus/alertmanager.yml
  rm -f "$am"
  promtool check config /etc/prometheus/prometheus.yml >/dev/null
  amtool check-config /etc/prometheus/alertmanager.yml >/dev/null
  cat > /etc/default/prometheus <<'EOF'
# Written by contrib/deploy/provision.sh: on loopback only (reach it with ssh -L 9090:127.0.0.1:9090).
ARGS="--web.listen-address=127.0.0.1:9090 --storage.tsdb.retention.time=60d"
EOF
  cat > /etc/default/prometheus-alertmanager <<'EOF'
# Written by contrib/deploy/provision.sh: on loopback only, one instance (no cluster).
ARGS="--web.listen-address=127.0.0.1:9093 --cluster.listen-address="
EOF
fi

# --- Units. ---------------------------------------------------------------------------------------------
say "units"
units=()
has_node && units+=(lataris$sfx-node.service)
has explorer && units+=(lataris$sfx-explorer.service lataris$sfx-region-refresh.service lataris$sfx-region-refresh.timer)
has faucet && units+=(lataris$sfx-walletd.service lataris$sfx-faucet.service)
# The payouts unit is installed, never enabled here: docs/POOL.md §8.4, contrib/deploy/README.md ("The pool").
has pool && units+=(lataris$sfx-pool.service lataris$sfx-pool-payouts.service)
has status && units+=(lataris-status-probe.service lataris-status-probe.timer)
if has status && [ -n "$heartbeat_file" ]; then units+=(lataris-status-heartbeat.service lataris-status-heartbeat.timer); fi
if has faucet && [ "${M[MINER_THREADS]:-0}" != 0 ]; then units+=(lataris$sfx-miner.service); fi
has maker && units+=(lataris$sfx-bitcoind.service lataris$sfx-maker.service)
# Every machine runs the weekly snapshot: the node's identity keys are archived on each (docs/LIGHT.md, "Pinned
# seeds": a lost key means every app treats this seed as unverified), and the wallets' data where there is any.
units+=(lataris$sfx-snapshot.service lataris$sfx-snapshot.timer)
# The snapshot service may write here and nowhere else (ReadWritePaths): it must exist.
install -d -m 0700 "/var/backups/lataris$sfx"
for u in "${units[@]}"; do install -m 0644 "$rendered/etc/systemd/system/$u" "/etc/systemd/system/$u"; done
systemctl daemon-reload

if has_node; then systemctl enable lataris$sfx-node.service; systemctl restart lataris$sfx-node.service; fi
if has explorer; then
  # The language hint's country file first (the explorer starts without it and picks it up within a
  # minute, so a failed download here is a warning, not a stop; the monthly timer tries again).
  systemctl enable --now lataris$sfx-region-refresh.timer
  systemctl start lataris$sfx-region-refresh.service || say "WARNING: the DB-IP country file was not fetched (no region hint until it is: journalctl -u lataris$sfx-region-refresh)"
  systemctl enable lataris$sfx-explorer.service; systemctl restart lataris$sfx-explorer.service
fi
if has faucet; then
  systemctl enable lataris$sfx-walletd.service
  systemctl restart lataris$sfx-walletd.service
  W=(runuser -u lataris$sfx-faucet -- /usr/local/bin/ltr-wallet-cli --network $net_flag --datadir $lib-faucet call --rpcwait 120)
  if grep -q '"loaded": *true' <<< "$("${W[@]}" getwalletinfo)"; then
    say "the faucet's wallet exists"
  else
    say "creating the faucet's wallet (its 24 words go to $words)"
    new_words $words "${W[@]}" createwallet - < $etc/faucet-wallet.password \
      || die "the faucet's wallet is not loaded and none was created. $words may hold the only copy of earlier words: take them offline (lataris$sfx-take-faucet-words), find out why the wallet service has no wallet loaded, then run again"
  fi
  if [ "${M[MINER_THREADS]:-0}" != 0 ]; then
    if [ ! -s $etc/miner.env ]; then
      addr="$("${W[@]}" getnewaddress Mining | tr -d '"[:space:]')"
      ( umask 077; printf 'LTR_MINER_ADDRESS=%s\nLTR_MINER_THREADS=%s\n' "$addr" "${M[MINER_THREADS]}" > $etc/miner.env )
    fi
    systemctl enable lataris$sfx-miner.service; systemctl restart lataris$sfx-miner.service
  else
    # MINER_THREADS is 0 now: no miner, and its RPC user is gone (rpc-credentials.sh above).
    if systemctl cat lataris$sfx-miner.service >/dev/null 2>&1; then systemctl disable --now lataris$sfx-miner.service; fi
  fi
  systemctl enable lataris$sfx-faucet.service; systemctl restart lataris$sfx-faucet.service
fi
if has maker; then
  # --- The demo swap maker (testnet only: render.sh refuses it on main, and ltr-maker's demo mode on main's chains). ---
  say "the demo maker's Bitcoin Core (signet)"
  btc_url="${M[MAKER_BITCOIND_URL]}" btc_sha="${M[MAKER_BITCOIND_SHA256]}"
  [[ "$btc_sha" =~ ^[0-9a-f]{64}$ ]] && [[ "$btc_url" == https://*.tar.gz ]] || die "MAKER_BITCOIND_URL and MAKER_BITCOIND_SHA256 are needed (site.testnet.env)"
  btc_name="$(basename "$btc_url" .tar.gz)"
  if [ ! -x "/opt/lataris-bitcoin/$btc_name/bin/bitcoind" ]; then
    install -d -m 0755 /opt/lataris-bitcoin
    btc_tmp="$(mktemp -d /opt/lataris-bitcoin/.unpack.XXXXXX)"
    curl -fsSL --proto '=https' --tlsv1.2 "$btc_url" -o "$btc_tmp/core.tar.gz"
    # The pinned digest decides: nothing of a download that does not match it is unpacked.
    echo "$btc_sha  $btc_tmp/core.tar.gz" | sha256sum -c --status || { rm -rf "$btc_tmp"; die "$btc_url does not have the SHA-256 MAKER_BITCOIND_SHA256 pins: nothing installed"; }
    tar -xzf "$btc_tmp/core.tar.gz" -C "$btc_tmp" --no-same-owner
    inner="$(find "$btc_tmp" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | head -1)"
    [ -n "$inner" ] && [ -x "$btc_tmp/$inner/bin/bitcoind" ] || die "$btc_url holds no bin/bitcoind"
    chmod -R go-w "$btc_tmp/$inner"
    mv "$btc_tmp/$inner" "/opt/lataris-bitcoin/$btc_name"
    rm -rf "$btc_tmp"
  fi
  ln -sfn "/opt/lataris-bitcoin/$btc_name/bin/bitcoind" /usr/local/bin/bitcoind
  ln -sfn "/opt/lataris-bitcoin/$btc_name/bin/bitcoin-cli" /usr/local/bin/bitcoin-cli
  # Its RPC user "maker": a password of its own (kept), the hash in bitcoin.conf as Bitcoin Core wants it
  # (rpcauth=user:salt$HMAC-SHA256(key = the salt's hex text, message = the password)); the maker reads the
  # password as a credential, "maker:<password>".
  if [ ! -s "$etc/rpc/maker-bitcoind" ]; then
    ( umask 077; printf 'maker:%s' "$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$etc/rpc/maker-bitcoind" )
  fi
  rpcauth="$(python3 -I -c 'import hashlib, hmac, os, sys
salt = os.urandom(16).hex()
pw = open(sys.argv[1]).read().split(":", 1)[1]
print("maker:%s$%s" % (salt, hmac.new(salt.encode(), pw.encode(), hashlib.sha256).hexdigest()))' "$etc/rpc/maker-bitcoind")"
  ( umask 027; cat > "$etc/bitcoin.conf" <<CONF
# Written by contrib/deploy/provision.sh for the demo maker's Bitcoin Core: signet, the indexes the maker needs,
# RPC on loopback for the user "maker", no inbound peers.
signet=1
server=1
txindex=1
blockfilterindex=1
listen=0
[signet]
rpcbind=127.0.0.1
rpcallowip=127.0.0.1
rpcport=38332
fallbackfee=0.0001
rpcauth=$rpcauth
CONF
  )
  chown "root:lataris$sfx-bitcoind" "$etc/bitcoin.conf"; chmod 0640 "$etc/bitcoin.conf"
  chmod 0600 "$etc/rpc/maker-bitcoind"
  systemctl enable "lataris$sfx-bitcoind.service"; systemctl restart "lataris$sfx-bitcoind.service"
  BC=(bitcoin-cli -conf="$etc/bitcoin.conf" -datadir="$lib-bitcoind" -rpcwait -rpcclienttimeout=120)
  if ! grep -q '"maker"' <<< "$("${BC[@]}" listwallets)"; then
    "${BC[@]}" -named createwallet wallet_name=maker load_on_startup=true >/dev/null 2>&1 || "${BC[@]}" loadwallet maker >/dev/null
  fi

  say "the demo maker's seed"
  [ -s "$etc/maker-passphrase" ] || ( umask 077; draw > "$etc/maker-passphrase" )
  chown root:root "$etc/maker-passphrase"; chmod 0600 "$etc/maker-passphrase"
  install -d -m 0700 -o "lataris$sfx-maker" -g "lataris$sfx-maker" "$lib-maker"
  # The settings point at systemd's credential path, which exists only inside the unit: for these commands the
  # password is read from its file.
  mk_cfg="$(mktemp)"
  sed "s#^passphrase_file = .*#passphrase_file = \"$etc/maker-passphrase\"#" "$etc/maker.toml" > "$mk_cfg"
  maker_words="/root/lataris$sfx-maker-recovery.json"
  if [ ! -e "$lib-maker/maker.ltw" ]; then
    say "creating the maker's seed (its 24 words go to $maker_words)"
    ltr-maker init --config "$mk_cfg" --words-file "$maker_words" \
      || die "the maker's seed was not created. $maker_words may hold words of an earlier attempt: take them offline, remove it, run again"
    chown "lataris$sfx-maker:lataris$sfx-maker" "$lib-maker/maker.ltw"
  fi
  # What the owner needs for the maker list (docs/MAKER.md, "The maker list") and the inventory addresses to fund.
  key_hash="$(ltr-maker identity --config "$mk_cfg" | sed -n 's/^key_hash //p')"
  [[ "$key_hash" =~ ^[0-9a-f]{64}$ ]] || die "ltr-maker identity gave no key hash"
  maker_host="${M[MAKER_HOST]}"
  ( umask 077; printf '{"name": "Lataris demo maker", "url": "https://%s", "key_hash": "%s", "pairs": ["sell_ltr_for_btc", "sell_btc_for_ltr"]}\n' \
      "$maker_host" "$key_hash" > "/root/lataris$sfx-maker-entry.json" )
  say "the maker's list entry is in /root/lataris$sfx-maker-entry.json (key_hash $key_hash)"
  if grep -q '^\[ethereum\]' "$etc/maker.toml"; then
    say "the maker's Ethereum inventory address (Sepolia ETH and USDC, and gas): $(ltr-maker eth-address --config "$mk_cfg")"
  fi
  rm -f "$mk_cfg"
  systemctl enable "lataris$sfx-maker.service"; systemctl restart "lataris$sfx-maker.service"
fi
if has pool; then systemctl enable lataris$sfx-pool.service; systemctl restart lataris$sfx-pool.service; fi
if has status && [ "$base" = 1 ]; then
  # The incident notes the status page shows (lataris-incident): an empty file until the operator adds one.
  if [ ! -e /var/lib/lataris-status/public/incidents.json ]; then
    install -d -m 0755 -o lataris-status -g lataris-status /var/lib/lataris-status /var/lib/lataris-status/public
    install -m 0644 -o lataris-status -g lataris-status "$kit/status/incidents.json" /var/lib/lataris-status/public/incidents.json
  fi
  if [ -n "$heartbeat_file" ]; then
    if [ ! -s "$heartbeat_file" ] || ! grep -qE '^https://[^[:space:]"]+$' "$heartbeat_file"; then
      die "--heartbeat-url-file must hold one https:// URL"
    fi
    install -m 0600 -o root -g root "$heartbeat_file" $etc/heartbeat.url
    systemctl enable --now lataris-status-heartbeat.timer
  else
    systemctl disable --now lataris-status-heartbeat.timer 2>/dev/null || true
    rm -f $etc/heartbeat.url
  fi
  systemctl enable --now lataris-status-probe.timer
  systemctl enable prometheus.service prometheus-alertmanager.service
  systemctl restart prometheus.service prometheus-alertmanager.service
fi
systemctl enable --now lataris$sfx-snapshot.timer
if [ "$base" = 1 ]; then
  systemctl enable prometheus-node-exporter.service; systemctl restart prometheus-node-exporter.service
  systemctl enable caddy.service; systemctl restart caddy.service
else
  # main's Caddy keeps running: it reads the new sites without dropping a connection.
  systemctl reload caddy.service
fi

say "done. Check this machine as contrib/deploy/README.md says for its roles: ${roles[*]}"
systemctl --no-pager --plain list-units 'lataris*' caddy.service prometheus-node-exporter.service sshguard.service | sed -n '1,20p'
if [ -e "$words" ]; then
  cat <<EOF

==> TO DO NOW: the faucet wallet's 24 recovery words are in $words (root
    only). Whoever has them can spend the faucet's coins. Copy them offline, then shred the file:
      lataris$sfx-take-faucet-words      shows them once and shreds the file when you type SHRED (ssh -t), or
      lataris$sfx-backup-secrets         from your machine: ssh root@<this machine> lataris$sfx-backup-secrets >
                                     faucet-secrets.tar.age (encrypted, with the wallet's password); check
                                     it offline, then here: shred -u $words
    (contrib/deploy/README.md, "Backups"). This reminder repeats on every run while the file is here.
EOF
fi
if has maker && [ -e "/root/lataris$sfx-maker-recovery.json" ]; then
  cat <<EOF

==> TO DO NOW: the demo maker's 24 recovery words are in /root/lataris$sfx-maker-recovery.json (root only).
    They derive its Bitcoin and Ethereum inventory keys. Copy them offline, then:
      lataris$sfx-take-faucet-words /root/lataris$sfx-maker-recovery.json    shows them once and shreds the file when you type SHRED (ssh -t)
    Its entry for the maker list is /root/lataris$sfx-maker-entry.json (docs/MAKER.md, "The maker list").
EOF
fi
