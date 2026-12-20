#!/usr/bin/env bash
# Static checks of the deploy kit (contrib/deploy/README.md, "Checking the kit"): nothing is started or
# deployed. It renders every machine of both networks' settings (site.env is main's, site.testnet.env the
# testnet's; with stand-ins for the operator's values) for both targets, the testnet on main's machines, one server for
# both networks (README, "One server to start"), and the
# two staging rehearsals (regtest, and main on its real parameters), then checks the result with the real tools, through their official
# Docker images where they are not installed:
#   caddy validate (every Caddyfile), promtool check config and test rules, amtool check-config,
#   nft -c (every firewall, in a user namespace), systemd-analyze verify (stand-in programs),
#   docker compose config (every machine, and the staging rehearsal), shellcheck, the status probe's tests;
# and the kit's own guarantees:
#   the firewall counts IPv6 sources per /64 and rate-limits QUIC (UDP 443) like TCP 443; ADMIN_SOURCES
#   limits SSH; a reverse proxy in front (EDGE_PROXY_SOURCES) trusted by Caddy and spared the per-source limit on
#   80/443 only when set, its values checked; the sshd drop-in's settings win over later files; the authorized-key and session guards
#   (ssh-guard.sh) refuse what would lock the operator out; each service's RPC credential
#   (rpc-credentials.sh: files, modes, the HMAC, the node's settings, keeping and rotating) and each unit
#   using its own; the explorer's own user; the Docker variant's secrets (docker-secrets.sh: modes and
#   owners, under fakeroot when installed) and networks (only the node's clients share one with it;
#   Caddy reaches only front); security.txt and Caddy's text/plain for it; HSTS with preload; no trace of
#   the removed documentation site; Caddy's admin API on a 0600 socket, its timeouts, the faucet's and
#   explorer's body caps and its unit's sandbox; the loopback-only units; the point of sale behind HTTPS;
#   the firewall's MLD and DHCPv6; sshd's values for the sudo user too; Caddy's apt key by its whole
#   fingerprint set and its repository pinned; the faucet's recovery words never overwritten; lataris-restore
#   refusing archives with entries outside their directory; render.sh refusing unknown settings; public
#   images pinned by digest; the single-host kit's RPC users; the desktop release workflow (v* tags, the
#   release Environment, no cached target/, no secret in GITHUB_ENV, a pinned signing tool, the Apple key imported
#   non-extractable before any third-party code and its keychain unlocked only to sign, the tag on main, actionlint),
#   and the Android one (the four signing secrets required, the keystore written late and deleted, release-mode APK checks);
#   and, when a built lataris-cli has an `rpcauth` command, that its hash is the one rpc-credentials.sh
#   computes and that rpc-init's users work with it.
#
#   contrib/deploy/check.sh
#
# Exit 0 when every check passes. The images it runs (pulled when missing) are pinned by digest below.
set -uo pipefail
caddy_img=caddy:2.11-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0
prometheus_img=prom/prometheus:v3.16.0@sha256:e04987641b57704f408e31f6373ba4138ecf27cb4a165d24aabb6c38fddd0f06
alertmanager_img=prom/alertmanager:v0.35.1@sha256:4e3d029e69c7f61dd53a2b31a3dc427a2b81736cffca185c0854075e07969e36
shellcheck_img=koalaman/shellcheck:stable@sha256:c9a9cafadb136460fb5a362f6d111427486be1762adb3493d80a56a53c1cc00f
actionlint_img=rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667
kit="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$kit/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0
check() { local name="$1"; shift; if "$@" > "$work/log" 2>&1; then echo "ok    $name"; else echo "FAIL  $name"; sed 's/^/      /' "$work/log" | tail -20; failures=$((failures + 1)); fi; }

# Stand-ins for what the operator fills in; the alert thresholds are the settings files' defaults, which the rule
# tests expect. The testnet's machines are the classic layout here (the website and status page on one machine of
# its own, the maker with the faucet): the tests below look at those machines.
btcsha="$(printf 'a%.0s' $(seq 64))"
stand_in() {
  sed -e 's/^ACME_EMAIL=$/ACME_EMAIL=ops@example.org/' -e 's/^MONITOR_SOURCES=$/MONITOR_SOURCES=203.0.113.7,2001:db8::7/' \
      -e "s/^POOL_ADDRESS=\$/POOL_ADDRESS=$1/" -e 's/^OPERATOR_CONTACT=$/OPERATOR_CONTACT=ops@example.org/' \
      -e 's/^ALERT_NO_BLOCK_MINUTES=.*/ALERT_NO_BLOCK_MINUTES=20/' -e 's/^ALERT_MIN_PEERS=.*/ALERT_MIN_PEERS=2/' \
      -e 's/^ALERT_FAUCET_MIN_PAYOUTS=.*/ALERT_FAUCET_MIN_PAYOUTS=50/' \
      -e 's#^MAKER_BITCOIND_URL=$#MAKER_BITCOIND_URL=https://bitcoincore.org/bin/stand-in/bitcoin-0-x86_64-linux-gnu.tar.gz#' \
      -e "s/^MAKER_BITCOIND_SHA256=\$/MAKER_BITCOIND_SHA256=$btcsha/" "$2"
}
stand_in tlt1qexample "$kit/site.testnet.env" | sed -e 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet+maker,pool,website+status/' -e 's/^INSTANCE=testnet/INSTANCE=/' > "$work/site.env"
# The Docker variant has no real demo maker (only the regtest rehearsal's): the machines without it.
sed 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet,pool,website+status/' "$work/site.env" > "$work/site-docker.env"
stand_in lt1qexample "$kit/site.env" > "$work/main-site.env"
check "render (native)" "$kit/render.sh" --env "$work/site.env" --out "$work/native"
check "render (docker)" "$kit/render.sh" --env "$work/site-docker.env" --out "$work/docker" --target docker
check "render (main, native)" "$kit/render.sh" --env "$work/main-site.env" --out "$work/main-native"
check "render (main, docker)" "$kit/render.sh" --env "$work/main-site.env" --out "$work/main-docker" --target docker
check "render (staging)" "$kit/render.sh" --env "$kit/staging/site.env" --out "$work/staging" --target docker
check "render (staging, main)" "$kit/render.sh" --env "$kit/staging/site.main.env" --out "$work/staging-main" --target docker
check "render refuses an empty ACME_EMAIL" bash -c "! '$kit/render.sh' --env '$kit/site.env' --out '$work/x'"
check "render refuses an empty ACME_EMAIL (testnet)" bash -c "! '$kit/render.sh' --env '$kit/site.testnet.env' --out '$work/x'"
check "render: the web wallet's site is testnet-wallet.<DOMAIN> (testnet) or wallet.<DOMAIN> (main) unless WALLET_HOST names one" bash -c "
  sed 's/^DOMAIN=.*/DOMAIN=example.org/' '$work/site.env' > '$work/domain.env'
  '$kit/render.sh' --env '$work/domain.env' --out '$work/domain' >/dev/null &&
    grep -q '^testnet-wallet\.example\.org {' '$work/domain/explorer/etc/caddy/Caddyfile' &&
    { cat '$work/domain.env'; echo WALLET_HOST=w.example.org; } > '$work/wallet-host.env' &&
    '$kit/render.sh' --env '$work/wallet-host.env' --out '$work/wallet-host' >/dev/null &&
    grep -q '^w\.example\.org {' '$work/wallet-host/explorer/etc/caddy/Caddyfile' &&
    sed 's/^DOMAIN=.*/DOMAIN=example.org/' '$work/main-site.env' > '$work/main-domain.env' &&
    '$kit/render.sh' --env '$work/main-domain.env' --out '$work/main-domain' >/dev/null &&
    grep -q '^wallet\.example\.org {' '$work/main-domain/explorer/etc/caddy/Caddyfile'"
sed 's/^ADMIN_SOURCES=.*/ADMIN_SOURCES=198.51.100.0\/24,203.0.113.9,2001:db8:1::\/48/' "$work/site.env" > "$work/admin.env"
check "render (ADMIN_SOURCES set)" "$kit/render.sh" --env "$work/admin.env" --out "$work/admin" seed1 website
check "render refuses an ADMIN_SOURCES item that is no address" bash -c \
  "sed 's/^ADMIN_SOURCES=.*/ADMIN_SOURCES=198.51.100.0\/24,office/' '$work/site.env' > '$work/badadmin.env'; ! '$kit/render.sh' --env '$work/badadmin.env' --out '$work/x'"

# shellcheck disable=SC2016 # a bcrypt hash, "$" and all
hash='$2a$14$Zkx19XLiW6VYouLHR5NmfOFU0z2GTNmpkT/5qqR7hx4IjWJPDhjvG'
for f in "$work"/native/*/etc/caddy/Caddyfile "$work"/docker/*/etc/caddy/Caddyfile "$work"/staging/*/etc/caddy/Caddyfile \
         "$work"/main-native/*/etc/caddy/Caddyfile "$work"/main-docker/*/etc/caddy/Caddyfile "$work"/staging-main/*/etc/caddy/Caddyfile; do
  m="${f#"$work"/}"; m="${m%%/etc/*}"
  check "caddy validate $m" docker run --rm -e "LTR_METRICS_HASH=$hash" -v "$f:/etc/caddy/Caddyfile:ro" \
    "$caddy_img" caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile
done

check "caddy validate (a shop, local CA)" docker run --rm -v "$kit/pos/Caddyfile.local-ca:/etc/caddy/Caddyfile:ro" \
  "$caddy_img" caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile
# The DNS-challenge file needs a provider's module, which Caddy's standard build lacks: only that may fail.
check "caddy adapt (a shop, DNS challenge: only the provider module missing)" bash -c "docker run --rm \
  -v '$kit/pos/Caddyfile.dns:/etc/caddy/Caddyfile:ro' '$caddy_img' caddy validate --config /etc/caddy/Caddyfile \
  --adapter caddyfile 2>&1 | grep -q \"module not registered: dns.providers.cloudflare\""

# HSTS for the preload list on every site; security.txt served as plain text by the website's site.
check "Caddy: HSTS two years, subdomains, preload" \
  grep -q 'Strict-Transport-Security "max-age=63072000; includeSubDomains; preload"' "$work/native/website/etc/caddy/Caddyfile"
check "Caddy: /.well-known/security.txt as text/plain" bash -c \
  "grep -q '@security_txt path /.well-known/security.txt' '$work/native/website/etc/caddy/Caddyfile' \
   && grep -q 'header @security_txt Content-Type \"text/plain; charset=utf-8\"' '$work/native/website/etc/caddy/Caddyfile'"

# The desktop app's update notice: /latest.json and /latest.json.<name>.sig at the website's root, with their own
# content types and no caching (apps/desktop/src-tauri/src/update.rs reads exactly these addresses). Caddy itself
# serves a stand-in root, with the rendered website site's own lines for them.
update_notice_served() {
  local cf="$work/native/website/etc/caddy/Caddyfile" root="$work/notice-root" name="ltr-check-notice-$$" port out ok=0
  mkdir -p "$root/assets"
  printf '{"date":"2026-11-23","version":"0.1.0"}\n' >"$root/latest.json"
  printf -- '-----BEGIN SSH SIGNATURE-----\nstand-in\n-----END SSH SIGNATURE-----\n' >"$root/latest.json.alice.sig"
  cp "$root/latest.json.alice.sig" "$root/latest.json.bob.sig"
  printf 'x\n' >"$root/assets/a.js"
  {
    printf '{\n\tauto_https off\n\tadmin off\n}\n'
    awk '/^\(static_cache\) \{/,/^}/' "$cf"
    printf ':8080 {\n\timport static_cache\n'
    sed -n '/@update_notice path/,/^\troot \*/p' "$cf" | sed '$d'
    printf '\troot * /srv\n\tfile_server\n}\n'
  } >"$work/notice.caddy"
  grep -q '@update_notice_sig' "$work/notice.caddy" || { echo "the rendered website site has no update-notice lines"; return 1; }
  chmod -R a+rX "$root"
  port="$(python3 -I -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  docker run -d --rm --name "$name" -p "127.0.0.1:$port:8080" -v "$work/notice.caddy:/etc/caddy/Caddyfile:ro" \
    -v "$root:/srv:ro" "$caddy_img" >/dev/null || return 1
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    curl -fsS -o /dev/null "http://127.0.0.1:$port/latest.json" 2>/dev/null && { ok=1; break; }
    sleep 1
  done
  if [ "$ok" = 1 ]; then
    ok=0
    out="$(curl -sS -D - -o /dev/null "http://127.0.0.1:$port/latest.json"; curl -sS -D - -o /dev/null "http://127.0.0.1:$port/latest.json.bob.sig";
           curl -sS -D - -o /dev/null "http://127.0.0.1:$port/assets/a.js")"
    python3 -I - "$out" <<'PY' && ok=1
import re, sys
resp = [r for r in re.split(r"\r?\n\r?\n", sys.argv[1]) if r.strip()]
problems = []
def h(r, name):
    m = re.search(r"^%s: (.*?)\r?$" % name, r, re.M | re.I)
    return m.group(1) if m else None
want = [("latest.json", "application/json; charset=utf-8", "no-cache"),
        ("latest.json.<name>.sig", "text/plain; charset=utf-8", "no-cache")]
for r, (what, ctype, cache) in zip(resp, want):
    if not r.startswith("HTTP/1.1 200"):
        problems.append("%s: %s" % (what, r.splitlines()[0]))
    if h(r, "Content-Type") != ctype:
        problems.append("%s: Content-Type %r, wanted %r" % (what, h(r, "Content-Type"), ctype))
    if h(r, "Cache-Control") != cache:
        problems.append("%s: Cache-Control %r, wanted %r" % (what, h(r, "Cache-Control"), cache))
if len(resp) != 3 or h(resp[2], "Cache-Control") != "public, max-age=31536000, immutable":
    problems.append("the site's other rules (immutable /assets/) changed")
if problems:
    sys.exit("\n".join(problems))
print("latest.json: application/json, no-cache; latest.json.<name>.sig: text/plain, no-cache")
PY
  fi
  docker rm -f "$name" >/dev/null 2>&1
  [ "$ok" = 1 ] || { echo "$out"; return 1; }
}
check "Caddy: /latest.json and /latest.json.<name>.sig served as JSON and text, never cached (served by Caddy)" update_notice_served

# provision.sh puts the release's latest.json and its signature files at the website's root (the installed release's
# web/website, which /srv/lataris/website points at): the block is run here with stand-in helpers.
# shellcheck disable=SC2034,SC2329 # the block under test reads these variables and calls these helpers
provision_update_notice() {
  local t="$work/prov" rel="$work/prov/release" site="$work/prov/site" block
  rm -rf "$t"; mkdir -p "$rel" "$site"
  block="$(sed -n '/^# The desktop app.s update notice/,/^fi$/p' "$kit/provision.sh")"
  [ -n "$block" ] || { echo "provision.sh has no update-notice block"; return 1; }
  printf '{"date":"2026-11-23","version":"0.1.0"}\n' >"$rel/latest.json"
  printf 'sig a\n' >"$rel/latest.json.alice.sig"; printf 'sig b\n' >"$rel/latest.json.bob.sig"
  printf 'old\n' >"$site/latest.json.gone.sig"; printf 'old\n' >"$site/latest.json"
  run() ( has() { [ "$1" = website ]; }; web_dir() { echo "$site"; }; say() { echo "$*"; }; die() { echo "$*" >&2; exit 1; }
          skip_release="$1" release="$rel" min_signers=2; eval "$block" )
  run 1 >/dev/null || return 1
  [ "$(cat "$site/latest.json")" = old ] || { echo "--skip-release changed the installed notice"; return 1; }
  run 0 >"$t/out" || { cat "$t/out"; return 1; }
  cmp -s "$rel/latest.json" "$site/latest.json" || { echo "latest.json not installed"; return 1; }
  [ "$(cat "$site/latest.json.alice.sig")" = "sig a" ] && [ "$(cat "$site/latest.json.bob.sig")" = "sig b" ] || { echo "signatures not installed"; return 1; }
  [ ! -e "$site/latest.json.gone.sig" ] || { echo "an old signature stayed"; return 1; }
  [ "$(stat -c %a "$site/latest.json")" = 644 ] || { echo "latest.json is not 0644"; return 1; }
  ! grep -q WARNING "$t/out" || { echo "warned with two signatures"; return 1; }
  rm "$rel/latest.json.bob.sig"; run 0 >"$t/out"
  grep -q WARNING "$t/out" || { echo "no warning with one signature"; return 1; }
  cp "$rel/latest.json.alice.sig" "$rel/latest.json.bad name.sig"; run 0 >"$t/out" 2>&1 && { echo "a signer name with a space was accepted"; return 1; }
  rm "$rel/latest.json.bad name.sig" "$rel/latest.json"; printf 'keep\n' >"$site/latest.json"; run 0 >/dev/null
  [ "$(cat "$site/latest.json")" = keep ] || { echo "a release without latest.json replaced the notice"; return 1; }
  echo "latest.json and its signature files installed at the site's root, old signatures replaced, none with --skip-release"
}
check "provision.sh: the release's latest.json and signatures at the website's root" provision_update_notice

# The website's 404 pages: a missing address under a language prefix gets that language's 404.html, status 404.
check "Caddy: /<lang>/404.html with status 404 for a missing address under a language prefix" bash -c \
  "grep -q 'import not_found_lang' '$work/native/website/etc/caddy/Caddyfile' \
   && grep -q 'rewrite \* /{re.lang.1}/404.html' '$work/native/website/etc/caddy/Caddyfile' \
   && grep -q 'path_regexp lang ^/(es|pt-BR|fr|de|zh-CN|ja|it|tr|ko|ru|ar|sq)' '$work/native/website/etc/caddy/Caddyfile'"

# security.txt (RFC 9116): the fields, an Expires in the future and at most about a year ahead.
security_txt() {
  python3 -I - "$repo/apps/website/public/.well-known/security.txt" "$(sed -n 's/^WEBSITE_HOST=//p' "$kit/site.env")" <<'PY'
import datetime, re, sys
raw = open(sys.argv[1], "rb").read()
if b"\r" in raw or not raw.endswith(b"\n"):
    sys.exit("lines must end with LF, the last one too")
fields = {}
for line in raw.decode("utf-8").splitlines():
    if not line or line.startswith("#"):
        continue
    m = re.fullmatch(r"([A-Za-z-]+): (\S.*)", line)
    if not m:
        sys.exit("not a field: %r" % line)
    fields.setdefault(m.group(1).lower(), []).append(m.group(2))
contacts = fields.get("contact", [])
need = ["https://github.com/lataris-network/lataris/security/advisories/new"]
if any(c.startswith("mailto:") for c in contacts):
    sys.exit("Contact: %s names a mailbox; GitHub's private reporting is the only contact" % contacts)
if contacts != need:
    sys.exit("Contact: %s, not %s" % (contacts, need))
if len(fields.get("expires", [])) != 1:
    sys.exit("exactly one Expires is required")
exp = datetime.datetime.fromisoformat(fields["expires"][0].replace("Z", "+00:00"))
now = datetime.datetime.now(datetime.timezone.utc)
if exp <= now:
    sys.exit("Expires %s is past: write a new date (at most a year ahead)" % exp)
if exp > now + datetime.timedelta(days=372):
    sys.exit("Expires %s is more than a year ahead" % exp)
want = {"preferred-languages": ["en"],
        "canonical": ["https://%s/.well-known/security.txt" % sys.argv[2]],
        "policy": ["https://github.com/lataris-network/lataris/blob/main/SECURITY.md"]}
for k, v in want.items():
    if fields.get(k) != v:
        sys.exit("%s: %s, not %s" % (k, fields.get(k), v))
print("expires", exp.date(), "(%d days)" % (exp - now).days)
PY
}
check "security.txt (RFC 9116 fields, Expires ahead)" security_txt

for t in native docker staging main-native main-docker staging-main; do
  for d in "$work/$t"/*/etc/prometheus; do
    [ -d "$d" ] || continue
    printf 'stand-in\n' > "$d/lataris-metrics.password"
    cp "$kit/templates/prometheus/lataris.rules.test.yml" "$d/rules/"
    check "promtool check config ($t)" docker run --rm --entrypoint promtool -v "$d:/etc/prometheus:ro" \
      "$prometheus_img" check config /etc/prometheus/prometheus.yml
    # The rule tests expect site.env's default thresholds; staging lowers some on purpose.
    if [[ "$t" != staging* ]]; then
      check "promtool test rules ($t)" docker run --rm --entrypoint promtool -w /etc/prometheus/rules \
        -v "$d:/etc/prometheus:ro" "$prometheus_img" test rules lataris.rules.test.yml
    fi
    check "amtool check-config ($t)" docker run --rm --entrypoint amtool -v "$d:/etc/prometheus:ro" \
      "$alertmanager_img" check-config /etc/prometheus/alertmanager.yml
  done
done
sed -e 's/^ALERT_EMAIL_TO=$/ALERT_EMAIL_TO=ops@example.org/' -e 's/^ALERT_EMAIL_FROM=$/ALERT_EMAIL_FROM=alerts@example.org/' \
    -e 's/^ALERT_SMTP_HOST=$/ALERT_SMTP_HOST=smtp.example.org:587/' -e 's/^ALERT_SMTP_USER=$/ALERT_SMTP_USER=alerts/' \
    "$work/site.env" > "$work/mail.env"
"$kit/render.sh" --env "$work/mail.env" --out "$work/mail" website >/dev/null 2>&1
sed -i 's/@SMTP_PASSWORD@/stand-in/' "$work/mail/website/etc/prometheus/alertmanager.yml" 2>/dev/null
check "amtool check-config (with mail)" docker run --rm --entrypoint amtool -v "$work/mail/website/etc/prometheus:/etc/prometheus:ro" \
  "$alertmanager_img" check-config /etc/prometheus/alertmanager.yml

# --- The firewall. ------------------------------------------------------------------------------------------
for f in "$work"/native/*/etc/nftables.conf "$work"/docker/*/etc/nftables.conf "$work"/admin/*/etc/nftables.conf \
         "$work"/main-native/*/etc/nftables.conf "$work"/main-docker/*/etc/nftables.conf; do
  m="${f#"$work"/}"; m="${m%%/etc/*}"
  check "nft -c $m" unshare -rn nft -c -f "$f"
done
# firewall_rules FILE ADMIN(yes|no): IPv6 per /64 in both limits, QUIC limited as TCP 443, and SSH from
# ADMIN_SOURCES only when it is set.
firewall_rules() {
  local f="$1" six
  six="$(grep -c 'add @flood6 { ip6 saddr & ffff:ffff:ffff:ffff:: . meta l4proto . th dport limit rate over' "$f")"
  [ "$six" = 2 ] || { echo "IPv6 limits per /64: $six of 2"; return 1; }
  ! grep -qE 'ip6 saddr \. ' "$f" || { echo "an IPv6 limit counts single addresses"; return 1; }
  grep -qE '^[[:space:]]+udp dport 443 ct state new jump limit_web$' "$f" || { echo "no rate limit on UDP 443"; return 1; }
  ! grep -qE 'udp dport 443 accept' "$f" || { echo "UDP 443 accepted without a limit"; return 1; }
  grep -qE '^[[:space:]]+tcp dport \{ 80, 443 \} ct state new jump limit_web$' "$f" || { echo "no rate limit on TCP 80/443"; return 1; }
  if [ "$2" = yes ]; then
    if ! { grep -qE '^[[:space:]]+ip saddr @admin4 tcp dport 22 ct state new jump limit_new$' "$f" \
        && grep -qE '^[[:space:]]+ip6 saddr @admin6 tcp dport 22 ct state new jump limit_new$' "$f" \
        && grep -q 'elements = { 198.51.100.0/24, 203.0.113.9 }' "$f" && grep -q 'elements = { 2001:db8:1::/48 }' "$f"; }; then
      echo "SSH is not limited to ADMIN_SOURCES"; return 1
    fi
    ! grep -qE '^[[:space:]]+tcp dport 22 ' "$f" || { echo "SSH also open to everyone"; return 1; }
  else
    grep -qE '^[[:space:]]+tcp dport 22 ct state new jump limit_new$' "$f" || { echo "no SSH rule"; return 1; }
  fi
}
check "firewall: per /64 and UDP 443 limits (native seed1, website)" bash -c "$(declare -f firewall_rules); \
  firewall_rules '$work/native/seed1/etc/nftables.conf' no && firewall_rules '$work/native/website/etc/nftables.conf' no"
check "firewall: the same in the Docker variant" bash -c "$(declare -f firewall_rules); firewall_rules '$work/docker/pool/etc/nftables.conf' no"
check "firewall: SSH from ADMIN_SOURCES only" bash -c "$(declare -f firewall_rules); \
  firewall_rules '$work/admin/seed1/etc/nftables.conf' yes && grep -qx 'ADMIN_SOURCES=198.51.100.0/24,203.0.113.9,2001:db8:1::/48' '$work/admin/seed1/machine.env'"

# --- SSH: the drop-in, the guards. --------------------------------------------------------------------------
# shellcheck disable=SC2016 # provision.sh's own lines, "$" and all
sshd_dropin() {
  local want got
  want="$(printf '%s\n' 'AllowAgentForwarding no' 'KbdInteractiveAuthentication no' 'LoginGraceTime 30' 'MaxAuthTries 3' \
    'PasswordAuthentication no' 'PermitRootLogin prohibit-password' 'X11Forwarding no')"
  got="$(grep -vE '^[[:space:]]*(#|$)' "$kit/ssh/10-lataris.conf" | LC_ALL=C sort)"
  [ "$got" = "$want" ] || { echo "the drop-in holds:"; echo "$got"; return 1; }
  if ! { grep -q '"$kit/ssh/10-lataris.conf" "$dropin"' "$kit/provision.sh" && grep -q 'sshd -t ||' "$kit/provision.sh" \
      && grep -q 'systemctl reload ssh.service' "$kit/provision.sh" \
      && ! grep -qE 'systemctl (restart|stop|try-restart|reload-or-restart) (ssh|sshd)(\.service|\.socket)?([[:space:]]|$)' "$kit/provision.sh"; }; then
    echo "provision.sh must install it, check it with sshd -t and reload (never restart) sshd"; return 1
  fi
}
check "sshd drop-in: the seven settings, installed after sshd -t, reloaded" sshd_dropin
# With sshd here: our file first, then a main file that says the opposite; sshd keeps the first value.
sshd_effective() {
  local d="$work/sshd" eff want
  mkdir -p "$d"
  ssh-keygen -q -t ed25519 -N '' -f "$d/host_key" || return 1
  # Quoted: a checkout path with a space would otherwise be split into two globs that match nothing.
  printf 'HostKey "%s"\nInclude "%s"\nPasswordAuthentication yes\nPermitRootLogin yes\nX11Forwarding yes\nMaxAuthTries 6\n' \
    "$d/host_key" "$kit/ssh/10-lataris.conf" > "$d/sshd_config"
  eff="$(sshd -T -f "$d/sshd_config" -C user=root,host=localhost,addr=127.0.0.1 2>&1)" || { echo "$eff"; return 1; }
  for want in 'passwordauthentication no' 'kbdinteractiveauthentication no' 'permitrootlogin (without|prohibit)-password' \
              'maxauthtries 3' 'logingracetime 30' 'x11forwarding no' 'allowagentforwarding no'; do
    grep -qixE "$want" <<< "$eff" || { echo "sshd -T does not give '$want'"; return 1; }
  done
}
if command -v sshd >/dev/null && command -v ssh-keygen >/dev/null; then
  check "sshd -T: the drop-in's values win over the main file's" sshd_effective
else
  echo "skip  sshd -T with the drop-in (no sshd here)"
fi
ssh_keys_guard() {
  local h="$work/home" u g="$kit/ssh-guard.sh"
  u="$(id -un)"
  mkdir -p "$h/.ssh"; chmod 0700 "$h" "$h/.ssh"
  ! "$g" keys "$u:$h" || { echo "accepted a home without authorized_keys"; return 1; }
  printf '# a comment, no key\n\n' > "$h/.ssh/authorized_keys"; chmod 0600 "$h/.ssh/authorized_keys"
  ! "$g" keys "$u:$h" || { echo "accepted an authorized_keys without a key"; return 1; }
  ssh-keygen -q -t ed25519 -N '' -f "$work/user_key" || return 1
  printf 'from="198.51.100.0/24",no-agent-forwarding %s\n' "$(cat "$work/user_key.pub")" >> "$h/.ssh/authorized_keys"
  "$g" keys "$u:$h" || { echo "refused a valid key (with options)"; return 1; }
  chmod 0620 "$h/.ssh/authorized_keys"
  ! "$g" keys "$u:$h" || { echo "accepted a group-writable authorized_keys (sshd's StrictModes ignores it)"; return 1; }
  chmod 0600 "$h/.ssh/authorized_keys"; chmod 0770 "$h/.ssh"
  ! "$g" keys "$u:$h" || { echo "accepted a group-writable ~/.ssh"; return 1; }
  chmod 0700 "$h/.ssh"
  ! "$g" keys "nosuchuser-lataris:$h" || { echo "accepted a user that does not exist"; return 1; }
  "$g" keys "nosuchuser-lataris:$h" "$u:$h" || { echo "refused when one of the users has a key"; return 1; }
}
check "ssh-guard keys: only a key sshd would accept lets password logins go" ssh_keys_guard
ssh_session_guard() {
  local g="$kit/ssh-guard.sh" s="203.0.113.0/24,2001:db8::/32" st
  if ! { "$g" session "$s" 203.0.113.7 && "$g" session "$s" 2001:db8::5 && "$g" session "$s" ::ffff:203.0.113.7 \
      && "$g" session "" 198.51.100.1; }; then
    echo "refused an address inside ADMIN_SOURCES (or an empty list)"; return 1
  fi
  if "$g" session "$s" 198.51.100.1 || "$g" session "$s" 2001:db9::1; then echo "accepted an address outside"; return 1; fi
  st=0; env -u SSH_CONNECTION "$g" session "$s" < /dev/null > /dev/null 2>&1 || st=$?
  [ "$st" = 3 ] || { echo "no SSH session: exit $st, not 3 (unknown)"; return 1; }
}
check "ssh-guard session: ADMIN_SOURCES must hold this session's address" ssh_session_guard
check "provision.sh: both guards run before the changes they protect" bash -c "
  k=\$(grep -n 'ssh-guard.sh\" keys' '$kit/provision.sh' | head -1 | cut -d: -f1)
  s=\$(grep -n 'ssh-guard.sh\" session' '$kit/provision.sh' | head -1 | cut -d: -f1)
  fw=\$(grep -n 'install -m 0755 \"\$rendered/etc/nftables.conf\"' '$kit/provision.sh' | cut -d: -f1)
  d=\$(grep -n 'install -m 0644 \"\$kit/ssh/10-lataris.conf\"' '$kit/provision.sh' | cut -d: -f1)
  pk=\$(grep -n '^apt-get install' '$kit/provision.sh' | head -1 | cut -d: -f1)
  [ -n \"\$k\" ] && [ -n \"\$s\" ] && [ \"\$k\" -lt \"\$pk\" ] && [ \"\$s\" -lt \"\$fw\" ] && [ \"\$fw\" -lt \"\$d\" ]"
check "sshguard: installed, wired to nftables, IPv6 per /64, ADMIN_SOURCES never blocked" bash -c "
  grep -q ' sshguard ' '$kit/provision.sh' && grep -q 'sshguard-lataris.conf' '$kit/provision.sh' \
  && grep -qx 'ExecStart=/usr/sbin/sshguard -w /etc/sshguard/lataris.whitelist' '$kit/systemd/sshguard-lataris.conf' \
  && grep -qx 'Environment=IPV6_SUBNET=64' '$kit/systemd/sshguard-lataris.conf' \
  && grep -qx 'After=nftables.service' '$kit/systemd/sshguard-lataris.conf' \
  && ! grep -qE '^[[:space:]]*flush ruleset' '$work/native/seed1/etc/nftables.conf'"

# --- RPC credentials: one user per service, with its role. ---------------------------------------------------
# rpc_verify DIR CONF NAME:ROLE…: the files, their modes, the HMAC, the node's settings.
rpc_verify() {
  python3 -I - "$@" <<'PY'
import hashlib, hmac, os, re, stat, sys, tomllib
d, conf, clients = sys.argv[1], sys.argv[2], sys.argv[3:]
mode = lambda p: stat.S_IMODE(os.stat(p).st_mode)
if mode(d) != 0o700:
    sys.exit("%s is %o, not 0700" % (d, mode(d)))
lines, passwords = [], []
for c in clients:
    name, role = c.split(":")
    cred, auth = os.path.join(d, name), os.path.join(d, name + ".rpcauth")
    for p, m in ((cred, 0o600), (auth, 0o600)):
        if mode(p) != m:
            sys.exit("%s is %o, not %o" % (p, mode(p), m))
    text = open(cred).read()
    m = re.fullmatch(r"%s:([0-9a-f]{64})" % re.escape(name), text)
    if not m:
        sys.exit("%s is not NAME:<64 hex>" % cred)
    password = m.group(1)
    line = open(auth).read().strip()
    m = re.fullmatch(r"%s:%s:([0-9a-f]{32})\$([0-9a-f]{64})" % (re.escape(name), role), line)
    if not m:
        sys.exit("%s is not %s:%s:<salt>$<hmac>: %s" % (auth, name, role, line))
    if hmac.new(bytes.fromhex(m.group(1)), password.encode(), hashlib.sha256).hexdigest() != m.group(2):
        sys.exit("%s: the HMAC is not HMAC-SHA256(salt bytes, password)" % auth)
    lines.append(line); passwords.append(password)
left = sorted(f for f in os.listdir(d) if not f.startswith("."))
want = sorted([c.split(":")[0] for c in clients] + [c.split(":")[0] + ".rpcauth" for c in clients])
if left != want:
    sys.exit("%s holds %s, not %s" % (d, left, want))
text = open(conf).read()
for p in passwords:
    if p in text:
        sys.exit("a password is in the node's settings")
data = tomllib.loads(text)
if clients and data.get("rpcauth") != sorted(lines):
    sys.exit("rpcauth in %s is %s" % (conf, data.get("rpcauth")))
if not clients and "rpcauth" in data:
    sys.exit("rpcauth without clients")
if "devnet" not in data or "addnode" not in data["devnet"]:
    sys.exit("the rendered settings are not kept after the rpcauth lines")
print("%d users, modes, HMACs and the node's settings as promised" % len(clients))
PY
}
rpc_credentials() {
  local g="$kit/rpc-credentials.sh" d="$work/rpc" in="$work/native/faucet/etc/lataris/lataris.toml" out="$work/rpc.toml" a b
  "$g" --dir "$d" --conf-in "$in" --conf-out "$out" explorer:read pool:mining walletd:wallet miner:mining >/dev/null || return 1
  rpc_verify "$d" "$out" explorer:read miner:mining pool:mining walletd:wallet || return 1
  [ "$(stat -c %a "$out")" = 640 ] || { echo "the node's settings are $(stat -c %a "$out"), not 640"; return 1; }
  a="$(cat "$d"/explorer "$d"/pool)"
  "$g" --dir "$d" --conf-in "$in" --conf-out "$out" explorer:read pool:mining walletd:wallet miner:mining >/dev/null || return 1
  [ "$a" = "$(cat "$d"/explorer "$d"/pool)" ] || { echo "a second run drew new passwords"; return 1; }
  # A role changes: a new password; a service leaves: its credential goes.
  b="$(cat "$d"/walletd)"
  "$g" --dir "$d" --conf-in "$in" --conf-out "$out" explorer:read walletd:admin miner:mining >/dev/null || return 1
  rpc_verify "$d" "$out" explorer:read miner:mining walletd:admin || return 1
  [ "$b" != "$(cat "$d"/walletd)" ] || { echo "a changed role kept its password"; return 1; }
  "$g" --dir "$d" --conf-in "$in" --conf-out "$out" >/dev/null && rpc_verify "$d" "$out" || return 1
  # shellcheck disable=SC2016 # an rpcauth line, "$" and all
  printf 'rpcauth = ["someone:admin:00$00"]\n[devnet]\naddnode = []\n' > "$work/has-rpcauth.toml"
  ! "$g" --dir "$work/rpc-x" --conf-in "$work/has-rpcauth.toml" --conf-out "$work/x.toml" explorer:read 2>/dev/null \
    || { echo "accepted settings that already hold rpcauth"; return 1; }
  ! "$g" --dir "$d" --conf-in "$in" --conf-out "$work/x.toml" explorer:root 2>/dev/null || { echo "accepted an unknown role"; return 1; }
  ! "$g" --dir "$d" --conf-in "$in" --conf-out "$work/x.toml" 'ex plorer:read' 2>/dev/null || { echo "accepted a bad name"; return 1; }
}
check "rpc-credentials.sh: own password per service, HMAC lines, modes, kept, rotated, removed" rpc_credentials
# Each unit with its own credential, through systemd, and nothing shared.
units_credentials() {
  local s name unit want
  for s in explorer:lataris-explorer walletd:lataris-walletd pool:lataris-pool miner:lataris-miner; do
    name="${s%%:*}" unit="$kit/systemd/${s#*:}.service"
    if ! { grep -qx "LoadCredential=node-rpc:/etc/lataris/rpc/$name" "$unit" && grep -q -- '--node-cookie=%d/node-rpc' "$unit"; }; then
      echo "$unit does not use its own credential /etc/lataris/rpc/$name"; return 1
    fi
    [ "$(grep -c 'LoadCredential=node-rpc:' "$unit")" = 1 ] || { echo "$unit loads more than one node credential"; return 1; }
    # Besides its own, only the explorer holds a second one: its wallet service's broadcast credential (role wallet).
    want=0; [ "$name" = explorer ] && want=1
    [ "$(grep -c 'LoadCredential=node-rpc-' "$unit")" = "$want" ] || { echo "$unit loads the wrong number of extra node credentials"; return 1; }
    ! grep -q 'EnvironmentFile=.*node-' "$unit" || { echo "$unit reads a node RPC environment file"; return 1; }
  done
  ! grep -rq 'node-client.env' "$kit/systemd" || { echo "a unit still reads node-client.env"; return 1; }
  grep -qx 'EnvironmentFile=/etc/lataris/node-rpc.env' "$kit/systemd/lataris-node.service" || { echo "the node has no admin credential"; return 1; }
  for s in 'clients+=(explorer:read explorer-wallet:wallet)' 'clients+=(walletd:wallet)' 'clients+=(miner:mining)' 'clients+=(pool:mining)'; do
    if ! { grep -qF "$s" "$kit/provision.sh" && grep -qF "$s" "$kit/docker-secrets.sh"; }; then
      echo "provision.sh or docker-secrets.sh lacks $s"; return 1
    fi
  done
  # shellcheck disable=SC2016 # provision.sh's own text, "$" and all
  grep -qF -- '--conf-out $etc/lataris.toml --conf-group "lataris$sfx"' "$kit/provision.sh" || { echo "the node's settings are not root:lataris"; return 1; }
}
check "units: each client loads its own RPC credential; the admin's is the node's alone" units_credentials
explorer_user() {
  local u="$kit/systemd/lataris-explorer.service"
  grep -qx 'u lataris-explorer - "Lataris testnet explorer" /var/lib/lataris-explorer' "$kit/systemd/lataris.sysusers.conf" \
    && grep -qx 'User=lataris-explorer' "$u" && grep -qx 'Group=lataris-explorer' "$u" \
    && grep -qx 'StateDirectory=lataris-explorer' "$u" && grep -q -- '--datadir=/var/lib/lataris-explorer ' "$u" \
    && grep -qx 'InaccessiblePaths=-/var/lib/lataris -/var/lib/lataris-faucet -/var/lib/lataris-pool' "$u" \
    && ! grep -qE '^(SupplementaryGroups|DynamicUser)=' "$u" && ! grep -qE -- '--datadir=/var/lib/lataris( |$)' "$u"
}
check "the explorer: its own user, state directory, no access to the node's" explorer_user
check "systemd-analyze security: the explorer's unit at most 2.0" bash -c \
  "systemd-analyze security --offline=yes --threshold=20 '$kit/systemd/lataris-explorer.service' >/dev/null 2>&1 \
   || systemd-analyze security --offline=yes --threshold=20 '$kit/systemd/lataris-explorer.service' 2>&1 | tail -3"

root="$work/root"
mkdir -p "$root/usr/local/bin" "$root/usr/local/sbin" "$root/usr/bin" "$root/usr/sbin" "$root/etc/systemd/system"
for b in latarisd ltr-walletd ltr-explorer ltr-faucet ltr-pool ltr-miner ltr-maker bitcoind; do printf '#!/bin/sh\n' > "$root/usr/local/bin/$b"; done
for b in lataris-snapshot lataris-region-refresh lataris-status-heartbeat; do printf '#!/bin/sh\n' > "$root/usr/local/sbin/$b"; done; cp /usr/bin/python3 "$root/usr/bin/" 2>/dev/null
printf '#!/bin/sh\n' > "$root/usr/sbin/sshguard"
chmod +x "$root"/usr/local/bin/* "$root"/usr/local/sbin/* "$root/usr/sbin/sshguard"
printf '#!/bin/sh\n' > "$root/usr/bin/node"; chmod +x "$root/usr/bin/node"
cp "$kit"/systemd/*.service "$kit"/systemd/*.timer "$kit"/pos/lataris-pos.service "$root/etc/systemd/system/"
# Debian's sshguard.service, as its package ships it, with the kit's drop-in.
printf '[Unit]\nDescription=SSHGuard\nAfter=network.target\n\n[Service]\nPIDFile=/run/sshguard.pid\nExecStart=/usr/sbin/sshguard\n\n[Install]\nWantedBy=multi-user.target\n' \
  > "$root/etc/systemd/system/sshguard.service"
printf '#!/bin/sh\n' > "$root/usr/sbin/nft"; chmod +x "$root/usr/sbin/nft"
printf '[Unit]\nDescription=nftables\n[Service]\nType=oneshot\nExecStart=/usr/sbin/nft -f /etc/nftables.conf\n' > "$root/etc/systemd/system/nftables.service"
mkdir -p "$root/etc/systemd/system/sshguard.service.d"
cp "$kit/systemd/sshguard-lataris.conf" "$root/etc/systemd/system/sshguard.service.d/lataris.conf"
# Debian's caddy.service, as its package ships it, with the kit's drop-in (and the target it requires).
printf '[Unit]\nDescription=Network is Online\n' > "$root/etc/systemd/system/network-online.target"
printf '#!/bin/sh\n' > "$root/usr/bin/caddy"; chmod +x "$root/usr/bin/caddy"
printf '%s\n' '[Unit]' 'Description=Caddy' 'After=network.target network-online.target' 'Requires=network-online.target' '' \
  '[Service]' 'Type=notify' 'User=caddy' 'Group=caddy' 'ExecStart=/usr/bin/caddy run --environ --config /etc/caddy/Caddyfile' \
  'ExecReload=/usr/bin/caddy reload --config /etc/caddy/Caddyfile --force' 'TimeoutStopSec=5s' 'LimitNOFILE=1048576' \
  'PrivateTmp=true' 'ProtectSystem=full' 'AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE' '' '[Install]' \
  'WantedBy=multi-user.target' > "$root/etc/systemd/system/caddy.service"
mkdir -p "$root/etc/systemd/system/caddy.service.d"
cp "$kit/systemd/caddy-lataris.conf" "$root/etc/systemd/system/caddy.service.d/lataris.conf"
check "systemd-analyze verify" bash -c "cd '$root/etc/systemd/system' && systemd-analyze verify --root='$root' --man=no *.service *.timer"
# Main's seed has no faucet, pool or maker, and its identity key is in the weekly snapshot only: the timer must be
# enabled on every machine, not only where a wallet runs.
check "provision.sh enables the snapshot timer on every machine" bash -c "
  grep -qxF 'systemctl enable --now lataris\$sfx-snapshot.timer' '$kit/provision.sh' &&
  grep -qxF 'units+=(lataris\$sfx-snapshot.service lataris\$sfx-snapshot.timer)' '$kit/provision.sh'"
check "the snapshot unit: sandboxed root (read others' state, write the backups only)" bash -c "
  u='$kit/systemd/lataris-snapshot.service'
  grep -qx 'CapabilityBoundingSet=CAP_DAC_READ_SEARCH' \"\$u\" && grep -qx 'ProtectSystem=strict' \"\$u\" \
  && grep -qx 'ReadWritePaths=/var/backups/lataris' \"\$u\" && grep -qx 'NoNewPrivileges=yes' \"\$u\" \
  && grep -qx 'PrivateTmp=yes' \"\$u\" && grep -qx 'PrivateNetwork=yes' \"\$u\" \
  && grep -qF 'install -d -m 0700 \"/var/backups/lataris\$sfx\"' '$kit/provision.sh'"

# --- The Docker variant. ----------------------------------------------------------------------------------
for m in "$work"/docker/*/compose.env; do
  n="${m%/compose.env}"; n="${n##*/}"
  check "docker compose config $n" docker compose --env-file "$m" -f "$kit/roles.compose.yml" config --quiet
done
check "docker compose config (the single-host kit)" docker compose -f "$kit/docker-compose.yml" config --quiet
check "docker compose config (staging)" bash -c "LTR_SECRETS_DIR='$work/s' STAGING_REGION_DIR='$work/region' STAGING_POS_TOKEN=x docker compose --project-directory '$kit' \
  --env-file '$work/staging/website/compose.env' -f '$kit/roles.compose.yml' -f '$kit/staging/compose.yml' config --quiet"
# staging.sh names the machine's profiles with --profile, so the smoke test's and down's `--profile tools`
# adds to them (alone, it replaces COMPOSE_PROFILES and the project does not load).
staging_profiles=()
IFS=',' read -r -a sp <<< "$(sed -n 's/^COMPOSE_PROFILES=//p' "$work/staging/website/compose.env")"
for p in "${sp[@]}"; do staging_profiles+=(--profile "$p"); done
staging_compose=(env "LTR_SECRETS_DIR=$work/s" "STAGING_REGION_DIR=$work/region" STAGING_POS_TOKEN=x docker compose --project-directory "$kit"
  --env-file "$work/staging/website/compose.env" -f "$kit/roles.compose.yml" -f "$kit/staging/compose.yml"
  "${staging_profiles[@]}")
check "docker compose config (staging, with the tools profile)" "${staging_compose[@]}" --profile tools config --quiet
check "staging: compose.env names the project of staging/site.env" \
  grep -qx "COMPOSE_PROJECT_NAME=$(sed -n 's/^DOCKER_PROJECT=//p' "$kit/staging/site.env")" "$work/staging/website/compose.env"

# Every name the Docker variant's Caddy proxies to is a container on a network Caddy is on: a service of
# the machine's profiles, or a network alias there. A service sharing another's network namespace
# (pool-stats shares the pool's) has no name of its own.
upstreams_resolve() {  # upstreams_resolve CADDYFILE COMPOSE-COMMAND…
  local caddyfile="$1"; shift
  "$@" config --format json > "$work/compose.json" || return 1
  python3 -I - "$caddyfile" "$work/compose.json" <<'PY'
import json, re, sys
caddy = open(sys.argv[1]).read()
services = json.load(open(sys.argv[2]))["services"]
caddy_nets = set(services["caddy"].get("networks") or {})
names = set()
for name, s in services.items():
    if "network_mode" in s:
        continue
    for net, cfg in (s.get("networks") or {}).items():
        if net in caddy_nets:
            names.add(name)
            names.update((cfg or {}).get("aliases") or [])
used = set(re.findall(r"reverse_proxy\s+([A-Za-z][A-Za-z0-9_.-]*):[0-9]+", caddy))
print("upstreams:", ", ".join(sorted(used)))
missing = sorted(used - names)
if missing:
    sys.exit("not a container on Caddy's networks (%s): %s" % (", ".join(sorted(caddy_nets)), ", ".join(missing)))
PY
}
# Only the node's RPC clients (and the metrics relays) share a network with a node; Caddy is on front
# only; the wallet network has no way out; the node's and the seed's volumes are theirs alone; each RPC
# client mounts exactly its own credential at the path it reads.
networks_split() {  # networks_split COMPOSE-COMMAND…
  "$@" config --format json > "$work/compose.json" || return 1
  python3 -I - "$work/compose.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
services, networks = d["services"], d.get("networks", {})
own = {"explorer": "explorer", "walletd": "walletd", "pool": "pool", "miner": "miner", "shop-walletd": "shop", "maker": "maker"}
# The node's clients, the metrics relays, the rehearsal's P2P relay, its user (its own node) and shop, and the
# relay that holds the rehearsal's maker's network namespace (the maker's loopback: it is the maker, as far as
# the network goes).
allowed = set(own) | {"node", "seed", "node-metrics", "seed-metrics", "seed-p2p", "user-node", "user-walletd", "maker-loopback"}
nets = {}
for name, s in services.items():
    mode = s.get("network_mode", "")
    nets[name] = set(s.get("networks") or {}) if not mode.startswith("service:") else None
for name, s in services.items():
    if nets[name] is None:
        nets[name] = nets[s["network_mode"].split(":", 1)[1]]
        # Sharing the pool's network namespace, the stats relay is the pool, as far as the network goes.
        allowed |= {name} if s["network_mode"] == "service:pool" else set()
problems = []
for rpc in ("node", "seed"):
    if rpc not in services:
        continue
    for other, n in nets.items():
        if other != rpc and n & nets[rpc] and other not in allowed:
            problems.append("%s shares a network with %s (%s)" % (other, rpc, ", ".join(sorted(n & nets[rpc]))))
if nets.get("caddy") != {"front"}:
    problems.append("caddy is on %s, not front only" % sorted(nets.get("caddy") or []))
if "wallet" in networks and not networks["wallet"].get("internal"):
    problems.append("the wallet network is not internal")
if "btc" in networks and not networks["btc"].get("internal"):
    problems.append("the maker's Bitcoin network is not internal")
for name, s in services.items():
    cmd = " ".join(s.get("command") or [])
    vols = s.get("volumes") or []
    for v in vols:
        if v.get("type") == "volume" and v.get("source") in ("node", "seed") and name not in ("node", "seed"):
            problems.append("%s mounts the %s volume (the admin cookie is there)" % (name, v["source"]))
    creds = [v for v in vols if v.get("target") == "/run/secrets/node-rpc"]
    if name in own:
        want = "/rpc/" + own[name]
        if len(creds) != 1 or not creds[0]["source"].endswith(want) or not creds[0].get("read_only"):
            problems.append("%s does not mount its own credential (…%s, read-only)" % (name, want))
        # The maker reads its credential's path from its settings file (maker.toml), the others from their command.
        uses = name == "maker" or "--node-cookie=/run/secrets/node-rpc" in cmd or (s.get("environment") or {}).get("NODE_COOKIE") == "/run/secrets/node-rpc"
        if not uses:
            problems.append("%s does not use /run/secrets/node-rpc" % name)
    elif creds:
        problems.append("%s mounts an RPC credential" % name)
if problems:
    sys.exit("\n".join(problems))
print("checked:", ", ".join(sorted(services)))
PY
}
for m in "$work"/docker/*/compose.env; do
  n="${m%/compose.env}"; n="${n##*/}"
  check "caddy upstreams resolve (docker $n)" upstreams_resolve "$work/docker/$n/etc/caddy/Caddyfile" \
    docker compose --env-file "$m" -f "$kit/roles.compose.yml"
  check "networks: only the node's clients reach it (docker $n)" networks_split docker compose --env-file "$m" -f "$kit/roles.compose.yml"
done
check "caddy upstreams resolve (staging)" upstreams_resolve "$work/staging/website/etc/caddy/Caddyfile" "${staging_compose[@]}"
check "networks: only the node's clients reach it (staging)" networks_split "${staging_compose[@]}"
# ltr-maker refuses plain HTTP to anything but loopback (crates/ltr-swap/src/http.rs, check_url). The rehearsal's
# settings name both of its nodes there, and the relay that forwards those two ports holds the network
# namespace the maker runs in.
maker_loopback() {  # maker_loopback MAKER.TOML COMPOSE.ENV COMPOSE-COMMAND…
  local toml="$1" env="$2"; shift 2
  "$@" config --format json > "$work/compose.json" || return 1
  python3 -I - "$toml" "$env" "$work/compose.json" <<'PY'
import json, re, sys
rpc = re.search(r"^RPC_PORT=(\d+)$", open(sys.argv[2]).read(), re.M).group(1)
urls = re.findall(r'^url = "(.*)"$', open(sys.argv[1]).read(), re.M)
want = ["http://127.0.0.1:18443/wallet/maker", "http://127.0.0.1:" + rpc]
if urls != want:
    sys.exit("maker.toml's urls are %s, not %s" % (urls, want))
services = json.load(open(sys.argv[3]))["services"]
relay, maker = services["maker-loopback"], services["maker"]
problems = []
if maker.get("network_mode") != "service:maker-loopback" or maker.get("networks"):
    problems.append("the maker is not in the relay's network namespace")
cmd = relay["command"]
bind = cmd.index("--bind")
if cmd[bind + 1] != "127.0.0.1":
    problems.append("the relay listens on %s, not loopback" % cmd[bind + 1])
forwards = sorted(tuple(cmd[i:i + 3]) for i in range(bind + 2, len(cmd), 3))
if forwards != sorted([(rpc, "node", rpc), ("18443", "bitcoind", "18443")]):
    problems.append("the relay forwards %s" % forwards)
nets = relay.get("networks") or {}
if set(nets) != {"front", "back", "btc"} or (nets["front"] or {}).get("aliases") != ["maker"]:
    problems.append("the relay is on %s, without the maker's name on front" % sorted(nets))
if problems:
    sys.exit("\n".join(problems))
print("maker.toml:", ", ".join(urls), "| relay:", forwards)
PY
}
check "staging: the maker's nodes are loopback addresses, forwarded by the relay whose network namespace it runs in" \
  maker_loopback "$work/staging/website/etc/lataris/maker.toml" "$work/staging/website/compose.env" "${staging_compose[@]}"
check "networks: the faucet machine runs the miner (its profile is checked above)" \
  grep -qx 'COMPOSE_PROFILES=faucet,miner' "$work/docker/faucet/compose.env"

# The Docker secrets: run as a rehearsal does (no root), and as provision.sh does (root, under fakeroot).
# secret_modes SEC EXPECT…: each EXPECT is "path mode [uid:gid]".
secret_modes() {
  local sec="$1" e p m o got; shift
  for e in "$@"; do
    read -r p m o <<< "$e"
    [ -e "$sec/$p" ] || { echo "no $p"; return 1; }
    got="$(stat -c '%a %u:%g' "$sec/$p")"
    [ "${got%% *}" = "$m" ] || { echo "$p is ${got%% *}, not $m"; return 1; }
    [ -z "$o" ] || [ "${got#* }" = "$o" ] || { echo "$p is owned ${got#* }, not $o"; return 1; }
  done
}
docker_secrets_unprivileged() {
  local s="$work/sec-u"
  "$kit/docker-secrets.sh" --rendered "$work/staging/website" --sec "$s" --unprivileged \
    --client miner:mining --client shop:wallet >/dev/null || return 1
  # node.toml: 0640 in the user's own group, which the node's container joins (latarisd warns about a
  # credentials file every user may read).
  secret_modes "$s" ". 700" "caddy.env 600" "metrics.password 644" "alertmanager.yml 644" \
    "node.toml 640 $(id -u):$(id -g)" "rpc 700" \
    "rpc/explorer 644" "rpc/explorer-wallet 644" "rpc/walletd 644" "rpc/pool 644" "rpc/miner 644" "rpc/shop 644" "rpc/explorer.rpcauth 600" \
    "rpc/shop.rpcauth 600" || return 1
  [ "$(python3 -I -c 'import sys, tomllib; print(len(tomllib.load(open(sys.argv[1], "rb"))["rpcauth"]))' "$s/node.toml")" = 6 ] \
    || { echo "node.toml does not hold the six users"; return 1; }
  ! grep -q '' "$s/caddy.env" || { echo "caddy.env holds something without MONITOR_SOURCES"; return 1; }
}
check "docker-secrets.sh (the rehearsal's way): 0700 directory, each file as its reader needs" docker_secrets_unprivileged
if command -v fakeroot >/dev/null; then
  check "docker-secrets.sh (provision's way, as root): 0600/0640, owned per container user" fakeroot bash -c "
    $(declare -f secret_modes)
    '$kit/docker-secrets.sh' --rendered '$work/staging/website' --sec '$work/sec-r' >/dev/null || exit 1
    secret_modes '$work/sec-r' '. 700 0:0' 'caddy.env 600 0:0' 'metrics.password 640 0:65534' 'alertmanager.yml 640 0:65534' \
      'node.toml 640 0:10001' 'rpc 700 0:0' 'rpc/explorer 640 0:10001' 'rpc/explorer-wallet 640 0:10001' 'rpc/walletd 640 0:10001' 'rpc/pool 640 0:10001' \
      'rpc/explorer.rpcauth 600 0:0'"
else
  echo "skip  docker-secrets.sh as root (fakeroot is not installed)"
fi
check "docker-secrets.sh refuses to run as a user without --unprivileged" bash -c \
  "[ \"\$(id -u)\" != 0 ] && ! '$kit/docker-secrets.sh' --rendered '$work/staging/website' --sec '$work/sec-x' 2>/dev/null"
check "the runtime image's user is 10001:10001 (the secrets' group)" \
  grep -q 'groupadd --system --gid 10001 ltr' "$kit/Dockerfile"

# --- The documentation site is gone. -------------------------------------------------------------------------
no_docs() {
  local hits
  [ ! -e "$repo/apps/docs" ] || { echo "apps/docs exists"; return 1; }
  [ ! -e "$kit/templates/caddy/sites/docs.caddy" ] || { echo "the docs Caddy site exists"; return 1; }
  ! grep -qE '^DOCS_HOST=|^MACHINES=.*docs' "$kit/site.env" "$kit/site.testnet.env" "$kit/staging/site.env" "$kit/staging/site.main.env" || { echo "site.env still has a docs host or role"; return 1; }
  hits="$(grep -rIlE 'docs\.lataris|DOCS_(HOST|ROOT|URL)|apps/docs|docs-site|web/docs' "$kit" "$repo/scripts/release.sh" \
    "$repo/scripts/release-env.sh" "$repo/scripts/staging_smoke.sh" --exclude=check.sh --exclude-dir=out)"
  [ -z "$hits" ] || { echo "still mentioned in: $hits"; return 1; }
  ! grep -rqiE 'docs\.|documentation' "$work/native" "$work/docker" "$work/staging" || { echo "a rendered file names a docs site"; return 1; }
  if ! { grep -qx '  VITE_LTR_SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/' "$repo/scripts/release-env.sh" \
      && grep -qx 'ARG SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/' "$kit/Dockerfile"; }; then
    echo "the website's documentation links do not go to the public repository"; return 1
  fi
  sed 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet,pool,website+docs+status/' "$work/site.env" > "$work/docs.env"
  ! "$kit/render.sh" --env "$work/docs.env" --out "$work/x" 2>/dev/null || { echo "render.sh accepts a docs role"; return 1; }
}
check "no documentation site: no role, host, build or link to one" no_docs

# --- lataris-cli's rpcauth, when built: the same hash as rpc-credentials.sh. ------------------------------------
cli=""
for c in "$repo/target/release/lataris-cli" "$repo/target/debug/lataris-cli"; do [ -x "$c" ] && { cli="$c"; break; }; done
if [ -n "$cli" ] && "$cli" rpcauth kitcheck read > "$work/rpcauth.out" 2>/dev/null; then
  rpcauth_same() {
    python3 -I - "$work/rpcauth.out" <<'PY'
import hashlib, hmac, re, sys
text = open(sys.argv[1]).read()
m = re.search(r"kitcheck:read:([0-9a-f]+)\$([0-9a-f]{64})", text)
if not m:
    sys.exit("no rpcauth line for kitcheck:read in lataris-cli's output")
salt, digest = m.group(1), m.group(2)
words = set()
for w in re.split(r"[\s\"']+", text.replace(m.group(0), " ")):
    words.update({w, w.rsplit(":", 1)[-1], w.split("=", 1)[-1]})
for w in words:
    if w and hmac.new(bytes.fromhex(salt), w.encode(), hashlib.sha256).hexdigest() == digest:
        print("key: the salt's bytes; message: the password (as rpc-credentials.sh)")
        sys.exit(0)
    if w and hmac.new(salt.encode(), w.encode(), hashlib.sha256).hexdigest() == digest:
        sys.exit("lataris-cli keys the HMAC with the salt's hex text; rpc-credentials.sh with its bytes")
sys.exit("no word of lataris-cli's output is the password of its line")
PY
  }
  check "rpcauth: rpc-credentials.sh hashes as $(basename "$(dirname "$cli")")/lataris-cli does" rpcauth_same
  # rpc-init (the single-host kit) with this lataris-cli: the users, their passwords, the node's settings.
  rpc_init_run() {
    local r="$work/ri" first
    mkdir -p "$r/etc/lataris" "$r/rpc/explorer" "$r/rpc/walletd" "$r/rpc/miner" "$r/rpc-auth" "$r/nodeconf"
    cp "$kit/lataris.toml" "$r/etc/lataris/in.toml"
    RPC_INIT_ROOT="$r" LATARIS_CLI="$cli" sh "$kit/rpc-init.sh" explorer:read walletd:wallet miner:mining >/dev/null || return 1
    python3 -I - "$r" <<'PY' || return 1
import hashlib, hmac, os, re, stat, sys, tomllib
r = sys.argv[1]
conf = tomllib.load(open(r + "/nodeconf/lataris.toml", "rb"))
lines = conf.get("rpcauth") or []
want = {"explorer": "read", "walletd": "wallet", "miner": "mining"}
if sorted(l.split(":")[0] for l in lines) != sorted(want):
    sys.exit("rpcauth: %s" % lines)
for line in lines:
    name, role, rest = line.split(":", 2)
    salt, mac = rest.split("$")
    cred = "%s/rpc/%s/node-rpc" % (r, name)
    if stat.S_IMODE(os.stat(cred).st_mode) != 0o600:
        sys.exit("%s is not 0600" % cred)
    m = re.fullmatch(r"%s:([0-9a-f]{64})" % name, open(cred).read())
    if role != want[name] or not m:
        sys.exit("%s: %s" % (name, line))
    if hmac.new(bytes.fromhex(salt), m.group(1).encode(), hashlib.sha256).hexdigest() != mac:
        sys.exit("%s: the password is not the hashed one" % name)
    if m.group(1) in open(r + "/nodeconf/lataris.toml").read():
        sys.exit("a password is in the node's settings")
print("three users, each password its hash's")
PY
    first="$(cat "$r/rpc/explorer/node-rpc")"
    RPC_INIT_ROOT="$r" LATARIS_CLI="$cli" sh "$kit/rpc-init.sh" explorer:read walletd:wallet miner:mining >/dev/null || return 1
    [ "$first" = "$(cat "$r/rpc/explorer/node-rpc")" ] || { echo "a second run drew a new password"; return 1; }
    # shellcheck disable=SC2016 # an rpcauth line, "$" and all
    printf 'rpcauth = ["x:admin:00$00"]\n' > "$r/etc/lataris/in.toml"
    ! RPC_INIT_ROOT="$r" LATARIS_CLI="$cli" sh "$kit/rpc-init.sh" explorer:read 2>/dev/null || { echo "accepted settings with rpcauth"; return 1; }
    cp "$kit/lataris.toml" "$r/etc/lataris/in.toml"
    ! RPC_INIT_ROOT="$r" LATARIS_CLI="$cli" sh "$kit/rpc-init.sh" explorer:admin 2>/dev/null || { echo "made an admin user"; return 1; }
  }
  check "rpc-init (single-host kit): a user per client, its password matching its hash, kept on a second run" rpc_init_run
else
  echo "skip  rpcauth against lataris-cli (no built lataris-cli with an rpcauth command)"
fi

# --- Caddy: its admin API, timeouts, body limits, its unit's sandbox. -------------------------------------------
caddy_edge() {
  local f
  for f in "$work"/native/*/etc/caddy/Caddyfile; do
    grep -qxF "$(printf '\tadmin unix//run/caddy/admin.sock|0600')" "$f" || { echo "$f: the admin API is not on /run/caddy/admin.sock"; return 1; }
  done
  for f in "$work"/docker/*/etc/caddy/Caddyfile "$work"/staging/*/etc/caddy/Caddyfile; do
    grep -qxF "$(printf '\tadmin unix//tmp/caddy-admin.sock|0600')" "$f" || { echo "$f: the admin API is not on its socket"; return 1; }
  done
  for f in "$kit/pos/Caddyfile.local-ca" "$kit/pos/Caddyfile.dns"; do
    grep -qxF "$(printf '\tadmin unix//var/lib/caddy/admin.sock|0600')" "$f" || { echo "$f: the shop's admin API is not on a socket"; return 1; }
  done
  for f in "$work"/native/*/etc/caddy/Caddyfile "$work"/docker/*/etc/caddy/Caddyfile "$work"/staging/*/etc/caddy/Caddyfile; do
    ! grep -qE '2019|admin[[:space:]]+(localhost|127\.|\[|:)' <<< "$(grep -vE '^[[:space:]]*#' "$f")" || { echo "$f: an admin API on TCP"; return 1; }
    [ "$(grep -cE '^[[:space:]]+admin[[:space:]]' "$f")" = 1 ] || { echo "$f: not exactly one admin line"; return 1; }
    { grep -qx "$(printf '\t\t\tread_header 10s')" "$f" && grep -qx "$(printf '\t\t\tread_body 60s')" "$f" \
      && grep -qx "$(printf '\t\t\tidle 2m')" "$f"; } || { echo "$f: no read timeouts"; return 1; }
  done
  python3 -I - "$work/native/faucet/etc/caddy/Caddyfile" "$work/native/explorer/etc/caddy/Caddyfile" \
    "$(sed -n 's/^FAUCET_HOST=//p' "$work/site.env")" "$(sed -n 's/^EXPLORER_HOST=//p' "$work/site.env")" <<'PY'
import re, sys
def site(path, host):
    text = open(path).read()
    m = re.search(r"^%s(?:, [a-z0-9.-]+)* \{\n(.*?)^\}" % re.escape(host), text, re.S | re.M)
    if not m:
        sys.exit("%s: no site %s" % (path, host))
    return m.group(1)
for path, host in ((sys.argv[1], sys.argv[3]), (sys.argv[2], sys.argv[4])):
    body = site(path, host)
    if not re.search(r"request_body \{\s*max_size 16KB\s*\}", body):
        sys.exit("%s: no 16 KiB request body cap" % host)
    proxies = re.findall(r"reverse_proxy [^\n{]*(\{[^}]*\})?", body)
    buffered = [p for p in proxies if "request_buffers 16KB" in p]
    streams = [p for p in proxies if "flush_interval -1" in p]
    if len(buffered) + len(streams) != len(proxies) or not buffered:
        sys.exit("%s: a reverse_proxy passes requests on before Caddy has read the body" % host)
print("faucet and explorer: bodies capped and read whole by Caddy")
PY
}
check "Caddy: admin API on a 0600 socket only, read timeouts, faucet and explorer bodies capped and buffered" caddy_edge
# shellcheck disable=SC2015,SC2016 # provision.sh's own lines, "$" and all; A && B || fail, on purpose
caddy_unit() {
  local u="$kit/systemd/caddy-lataris.conf" want
  for want in 'RuntimeDirectory=caddy' 'RuntimeDirectoryMode=0700' 'NoNewPrivileges=yes' 'ProtectSystem=strict' \
              'ReadWritePaths=/var/lib/caddy' 'PrivateTmp=yes' 'ProtectHome=yes' 'CapabilityBoundingSet=CAP_NET_BIND_SERVICE' \
              'AmbientCapabilities=' 'AmbientCapabilities=CAP_NET_BIND_SERVICE' 'EnvironmentFile=-/etc/lataris/caddy.env'; do
    grep -qxF "$want" "$u" || { echo "the Caddy drop-in lacks $want"; return 1; }
  done
  grep -q 'install -m 0644 "$kit/systemd/caddy-lataris.conf" /etc/systemd/system/caddy.service.d/lataris.conf' "$kit/provision.sh" \
    || { echo "provision.sh does not install the drop-in"; return 1; }
}
check "Caddy's unit: the socket's directory and a sandbox (NET_BIND_SERVICE only)" caddy_unit

# --- Units that only talk to this machine; the shop's point of sale behind HTTPS. ------------------------------------
loopback_units() {
  local u
  for u in systemd/lataris-explorer.service systemd/lataris-walletd.service systemd/lataris-faucet.service \
           systemd/lataris-miner.service systemd/lataris-pool-payouts.service pos/lataris-pos.service; do
    { grep -qx 'IPAddressDeny=any' "$kit/$u" && grep -qx 'IPAddressAllow=localhost' "$kit/$u"; } \
      || { echo "$u may reach other addresses than this machine's"; return 1; }
  done
  # These need the network: miners connect to the pool, the probe checks the public sites.
  for u in systemd/lataris-pool.service systemd/lataris-status-probe.service; do
    ! grep -q '^IPAddressDeny=' "$kit/$u" || { echo "$u is cut off from the addresses it needs"; return 1; }
  done
}
check "units: the explorer, wallet service, faucet, miner, pool payouts and point of sale reach localhost only" loopback_units
# The pool's payouts: a unit of its own with no listener holds the pool wallet's login; the pool miners reach
# never does, and the kit installs the payouts unit without enabling it.
# shellcheck disable=SC2015 # A && B || fail, on purpose
pool_payouts() {
  local pool="$kit/systemd/lataris-pool.service" pay="$kit/systemd/lataris-pool-payouts.service" f
  grep -qE '^ExecStart=/usr/local/bin/ltr-pool --payouts-only ' "$pay" || { echo "the payouts unit is not ltr-pool --payouts-only"; return 1; }
  ! grep -qE -- '--(listen|metrics)' "$pay" || { echo "the payouts unit listens"; return 1; }
  grep -qx 'User=lataris-pool-payouts' "$pay" && grep -qx 'SupplementaryGroups=lataris-pool' "$pay" \
    || { echo "the payouts unit does not run as its own user in the pool's group"; return 1; }
  grep -qx 'LoadCredential=wallet-cookie:/etc/lataris/pool-wallet/cookie' "$pay" \
    && grep -qx 'LoadCredential=wallet-password:/etc/lataris/pool-wallet/password' "$pay" || { echo "the payouts unit lacks the wallet's login"; return 1; }
  for f in "$kit"/systemd/*.service "$kit"/systemd/*.conf "$kit/roles.compose.yml" "$kit/docker-compose.yml" "$kit"/templates/lataris/*; do
    [ "$f" = "$pay" ] && continue
    ! grep -qE 'pool-wallet|payout-wallet|POOL_WALLET|auto-payout|AUTO_PAYOUT' <<< "$(grep -vE '^[[:space:]]*#' "$f")" \
      || { echo "$f gives the pool a payout or the wallet's login"; return 1; }
  done
  grep -qx 'StateDirectoryMode=0750' "$pool" && grep -qx 'UMask=0027' "$pool" || { echo "the pool's ledger is not readable by its group"; return 1; }
  grep -qx 'u lataris-pool-payouts - "Lataris testnet pool payouts" /var/lib/lataris-pool-payouts' "$kit/systemd/lataris.sysusers.conf" \
    && grep -qx 'm lataris-pool-payouts lataris-pool' "$kit/systemd/lataris.sysusers.conf" || { echo "no payouts user in the pool's group"; return 1; }
  # shellcheck disable=SC2016 # provision.sh's own text, "$" and all
  grep -qF 'units+=(lataris$sfx-pool.service lataris$sfx-pool-payouts.service)' "$kit/provision.sh" || { echo "provision.sh does not install the payouts unit"; return 1; }
  # shellcheck disable=SC2016 # provision.sh's own text, "$" and all
  ! grep -qE 'systemctl (enable|start|restart).*lataris(\$sfx)?-pool-payouts' "$kit/provision.sh" || { echo "provision.sh enables payouts"; return 1; }
}
check "pool payouts: their own unit, user and no listener hold the wallet's login; the pool never does; not enabled by the kit" pool_payouts
pos_https() {
  local u="$kit/pos/lataris-pos.service"
  local exec
  exec="$(grep -E '^ExecStart=' "$u")"
  grep -q -- '--public-url=https://till.shop.example.com/' <<< "$exec" \
    || { echo "lataris-pos.service: no --public-url https:// (the till's cookie would not be Secure; the server refuses to start)"; return 1; }
  ! grep -q -- '--insecure-lan' <<< "$exec" || { echo "lataris-pos.service serves plain HTTP"; return 1; }
  grep -q -- '--trusted-proxy=127.0.0.1' <<< "$exec" \
    || { echo "lataris-pos.service: no --trusted-proxy=127.0.0.1 (every till behind Caddy would share one sign-in count)"; return 1; }
  "${staging_compose[@]}" config --format json > "$work/staging.json" || return 1
  python3 -I - "$work/staging.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
cmd = doc["services"]["pos"]["command"]
if "--public-url=https://pos.lataris.test/" not in cmd or "--insecure-lan" in cmd:
    sys.exit("staging's pos: %s" % cmd)
caddy = [n.get("ipv4_address") for n in (doc["services"]["caddy"].get("networks") or {}).values() if n]
if not any("--trusted-proxy=%s" % ip in cmd for ip in caddy if ip):
    sys.exit("staging's pos does not trust Caddy's address %s for X-Forwarded-For: %s" % (caddy, cmd))
print("the shop's unit and staging's pos: an https:// public address, Caddy trusted for the till's address")
PY
}
check "point of sale: the shipped unit and staging serve the tills through HTTPS (--public-url https://) and count sign-ins per till" pos_https

# --- The firewall: what IPv6 needs. ---------------------------------------------------------------------------
check "firewall: MLD from link-local sources and DHCPv6 answers accepted" bash -c "
  f='$work/native/seed1/etc/nftables.conf'
  grep -qF 'ip6 saddr { ::/128, fe80::/10 } icmpv6 type { mld-listener-query, mld-listener-report, mld-listener-done, mld2-listener-report } accept' \"\$f\" \
  && grep -qF 'ip6 saddr fe80::/10 udp sport 547 udp dport 546 accept' \"\$f\""

# --- provision.sh: the parts that can run here. -------------------------------------------------------------------
# fn NAME: provision.sh's function NAME, to run alone.
fn() { sed -n "/^$1() {/,/^}/p" "$kit/provision.sh"; }
# shellcheck disable=SC2015,SC2016 # provision.sh's own lines, "$" and all; A && B || fail, on purpose
sshd_every_user() {
  local d="$work/sshd-users"
  command -v sshd >/dev/null && command -v ssh-keygen >/dev/null || { echo "(no sshd here: skipped)"; return 0; }
  mkdir -p "$d/conf.d"
  ssh-keygen -q -t ed25519 -N '' -f "$d/host_key" || return 1
  # A file read before the kit's drop-in turns passwords back on for one user.
  printf 'Match User alice\n\tPasswordAuthentication yes\n' > "$d/conf.d/05-local.conf"
  cp "$kit/ssh/10-lataris.conf" "$d/conf.d/"
  printf 'HostKey %s\nInclude %s/conf.d/*.conf\n' "$d/host_key" "$d" > "$d/sshd_config"
  bash -c "$(fn sshd_effective_ok); SSHD_CONFIG='$d/sshd_config' sshd_effective_ok root" 2>/dev/null \
    || { echo "root's settings are the drop-in's, yet refused"; return 1; }
  ! bash -c "$(fn sshd_effective_ok); SSHD_CONFIG='$d/sshd_config' sshd_effective_ok root alice" 2>/dev/null \
    || { echo "a Match block giving one user passwords went unnoticed"; return 1; }
  grep -qF 'if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then ssh_users+=("$SUDO_USER"); fi' "$kit/provision.sh" \
    && grep -qF 'sshd_effective_ok "${ssh_users[@]}"' "$kit/provision.sh" || { echo "provision.sh does not check the sudo user"; return 1; }
}
check "sshd -T: the drop-in's values for root and for the user who ran sudo (a Match block for one user)" sshd_every_user
# shellcheck disable=SC2015,SC2016 # provision.sh's own lines, "$" and all; A && B || fail, on purpose
caddy_key() (
  local g="$work/gnupg" a b fa fb ok
  mkdir -m 0700 "$g"
  export GNUPGHOME="$g"
  gpg --batch -q --pinentry-mode loopback --passphrase '' --quick-gen-key 'Kit check A <a@example.org>' ed25519 sign never 2>/dev/null || return 1
  fa="$(gpg --batch --with-colons --list-keys a@example.org | awk -F: '$1 == "fpr" { print $10; exit }')"
  gpg --batch -q --pinentry-mode loopback --passphrase '' --quick-add-key "$fa" cv25519 encr never 2>/dev/null || return 1
  gpg --batch -q --pinentry-mode loopback --passphrase '' --quick-gen-key 'Kit check B <b@example.org>' ed25519 sign never 2>/dev/null || return 1
  gpg --batch --armor --export a@example.org > "$work/a.asc"
  gpg --batch --armor --export a@example.org b@example.org > "$work/ab.asc"
  gpg --batch --dearmor < "$work/a.asc" > "$work/a.gpg"
  a="$(gpg --batch --show-keys --with-colons "$work/a.asc" | awk -F: '$1 == "fpr" { print $10 }' | paste -sd, -)"
  fb="$(gpg --batch --with-colons --list-keys b@example.org | awk -F: '$1 == "fpr" { print $10; exit }')"
  b="$a,$fb"
  gpgconf --kill gpg-agent 2>/dev/null
  ok="$(fn fingerprints_ok)"
  [ "$(tr ',' '\n' <<< "$a" | grep -c .)" = 2 ] || { echo "the test key has no subkey"; return 1; }
  bash -c "$ok; fingerprints_ok '$work/a.asc' '$a' && fingerprints_ok '$work/a.gpg' '${a,,}'" || { echo "refused the right key (armoured or keyring)"; return 1; }
  ! bash -c "$ok; fingerprints_ok '$work/a.asc' '$fa'" || { echo "accepted a key with a subkey not in the set"; return 1; }
  ! bash -c "$ok; fingerprints_ok '$work/ab.asc' '$a'" || { echo "accepted a second key added to the file"; return 1; }
  ! bash -c "$ok; fingerprints_ok '$work/a.asc' '$b'" || { echo "accepted a key that lacks one of the set"; return 1; }
  ! bash -c "$ok; fingerprints_ok '$work/a.asc' ''" || { echo "accepted an empty set"; return 1; }
  [[ "$(sed -n 's/^caddy_fprs_default="\(.*\)"$/\1/p' "$kit/provision.sh")" =~ ^[0-9A-F]{40}(,[0-9A-F]{40}){3}$ ]] \
    || { echo "provision.sh does not carry Caddy's four fingerprints"; return 1; }
  if ! { grep -qF 'fingerprints_ok "$keyring" "$caddy_fprs"' "$kit/provision.sh" \
      && grep -qF 'fingerprints_ok "$tmpkey" "$caddy_fprs"' "$kit/provision.sh"; }; then
    echo "provision.sh does not check the downloaded key and the installed keyring"; return 1
  fi
  [ "$(grep -n 'fingerprints_ok "$tmpkey"' "$kit/provision.sh" | cut -d: -f1)" -lt "$(grep -n 'gpg --dearmor' "$kit/provision.sh" | cut -d: -f1)" ] \
    || { echo "the key is installed before it is checked"; return 1; }
  # The whole Caddy repository block: no question, no --yes, no way around the check.
  local block
  block="$(sed -n "/^  say \"Caddy's apt repository/,/^fi\$/p" "$kit/provision.sh")"
  ! grep -qE 'assume_yes|read -r|Use this key' <<< "$block" && [ "$(grep -c 'fingerprints_ok' <<< "$block")" = 2 ] \
    || { echo "the key check can be skipped"; return 1; }
  grep -qF 'Package: *' "$kit/provision.sh" && grep -qF 'Pin: origin dl.cloudsmith.io' "$kit/provision.sh" \
    && grep -qF 'Pin-Priority: -1' "$kit/provision.sh" && grep -qF '/etc/apt/preferences.d/caddy-stable.pref' "$kit/provision.sh" \
    || { echo "Caddy's repository is not pinned to the caddy package"; return 1; }
)
check "provision.sh: Caddy's apt key must hold exactly the pinned fingerprints, never skipped; its repository pinned" caddy_key
# shellcheck disable=SC2015,SC2016 # provision.sh's own lines, "$" and all; A && B || fail, on purpose
recovery_words() {
  local nw f="$work/words/recovery.json"
  nw="$(fn new_words)"
  mkdir -p "$work/words"
  printf 'old words\n' > "$f"
  ! bash -c "$nw; new_words '$f' echo new" 2>/dev/null || { echo "overwrote a file holding words"; return 1; }
  [ "$(cat "$f")" = "old words" ] || { echo "the words were changed"; return 1; }
  rm -f "$f"
  ! bash -c "$nw; new_words '$f' false" 2>/dev/null || { echo "a failing command succeeded"; return 1; }
  [ ! -e "$f" ] && [ -z "$(ls -A "$work/words")" ] || { echo "a failing command left a file"; return 1; }
  : > "$f"
  bash -c "$nw; new_words '$f' echo fresh" || { echo "refused an empty file"; return 1; }
  [ "$(cat "$f")" = fresh ] && [ "$(stat -c %a "$f")" = 600 ] || { echo "the new words are not in the file, mode 0600"; return 1; }
  grep -qF 'new_words $words "${W[@]}" createwallet' "$kit/provision.sh" \
    && ! grep -qE '>[[:space:]]*(\$words|/root/lataris[^ ]*-faucet-recovery\.json)' "$kit/provision.sh" || { echo "provision.sh writes the file directly"; return 1; }
  grep -qF 'if [ -s "$WORDS" ]; then' "$kit/faucet-init.sh" && ! grep -qE '>[[:space:]]*"\$WORDS"' "$kit/faucet-init.sh" \
    || { echo "faucet-init.sh can overwrite the recovery volume's words"; return 1; }
}
check "the faucet's recovery words: never overwritten, never emptied by a failed creation" recovery_words

# --- lataris-restore: every entry checked before anything is unpacked. ------------------------------------------------
# shellcheck disable=SC2015,SC2016 # provision.sh's own lines, "$" and all; A && B || fail, on purpose
restore_archives() {
  local d="$work/restore" f top
  mkdir -p "$d"
  python3 -I - "$d" <<'PY' || return 1
import io, sys, tarfile
def mk(name, entries):
    with tarfile.open("%s/%s.tar" % (sys.argv[1], name), "w") as t:
        for n, kind, link in entries:
            ti = tarfile.TarInfo(n)
            data = b""
            if kind == "dir": ti.type = tarfile.DIRTYPE
            elif kind == "sym": ti.type, ti.linkname = tarfile.SYMTYPE, link
            elif kind == "hard": ti.type, ti.linkname = tarfile.LNKTYPE, link
            elif kind == "fifo": ti.type = tarfile.FIFOTYPE
            else: data = b"x"
            ti.size = len(data)
            t.addfile(ti, io.BytesIO(data) if data else None)
d = ("lataris-faucet", "dir", None)
mk("good", [d, ("lataris-faucet/devnet", "dir", None), ("lataris-faucet/devnet/wallet.redb", "file", None)])
mk("bad-absolute", [d, ("/etc/cron.d/x", "file", None)])
mk("bad-dotdot", [d, ("lataris-faucet/../lataris/x", "file", None)])
mk("bad-two-dirs", [d, ("lataris-faucet/a", "file", None), ("lataris-pool/b", "file", None)])
mk("bad-symlink", [d, ("lataris-faucet/l", "sym", "/etc"), ("lataris-faucet/l/passwd", "file", None)])
mk("bad-hardlink", [d, ("lataris-faucet/h", "hard", "/etc/shadow")])
mk("bad-fifo", [d, ("lataris-faucet/p", "fifo", None)])
mk("bad-other", [("etc", "dir", None), ("etc/x", "file", None)])
mk("bad-later", [("lataris/x", "file", None), ("lataris//../../etc/x", "file", None)])
# A damaged block, then more entries: a reader that stops at the damage sees a good snapshot, GNU tar
# skips to the next header and would unpack a link out of the state directory, and a second directory.
good = tarfile.TarInfo("lataris-faucet"); good.type = tarfile.DIRTYPE
link = tarfile.TarInfo("lataris-faucet/l"); link.type, link.linkname = tarfile.SYMTYPE, "/etc"
other = tarfile.TarInfo("lataris-pool"); other.type = tarfile.DIRTYPE
with open("%s/bad-hidden.tar" % sys.argv[1], "wb") as f:
    f.write(good.tobuf(tarfile.USTAR_FORMAT))
    f.write(b"\x01" * 512)
    f.write(link.tobuf(tarfile.USTAR_FORMAT))
    f.write(other.tobuf(tarfile.USTAR_FORMAT))
    f.write(b"\0" * 10240)
PY
  for f in "$d"/*.tar; do zstd -q -f "$f" -o "$f.zst" || return 1; done
  top="$("$kit/backup/restore.sh" --check "$d/good.tar.zst")" && [ "$top" = lataris-faucet ] || { echo "refused a good snapshot"; return 1; }
  # A real snapshot, as lataris-snapshot makes it.
  mkdir -p "$d/var/lataris-pool/sub"; printf x > "$d/var/lataris-pool/sub/ledger.jsonl"
  tar -C "$d/var" --numeric-owner -cf - lataris-pool | zstd -q > "$d/snapshot.tar.zst"
  [ "$("$kit/backup/restore.sh" --check "$d/snapshot.tar.zst")" = lataris-pool ] || { echo "refused lataris-snapshot's own archive"; return 1; }
  for f in "$d"/bad-*.tar.zst; do
    ! "$kit/backup/restore.sh" --check "$f" >/dev/null 2>&1 || { echo "accepted $(basename "$f")"; return 1; }
  done
  grep -qF -- '--no-same-owner' "$kit/backup/restore.sh" && ! grep -qF 'tar -C /var/lib' "$kit/backup/restore.sh" \
    || { echo "restore.sh unpacks straight into /var/lib or with the archive's owners"; return 1; }
}
if command -v zstd >/dev/null; then
  check "lataris-restore: absolute, '..', second directory, link, device or pipe entries refused before unpacking, as GNU tar lists them (a damaged block hiding entries too)" restore_archives
else
  echo "skip  lataris-restore's archive checks (no zstd here)"
fi

# --- The nodes' identity keys ([P2P-16]): the light clients pin their fingerprints, so a lost key means a new release.
# lataris-snapshot archives them on their own, lataris-backup-secrets with the faucet's secrets, lataris-restore puts
# them back and refuses anything else in such an archive.
# shellcheck disable=SC2015,SC2016 # A && B || fail, on purpose; the scripts' own lines, "$" and all
identity_backup() {
  local d="$work/identity" f
  mkdir -p "$d/lataris/main/chain" "$d/lataris/devnet" "$d/long/main" "$d/other/Else.where" || return 1
  head -c 32 /dev/urandom > "$d/lataris/main/p2pidentity.key"
  head -c 32 /dev/urandom > "$d/lataris/devnet/p2pidentity.key"
  printf x > "$d/lataris/main/chain/x"
  head -c 33 /dev/urandom > "$d/long/main/p2pidentity.key"
  head -c 32 /dev/urandom > "$d/other/Else.where/p2pidentity.key"
  # The archive as lataris-snapshot makes it, with its own command.
  local cmd="tar -C /var/lib/lataris --numeric-owner --transform 's,^,lataris-identity/,' -cf -"
  grep -qF "$cmd" "$kit/backup/snapshot.sh" || { echo "snapshot.sh does not archive the identity keys under lataris-identity/"; return 1; }
  grep -qF 'for k in /var/lib/lataris/*/p2pidentity.key' "$kit/backup/snapshot.sh" || { echo "snapshot.sh does not look for every network's key"; return 1; }
  grep -qF 'not backed up' "$kit/backup/snapshot.sh" || { echo "snapshot.sh does not warn when the node's key is missing"; return 1; }
  ident() { tar -C "$1" --numeric-owner --transform 's,^,lataris-identity/,' -cf - "${@:3}" | zstd -q > "$d/$2.tar.zst"; }
  ident "$d/lataris" good main/p2pidentity.key devnet/p2pidentity.key
  ident "$d/lataris" good-main main/p2pidentity.key
  ident "$d/lataris" bad-other-file main/p2pidentity.key main/chain/x
  ident "$d/other" bad-network Else.where/p2pidentity.key
  ident "$d/long" bad-size main/p2pidentity.key
  for f in good good-main; do
    [ "$("$kit/backup/restore.sh" --check "$d/$f.tar.zst")" = lataris-identity ] || { echo "refused the identity archive $f"; return 1; }
  done
  for f in "$d"/bad-*.tar.zst; do
    ! "$kit/backup/restore.sh" --check "$f" >/dev/null 2>&1 || { echo "accepted $(basename "$f")"; return 1; }
  done
  # Put back by place_key: owned by the node's user, mode 0600, the key it replaces kept; never through a link the
  # node's user could have put in its own directory (the node directory, the network's folder, the key itself).
  eval "$(sed -n '/^place_key() {/,/^}/p' "$kit/backup/restore.sh")"
  declare -F place_key >/dev/null || { echo "restore.sh has no place_key"; return 1; }
  local nd="$d/node" out="$d/outside" me gid new="$d/lataris/main/p2pidentity.key"
  me="$(id -u)"; gid="$(id -g)"
  mkdir -p "$nd/main" "$out" && head -c 32 /dev/urandom > "$nd/main/p2pidentity.key" && chmod 0644 "$nd/main/p2pidentity.key"
  cp "$nd/main/p2pidentity.key" "$d/old.key"
  place_key "$nd" main "$new" "$me" "$gid" T1 >/dev/null || { echo "place_key refused a plain restore"; return 1; }
  cmp -s "$new" "$nd/main/p2pidentity.key" && cmp -s "$d/old.key" "$nd/main/p2pidentity.key.before-restore-T1" \
    && [ "$(stat -c %a "$nd/main/p2pidentity.key")" = 600 ] || { echo "place_key did not replace the key, keep the old one and set 0600"; return 1; }
  place_key "$nd" main "$new" "$me" "$gid" T2 >/dev/null && [ ! -e "$nd/main/p2pidentity.key.before-restore-T2" ] \
    || { echo "place_key replaced a key with itself"; return 1; }
  place_key "$nd" devnet "$new" "$me" "$gid" T3 >/dev/null && [ "$(stat -c %a "$nd/devnet")" = 700 ] && cmp -s "$new" "$nd/devnet/p2pidentity.key" \
    || { echo "place_key did not make a missing network folder 0700"; return 1; }
  # Links: the network's folder, the key, the node directory itself. Each refused, nothing written outside.
  mkdir -p "$d/l1" && ln -s "$out" "$d/l1/main"
  ! place_key "$d/l1" main "$new" "$me" "$gid" T4 >/dev/null 2>&1 || { echo "place_key followed a linked network folder"; return 1; }
  mkdir -p "$d/l2/main" && ln -s "$out/victim" "$d/l2/main/p2pidentity.key"
  ! place_key "$d/l2" main "$new" "$me" "$gid" T5 >/dev/null 2>&1 || { echo "place_key followed a linked key"; return 1; }
  ln -s "$nd" "$d/l3"
  ! place_key "$d/l3" main "$new" "$me" "$gid" T6 >/dev/null 2>&1 || { echo "place_key followed a linked node directory"; return 1; }
  [ -z "$(ls -A "$out")" ] || { echo "place_key wrote outside the node directory: $(ls -A "$out")"; return 1; }
  # The same key left 0644 is set to 0600 (through its descriptor); a FIFO at the key's place is refused at once
  # (opened without blocking, checked by fstat); a failure after the temporary file was made leaves none behind.
  chmod 0644 "$nd/main/p2pidentity.key"
  place_key "$nd" main "$new" "$me" "$gid" T8 >/dev/null && [ "$(stat -c %a "$nd/main/p2pidentity.key")" = 600 ] \
    || { echo "place_key left the same key with mode $(stat -c %a "$nd/main/p2pidentity.key")"; return 1; }
  mkdir -p "$d/f/main" && mkfifo "$d/f/main/p2pidentity.key"
  local rc=0
  timeout 10 bash -c "$(declare -f place_key); place_key '$d/f' main '$new' '$me' '$gid' T9" >/dev/null 2>&1 || rc=$?
  [ "$rc" != 0 ] && [ "$rc" != 124 ] || { echo "place_key took or hung on a FIFO (exit $rc)"; return 1; }
  if [ "$me" != 0 ]; then
    # Owned by root: a user cannot give a file to root, so the write fails after the temporary file was made.
    mkdir -p "$d/e/main"
    ! place_key "$d/e" main "$new" 0 0 T10 >/dev/null 2>&1 || { echo "place_key gave a file to root without being root"; return 1; }
    [ -z "$(ls -A "$d/e/main")" ] || { echo "place_key left behind: $(ls -A "$d/e/main")"; return 1; }
  fi
  # The services it stopped are started again if it fails or is interrupted.
  grep -qxF "trap 'restart_services' EXIT" "$kit/backup/restore.sh" && grep -qxF "trap 'exit 1' INT TERM" "$kit/backup/restore.sh" \
    && [ "$(grep -c '^ *restart_services$' "$kit/backup/restore.sh")" = 2 ] \
    || { echo "restore.sh does not start the services again on failure or interruption"; return 1; }
  ! place_key "$nd" main "$d/long/main/p2pidentity.key" "$me" "$gid" T7 >/dev/null 2>&1 || { echo "place_key took a key of 33 bytes"; return 1; }
  grep -qF 'place_key "$node_dir" "$net" "$key"' "$kit/backup/restore.sh" || { echo "restore.sh does not use place_key"; return 1; }
  grep -qF '/var/lib/lataris/*/p2pidentity.key' "$kit/backup/secrets.sh" || { echo "secrets.sh does not archive the identity keys"; return 1; }
}
if command -v zstd >/dev/null; then
  check "the nodes' identity keys: in the snapshot and the secrets archive, put back by lataris-restore, nothing else accepted with them" identity_backup
else
  echo "skip  the identity key backup checks (no zstd here)"
fi

# --- render.sh: only the settings it knows. --------------------------------------------------------------------------
check "render.sh refuses a setting it does not know (nothing but its own keys is exported)" bash -c "
  { cat '$work/site.env'; echo 'LD_PRELOAD=/tmp/x.so'; } > '$work/unknown.env'
  ! '$kit/render.sh' --env '$work/unknown.env' --out '$work/x' 2>/dev/null \
  && ! grep -qF 'for k in \"\${!S[@]}\"; do export' '$kit/render.sh'"

# --- Docker: images by digest; the single-host kit keeps the admin cookie in the node's volume. ------------------
images_pinned() {
  python3 -I - "$kit" <<'PY'
import re, sys
kit = sys.argv[1]
local = re.compile(r"^lataris-[a-z-]+:(\$\{LTR_IMAGE_TAG:-local\}|local)$")
pinned = re.compile(r"[a-z0-9./-]+:[A-Za-z0-9._-]+@sha256:[0-9a-f]{64}$")
problems = []
for f in ("roles.compose.yml", "docker-compose.yml", "staging/compose.yml"):
    for n, line in enumerate(open("%s/%s" % (kit, f)), 1):
        m = re.match(r"\s*image:\s*(\S+)", line)
        if not m:
            continue
        ref = m.group(1)
        d = re.fullmatch(r"\$\{[A-Z_]+:-(.+)\}", ref)
        ref = d.group(1) if d else ref
        if not (local.match(ref) or pinned.match(ref)):
            problems.append("%s:%d: %s is not pinned by digest" % (f, n, ref))
for n, line in enumerate(open(kit + "/Dockerfile"), 1):
    m = re.match(r"ARG ([A-Z_]+_IMAGE)=(\S+)", line)
    if m and not pinned.match(m.group(2)):
        problems.append("Dockerfile:%d: %s" % (n, m.group(2)))
for n, line in enumerate(open(kit + "/docker-secrets.sh"), 1):
    for ref in re.findall(r"\$\{CADDY_IMAGE:-([^}]+)\}", line):
        if not pinned.match(ref):
            problems.append("docker-secrets.sh:%d: %s" % (n, ref))
if problems:
    sys.exit("\n".join(problems))
print("every public image by digest")
PY
}
check "Docker: every public image pinned by digest (compose files, Dockerfile, docker-secrets.sh)" images_pinned
single_host_rpc() {
  docker compose -f "$kit/docker-compose.yml" --profile mining config --format json > "$work/single.json" || return 1
  python3 -I - "$work/single.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))["services"]
problems = []
for name, svc in s.items():
    for v in svc.get("volumes") or []:
        if v.get("type") == "volume" and v.get("source") == "node" and name != "node":
            problems.append("%s mounts the node's volume (the admin cookie is there)" % name)
clients = {"explorer": "explorer", "walletd": "walletd", "miner": "miner"}
for name, user in clients.items():
    svc = s[name]
    mounts = [v for v in svc.get("volumes") or [] if v.get("target") == "/rpc"]
    if len(mounts) != 1 or mounts[0].get("source") != "rpc-" + user or not mounts[0].get("read_only"):
        problems.append("%s does not mount its own credential volume rpc-%s read-only at /rpc" % (name, user))
    cmd = " ".join(svc.get("command") or [])
    if "--node-cookie=/rpc/node-rpc" not in cmd and (svc.get("environment") or {}).get("NODE_COOKIE") != "/rpc/node-rpc":
        problems.append("%s does not use /rpc/node-rpc" % name)
    if "/node/" in cmd:
        problems.append("%s reads the node's cookie" % name)
for name, svc in s.items():
    for v in svc.get("volumes") or []:
        src = v.get("source") or ""
        if src.startswith("rpc-") and name not in ("rpc-init", {"rpc-explorer": "explorer", "rpc-walletd": "walletd", "rpc-miner": "miner"}.get(src)):
            problems.append("%s mounts %s" % (name, src))
init = s["rpc-init"]
if init.get("network_mode") != "none":
    problems.append("rpc-init has a network")
if init.get("command")[1:] != ["explorer:read", "walletd:wallet", "miner:mining"]:
    problems.append("rpc-init makes %s" % init.get("command"))
node = s["node"]
if "--conf=/nodeconf/lataris.toml" not in node["command"]:
    problems.append("the node does not read the settings rpc-init writes")
if (node.get("depends_on") or {}).get("rpc-init", {}).get("condition") != "service_completed_successfully":
    problems.append("the node starts before rpc-init has written its settings")
if problems:
    sys.exit("\n".join(problems))
print("explorer read, walletd wallet, miner mining; the admin cookie in the node's volume alone")
PY
}
check "the single-host kit: each node client with its own RPC user, none with the admin cookie" single_host_rpc
check "the runtime image has rpc-init and the volumes' directories as its user's" bash -c "
  grep -qx 'COPY --chmod=0755 contrib/deploy/rpc-init.sh /usr/local/bin/rpc-init' '$kit/Dockerfile' \
  && grep -qx '!contrib/deploy/rpc-init.sh' '$kit/Dockerfile.dockerignore' \
  && grep -qF 'install -d -o ltr -g ltr -m 0700 /secrets /recovery /rpc /rpc/explorer /rpc/walletd /rpc/miner /rpc-auth /nodeconf' '$kit/Dockerfile'"

# The image builds the workspace from the sources Dockerfile.dockerignore lets in: each workspace member
# of the root Cargo.toml (cargo stops on a missing manifest) and each file a built crate compiles in with
# include_str!/include_bytes! from outside its own directory must be inside one of them, and the Dockerfile
# must copy that source.
image_sources() {
  python3 -I - "$repo" <<'PY' || return 1
import glob, os, re, sys, tomllib
repo = sys.argv[1]
kit = repo + "/contrib/deploy"
allowed = [l[1:].strip() for l in open(kit + "/Dockerfile.dockerignore").read().splitlines() if l.startswith("!")]
copied = []
for m in re.finditer(r"^COPY\s+(?:--\S+\s+)*(\S+)\s+\S+\s*$", open(kit + "/Dockerfile").read(), re.M):
    copied.append(m.group(1).rstrip("/"))
def under(path, roots):
    return any(path == r or path.startswith(r + "/") for r in roots)
problems = []
def need(path, why):
    if not under(path, allowed):
        problems.append("%s (%s) is not let in by Dockerfile.dockerignore" % (path, why))
    if not under(path, copied):
        problems.append("%s (%s) is not copied by the Dockerfile" % (path, why))
members = []
for pat in tomllib.load(open(repo + "/Cargo.toml", "rb"))["workspace"]["members"]:
    members += [os.path.relpath(p, repo) for p in sorted(glob.glob(os.path.join(repo, pat)))]
for mem in members:
    need(mem + "/Cargo.toml", "workspace member")
for mem in members:
    for root, dirs, fs in os.walk(os.path.join(repo, mem)):
        dirs[:] = [d for d in dirs if d not in ("target", "node_modules", "vendor")]
        for f in fs:
            if not f.endswith(".rs"):
                continue
            path = os.path.join(root, f)
            for m in re.finditer(r'^[^/\n]*\binclude_(?:str|bytes)!\(\s*"([^"]+)"\s*\)', open(path).read(), re.M):
                target = os.path.relpath(os.path.normpath(os.path.join(root, m.group(1))), repo)
                if not target.startswith(mem + "/"):
                    need(target, "include in " + os.path.relpath(path, repo))
# Files the web builds read at build time (their vite configs and plugins name them relative to the app).
nweb = 0
for app in sorted(glob.glob(repo + "/apps/*")):
    files = glob.glob(app + "/vite.config.*") + glob.glob(app + "/vite/**/*.*s", recursive=True)
    for f in files:
        base = app if os.path.dirname(f) == app else os.path.dirname(f)
        for m in re.finditer(r"[\"'`]((?:\.\./)+[A-Za-z0-9_./@-]*)[\"'`]", open(f).read()):
            target = os.path.normpath(os.path.join(base, m.group(1)))
            # Build outputs (target/: the wallet cores the browser builds read) are made in the image, never let in.
            if os.path.exists(target) and os.path.relpath(target, repo).split("/")[0] not in ("..", "target"):
                nweb += 1
                need(os.path.relpath(target, repo), "read by " + os.path.relpath(f, repo))
if not members:
    problems.append("no workspace member found: the check itself is broken")
if problems:
    sys.exit("\n".join(problems))
print("image sources: %d workspace members, their outside includes and %d files the web builds read are let in and copied" % (len(members), nweb))
PY
}
check "the image's sources: every workspace member and compiled-in file is let in and copied" image_sources

# Every script an image or a compose file runs is executable in git's index (a checkout gives the file the
# index's mode), and the kit's Dockerfile copies programs with --chmod=0755 as well.
scripts_executable() {
  python3 -I - "$repo" <<'PY' || return 1
import re, subprocess, sys
repo = sys.argv[1]
def git(*args):
    return subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True, text=True).stdout
files = git("ls-files").split("\n")
modes = {}
for line in git("ls-files", "-s").splitlines():
    meta, path = line.split("\t", 1)
    modes[path] = meta.split()[0]
problems, seen = [], []
def need_exec(path, where):
    seen.append(path)
    if modes.get(path) != "100755":
        problems.append("%s runs %s, which git stores as %s (git update-index --chmod=+x %s)"
                        % (where, path, modes.get(path, "untracked"), path))
for df in [f for f in files if re.search(r"(^|/)(Dockerfile|Containerfile)[^/]*$", f) and not f.endswith(".dockerignore")]:
    text = open("%s/%s" % (repo, df)).read().replace("\\\n", " ")
    for m in re.finditer(r"^\s*(?:COPY|ADD)\s+(.*)$", text, re.M):
        words = m.group(1).split()
        flags = [w for w in words if w.startswith("--")]
        args = [w for w in words if not w.startswith("--")]
        if any(f.startswith("--from") for f in flags) or len(args) < 2:
            continue
        dest = args[-1]
        for src in args[:-1]:
            if src.endswith(".sh") or "/bin/" in dest:
                if src in files:
                    need_exec(src, df)
                if df == "contrib/deploy/Dockerfile" and "--chmod=0755" not in flags:
                    problems.append("%s copies %s without --chmod=0755" % (df, src))
for cf in [f for f in files if re.search(r"(^|/)[^/]*compose[^/]*\.ya?ml$", f)]:
    base = cf.rsplit("/", 1)[0] if "/" in cf else "."
    for m in re.finditer(r"[\"'\s\[,-](\.{1,2}/[^\s\"',\]:]+\.sh):", open("%s/%s" % (repo, cf)).read()):
        path = subprocess.run(["realpath", "-m", "--relative-to", repo, "%s/%s/%s" % (repo, base, m.group(1))],
                              check=True, capture_output=True, text=True).stdout.strip()
        need_exec(path, cf)
if not seen:
    problems.append("no script found in any Dockerfile: the check itself is broken")
if problems:
    sys.exit("\n".join(problems))
print("executable in git's index:", ", ".join(sorted(set(seen))))
PY
}
check "Docker: every script an image or compose file runs is executable in git's index" scripts_executable

# --- The desktop release workflow: secrets in a v*-only Environment, a pinned signing tool. -----------------------------
release_workflow() {
  local wf="$repo/.github/workflows/release-desktop.yml"
  python3 -I - "$wf" <<'PY' || return 1
import re, sys
text = open(sys.argv[1]).read()
problems = []
on = re.search(r"^on:\n((?:  .*\n|\n)*)", text, re.M).group(1)
# A pushed v* tag, or a run started by hand; each job below still refuses anything but a v* tag ref.
if "pull_request" in on or "schedule" in on or not re.search(r'tags: \["v\*"\]', on):
    problems.append("it runs for something other than a v* tag: %r" % on)
jobs = re.split(r"^  (?=[a-z][a-z0-9_-]*:\n)", text.split("\njobs:\n", 1)[1], flags=re.M)[1:]
for job in jobs:
    name = job.split(":", 1)[0]
    if not re.search(r"^    environment: release$", job, re.M):
        problems.append("job %s is not in the release Environment" % name)
    if "refs/tags/v*) ;;" not in job:
        problems.append("job %s does not stop on anything but a v* tag" % name)
    for cache in re.findall(r"actions/cache@.*?\n((?:        .*\n)+)", job):
        if re.search(r"^\s+(target|apps/desktop/src-tauri/target)\s*$", cache, re.M):
            problems.append("job %s restores a cached target/ before signing" % name)
# Each step: a secret in $GITHUB_ENV, or a cargo install that is not pinned and checked, or with a secret near it.
for step in re.split(r"\n      - ", text):
    run = step.split("run: |", 1)[1] if "run: |" in step else ""
    for line in run.splitlines():
        if "GITHUB_ENV" in line and re.search(r"\$\{?(APPLE_(ID|PASSWORD|TEAM_ID|API_[A-Z_]*|CERTIFICATE[A-Z_]*)|NOTARY_[A-Z_]+|AZURE_CLIENT_SECRET|WINDOWS_CERTIFICATE[A-Z_]*)\b", line):
            problems.append("a secret goes to $GITHUB_ENV: " + line.strip())
    if "cargo install" in run:
        if not re.search(r"cargo install --locked --path ", run) or "sha256sum -c" not in run:
            problems.append("cargo install without --locked, a pinned source and a checked checksum")
        if "secrets." in step:
            problems.append("cargo install runs with a secret in its environment")
if re.search(r"echo \"APPLE_(ID|PASSWORD|TEAM_ID|API_ISSUER|API_KEY|API_KEY_PATH)=", text):
    problems.append("Apple's notarisation credentials go through $GITHUB_ENV")
# The Apple key: imported non-extractable before any third-party code runs (pnpm, cargo, the actions that set
# up Node), the keychain locked until the signing steps and locked and deleted after them, whatever happened;
# everything compiled before it is unlocked. The tagged commit is on main.
macos = next((j for j in jobs if j.startswith("macos:")), "")
steps = re.split(r"\n      - ", macos)
def first(pattern):
    return next((i for i, s in enumerate(steps) if re.search(pattern, s, re.M)), None)
imp, unlock, lockdel = first(r"security import "), first(r"\A(?![\s\S]*security import)[\s\S]*security unlock-keychain"), first(r"security delete-keychain")
third = [first(p) for p in (r"actions/setup-node@", r"pnpm install", r"cargo build", r"tauri build")]
nobundle, bundle = first(r"tauri build .*--no-bundle"), first(r"tauri build (?!.*--no-bundle)")
if imp is None or not re.search(r"security import \S+ -k \S+ .*-x\b", steps[imp]):
    problems.append("the certificate is not imported non-extractable (security import … -x)")
elif any(t is None or t < imp for t in third):
    problems.append("third-party code runs before the certificate is imported")
elif "security lock-keychain" not in steps[imp]:
    problems.append("the keychain stays unlocked after the import")
if None in (nobundle, unlock, bundle, lockdel) or not nobundle < unlock < bundle < lockdel:
    problems.append("not: compile (tauri build --no-bundle), unlock, sign and bundle, then lock and delete the keychain")
elif not re.search(r"^        if: always\(\)", steps[lockdel], re.M):
    problems.append("the keychain is not deleted when a step before fails")
if "fetch-depth: 0" not in macos or "merge-base --is-ancestor" not in macos:
    problems.append("the tagged commit is not checked to be on main")
# A Windows signing tool, if the workflow ever fetches one again, is pinned by version and checksum.
m = re.search(r"TSC_VERSION: (\S+)\n\s+TSC_SHA256: ([0-9a-f]{64})\n", text)
if "trusted-signing" in text and not m:
    problems.append("trusted-signing-cli has no pinned version and checksum")
if problems:
    sys.exit("\n".join(problems))
print("v* tags only, the release Environment, no cached target/, no secret in $GITHUB_ENV")
PY
  docker run --rm -v "$repo:/repo:ro" -w /repo "$actionlint_img" -no-color .github/workflows/release-desktop.yml
}
check "release-desktop.yml: v* tags on main in the release Environment, no cached target/, no secret in GITHUB_ENV, the Apple key non-extractable and locked away, actionlint" release_workflow

# --- The Android release workflow (review F, M2): built in a job without secrets; the key only in a job that runs ------
# --- nothing of the build (zipalign and apksigner from a checksummed archive), never printed, never kept. --------------
release_android_workflow() {
  local wf="$repo/.github/workflows/release-android.yml"
  python3 -I - "$wf" "$repo/.github/workflows/check.yml" "$repo/contrib/android-release-cert.sha256" \
    "$repo/apps/mobile/scripts/build-apk.sh" <<'PY' || return 1
import re, sys
text, checks = open(sys.argv[1]).read(), open(sys.argv[2]).read()
cert, build_apk = open(sys.argv[3]).read(), open(sys.argv[4]).read()
problems = []
on = re.search(r"^on:\n((?:  .*\n|\n)*)", text, re.M).group(1)
if "pull_request" in on or "schedule" in on or not re.search(r'tags: \["v\*"\]', on):
    problems.append("it runs for something other than a v* tag: %r" % on)
if not re.search(r"^permissions:\n  contents: read\n", text, re.M):
    problems.append("the workflow's permissions are not contents: read alone")
jobs = dict((j.split(":", 1)[0], j) for j in re.split(r"^  (?=[a-z][a-z0-9_-]*:\n)", text.split("\njobs:\n", 1)[1], flags=re.M)[1:])
if sorted(jobs) != ["build", "check", "sign"]:
    problems.append("the jobs are not build, sign and check: %s" % sorted(jobs))
    sys.exit("\n".join(problems))
build, sign, check = jobs["build"], jobs["sign"], jobs["check"]
def steps_of(job):
    return re.split(r"\n      - ", job)
def first(job, pattern):
    return next((i for i, st in enumerate(steps_of(job)) if re.search(pattern, st, re.M)), None)
for name, job in jobs.items():
    if "refs/tags/v*) ;;" not in job:
        problems.append("job %s does not stop on anything but a v* tag" % name)
    # Only the build, which holds no secret, also runs for main, and only when started by hand (a maintainer
    # replacing a release's Android files); the jobs that sign and pass the signed APKs take a v* tag alone.
    refs = sorted(set(re.findall(r"refs/[a-z]+/[A-Za-z0-9*._-]+", job)))
    if name == "build":
        if refs != ["refs/heads/main", "refs/tags/v*"] or not re.search(
                r'refs/heads/main\) \[ "\$GITHUB_EVENT_NAME" = workflow_dispatch \] \|\| \{[^\n]*exit 1; \} ;;', job):
            problems.append("the build job takes more than a v* tag and main started by hand: %s" % refs)
    elif refs != ["refs/tags/v*"]:
        problems.append("job %s takes more than a v* tag: %s" % (name, refs))
    for cache in re.findall(r"actions/cache@.*?\n((?:        .*\n)+)", job):
        if re.search(r"^\s+(apps/mobile/src-tauri/target|target|~/android-sdk|~/.gradle/\S*)\s*$", cache, re.M):
            problems.append("job %s restores a cached build output, SDK or Gradle cache" % name)
# The build: every third-party piece runs here, so no secret and no Environment.
for name, job in (("build", build), ("check", check)):
    if re.search(r"^    environment:", job, re.M) or "secrets." in job:
        problems.append("job %s, which runs build or check code, is in an Environment or reads a secret" % name)
if "merge-base --is-ancestor" not in build or "fetch-depth: 0" not in build:
    problems.append("the build does not check the tagged commit is on main")
if not re.search(r"scripts/heavy.sh apps/mobile/scripts/build-apk.sh --unsigned$", build, re.M):
    problems.append("the build does not make the release APKs unsigned (build-apk.sh --unsigned)")
if not re.search(r"scripts/heavy.sh apps/miner/scripts/build-apk.sh --unsigned$", build, re.M):
    problems.append("the build does not make Lataris Miner's release APKs unsigned (apps/miner/scripts/build-apk.sh --unsigned)")
if "build-apk.sh --debug-sign" in text or "build-apk.sh --smoke" in text:
    problems.append("a release APK is built as a test build")
if not re.search(r"^  --unsigned\)", build_apk, re.M):
    problems.append("apps/mobile/scripts/build-apk.sh has no --unsigned")
if "name: lataris-android-unsigned" not in build:
    problems.append("the build does not upload the unsigned APKs")
# The signing: the release Environment, after the build, and nothing of the build.
if not re.search(r"^    environment: release$", sign, re.M) or not re.search(r"^    needs: build$", sign, re.M):
    problems.append("the sign job is not in the release Environment, after the build")
for use in re.findall(r"uses: (actions/[a-z-]+)@", sign):
    if use not in ("actions/checkout", "actions/setup-java", "actions/download-artifact", "actions/upload-artifact"):
        problems.append("the sign job uses %s: it downloads and signs, nothing else" % use)
if re.search(r"actions/checkout@", sign) and not re.search(
        r"sparse-checkout: contrib/android-release-cert.sha256\n\s+sparse-checkout-cone-mode: false", sign):
    problems.append("the sign job checks out more than contrib/android-release-cert.sha256")
for tool in ("pnpm", "npm ", "cargo", "rustup", "gradlew", "sdkmanager", "build-apk.sh", "apt-get", "pip ", "heavy.sh"):
    if tool in sign:
        problems.append("the sign job runs %s: the build's tools stay in the build job" % tool.strip())
if not re.search(r'echo "\$ANDROID_BUILD_TOOLS_ZIP_SHA256  \$RUNNER_TEMP/build-tools.zip" \| sha256sum -c -', sign):
    problems.append("the sign job's build-tools archive is not checked against its SHA-256")
if re.search(r"--(ks|key)-pass pass:", sign) or not ("--ks-pass env:ANDROID_KEYSTORE_PASSWORD" in sign and "--key-pass env:ANDROID_KEY_PASSWORD" in sign):
    problems.append("apksigner does not read the passwords from the environment")
order = [first(sign, p) for p in (r"missing\+=", r"android-release-cert.sha256 holds no certificate", r"sha256sum -c -",
                                  r"actions/download-artifact@", r"base64 --decode", r"rm -f .*lataris-release.jks",
                                  r"EXPECTED_CERT_SHA256\" \]", r"> SHA256SUMS.android")]
if None in order:
    problems.append("a sign step is missing: the secrets, the expected certificate, the tools, the APKs, the keystore, its deletion, the certificate check or the sums")
elif order != sorted(order) or len(set(order[3:6])) != 3:
    problems.append("not: secrets, expected certificate, tools, APKs, keystore and signing, keystore deleted, certificates checked, sums")
else:
    if not re.search(r"^        if: always\(\)", steps_of(sign)[order[5]], re.M):
        problems.append("the keystore is not deleted when signing fails")
    if not re.search(r"zipalign -P 16 -f 4 .*\n\s+apksigner sign ", steps_of(sign)[order[4]]):
        problems.append("the APKs are not zipaligned (16 KB) before apksigner signs them")
# The checks: check-apk.sh in release mode on the signed APKs, then the artifact.
if not re.search(r"^    needs: \[build, sign\]$", check, re.M):
    problems.append("the check job does not follow the signing")
c = first(check, r"^\s+apps/mobile/scripts/check-apk.sh ")
u = first(check, r"name: lataris-android$")
if c is None or u is None or not c < u:
    problems.append("lataris-android is not uploaded after check-apk.sh")
elif re.search(r"check-apk.sh[^\n]*--(debug-signed|smoke)", steps_of(check)[c]) or "sha256sum -c SHA256SUMS.android" not in steps_of(check)[c]:
    problems.append("the signed APKs are not checked in release mode against SHA256SUMS.android")
# The key: only through the step that writes it, never $GITHUB_ENV, never echoed.
for step in re.split(r"\n      - ", text):
    run = step.split("run: |", 1)[1] if "run: |" in step else ""
    for line in run.splitlines():
        if "GITHUB_ENV" in line and re.search(r"ANDROID_KEY", line):
            problems.append("a signing secret goes to $GITHUB_ENV: " + line.strip())
        if re.match(r"\s*(echo|printf|cat)\b", line) and re.search(r"\$\{?ANDROID_KEY", line) and ">" not in line:
            problems.append("a signing secret is printed: " + line.strip())
    if "run: |" in step and re.search(r"set -[a-z]*x", run):
        problems.append("a step traces its commands (set -x) and could print a secret")
    if re.search(r"secrets\.ANDROID_", step) and "env:" not in step:
        problems.append("a signing secret is used outside a step's own env")
for use in re.findall(r"uses: (\S+)", text):
    if not re.search(r"@[0-9a-f]{40}$", use):
        problems.append("an action is not pinned by commit: " + use)
for secret in ("ANDROID_KEYSTORE_BASE64", "ANDROID_KEYSTORE_PASSWORD", "ANDROID_KEY_ALIAS", "ANDROID_KEY_PASSWORD"):
    if "secrets.%s" % secret not in sign:
        problems.append("%s is not read from the Environment's secrets in the sign job" % secret)
    if not re.search(r"HAS_\w+: \$\{\{ secrets\.%s != '' \}\}" % secret, sign):
        problems.append("%s is not required before signing" % secret)
if not re.search(r'\$app-\$VERSION-\$abi\.apk', sign) or "lataris-miner-$VERSION-x86_64.apk" not in sign:
    problems.append("no SHA256SUMS.android over lataris-<version>-<abi>.apk and lataris-miner-<version>-<abi>.apk")
# The expected certificate: empty until the owner fills it, then one SHA-256.
digest = [l.strip() for l in cert.splitlines() if l.strip() and not l.startswith("#")]
if len(digest) > 1 or (digest and not re.fullmatch(r"[0-9a-f]{64}", digest[0])):
    problems.append("contrib/android-release-cert.sha256 holds something other than one lowercase SHA-256")
# The toolchain is check.yml's; the sign job's archive is that build-tools version's.
for var in ("NODE_VERSION", "PNPM_VERSION", "ANDROID_JAVA_VERSION", "ANDROID_CMDLINE_TOOLS_BUILD", "ANDROID_CMDLINE_TOOLS_SHA256",
            "ANDROID_PLATFORM", "ANDROID_BUILD_TOOLS", "ANDROID_NDK_VERSION"):
    a, b = re.search(r"^  %s: (.*)$" % var, text, re.M), re.search(r"^  %s: (.*)$" % var, checks, re.M)
    if not a or not b or a.group(1) != b.group(1):
        problems.append("%s differs from check.yml's" % var)
bt = re.search(r"^  ANDROID_BUILD_TOOLS: (\d+)\.0\.0$", text, re.M)
zipname = re.search(r"^  ANDROID_BUILD_TOOLS_ZIP: build-tools_r(\d+)_linux\.zip$", text, re.M)
if not bt or not zipname or bt.group(1) != zipname.group(1) or not re.search(r"^  ANDROID_BUILD_TOOLS_ZIP_SHA256: [0-9a-f]{64}$", text, re.M):
    problems.append("the sign job's build-tools archive is not ANDROID_BUILD_TOOLS's, with a SHA-256")
if problems:
    sys.exit("\n".join(problems))
print("v* tags on main (the build also main itself, started by hand); built without secrets; signed in the release Environment by zipalign and apksigner alone, the key deleted, the certificate checked; checked in release mode; the toolchain as check.yml's")
PY
  docker run --rm -v "$repo:/repo:ro" -w /repo "$actionlint_img" -no-color .github/workflows/release-android.yml
}
check "release-android.yml: built without secrets, signed in the release Environment by zipalign and apksigner alone (key deleted, certificate checked), release-mode checks, actionlint" release_android_workflow

# --- The wallet service, the web wallet's site and the network settings. ------------------------------------------
# wallet.caddy: the wallet's own policy (design: page security), the camera for its origin only, no log.
wallet_site() {
  local f="$work/native/explorer/etc/caddy/Caddyfile" site
  site="$(awk '/^testnet-wallet\.lataris\.com \{/,/^}/' "$f")"
  [ -n "$site" ] || { echo "no testnet-wallet.lataris.com site on the explorer machine"; return 1; }
  for want in "script-src 'self' 'wasm-unsafe-eval'" "worker-src 'self' blob:" "connect-src 'self'" "frame-ancestors 'none'" \
              "require-trusted-types-for 'script'" "trusted-types lataris-vault lataris-sw" "base-uri 'none'" "object-src 'none'" \
              'Permissions-Policy "camera=(self), microphone=(), geolocation=(), payment=(), usb=()"' \
              'Cross-Origin-Opener-Policy "same-origin"' 'Integrity-Policy "blocked-destinations=(script)"' \
              'handle @service' 'reverse_proxy 127.0.0.1:47435' 'root * /srv/lataris/wallet' \
              "manifest-src 'self'" 'import static_cache'; do
    grep -qF -- "$want" <<< "$site" || { echo "the wallet site lacks: $want"; return 1; }
  done
  grep -q '^\s*log\b' <<< "$site" && { echo "the wallet site logs requests"; return 1; }
  grep -qF '@service path /api/wallet/v1/* /api/region' <<< "$site" || { echo "the proxy does not name exactly the wallet service and the region hint"; return 1; }
  # Bodies per route: a broadcast holds at most the largest standard transaction in hex (weight 400,000:
  # 800,000 characters), and it is matched before the rest, which take 64 KB at most.
  python3 -I - "$site" <<'PY' || return 1
import re, sys
site = sys.argv[1]
if "@broadcast path /api/wallet/v1/broadcast" not in site:
    sys.exit("no @broadcast matcher")
blocks = {m.group(1): m.group(2) for m in re.finditer(r"^\thandle (@\w+) \{\n(.*?)^\t\}", site, re.S | re.M)}
for name, size in (("@broadcast", "820KB"), ("@service", "64KB")):
    body = blocks.get(name, "")
    if not re.search(r"request_body \{\s*max_size %s\s*\}" % size, body) or "request_buffers %s" % size not in body:
        sys.exit("handle %s does not cap and buffer bodies at %s" % (name, size))
if site.index("handle @broadcast") > site.index("handle @service"):
    sys.exit("handle @service comes first and would take broadcasts")
if "2200KB" in site:
    sys.exit("a 2.2 MB body is still allowed")
PY
  # Only the wallet's site allows the camera: the snippet gives every other site camera=().
  grep -qF '?Permissions-Policy "camera=(), microphone=(), geolocation=(), payment=(), usb=()"' "$f" || { echo "the snippet no longer denies the camera"; return 1; }
  [ "$(grep -c 'camera=(self)' "$f")" = 1 ] || { echo "camera=(self) is not on exactly one site"; return 1; }
  # The plain header comes after the snippet's import (so it wins whichever order Caddy applies them).
  [ "$(awk '/^testnet-wallet\.lataris\.com \{/,/^}/' "$f" | grep -n 'import security_headers' | cut -d: -f1)" -lt \
    "$(awk '/^testnet-wallet\.lataris\.com \{/,/^}/' "$f" | grep -n 'Permissions-Policy "camera=(self)' | cut -d: -f1)" ] || { echo "Permissions-Policy is set before the snippet"; return 1; }
  # Staging names it wallet.lataris.test and serves the static build from the Docker caddy image.
  grep -q '^wallet\.lataris\.test {' "$work/staging/website/etc/caddy/Caddyfile" || { echo "staging has no wallet site"; return 1; }
  grep -qF 'root * /srv/wallet' "$work/staging/website/etc/caddy/Caddyfile" || { echo "staging's wallet root"; return 1; }
  grep -q 'COPY --from=web /out/web-wallet /srv/wallet' "$kit/Dockerfile" || { echo "the caddy image has no web wallet"; return 1; }
  # Not on any machine without the explorer role.
  ! grep -q 'wallet\.lataris\.com' "$work/native/website/etc/caddy/Caddyfile" || { echo "the website machine serves the wallet"; return 1; }
}
check "wallet. site: its own CSP and Trusted Types, camera=(self) on it alone, the service proxied same-origin, no log" wallet_site
# /release/ of the wallet's site: the files its service worker checks a new build against (docs/RELEASE.md, "The
# browser wallet"): served fresh (no-cache), from the wallet's root, a missing one a 404 and never the page; and
# provision.sh puts the maintainers' signatures beside the release's own SHA256SUMS, the very bytes they signed.
# shellcheck disable=SC2016,SC2015 # provision.sh's own lines, "$" and all
wallet_release() {
  local f site block rel k tab=$'\t'
  for f in "$work/native/explorer/etc/caddy/Caddyfile" "$work/staging/website/etc/caddy/Caddyfile"; do
    site="$(awk '/^(testnet-)?wallet\.lataris\.(com|test) \{/,/^}/' "$f")"
    block="$(awk '/^\thandle \/release\/\* \{/,/^\t\}/' <<< "$site")"
    [ -n "$block" ] || { echo "$f: the wallet site has no handle /release/*"; return 1; }
    for want in 'Cache-Control "no-cache"' 'file_server'; do
      grep -qF -- "$want" <<< "$block" || { echo "$f: handle /release/* lacks: $want"; return 1; }
    done
    grep -qE 'root \* /srv/(lataris/)?wallet$' <<< "$block" || { echo "$f: handle /release/* is not rooted at the wallet's files"; return 1; }
    ! grep -q try_files <<< "$block" || { echo "$f: a missing release file would be answered with the page (try_files)"; return 1; }
    [ "$(grep -n "^${tab}handle /release/" <<< "$site" | cut -d: -f1)" -lt "$(grep -n "^${tab}handle {" <<< "$site" | cut -d: -f1)" ] \
      || { echo "$f: handle /release/* comes after the page's handle"; return 1; }
  done
  # provision.sh: the signatures, only when the release's SHA256SUMS.<wallet_name> (wallet-testnet on the testnet)
  # is the installed release/SHA256SUMS.
  rel="$(sed -n '/^if has explorer && \[ "\$skip_release" != 1 \] && \[ -f "\$release\/SHA256SUMS.\$wallet_name" \]; then$/,/^fi$/p' "$kit/provision.sh")"
  [ -n "$rel" ] || { echo "provision.sh does not install the browser wallet's signatures"; return 1; }
  # Run that block here, with stand-ins for its helpers: signatures arrive under their names, a stale one goes,
  # a SHA256SUMS.wallet that is not the installed sums stops it, and a bad name is refused.
  k="$work/wr"
  rm -rf "$k"
  mkdir -p "$k/rel" "$k/wallet/release"
  printf 'sums\n' > "$k/rel/SHA256SUMS.wallet-testnet"
  printf 'sums\n' > "$k/wallet/release/SHA256SUMS"
  printf 'sig a\n' > "$k/rel/SHA256SUMS.wallet-testnet.alice.sig"
  printf 'sig b\n' > "$k/rel/SHA256SUMS.wallet-testnet.bob.sig"
  printf 'sig main\n' > "$k/rel/SHA256SUMS.carol.sig"
  # Main's browser wallet sums are another network's: never installed on the testnet.
  printf 'sig m\n' > "$k/rel/SHA256SUMS.wallet.dave.sig"
  printf 'stale\n' > "$k/wallet/release/SHA256SUMS.old.sig"
  k="$k" bash -c '
    has() { return 0; }
    die() { echo "$*" >&2; exit 1; }
    web_dir() { echo "$k/wallet"; }
    skip_release=0 release="$k/rel" wallet_name=wallet-testnet
    '"$rel"'
  ' || { echo "the signature block failed on a good release"; return 1; }
  [ "$(find "$k/wallet/release" -type f -printf '%f\n' | LC_ALL=C sort)" = "$(printf 'SHA256SUMS\nSHA256SUMS.alice.sig\nSHA256SUMS.bob.sig')" ] \
    || { echo "the installed release/ holds: $(find "$k/wallet/release" -type f -printf '%f ')"; return 1; }
  cmp -s "$k/rel/SHA256SUMS.wallet-testnet.bob.sig" "$k/wallet/release/SHA256SUMS.bob.sig" || { echo "a signature changed on the way"; return 1; }
  printf 'other\n' > "$k/rel/SHA256SUMS.wallet-testnet"
  ! k="$k" bash -c '
    has() { return 0; }
    die() { echo "$*" >&2; exit 1; }
    web_dir() { echo "$k/wallet"; }
    skip_release=0 release="$k/rel" wallet_name=wallet-testnet
    '"$rel"'
  ' 2>/dev/null || { echo "signatures were installed for sums that are not the release's"; return 1; }
}
check "wallet. site: /release/* fresh, not the page; provision.sh installs the browser wallet's signatures beside its sums" wallet_release
network_settings() {
  local seed="$work/native/seed1/etc/lataris/lataris.toml" node="$work/native/explorer/etc/lataris/lataris.toml"
  python3 -I - "$seed" "$node" "$work/docker/seed1/etc/lataris/seed.toml" "$work/docker/faucet/etc/lataris/lataris.toml" \
    "$work/docker/pool/etc/lataris/lataris.toml" <<'PY'
import sys, tomllib
seed, node, dseed, dfaucet, dpool = (tomllib.load(open(p, "rb"))["devnet"] for p in sys.argv[1:])
for name, t in (("seed", seed), ("docker seed", dseed)):
    if t.get("maxconnections") != 200 or t.get("blockfilterindex") is not True or t.get("p2pbind") != "0.0.0.0":
        sys.exit("%s: %s" % (name, t))
    if t.get("nolisten"):
        sys.exit("a seed must listen")
for name, t in (("explorer node", node), ("docker faucet node", dfaucet), ("docker pool node", dpool)):
    if t.get("nolisten") is not True or t.get("blockfilterindex") is not True or "p2pbind" in t or "maxconnections" in t:
        sys.exit("%s: %s" % (name, t))
print("seeds: 200 connections and filters; service nodes: non-listening, filters")
PY
}
check "latarisd settings: seeds 200 connections with filters; explorer, faucet and pool nodes do not listen" network_settings
# shellcheck disable=SC2015 # A && B || fail, on purpose
wallet_credential() {
  local others u="$kit/systemd/lataris-explorer.service" c="$kit/systemd/../../../bins/ltr-explorer/src"
  grep -qx 'LoadCredential=node-rpc-wallet:/etc/lataris/rpc/explorer-wallet' "$u" || { echo "no wallet credential in the explorer unit"; return 1; }
  grep -qF 'LTR_EXPLORER_WALLET_NODE_COOKIE=/run/credentials/lataris-explorer.service/node-rpc-wallet' "$work/native/explorer/etc/lataris/explorer.env" \
    || { echo "the explorer's settings do not point at the credential"; return 1; }
  grep -qF 'LTR_EXPLORER_WALLET_NODE_COOKIE=/run/secrets/node-rpc-wallet' "$work/docker/explorer/etc/lataris/explorer.env" || { echo "docker env"; return 1; }
  grep -qF 'LTR_EXPLORER_WALLET_API=true' "$work/native/explorer/etc/lataris/explorer.env" || { echo "the wallet service is not switched on"; return 1; }
  # Only broadcast.rs may send: no other source of the explorer calls sendrawtransaction.
  others="$(grep -rl 'sendrawtransaction' "$c" | grep -v '/broadcast.rs$' || true)"
  [ -z "$others" ] || { echo "something besides broadcast.rs sends: $others"; return 1; }
  grep -q 'explorer-wallet:wallet' "$kit/provision.sh" && grep -q 'explorer-wallet:wallet' "$kit/docker-secrets.sh" || { echo "no explorer-wallet:wallet user"; return 1; }
}
check "the explorer's wallet service broadcasts with its own credential (role wallet), and only broadcast.rs sends" wallet_credential
docker_network_settings() {
  python3 -I - "$work/docker/seed1/compose.env" "$kit/roles.compose.yml" <<'PY'
import re, sys
text = open(sys.argv[2]).read()
seed = re.search(r"\n  seed:\n(.*?)\n  seed-metrics:", text, re.S).group(1)
if not re.search(r"ulimits:\s*\n\s*nofile:\s*\{\s*soft:\s*65536,\s*hard:\s*65536\s*\}", seed):
    sys.exit("the seed container has no nofile limits")
explorer = re.search(r"\n  explorer:\n(.*?)\n  # The DB-IP", text, re.S).group(1)
for want in ("region:/region:ro", "/run/secrets/node-rpc-wallet", "rpc/explorer-wallet"):
    if want not in explorer:
        sys.exit("the explorer container lacks " + want)
if "region-refresh:" not in text:
    sys.exit("no region-refresh service")
print("seed ulimits, explorer's wallet credential and region volume (read-only)")
PY
}
check "docker: seed nofile limits; explorer mounts the wallet credential and the region volume read-only" docker_network_settings
node_unit_limits() {
  grep -qx 'LimitNOFILE=65536' "$kit/systemd/lataris-node.service" || { echo "the node unit has no nofile limit"; return 1; }
}
check "the node unit sets LimitNOFILE for 200 connections" node_unit_limits
# Every service has a memory limit, and the node is the last the kernel ends when memory runs out.
unit_memory_limits() {
  local f n oom bad=0
  for f in "$kit"/systemd/lataris-*.service "$kit/systemd/caddy-lataris.conf"; do
    for n in MemoryHigh MemoryMax; do
      [ "$(grep -cE "^$n=[0-9]+[MG]$" "$f")" = 1 ] || { echo "$(basename "$f") has no $n"; bad=1; }
    done
    oom="$(sed -n 's/^OOMScoreAdjust=//p' "$f")"
    case "$f" in
      */lataris-node.service) [ "$oom" = -500 ] || { echo "the node's OOMScoreAdjust is '$oom'"; bad=1; } ;;
      */caddy-lataris.conf) ;;
      *) [ "${oom:--1}" -ge 0 ] || { echo "$(basename "$f"): OOMScoreAdjust '$oom' would outlive the node"; bad=1; } ;;
    esac
  done
  return "$bad"
}
check "every unit has memory limits, and the node is ended last" unit_memory_limits
check "provision.sh sets ptrace_scope and kptr_restrict" grep -q "kernel.yama.ptrace_scope = 1' 'kernel.kptr_restrict = 1'" "$kit/provision.sh"
# The region file's refresh: the kit's script against a local file instead of db-ip.com.
# shellcheck disable=SC2010,SC2143,SC2015 # a directory of known files; A && B || fail, on purpose
region_refresh() {
  local d="$work/region" m; m="$(date -u +%Y-%m)"
  mkdir -p "$d/src" "$d/out"
  python3 -I "$kit/staging/make-region-db.py" "$d/country.mmdb" || return 1
  gzip -c "$d/country.mmdb" > "$d/src/dbip-country-lite-$m.mmdb.gz"
  LTR_REGION_URL="file://$d/src" LTR_REGION_MIN_BYTES=100 sh "$kit/region/region-refresh.sh" --dir "$d/out" || { echo "the refresh failed"; return 1; }
  cmp -s "$d/country.mmdb" "$d/out/country.mmdb" || { echo "country.mmdb is not the downloaded file"; return 1; }
  [ "$(stat -c %a "$d/out/country.mmdb")" = 644 ] || { echo "country.mmdb is not 0644"; return 1; }
  # A download that is not a country file leaves the file already there alone.
  printf 'not a database, and long enough to pass for one by size, but it has no marker' | gzip -c > "$d/src/dbip-country-lite-$m.mmdb.gz"
  if LTR_REGION_URL="file://$d/src" LTR_REGION_MIN_BYTES=10 sh "$kit/region/region-refresh.sh" --dir "$d/out" 2>/dev/null; then
    echo "a file that is not a country file was accepted"; return 1
  fi
  cmp -s "$d/country.mmdb" "$d/out/country.mmdb" || { echo "a failed refresh replaced the file"; return 1; }
  # A country file that grows past the cap when unpacked (or a download past it) is refused the same way,
  # and unpacking stops at the cap.
  { cat "$d/country.mmdb"; head -c 3000000 /dev/zero; } | gzip -c > "$d/src/dbip-country-lite-$m.mmdb.gz"
  if LTR_REGION_URL="file://$d/src" LTR_REGION_MIN_BYTES=100 LTR_REGION_MAX_BYTES=1000000 \
       sh "$kit/region/region-refresh.sh" --dir "$d/out" 2>/dev/null; then
    echo "a file past LTR_REGION_MAX_BYTES once unpacked was accepted"; return 1
  fi
  head -c 2000000 /dev/urandom > "$d/src/dbip-country-lite-$m.mmdb.gz"
  if LTR_REGION_URL="file://$d/src" LTR_REGION_MIN_BYTES=100 LTR_REGION_MAX_BYTES=1000000 \
       sh "$kit/region/region-refresh.sh" --dir "$d/out" 2>/dev/null; then
    echo "a download past LTR_REGION_MAX_BYTES was accepted"; return 1
  fi
  grep -qF 'head -c' "$kit/region/region-refresh.sh" && grep -qF -- '--max-filesize' "$kit/region/region-refresh.sh" \
    || { echo "the download or the unpacking is not capped as it runs"; return 1; }
  cmp -s "$d/country.mmdb" "$d/out/country.mmdb" || { echo "a refused file replaced the one there"; return 1; }
  [ -z "$(ls -A "$d/out" | grep -v '^country.mmdb$')" ] || { echo "the refresh left temporary files"; return 1; }
}
check "region-refresh.sh: fetches, checks and renames the country file; a bad download keeps the old one" region_refresh
region_units() {
  local u="$kit/systemd/lataris-region-refresh.service"
  for want in 'User=lataris-region' 'ProtectSystem=strict' 'StateDirectory=lataris-region' 'StateDirectoryMode=0755' 'NoNewPrivileges=yes' 'CapabilityBoundingSet='; do
    grep -qx "$want" "$u" || { echo "$u lacks $want"; return 1; }
  done
  grep -qxF 'OnCalendar=*-*-05 03:30:00' "$kit/systemd/lataris-region-refresh.timer" || { echo "the timer is not monthly"; return 1; }
  grep -qx 'Persistent=true' "$kit/systemd/lataris-region-refresh.timer" || { echo "the timer is not persistent"; return 1; }
  grep -q 'lataris-region' "$kit/systemd/lataris.sysusers.conf" || { echo "no region user"; return 1; }
  # shellcheck disable=SC2016 # provision.sh's own text, "$" and all
  grep -qF 'systemctl enable --now lataris$sfx-region-refresh.timer' "$kit/provision.sh" || { echo "provision does not enable the timer"; return 1; }
}
check "the monthly region refresh: its own user, sandboxed unit, persistent timer, installed by provision.sh" region_units
# Incident notes and the heartbeat (the status machine).
check "incident notes: lataris-incident adds, updates, resolves and refuses what is not valid" python3 -I "$kit/status/incident_test.py"
heartbeat() {
  local d="$work/hb" url='https://monitor.example/ping/0123-secret'; mkdir -p "$d/bin"
  printf '%s\n' '#!/bin/sh' 'echo "$@" > "'"$d"'/argv"' 'cat > "'"$d"'/stdin"' > "$d/bin/curl"; chmod +x "$d/bin/curl"
  printf '%s\n' "$url" > "$d/url"; echo '{}' > "$d/status.json"
  PATH="$d/bin:$PATH" sh "$kit/status/heartbeat.sh" "$d/url" "$d/status.json" >/dev/null || { echo "a fresh status file sent no heartbeat"; return 1; }
  grep -qF "$url" "$d/stdin" || { echo "curl was not given the URL"; return 1; }
  ! grep -qF "$url" "$d/argv" || { echo "the URL is on curl's command line"; return 1; }
  grep -q -- '--proto =https' "$d/argv" || { echo "https is not enforced"; return 1; }
  rm -f "$d/argv" "$d/stdin"; touch -d '10 minutes ago' "$d/status.json"
  if PATH="$d/bin:$PATH" sh "$kit/status/heartbeat.sh" "$d/url" "$d/status.json" 2>/dev/null; then echo "a stale status file still sent a heartbeat"; return 1; fi
  [ ! -e "$d/argv" ] || { echo "curl ran for a stale file"; return 1; }
  : > "$d/url"; touch "$d/status.json"
  PATH="$d/bin:$PATH" sh "$kit/status/heartbeat.sh" "$d/url" "$d/status.json" >/dev/null || return 1
  [ ! -e "$d/argv" ] || { echo "curl ran without a URL"; return 1; }
  grep -qx 'LoadCredential=heartbeat-url:/etc/lataris/heartbeat.url' "$kit/systemd/lataris-status-heartbeat.service" || { echo "the unit does not load the URL as a credential"; return 1; }
}
check "heartbeat.sh: pings only while the status file is fresh, the URL never on a command line" heartbeat
dns_list() {
  for h in testnet-wallet.lataris.com explorer.lataris.com; do grep -qF "\`$h\`" "$kit/README.md" || { echo "README's DNS list lacks $h"; return 1; }; done
  grep -q 'WALLET_HOST' "$kit/README.md" || { echo "README does not name WALLET_HOST"; return 1; }
  grep -q '^## Run a listening node' "$kit/README.md" || { echo "README has no relay section"; return 1; }
  python3 -I - "$kit/relay/relay.toml" <<'PY'
import sys, tomllib
t = tomllib.load(open(sys.argv[1], "rb"))["devnet"]
if t.get("p2pbind") != "0.0.0.0" or t.get("blockfilterindex") is not True or "nolisten" in t:
    sys.exit("the relay preset does not listen: %s" % t)
PY
}
check "README: the wallet. DNS record, the relay preset (Run a listening node)" dns_list


# --- Both networks: main, the testnet, and the testnet on main's machines. ----------------------------------------------
sed -e 's/^INSTANCE=$/INSTANCE=testnet/' -e 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer+faucet+maker,pool/' "$work/site.env" > "$work/inst.env"
stand_in tlt1qexample "$kit/site.testnet.env" > "$work/shipped.env"
check "the shipped testnet settings render as they are (the instance, with stand-ins)" "$kit/render.sh" --env "$work/shipped.env" --out "$work/shipped"
sed 's/^TESTNET_ALONGSIDE=.*/TESTNET_ALONGSIDE=yes/' "$work/main-site.env" > "$work/along.env"
check "render (the testnet on main's machines)" "$kit/render.sh" --env "$work/inst.env" --out "$work/inst"
check "render (main with the testnet alongside)" "$kit/render.sh" --env "$work/along.env" --out "$work/along"
refused() { local name="$1" file="$2" expr="$3"; shift 3
  check "render refuses $name" bash -c "sed $expr '$file' > '$work/ref.env'; ! '$kit/render.sh' --env '$work/ref.env' --out '$work/x' $* 2>/dev/null"; }
refused "a faucet on main" "$work/main-site.env" "-e 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet,pool,website+status/' -e 's/^FAUCET_HOST=.*/FAUCET_HOST=faucet.lataris.com/'"
refused "a faucet host on main" "$work/main-site.env" "'s/^FAUCET_HOST=.*/FAUCET_HOST=faucet.lataris.com/'"
refused "the demo maker on main" "$work/main-site.env" "-e 's/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,pool,website+status+maker/' -e 's/^NETWORK=.*/NETWORK=main\\nMAKER_HOST=m.lataris.com/'"
refused "an instance on main" "$work/main-site.env" "'s/^TESTNET_ALONGSIDE=.*/INSTANCE=testnet/'"
refused "TESTNET_ALONGSIDE on the testnet" "$work/site.env" "'s/^INSTANCE=.*/TESTNET_ALONGSIDE=yes/'"
refused "an unknown INSTANCE" "$work/site.env" "'s/^INSTANCE=.*/INSTANCE=main/'"
refused "the testnet on main's machines with the Docker variant" "$work/inst.env" "'s/^NETWORK=.*/NETWORK=devnet/'" --target docker
refused "a website on a testnet instance" "$work/inst.env" "'s/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet+maker,pool,website/'"
refused "the maker without its Bitcoin Core pin" "$work/site.env" "'s/^MAKER_BITCOIND_SHA256=.*/MAKER_BITCOIND_SHA256=/'"
refused "a Bitcoin Core pin that is not a SHA-256" "$work/site.env" "'s/^MAKER_BITCOIND_SHA256=.*/MAKER_BITCOIND_SHA256=abc/'"
refused "one Sepolia operator" "$work/site.env" "-e 's/^MAKER_SWAPLOCK_ADDRESS=.*/MAKER_SWAPLOCK_ADDRESS=0x1111111111111111111111111111111111111111/' -e 's/^MAKER_SWAPLOCK_FROM_BLOCK=.*/MAKER_SWAPLOCK_FROM_BLOCK=5/' -e 's#^MAKER_ETH_RPC=.*#MAKER_ETH_RPC=https://a.example#'"
refused "the maker's Docker variant outside the rehearsal" "$work/site.env" "'s/^MACHINES=.*/MACHINES=seed1,seed2,seed3,explorer,faucet+maker,pool,website+status/'" --target docker

# The ports are the network's own (crates/ltr-primitives/src/network.rs), whichever kit file says them.
check "ports: render.sh's table is network.rs's (P2P and RPC of main, the testnet and regtest)" python3 -I - "$repo/crates/ltr-primitives/src/network.rs" \
  "$work/main-docker/seed1/compose.env" "$work/docker/seed1/compose.env" "$work/staging/website/compose.env" "$work/staging-main/website/compose.env" <<'PY'
import re, sys
src = open(sys.argv[1]).read()
def table(fn):
    body = re.search(r"fn %s\(self\).*?\n    }\n" % fn, src, re.S).group(0)
    return {n: int(p) for n, p in re.findall(r"Self::(\w+) => (\d+)", body)}
p2p, rpc = table("default_p2p_port"), table("default_rpc_port")
for path, net in zip(sys.argv[2:], ["Main", "Devnet", "Regtest", "Main"]):
    env = dict(l.strip().split("=", 1) for l in open(path) if "=" in l and not l.startswith("#"))
    assert int(env["P2P_PORT"]) == p2p[net] and int(env["RPC_PORT"]) == rpc[net], (path, net, env["P2P_PORT"], env["RPC_PORT"])
    assert env["NETWORK"] == {"Main": "main", "Devnet": "devnet", "Regtest": "regtest"}[net]
print("ok")
PY

check "main: nothing of the testnet or of the faucet and the maker on main's machines (units, users, scripts, Caddy, firewall), plain names, main's ports" bash -c "
  cd '$work/main-native' || exit 1
  ! grep -rIE '^[^#]*(devnet|testnet|faucet\\.lataris)' . | grep . &&
  ! ls */etc/systemd/system/ */usr/local/sbin/ | grep -E 'faucet|walletd|miner|maker|bitcoind' | grep . &&
  grep -q -- '--network=main ' seed1/etc/systemd/system/lataris-node.service &&
  grep -q '^explorer\\.lataris\\.com {' explorer/etc/caddy/Caddyfile && grep -q '^wallet\\.lataris\\.com {' explorer/etc/caddy/Caddyfile &&
  grep -q '^pool\\.lataris\\.com {' pool/etc/caddy/Caddyfile && grep -q '^status\\.lataris\\.com {' website/etc/caddy/Caddyfile &&
  grep -q '^seed1\\.lataris\\.com {' seed1/etc/caddy/Caddyfile &&
  ! grep -qE '^u lataris-(maker|bitcoind|faucet) ' seed1/etc/sysusers.d/lataris.conf &&
  grep -q 'tcp dport 47333 ' seed1/etc/nftables.conf && ! grep -q 'tcp dport 47433 ' seed1/etc/nftables.conf &&
  grep -q 'tcp dport 47350 ' pool/etc/nftables.conf &&
  ! test -e explorer/etc/lataris/faucet.env"
check "main: the Docker variant builds main's browser wallet and runs main's ports" bash -c "
  grep -qx 'WALLET_NETWORK=main' '$work/main-docker/explorer/compose.env' && grep -qx 'WALLET_NETWORK=testnet' '$work/docker/explorer/compose.env' &&
  grep -qx 'NETWORK=main' '$work/main-docker/seed1/compose.env' && grep -qx 'P2P_PORT=47333' '$work/main-docker/seed1/compose.env'"
check "the testnet: every host takes testnet- (the faucet is faucet.<domain> and also testnet-faucet.<domain>), the seeds keep main's names" bash -c "
  cd '$work/native' || exit 1
  grep -q '^testnet-explorer\\.lataris\\.com {' explorer/etc/caddy/Caddyfile && grep -q '^testnet-wallet\\.lataris\\.com {' explorer/etc/caddy/Caddyfile &&
  grep -q '^faucet\\.lataris\\.com, testnet-faucet\\.lataris\\.com {' faucet/etc/caddy/Caddyfile &&
  grep -q '^testnet-maker\\.lataris\\.com {' faucet/etc/caddy/Caddyfile && grep -q '^testnet-pool\\.lataris\\.com {' pool/etc/caddy/Caddyfile &&
  grep -q '^testnet-status\\.lataris\\.com {' website/etc/caddy/Caddyfile && grep -q '^seed1\\.lataris\\.com {' seed1/etc/caddy/Caddyfile &&
  grep -q -- '--network=devnet ' seed1/etc/systemd/system/lataris-node.service && grep -q 'tcp dport 47433 ' seed1/etc/nftables.conf"

# The testnet beside main on the same machines: names of its own everywhere, main's untouched, main's firewall and
# Caddy and Prometheus made for it.
check "an instance: no plain name left in any file (units, users, directories, scripts, settings)" python3 -I - "$work/inst" <<'PY'
import os, re, sys
plain = re.compile(r"(/etc/lataris(?!-testnet)\b|/var/lib/lataris(?!-testnet)|/var/backups/lataris(?!-testnet)|/srv/lataris(?!-testnet)\b"
                   r"|\blataris-(node|explorer|walletd|faucet|miner|pool|snapshot|region|maker|bitcoind|restore|backup-secrets|take-faucet-words)\b"
                   r"|^(User|Group|StateDirectory)=lataris$|^u lataris )", re.M)
bad = []
for root, _, files in os.walk(sys.argv[1]):
    for f in files:
        t = open(os.path.join(root, f), errors="replace").read()
        for m in plain.finditer(t):
            bad.append("%s: %s" % (os.path.join(root, f)[len(sys.argv[1]):], m.group(0)))
assert not bad, "\n".join(bad[:10])
print("ok")
PY
check "an instance: no name given twice in any file (a value rewritten before it went into a template)" bash -c "
  ! grep -rn 'lataris-testnet-testnet' '$work/inst'"
# provision.sh reads machine.env by its own pattern: a key it cannot read is a setting it never sees.
check "provision.sh reads every key render.sh writes to machine.env (digits in a key included)" python3 -I - "$kit/provision.sh" "$work/inst" "$work/along" <<'PY'
import glob, re, sys
m = re.search(r'^  \[\[ "\$line" =~ (\S+) \]\] && M\[', open(sys.argv[1]).read(), re.M)
assert m, "the pattern that reads machine.env was not found in provision.sh"
pat = re.compile(m.group(1))
files = [f for d in sys.argv[2:] for f in glob.glob(d + "/*/machine.env")]
assert files, "no machine.env was rendered"
bad = ["%s: %s" % (f, l) for f in files for l in open(f).read().splitlines() if l and not pat.match(l)]
assert not bad, "\n".join(bad[:10])
assert any(l.startswith("MAKER_BITCOIND_SHA256=") for f in files for l in open(f)), "no maker machine among them"
print("ok")
PY
check "an instance: its units and users never meet main's (the same machine, two networks)" python3 -I - "$work/inst" "$work/along" <<'PY'
import os, re, sys
inst, main = sys.argv[1:]
def units(d): return {f for f in os.listdir(d + "/etc/systemd/system")}
def users(d):
    out = set()
    for f in os.listdir(d + "/etc/sysusers.d"):
        out |= {l.split()[1] for l in open(d + "/etc/sysusers.d/" + f) if l.startswith("u ")}
    return out
# The status page's units are main's alone and not installed for an instance (provision.sh), so only the rest counts.
shared = {u for u in units(inst + "/seed1") & units(main + "/seed1") if not u.startswith("lataris-status")}
assert not shared, shared
assert not users(inst + "/seed1") & users(main + "/seed1"), users(inst + "/seed1") & users(main + "/seed1")
assert "lataris-testnet-node.service" in units(inst + "/seed1") and "lataris-node.service" in units(main + "/seed1")
print("ok")
PY
check "an instance: Caddy gets its sites by conf.d (no global block, no seed names, no metrics site), main imports them" bash -c "
  f='$work/inst/explorer/etc/caddy/conf.d/lataris-testnet.caddy'
  grep -q '^testnet-explorer\\.lataris\\.com {' \"\$f\" && ! grep -q 'admin ' \"\$f\" && ! grep -q ':9443' \"\$f\" && ! grep -q '^seed' '$work/inst/seed1/etc/caddy/conf.d/lataris-testnet.caddy' &&
  test ! -e '$work/inst/explorer/etc/caddy/Caddyfile' && test ! -e '$work/inst/explorer/etc/nftables.conf' &&
  grep -qx 'import /etc/caddy/conf.d/\\*.caddy' '$work/along/explorer/etc/caddy/Caddyfile'"
check "caddy validate: main with the testnet instance's sites in conf.d" bash -c "
  d='$work/confd'; rm -rf \"\$d\"; mkdir -p \"\$d/conf.d\"; chmod -R a+rX \"\$d\"
  echo '# placeholder' > \"\$d/conf.d/00-lataris.caddy\"; cp '$work/inst/explorer/etc/caddy/conf.d/lataris-testnet.caddy' \"\$d/conf.d/\"
  chmod -R a+rX \"\$d\"
  docker run --rm -e 'LTR_METRICS_HASH=$hash' -v '$work/along/explorer/etc/caddy/Caddyfile:/etc/caddy/Caddyfile:ro' -v \"\$d/conf.d:/etc/caddy/conf.d:ro\" \
    '$caddy_img' caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile"
check "caddy validate: main's Caddyfile with an empty conf.d (only the placeholder provision.sh writes)" bash -c "
  d='$work/confd0'; rm -rf \"\$d\"; mkdir -p \"\$d/conf.d\"; echo '# placeholder' > \"\$d/conf.d/00-lataris.caddy\"; chmod -R a+rX \"\$d\"
  docker run --rm -e 'LTR_METRICS_HASH=$hash' -v '$work/along/seed1/etc/caddy/Caddyfile:/etc/caddy/Caddyfile:ro' -v \"\$d/conf.d:/etc/caddy/conf.d:ro\" \
    '$caddy_img' caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile"
for f in "$work"/along/*/etc/nftables.conf; do check "nft -c along/${f#"$work"/along/}" unshare -rn nft -c -f "$f"; done
check "alongside: main's firewall opens the testnet's P2P (47433) and pool (47450) ports, its metrics are served and scraped" bash -c "
  grep -q 'tcp dport 47333 ' '$work/along/seed1/etc/nftables.conf' && grep -q 'tcp dport 47433 ' '$work/along/seed1/etc/nftables.conf' &&
  grep -q 'tcp dport 47450 ' '$work/along/pool/etc/nftables.conf' &&
  grep -q 'handle /latarisd-testnet' '$work/along/seed1/etc/caddy/Caddyfile' && grep -q 'job_name: latarisd-testnet' '$work/along/website/etc/prometheus/prometheus.yml' &&
  ! grep -q 'tcp dport 47433 ' '$work/main-native/seed1/etc/nftables.conf'"
check "the instance's node listens on the testnet's ports beside main's (no port shared)" python3 -I - "$work/inst/seed1/etc/lataris/lataris.toml" "$work/along/seed1/etc/lataris/lataris.toml" <<'PY'
import re, sys
a, b = (open(p).read() for p in sys.argv[1:])
assert "[devnet]" in a and "[main]" in b and "metricsport = 47436" in a and "metricsport = 47336" in b, (a[:300], b[:300])
print("ok")
PY
# One server to start (README, "One server to start"): every role of main on one machine, the testnet beside it
# with its faucet, maker and pool, no miner, and no metrics site (Prometheus reads this machine's nodes on loopback).
sed -e 's/^MACHINES=.*/MACHINES=seed1+explorer+pool+website+status/' -e 's/^MONITOR_SOURCES=.*/MONITOR_SOURCES=/' \
    -e 's/^ALERT_MIN_PEERS=.*/ALERT_MIN_PEERS=1/' "$work/along.env" > "$work/one-main.env"
sed -e 's/^MACHINES=.*/MACHINES=seed1+explorer+faucet+maker+pool/' -e 's/^MINER_THREADS=.*/MINER_THREADS=0/' "$work/inst.env" > "$work/one-testnet.env"
check "render (one server: main)" "$kit/render.sh" --env "$work/one-main.env" --out "$work/one-main"
check "render (one server: the testnet beside main)" "$kit/render.sh" --env "$work/one-testnet.env" --out "$work/one-testnet"
check "one server: one machine per network with every role, both networks' public ports, both nodes scraped, no miner" bash -c "
  [ \"\$(ls '$work/one-main')\" = seed1 ] && [ \"\$(ls '$work/one-testnet')\" = seed1 ] &&
  [ \"\$(tr '\n' ' ' < '$work/one-main/seed1/roles')\" = 'seed1 explorer pool website status ' ] &&
  [ \"\$(tr '\n' ' ' < '$work/one-testnet/seed1/roles')\" = 'seed1 explorer faucet maker pool ' ] &&
  for p in 47333 47433 47350 47450; do grep -q \"tcp dport \$p \" '$work/one-main/seed1/etc/nftables.conf' || exit 1; done &&
  grep -q 'job_name: latarisd-local' '$work/one-main/seed1/etc/prometheus/prometheus.yml' &&
  grep -q 'job_name: latarisd-testnet-local' '$work/one-main/seed1/etc/prometheus/prometheus.yml' &&
  ! grep -q ':9443' '$work/one-main/seed1/etc/caddy/Caddyfile' &&
  grep -qx 'MINER_THREADS=0' '$work/one-testnet/seed1/machine.env'"
check "nft -c one-main/seed1" unshare -rn nft -c -f "$work/one-main/seed1/etc/nftables.conf"
check "caddy validate: one server (main's sites with the testnet's in conf.d)" bash -c "
  d='$work/confd1'; rm -rf \"\$d\"; mkdir -p \"\$d/conf.d\"; echo '# placeholder' > \"\$d/conf.d/00-lataris.caddy\"
  cp '$work/one-testnet/seed1/etc/caddy/conf.d/lataris-testnet.caddy' \"\$d/conf.d/\"; chmod -R a+rX \"\$d\"
  docker run --rm -e 'LTR_METRICS_HASH=$hash' -v '$work/one-main/seed1/etc/caddy/Caddyfile:/etc/caddy/Caddyfile:ro' -v \"\$d/conf.d:/etc/caddy/conf.d:ro\" \
    '$caddy_img' caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile"
cp "$kit/templates/prometheus/lataris.rules.test.yml" "$work/one-main/seed1/etc/prometheus/rules/"
check "promtool check config (one server)" docker run --rm --entrypoint promtool -v "$work/one-main/seed1/etc/prometheus:/etc/prometheus:ro" \
  "$prometheus_img" check config /etc/prometheus/prometheus.yml
check "fixed-seeds.sh lists an address once when several seed names share it (one server)" bash -c "
  printf 'SEED1_HOST=localhost\nSEED2_HOST=localhost\nSEED3_HOST=localhost\n' > '$work/seeds.env'
  out=\"\$('$kit/fixed-seeds.sh' --network main --env '$work/seeds.env')\" || exit 1
  [ \"\$(grep -c '\"127.0.0.1:47333\"' <<< \"\$out\")\" = 1 ] && grep -q 'listed above' <<< \"\$out\""

# --- A reverse proxy in front of the web sites (README, "Behind a reverse proxy (optional)"). --------------------------
# Unset, as shipped: no trust in Caddy, no X-Forwarded-For line, no proxy set or rule in the firewall. Set (the one
# server, both files alike): the Caddyfile with the testnet's sites validates, Caddy trusts exactly the ranges and reads
# the header from the right, every reverse_proxy to the explorer, the faucet and the maker hands on {client_ip} as the one
# X-Forwarded-For, and the firewall accepts the ranges on 80 and 443 only, before the per-source limit; bad values refused.
edge_unset() {
  local f
  for f in "$work"/native/*/etc/caddy/Caddyfile "$work"/main-native/*/etc/caddy/Caddyfile "$work"/one-main/*/etc/caddy/Caddyfile \
           "$work"/one-testnet/*/etc/caddy/conf.d/*.caddy "$work"/inst/*/etc/caddy/conf.d/*.caddy "$work"/docker/*/etc/caddy/Caddyfile; do
    ! grep -nE 'trusted_proxies|client_ip_headers|client_ip|EDGE_PROXY' "$f" || { echo "$f: proxy trust without EDGE_PROXY_SOURCES"; return 1; }
    grep -qF "# Caddy is the edge: it trusts no proxy in front of it" "$f" || [[ "$f" == *.caddy ]] || { echo "$f: the header lost its note"; return 1; }
  done
  for f in "$work"/native/*/etc/nftables.conf "$work"/main-native/*/etc/nftables.conf "$work"/one-main/*/etc/nftables.conf; do
    ! grep -nE 'edge[46]' "$f" || { echo "$f: a proxy set without EDGE_PROXY_SOURCES"; return 1; }
  done
}
check "reverse proxy unset: no trust in Caddy, no X-Forwarded-For line, the firewall's limits for every source" edge_unset
mkdir -p "$work/edge" "$work/edge-mismatch"
edge_lines='EDGE_PROXY_SOURCES=198.51.100.0/24,203.0.113.0/25,2001:db8::/32\nEDGE_PROXY_CLIENT_HEADER=True-Client-IP\n'
{ cat "$work/one-main.env"; printf '%b' "$edge_lines"; } > "$work/edge/site.env"
{ cat "$work/one-testnet.env"; printf '%b' "$edge_lines"; } > "$work/edge/site.testnet.env"
check "render (one server behind a reverse proxy: main)" "$kit/render.sh" --env "$work/edge/site.env" --out "$work/edge/main"
check "render (one server behind a reverse proxy: the testnet)" "$kit/render.sh" --env "$work/edge/site.testnet.env" --out "$work/edge/testnet"
edge_set() {
  local cf="$work/edge/main/seed1/etc/caddy/Caddyfile" tn="$work/edge/testnet/seed1/etc/caddy/conf.d/lataris-testnet.caddy"
  local nf="$work/edge/main/seed1/etc/nftables.conf"
  if ! { [ "$(grep -c 'trusted_proxies static' "$cf")" = 1 ] &&
          grep -qx "$(printf '\t\ttrusted_proxies static 198.51.100.0/24 203.0.113.0/25 2001:db8::/32')" "$cf" &&
          grep -qx "$(printf '\t\tclient_ip_headers True-Client-IP')" "$cf" && grep -qx "$(printf '\t\ttrusted_proxies_strict')" "$cf"; }; then
    echo "Caddy does not trust exactly the ranges, by True-Client-IP, read from the right"; return 1
  fi
  ! grep -q 'trusted_proxies' "$tn" || { echo "the testnet's sites carry global options"; return 1; }
  # Every reverse_proxy to a service that counts visitors (main: the explorer's and the web wallet's four; the testnet:
  # those, the faucet's and the maker's) sets the one X-Forwarded-For; the others (pool page, metrics) do not need it.
  python3 -I - "$cf" 47335 4 "$tn" 47435,47437,47455 6 <<'PY' || return 1
import re, sys
args = sys.argv[1:]
for path, ports, want in zip(args[0::3], args[1::3], args[2::3]):
    text = open(path).read()
    blocks = re.findall(r"reverse_proxy 127\.0\.0\.1:(\d+) \{\n(.*?)\n\t*\}", text, re.S)
    counted = [b for p, b in blocks if p in ports.split(",")]
    if len(counted) != int(want):
        sys.exit("%s: %d reverse_proxy blocks to the visitor-counting services, not %s" % (path, len(counted), want))
    for body in counted:
        if body.splitlines()[0].strip() != "header_up X-Forwarded-For {client_ip}":
            sys.exit("%s: a reverse_proxy to a visitor-counting service without the one X-Forwarded-For" % path)
    if text.count("header_up X-Forwarded-For {client_ip}") != int(want):
        sys.exit("%s: X-Forwarded-For set elsewhere too" % path)
print("ok")
PY
  if ! { grep -q 'elements = { 198.51.100.0/24, 203.0.113.0/25 }' "$nf" && grep -q 'elements = { 2001:db8::/32 }' "$nf"; }; then
    echo "the ranges are not in the firewall's sets"; return 1
  fi
  # The proxy's accepts come before the per-source limit, cover 80 and 443 (TCP) and 443 (UDP) only, and are the only rules
  # that name its sets.
  python3 -I - "$nf" <<'PY' || return 1
import sys
lines = [l.strip() for l in open(sys.argv[1])]
want = ["ip saddr @edge4 tcp dport { 80, 443 } ct state new accept", "ip6 saddr @edge6 tcp dport { 80, 443 } ct state new accept",
        "ip saddr @edge4 udp dport 443 ct state new accept", "ip6 saddr @edge6 udp dport 443 ct state new accept"]
uses = [l for l in lines if "@edge" in l]
if uses != want:
    sys.exit("the proxy's rules are not exactly the four on 80/443: %r" % uses)
limit = lines.index("tcp dport { 80, 443 } ct state new jump limit_web")
if max(lines.index(w) for w in want) > limit or "udp dport 443 ct state new jump limit_web" not in lines:
    sys.exit("the proxy's accepts do not come before the per-source limit, or the limit is gone")
print("ok")
PY
  firewall_rules "$nf" no
}
check "reverse proxy set: Caddy trusts exactly the ranges, each visitor-counting service gets {client_ip}, the firewall exempts the ranges on 80/443 only" \
  edge_set
check "nft -c edge/main/seed1 (reverse proxy set)" unshare -rn nft -c -f "$work/edge/main/seed1/etc/nftables.conf"
check "render and nft -c: a reverse proxy with IPv4 ranges only" bash -c "
  { cat '$work/one-main.env'; echo EDGE_PROXY_SOURCES=198.51.100.0/24; } > '$work/edge4.env'
  '$kit/render.sh' --env '$work/edge4.env' --out '$work/edge4' >/dev/null && grep -qx \"\$(printf '\t\tclient_ip_headers X-Forwarded-For')\" '$work/edge4/seed1/etc/caddy/Caddyfile' &&
  unshare -rn nft -c -f '$work/edge4/seed1/etc/nftables.conf'"
check "caddy validate: one server behind a reverse proxy (main's sites with the testnet's in conf.d)" bash -c "
  d='$work/confd-edge'; rm -rf \"\$d\"; mkdir -p \"\$d/conf.d\"
  cp '$work/edge/testnet/seed1/etc/caddy/conf.d/lataris-testnet.caddy' \"\$d/conf.d/\"; chmod -R a+rX \"\$d\"
  docker run --rm -e 'LTR_METRICS_HASH=$hash' -v '$work/edge/main/seed1/etc/caddy/Caddyfile:/etc/caddy/Caddyfile:ro' -v \"\$d/conf.d:/etc/caddy/conf.d:ro\" \
    '$caddy_img' caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile"
# edge_refused NAME EXTRA [ARGS…]: render.sh refuses the one-server main file with the lines EXTRA added, naming the setting.
edge_refused() { local name="$1" extra="$2"; shift 2
  check "render refuses $name" bash -c "{ cat '$work/one-main.env'; printf '%b' '$extra'; } > '$work/ref-edge.env'
    ! '$kit/render.sh' --env '$work/ref-edge.env' --out '$work/x' $* 2> '$work/ref-edge.err' && grep -q EDGE_PROXY '$work/ref-edge.err'"; }
edge_refused "a proxy header without ranges" 'EDGE_PROXY_CLIENT_HEADER=True-Client-IP\n'
edge_refused "the whole IPv4 internet as the proxy" 'EDGE_PROXY_SOURCES=0.0.0.0/0\n'
edge_refused "the whole IPv6 internet as the proxy" 'EDGE_PROXY_SOURCES=198.51.100.0/24,::/0\n'
edge_refused "a proxy range with host bits" 'EDGE_PROXY_SOURCES=198.51.100.1/24\n'
edge_refused "an IPv6 proxy range with host bits" 'EDGE_PROXY_SOURCES=2001:db8::1/32\n'
edge_refused "a proxy range that is no network" 'EDGE_PROXY_SOURCES=198.51.100.0/24,proxy.example\n'
edge_refused "an IPv4 octet over 255" 'EDGE_PROXY_SOURCES=198.51.300.0/24\n'
edge_refused "an IPv6 range with two ::" 'EDGE_PROXY_SOURCES=2001::db8::/32\n'
edge_refused "a length past the address" 'EDGE_PROXY_SOURCES=198.51.100.0/33\n'
edge_refused "a proxy header that is no header name" 'EDGE_PROXY_SOURCES=198.51.100.0/24\nEDGE_PROXY_CLIENT_HEADER=X Real IP\n'
check "render refuses a reverse proxy in the Docker variant" bash -c "{ cat '$work/site-docker.env'; echo EDGE_PROXY_SOURCES=198.51.100.0/24; } > '$work/ref-edge.env'
  ! '$kit/render.sh' --env '$work/ref-edge.env' --out '$work/x' --target docker 2> '$work/ref-edge.err' && grep -q 'Docker variant does not support' '$work/ref-edge.err'"
check "render refuses one server whose two files disagree on the reverse proxy (either file)" bash -c "
  cp '$work/edge/site.env' '$work/edge-mismatch/site.env'; cp '$work/one-testnet.env' '$work/edge-mismatch/site.testnet.env'
  ! '$kit/render.sh' --env '$work/edge-mismatch/site.env' --out '$work/x' 2>/dev/null &&
  ! '$kit/render.sh' --env '$work/edge-mismatch/site.testnet.env' --out '$work/x' 2>/dev/null &&
  cp '$work/edge/site.testnet.env' '$work/edge-mismatch/site.testnet.env' && sed -i 's/^EDGE_PROXY_CLIENT_HEADER=.*/EDGE_PROXY_CLIENT_HEADER=X-Forwarded-For/' '$work/edge-mismatch/site.testnet.env' &&
  ! '$kit/render.sh' --env '$work/edge-mismatch/site.env' --out '$work/x' 2>/dev/null"
# systemd-sysusers refuses the whole file for one bad line (a ':' in a description, for one), and provision.sh creates
# every service's user with it: each rendered file must load.
check "every rendered sysusers file loads with systemd-sysusers" bash -c "
  for f in '$work'/*/*/etc/sysusers.d/*.conf; do
    r=\"\$(mktemp -d)\"; mkdir -p \"\$r/etc\"
    systemd-sysusers --root=\"\$r\" \"\$f\" || { echo \"\$f\"; exit 1; }
    rm -rf \"\$r\"
  done"
check "the units of every rendered deployment verify (main, the testnet, the instance, one server)" bash -c "
  for d in '$work'/main-native/seed1 '$work'/main-native/explorer '$work'/main-native/pool '$work'/native/faucet '$work'/inst/seed1 '$work'/inst/explorer '$work'/inst/pool '$work'/one-main/seed1 '$work'/one-testnet/seed1; do
    r=\"$work/vroot-\${d##*/}-\$(basename \$(dirname \$d))\"; rm -rf \"\$r\"; mkdir -p \"\$r/usr/local/bin\" \"\$r/usr/local/sbin\" \"\$r/usr/bin\" \"\$r/etc/systemd/system\"
    for b in latarisd ltr-walletd ltr-explorer ltr-faucet ltr-pool ltr-miner ltr-maker bitcoind; do printf '#!/bin/sh\n' > \"\$r/usr/local/bin/\$b\"; done
    for f in \"\$d\"/usr/local/sbin/*; do cp \"\$f\" \"\$r/usr/local/sbin/\"; done
    cp \"\$d\"/etc/systemd/system/* \"\$r/etc/systemd/system/\"; cp /usr/bin/python3 \"\$r/usr/bin/\" 2>/dev/null
    printf '#!/bin/sh\n' > \"\$r/usr/local/sbin/lataris-status-heartbeat\"; chmod +x \"\$r\"/usr/local/bin/* \"\$r\"/usr/local/sbin/*
    ( cd \"\$r/etc/systemd/system\" && systemd-analyze verify --root=\"\$r\" --man=no *.service *.timer ) || { echo \"\$d\"; exit 1; }
  done"
check "the demo maker: its unit and Bitcoin Core's are sandboxed like the others, the maker cannot start without both nodes" bash -c "
  for u in lataris-maker lataris-bitcoind; do
    f='$kit/systemd/'\$u.service
    for k in NoNewPrivileges=yes ProtectSystem=strict ProtectHome=yes PrivateTmp=yes CapabilityBoundingSet= MemoryDenyWriteExecute=yes RestrictAddressFamilies='AF_INET AF_INET6 AF_UNIX' UMask=0077 StateDirectoryMode=0700; do
      grep -qx \"\$k\" \"\$f\" || { echo \"\$u lacks \$k\"; exit 1; }
    done
  done
  grep -qx 'Requires=lataris-node.service lataris-bitcoind.service' '$kit/systemd/lataris-maker.service' &&
  grep -qx 'LoadCredential=passphrase:/etc/lataris/maker-passphrase' '$kit/systemd/lataris-maker.service' &&
  ! grep -q 'maker-passphrase' '$work/native/faucet/etc/lataris/maker.toml'"
check "the demo maker's settings: demo = true on the testnet's chains, Bitcoin signet, the node's RPC user maker" bash -c "
  f='$work/native/faucet/etc/lataris/maker.toml'
  grep -qx 'demo = true' \"\$f\" && grep -qx 'network = \"devnet\"' \"\$f\" && grep -q 'listen = \"127.0.0.1:47455\"' \"\$f\" && grep -q ':38332/wallet/maker' \"\$f\" &&
  grep -q 'url = \"http://127.0.0.1:47432\"' \"\$f\" && ! grep -q '^\\[ethereum\\]' \"\$f\" &&
  grep -q 'maker:wallet' '$kit/provision.sh' && grep -q 'rpc-credentials.sh' '$kit/provision.sh'"
# With SwapLock deployed (stand-ins for its address, block and operators), the Ethereum side is Sepolia's.
sed -e 's/^MAKER_SWAPLOCK_ADDRESS=.*/MAKER_SWAPLOCK_ADDRESS=0x1111111111111111111111111111111111111111/' -e 's/^MAKER_SWAPLOCK_FROM_BLOCK=.*/MAKER_SWAPLOCK_FROM_BLOCK=7000000/' \
    "$work/site.env" > "$work/eth.env"
check "the demo maker with SwapLock deployed: Sepolia, three operators, the pinned code hash, Circle's USDC" bash -c "
  '$kit/render.sh' --env '$work/eth.env' --out '$work/eth' faucet >/dev/null &&
  f='$work/eth/faucet/etc/lataris/maker.toml'
  grep -q '^chain_id = 11155111' \"\$f\" && grep -q '^from_block = 7000000' \"\$f\" && grep -q 'usdc = \"0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238\"' \"\$f\" &&
  [ \"\$(grep '^rpc = ' \"\$f\" | grep -o 'https://' | wc -l)\" -ge 2 ] && grep -q '^\\[evm_pair.sell_ltr_for_usdc\\]' \"\$f\""
check "the maker's SwapLock code hash in site.testnet.env is the release's pin (crates/ltr-swap/src/eth/release.rs)" python3 -I - \
  "$repo/crates/ltr-swap/src/eth/release.rs" "$kit/site.testnet.env" <<'PY'
import re, sys
rs = open(sys.argv[1]).read()
block = re.search(r"SEPOLIA_CODE_HASH: \[u8; 32\] = \[(.*?)\];", rs, re.S).group(1)
pin = "0x" + "".join("%02x" % int(x, 16) for x in re.findall(r"0x[0-9a-fA-F]{2}", block))
env = dict(l.strip().split("=", 1) for l in open(sys.argv[2]) if "=" in l and not l.startswith("#"))
assert env["MAKER_SWAPLOCK_CODE_HASH"] == pin, (env["MAKER_SWAPLOCK_CODE_HASH"], pin)
print("ok")
PY
check "provision.sh: the Bitcoin Core download is checked against the pinned SHA-256 before unpacking; the maker's words are shown once and shredded" bash -c "
  grep -q 'sha256sum -c --status' '$kit/provision.sh' && grep -q 'ltr-maker init --config \"\$mk_cfg\" --words-file' '$kit/provision.sh' &&
  grep -q 'ltr-maker.*--words-file' '$repo/bins/ltr-maker/src/main.rs' &&
  grep -q 'lataris\$sfx-take-faucet-words /root/lataris\$sfx-maker-recovery.json' '$kit/provision.sh' &&
  grep -q 'maker\\*)' '$kit/take-faucet-words.sh'"
check "provision.sh: an instance leaves the machine's setup (packages, firewall, SSH, Caddy's own file, node exporter) to main, and needs main's firewall to open its ports" bash -c "
  grep -q '^base_setup()' '$kit/provision.sh' && grep -q 'main.s firewall does not open the testnet' '$kit/provision.sh' &&
  grep -q 'systemctl reload caddy.service' '$kit/provision.sh' && grep -q 'provision main first' '$kit/provision.sh'"
check "staging: main's rehearsal has its own project, subnet, output and image tag (it never meets the regtest one's volumes)" bash -c "
  a=\$(sed -n 's/^DOCKER_PROJECT=//p' '$kit/staging/site.env'); b=\$(sed -n 's/^DOCKER_PROJECT=//p' '$kit/staging/site.main.env')
  [ -n \"\$a\" ] && [ -n \"\$b\" ] && [ \"\$a\" != \"\$b\" ] &&
  [ \"\$(sed -n 's/^DOCKER_SUBNET=//p' '$kit/staging/site.env')\" != \"\$(sed -n 's/^DOCKER_SUBNET=//p' '$kit/staging/site.main.env')\" ] &&
  grep -q 'out-main' '$kit/staging/staging.sh' && grep -q 'local-main' '$kit/staging/staging.sh' &&
  grep -qx 'noseeds = true' '$work/staging-main/website/etc/lataris/seed.toml' && grep -qx 'noseeds = true' '$work/staging-main/website/etc/lataris/lataris.toml' &&
  grep -qx 'NETWORK=main' '$work/staging-main/website/compose.env' && ! grep -q faucet '$work/staging-main/website/compose.env'"
check "staging: the regtest rehearsal runs the demo maker (profile maker), main's does not" bash -c "
  grep -qx 'COMPOSE_PROFILES=.*maker.*' '$work/staging/website/compose.env' && ! grep -q 'maker' '$work/staging-main/website/compose.env' &&
  grep -q 'maker.lataris.test {' '$work/staging/website/etc/caddy/Caddyfile' && ! grep -q 'maker' '$work/staging-main/website/etc/caddy/Caddyfile'"
check "staging_smoke.sh: both networks (--network main) and the maker's quote" bash -c "
  grep -q -- '--network' '$repo/scripts/staging_smoke.sh' && grep -q 'main-sites' '$repo/scripts/staging_smoke.sh' && grep -q 'step=maker' '$repo/scripts/staging_smoke.sh' &&
  grep -q '/v1/quote' '$repo/scripts/staging_smoke.sh' && grep -q 'contrib/genesis/main-result.json' '$repo/scripts/staging_smoke.sh'"
check "main's genesis hash in the smoke test (the ceremony's result file) is the one the node pins (crates/ltr-consensus/src/params.rs)" \
  python3 -I -c '
import json, re, sys
h = json.load(open(sys.argv[1]))["hash"]
m = re.search(r"Network::Main,\s*\"([0-9a-f]{64})\"", open(sys.argv[2]).read())
sys.exit(0 if m and m.group(1) == h else "main-result.json and params.rs pin different hashes")' \
  "$repo/contrib/genesis/main-result.json" "$repo/crates/ltr-consensus/src/params.rs"
check "the Dockerfile builds main's wallet core by WALLET_NETWORK and carries ltr-maker; no staging-only override exists in a release" bash -c "
  grep -q 'ARG WALLET_NETWORK' '$kit/Dockerfile' && grep -q -- '-p ltr-maker' '$kit/Dockerfile' &&
  ! grep -rqE 'staging|rehears' '$repo/crates/ltr-consensus/src' '$repo/crates/ltr-primitives/src' '$repo/bins/latarisd/src'"
readme_hosts() {
  python3 -I - "$kit/README.md" "$kit/site.env" "$kit/site.testnet.env" <<'PY'
import re, sys
readme = open(sys.argv[1]).read()
keys = ("DOMAIN", "WEBSITE_HOST", "WWW_HOST", "EXPLORER_HOST", "FAUCET_HOST", "FAUCET_ALIAS_HOST", "STATUS_HOST", "POOL_HOST",
        "SEED1_HOST", "SEED2_HOST", "SEED3_HOST", "MAKER_HOST")
for path in sys.argv[2:]:
    for line in open(path):
        k, _, v = line.strip().partition("=")
        if k in keys and v and "`%s`" % v not in readme:
            sys.exit("README's DNS list lacks %s (%s)" % (v, path))
PY
}
check "README: every host name of both settings files is in the DNS list" readme_hosts
check "the docs have the owner's runbook, and LAUNCH.md points to it" bash -c "
  grep -q '^## The owner.s runbook' '$kit/README.md' && grep -q 'contrib/deploy/README.md' '$repo/docs/LAUNCH.md' && grep -qi 'runbook' '$repo/docs/LAUNCH.md'"

check "shellcheck" docker run --rm -v "$repo:/mnt:ro" -w /mnt "$shellcheck_img" -x \
  contrib/deploy/render.sh contrib/deploy/provision.sh contrib/deploy/check.sh contrib/deploy/backup/snapshot.sh \
  contrib/deploy/backup/secrets.sh contrib/deploy/backup/restore.sh contrib/deploy/staging/staging.sh \
  contrib/deploy/faucet-init.sh contrib/deploy/miner.sh contrib/deploy/rpc-init.sh contrib/deploy/rpc-credentials.sh contrib/deploy/docker-secrets.sh \
  contrib/deploy/ssh-guard.sh contrib/deploy/take-faucet-words.sh scripts/staging_smoke.sh \
  contrib/deploy/region/region-refresh.sh contrib/deploy/status/heartbeat.sh contrib/deploy/fixed-seeds.sh contrib/deploy/staging/seed-memory.sh
check "status probe tests" python3 -I "$repo/scripts/status_probe_test.py"

echo
if [ "$failures" -eq 0 ]; then echo "check.sh: all passed"; else echo "check.sh: $failures failed"; fi
[ "$failures" -eq 0 ]
