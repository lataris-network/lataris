#!/usr/bin/env bash
# The staging rehearsal's smoke test (contrib/deploy/README.md, "Staging"). Run it against a rehearsal started
# with `contrib/deploy/staging/staging.sh up`:
#
#   scripts/staging_smoke.sh [--only STEP,STEP…]
#
# Steps, in order (a later step uses what an earlier one set up; --only runs "setup" first anyway):
#   setup     the chain: 110 blocks to the faucet's wallet; a user's and a shop's wallets
#   website   the website over HTTPS: its page, the status page's address, www redirecting, its headers
#             (HSTS with preload), and /.well-known/security.txt as plain text
#   explorer  the explorer synced with the seed, a block arriving as a server-sent event, and its rate
#             limit counted per client (this machine is refused, a second client is not, a forged
#             X-Forwarded-For does not help)
#   faucet    a claim paid in a transaction that the explorer shows confirmed
#   wallet    the user's wallet service, whose node is connected to the seed only, received the claim
#   pos       the point of sale: sign in with the token, an invoice, paid by the user's wallet, "paid"
#   pool      a miner connects to the pool and its shares are accepted (the pool's public /stats)
#   status    status.json says every service is up, and the website's origin may read it
#   pwa       each installable app's web manifest is reachable over HTTPS (website, explorer, faucet,
#             point of sale, wallet) with a name, a start URL, a display mode and icons
#   rpcauth   the explorer's own RPC user (role read), from the explorer's container: a read call works,
#             the admin method `stop` is refused, and the node runs on, not restarted (last: a node that
#             did stop would end the other steps)
#
# Each step prints PASS or FAIL and why; the exit status is 0 only when all passed. It changes the
# rehearsal's own chain and wallets (mines, claims, pays), nothing else. Needs curl and python3.
# It does not open a browser: the status page's drawing and each app's install prompt are for a browser
# test (Playwright, with the names mapped and the rehearsal's CA trusted: staging.sh says how).
set -uo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
staging="$repo/contrib/deploy/staging"
port="${STAGING_HTTPS_PORT:-443}"
NET=regtest
RPC_PORT=47532
POOL_PORT=47550
BURN=rlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnalds4lkcst
only=""
while [ $# -gt 0 ]; do
  case "$1" in
    --only) only=",${2:?},"; shift 2 ;;
    -h|--help) sed -n '2,28p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "staging_smoke.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done

work="$(mktemp -d)"
sse_pid=""
cleanup() { [ -z "$sse_pid" ] || kill "$sse_pid" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT

passed=() failed=()
pass() { echo "PASS  $step: $*"; passed+=("$step"); }
fail() { echo "FAIL  $step: $*"; failed+=("$step"); }
note() { echo "      $step: $*"; }

S() { "$staging/staging.sh" compose "$@"; }
cli() { S exec -T seed lataris-cli --network "$NET" --datadir /data "$@"; }
wcli() { local svc="$1"; shift; S exec -T "$svc" ltr-wallet-cli --network "$NET" --datadir /data call "$@"; }
# c URL…: curl over HTTPS to the rehearsal's Caddy, trusting only its CA.
c() { curl -sS --cacert "$work/ca.crt" --connect-to "::127.0.0.1:$port" --max-time 30 "$@"; }
# py CODE: run CODE with the JSON on standard input as `d`.
py() { python3 -I -c "import json,sys
d=json.load(sys.stdin)
$1"; }
mine() { cli generatetoaddress "$1" "${2:-$BURN}" >/dev/null; }
height() { cli getblockcount | tr -d '[:space:]'; }
# until_true SECONDS CMD…: retry CMD every 2 s until it succeeds.
until_true() {
  local deadline=$((SECONDS + $1)); shift
  until "$@" >/dev/null 2>&1; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 2
  done
}
explorer_synced() {
  local want; want="$(height)"
  c https://explorer.lataris.test/api/health | py "sys.exit(0 if d.get('ok') and d.get('height') == $want else 1)"
}
want() { [ -z "$only" ] || [[ "$only" == *",$1,"* ]]; }

[ -f "$staging/out/secrets/pos.token" ] || { echo "staging_smoke.sh: no rehearsal (run contrib/deploy/staging/staging.sh up)" >&2; exit 2; }
if ! "$staging/staging.sh" ca > "$work/ca.crt" 2>/dev/null || ! grep -q "BEGIN CERTIFICATE" "$work/ca.crt"; then
  echo "staging_smoke.sh: cannot read the rehearsal CA's root certificate (is Caddy up?)" >&2; exit 2
fi

# The test wallets' passwords, kept with the rehearsal's other secrets so a second run can unlock them.
pw_file() {
  local f="$staging/out/secrets/$1.password"
  [ -s "$f" ] || ( umask 077; printf 'staging-%s' "$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$f" )
  cat "$f"
}
USER_PW="$(pw_file user)" SHOP_PW="$(pw_file shop)"

# --- setup -----------------------------------------------------------------------------------------------
step=setup
faucet_addr="$(wcli walletd getnewaddress Smoke | tr -d '"[:space:]')"
if [[ "$faucet_addr" != rlt1* ]]; then
  fail "no address from the faucet's wallet ($faucet_addr)"
else
  # 110 blocks: the first 10 coinbases are spendable after 100 more (maturity).
  mine 110 "$faucet_addr"
  if ! grep -q '"loaded": *true' <<< "$(wcli user-walletd getwalletinfo)"; then
    printf '%s' "$USER_PW" | wcli user-walletd createwallet - >/dev/null
  fi
  if ! grep -q '"loaded": *true' <<< "$(wcli shop-walletd getwalletinfo)"; then
    printf '%s' "$SHOP_PW" | wcli shop-walletd createwallet - >/dev/null
  fi
  user_addr="$(wcli user-walletd getnewaddress Faucet | tr -d '"[:space:]')"
  if [[ "$user_addr" == rlt1* ]] && until_true 120 explorer_synced; then
    pass "height $(height), faucet funded, user and shop wallets ready"
  else
    fail "the user's wallet gave no address ($user_addr), or the explorer did not reach height $(height)"
  fi
fi

# --- website ----------------------------------------------------------------------------------------------
step=website
if want website; then
  code="$(c -D "$work/h" -o "$work/index.html" -w '%{http_code}' https://lataris.test/)"
  www="$(c -o /dev/null -w '%{http_code} %{redirect_url}' https://www.lataris.test/why)"
  # A page's canonical address (no closing slash) answers 200 itself, with no redirect to /status/.
  st="$(c -o /dev/null -w '%{http_code}' https://lataris.test/status)"
  csp="$(grep -i '^content-security-policy:' "$work/h" | tr -d '\r')"
  sec="$(c -o "$work/security.txt" -w '%{http_code} %{content_type}' https://lataris.test/.well-known/security.txt)"
  if [ "$code" = 200 ] && grep -qi '^strict-transport-security: max-age=63072000; includeSubDomains; preload' "$work/h" \
     && [[ "$csp" == *"connect-src 'self' https://status.lataris.test"* ]] && ! grep -qi '^server:' "$work/h" \
     && [[ "$www" == "301 https://lataris.test/why" ]] && [ "$st" = 200 ] \
     && [[ "$sec" == "200 text/plain"* ]] && grep -q '^Contact: ' "$work/security.txt" && grep -q '^Expires: ' "$work/security.txt"; then
    pass "home 200 with HSTS (preload) and its CSP, /status 200, www → $www, security.txt $sec"
  else
    fail "home $code, /status $st, www '$www', CSP '${csp:-none}', security.txt '$sec'"
  fi
fi

# --- explorer ---------------------------------------------------------------------------------------------
step=explorer
if want explorer; then
  ok=1
  if until_true 60 explorer_synced; then note "synced at $(height)"; else ok=0; note "not synced with the seed"; fi
  c -N --max-time 40 https://explorer.lataris.test/api/events > "$work/sse" 2>/dev/null &
  sse_pid=$!
  sleep 3
  mine 1
  if until_true 20 grep -q '^event: block' "$work/sse"; then note "a block arrived as an event"; else ok=0; note "no block event within 20 s"; fi
  kill "$sse_pid" 2>/dev/null; wait "$sse_pid" 2>/dev/null; sse_pid=""
  # The limit is 2 a second with bursts of 4 per client (staging/compose.yml).
  sleep 3
  n429=0
  for _ in $(seq 1 15); do
    [ "$(c -o /dev/null -w '%{http_code}' https://explorer.lataris.test/api/summary)" = 429 ] && n429=$((n429 + 1))
  done
  forged="$(c -o /dev/null -w '%{http_code}' -H 'X-Forwarded-For: 198.51.100.77' https://explorer.lataris.test/api/summary)"
  # The second client is a container with an address of its own (staging/compose.yml, profile "tools").
  # curl prints a status (000 when it fails); nothing at all means docker compose itself failed: its
  # message is kept and shown.
  other="$(S --profile tools run --rm -T -v "$work/ca.crt:/ca.crt:ro" client -sS --cacert /ca.crt -o /dev/null \
           -w '%{http_code}' https://explorer.lataris.test/api/summary 2>"$work/client.err")"
  [ -n "$other" ] || other="none ($(grep -v '^ *$' "$work/client.err" | tail -2 | tr '\n' ' '))"
  note "15 quick requests from here: $n429 refused (429); then a forged X-Forwarded-For: $forged; another client: $other"
  if [ "$n429" -ge 5 ] && [ "$forged" = 429 ] && [ "$other" = 200 ]; then :; else ok=0; fi
  sleep 3
  if [ "$ok" = 1 ]; then pass "synced, live events, a rate limit per client"; else fail "see above"; fi
fi

# --- faucet and the user's wallet -------------------------------------------------------------------------
step=faucet
txid=""
if want faucet || want wallet || want pos; then
  ch="$(c https://faucet.lataris.test/api/challenge)"
  challenge="$(printf '%s' "$ch" | py 'print(d["challenge"])' 2>/dev/null)"
  bits="$(printf '%s' "$ch" | py 'print(d["bits"])' 2>/dev/null)"
  nonce="$(python3 -I - "$challenge" "$user_addr" "${bits:-0}" <<'EOF'
import hashlib, sys
ch, addr, bits = bytes.fromhex(sys.argv[1]), sys.argv[2].lower().encode(), int(sys.argv[3])
n = 0
while int.from_bytes(hashlib.sha256(ch + addr + n.to_bytes(8, "little")).digest(), "big") >> (256 - bits):
    n += 1
print(n)
EOF
)"
  code="$(c -o "$work/claim" -w '%{http_code}' -H 'Content-Type: application/json' \
          --data "{\"address\":\"$user_addr\",\"challenge\":\"$challenge\",\"nonce\":$nonce}" https://faucet.lataris.test/api/claim)"
  id="$(py 'print(d["id"])' < "$work/claim" 2>/dev/null)"
  claim_has() { c "https://faucet.lataris.test/api/claim/$id" | py "sys.exit(0 if d.get('status') in $1 and d.get('txid') else 1)"; }
  if [ "$code" = 202 ] && [ -n "$id" ] && until_true 90 claim_has "('sending', 'paid')"; then
    txid="$(c "https://faucet.lataris.test/api/claim/$id" | py 'print(d["txid"])')"
    in_mempool() { grep -q "$txid" <<< "$(cli getrawmempool)"; }
    until_true 30 in_mempool || note "the payout is not in the seed's mempool yet; mining anyway"
    mine 1
    tx_confirmed() { c "https://explorer.lataris.test/api/tx/$txid" | py "sys.exit(0 if d['status']['confirmed'] else 1)"; }
    if until_true 90 claim_has "('paid',)" && until_true 60 tx_confirmed; then
      pass "claim $id paid in $txid, confirmed in the explorer"
    else
      fail "claim $id: $(c "https://faucet.lataris.test/api/claim/$id"); explorer: $(c "https://explorer.lataris.test/api/tx/$txid" | head -c 200)"
    fi
  else
    fail "claim answered $code $(head -c 300 "$work/claim")"
  fi
fi

step=wallet
if want wallet || want pos; then
  peers="$(S exec -T user-node lataris-cli --network "$NET" --datadir /data getpeerinfo | py 'print(len(d))' 2>/dev/null)"
  user_received() { wcli user-walletd getbalances | py "sys.exit(0 if d['confirmed_units'] >= 100000000 else 1)"; }
  if [ "${peers:-0}" -ge 1 ] && until_true 90 user_received; then
    pass "the user's node has $peers peer (the seed only, --connect) and its wallet holds $(wcli user-walletd getbalances | py 'print(d["confirmed"])') confirmed"
  else
    fail "peers: ${peers:-none}; balances: $(wcli user-walletd getbalances 2>&1 | tr -d '\n' | head -c 200)"
  fi
fi

# --- point of sale ----------------------------------------------------------------------------------------
step=pos
if want pos; then
  token="$(cat "$staging/out/secrets/pos.token")"
  o=(-H 'Origin: https://pos.lataris.test' -H 'Content-Type: application/json' -c "$work/jar" -b "$work/jar")
  csrf="$(c "${o[@]}" --data "{\"token\":\"$token\"}" https://pos.lataris.test/api/session | py 'print(d["csrf"])' 2>/dev/null)"
  rpc() { c "${o[@]}" -H "X-CSRF-Token: $csrf" --data "$1" https://pos.lataris.test/api/rpc; }
  inv="$(rpc '{"jsonrpc":"2.0","id":1,"method":"createinvoice","params":{"amount":"0.25","label":"Staging smoke"}}')"
  inv_id="$(printf '%s' "$inv" | py 'print(d["result"]["id"])' 2>/dev/null)"
  inv_addr="$(printf '%s' "$inv" | py 'print(d["result"]["address"])' 2>/dev/null)"
  refused="$(c "${o[@]}" -H "X-CSRF-Token: $csrf" -o /dev/null -w '%{http_code}' \
             --data '{"jsonrpc":"2.0","id":2,"method":"getbalances","params":{}}' https://pos.lataris.test/api/rpc)"
  if [ -z "$csrf" ] || [[ "$inv_addr" != rlt1* ]]; then
    fail "sign-in or invoice failed: $(printf '%s' "$inv" | head -c 300)"
  else
    printf '%s' "$USER_PW" | wcli user-walletd unlock - 120 >/dev/null
    pay="$(wcli user-walletd send "$inv_addr" '"0.25"' | py 'print(d["txid"])' 2>/dev/null)"
    status() { rpc "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"getinvoice\",\"params\":{\"id\":$inv_id}}" | py "sys.exit(0 if d['result']['status'] in $1 else 1)"; }
    seen=no; until_true 60 status "('pending', 'paid')" && seen=yes
    mine 1
    if [ -n "$pay" ] && until_true 90 status "('paid',)"; then
      if [ "$refused" = 403 ]; then pass "invoice $inv_id seen ($seen), then paid by $pay; getbalances refused (403)"
      else fail "invoice $inv_id paid, but the till's getbalances was not refused ($refused)"; fi
    else
      fail "invoice $inv_id, payment '${pay:-none}', seen $seen: $(rpc "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"getinvoice\",\"params\":{\"id\":$inv_id}}" | head -c 300)"
    fi
  fi
fi

# --- pool -------------------------------------------------------------------------------------------------
step=pool
if want pool; then
  before="$(c https://pool.lataris.test/stats | py 'print(d["shares"]["accepted"])' 2>/dev/null)"
  if timeout 180 "$staging/staging.sh" compose run --rm --no-deps -T node \
       ltr-miner --network "$NET" --pool "pool:$POOL_PORT" --user "$BURN" --worker smoke --shares 3 --threads 1 \
       > "$work/miner.log" 2>&1; then
    after="$(c https://pool.lataris.test/stats | py 'print(d["shares"]["accepted"])' 2>/dev/null)"
    if [ "${after:-0}" -ge $(( ${before:-0} + 3 )) ]; then pass "a miner's 3 shares accepted (pool's count $before → $after)"
    else fail "the miner stopped, but /stats counts ${after:-?} accepted (before: ${before:-?})"; fi
  else
    fail "the miner did not get 3 shares accepted within 180 s: $(tail -3 "$work/miner.log")"
  fi
fi

# --- status -----------------------------------------------------------------------------------------------
step=status
if want status; then
  all_up() { c https://status.lataris.test/status.json | py "sys.exit(0 if d['overall'] == 'up' else 1)"; }
  if until_true 120 all_up; then
    acao="$(c -D - -o /dev/null -H 'Origin: https://lataris.test' https://status.lataris.test/status.json | tr -d '\r' | sed -n 's/^access-control-allow-origin: //Ip')"
    if [ "$acao" = "https://lataris.test" ]; then pass "every service up; the website's origin may read it"
    else fail "every service up, but Access-Control-Allow-Origin is '${acao:-missing}'"; fi
  else
    fail "not all up: $(c https://status.lataris.test/status.json | py 'print("; ".join(s["name"] + " " + s["status"] + " (" + s["message"] + ")" for s in d["services"] if s["status"] != "up"))' 2>&1)"
  fi
fi

# --- pwa --------------------------------------------------------------------------------------------------
step=pwa
if want pwa; then
  bad=()
  for host in lataris.test explorer.lataris.test faucet.lataris.test pos.lataris.test wallet.lataris.test; do
    href="$(c "https://$host/" | python3 -I -c '
import re, sys
m = re.search(r"<link[^>]*rel=\"manifest\"[^>]*>", sys.stdin.read())
h = re.search(r"href=\"([^\"]+)\"", m.group(0)) if m else None
print(h.group(1) if h else "")')"
    if [ -z "$href" ]; then bad+=("$host: no <link rel=\"manifest\">"); continue; fi
    case "$href" in http*) url="$href" ;; /*) url="https://$host$href" ;; *) url="https://$host/$href" ;; esac
    if c "$url" | py 'sys.exit(0 if d.get("name") and d.get("start_url") and d.get("display") and d.get("icons") else 1)' 2>/dev/null; then
      note "$host: $url"
    else
      bad+=("$host: $url is not a manifest with name, start_url, display and icons")
    fi
  done
  if [ ${#bad[@]} -eq 0 ]; then pass "five manifests over HTTPS"; else fail "$(printf '%s; ' "${bad[@]}")"; fi
fi

# --- rpcauth ----------------------------------------------------------------------------------------------
step=rpcauth
if want rpcauth; then
  # as_explorer METHOD: a call to the services' node with the explorer's own credential, made from the
  # explorer's container (its password goes from the mounted file to lataris-cli's environment only).
  as_explorer() {
    # The file is "name:password" without a final newline: read then reports EOF, with both read.
    S exec -T explorer sh -c '{ IFS=: read -r u p || [ -n "$p" ]; } < /run/secrets/node-rpc && LTR_RPCUSER="$u" LTR_RPCPASSWORD="$p" exec lataris-cli --network "$1" --rpcconnect node --rpcport "$2" "$3"' \
      sh "$NET" "$RPC_PORT" "$1"
  }
  node_state() { docker inspect -f '{{.RestartCount}} {{.State.StartedAt}}' "$(S ps -q node)" 2>/dev/null; }
  before="$(node_state)"
  count="$(as_explorer getblockcount 2>"$work/rpc.err" | tr -d '[:space:]')"
  refusal="$(as_explorer stop 2>&1)"; stop_status=$?
  sleep 5
  after="$(node_state)"
  alive="$(S exec -T node lataris-cli --network "$NET" --datadir /data getblockcount 2>/dev/null | tr -d '[:space:]')"
  note "explorer's getblockcount: ${count:-none}; its stop: exit $stop_status, '$(tr '\n' ' ' <<< "$refusal" | head -c 160)'"
  if [[ "$count" =~ ^[0-9]+$ ]] && [ "$stop_status" != 0 ] && [ -n "$before" ] && [ "$before" = "$after" ] \
     && [[ "$alive" =~ ^[0-9]+$ ]]; then
    pass "the explorer's RPC user reads, is refused stop, and the node runs on (not restarted, height $alive)"
  else
    fail "read '${count:-none}' ($(head -c 200 "$work/rpc.err")), stop exit $stop_status, node '$before' → '$after', answers '${alive:-no}'"
  fi
fi

echo
echo "passed: ${#passed[@]} (${passed[*]:-})"
echo "failed: ${#failed[@]} (${failed[*]:-})"
[ ${#failed[@]} -eq 0 ]
