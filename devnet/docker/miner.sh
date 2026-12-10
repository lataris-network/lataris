#!/bin/sh
# The miner container: on first start create alice's wallet in the wallet service (password kept in
# the miner's volume, mode 0600), then mine to one of its addresses.
set -eu
W="ltr-wallet-cli --network devnet --datadir /alice call --rpcconnect 172.29.47.21 --rpcport 47434 --rpcwait 120"
PW=/data/alice.password
if ! $W getwalletinfo | grep -q '"loaded": *true'; then
  if [ ! -f "$PW" ]; then
    umask 077
    # A letter first, so the CLI never reads it as a JSON number.
    printf 'ltr-%s' "$(head -c 18 /dev/urandom | od -An -tx1 | tr -d ' \n')" >"$PW"
  fi
  # The words are in the reply; keep them next to the password (devnet coins are worthless).
  $W createwallet "$(cat "$PW")" >/data/alice.created.json
  echo "created alice's wallet; password in the miner volume at $PW"
fi
ADDR="$($W getnewaddress Mining | tr -d '"[:space:]')"
echo "mining to $ADDR"
exec ltr-miner --network devnet --address "$ADDR" --threads "${MINER_THREADS:-2}" \
  --node-url http://172.29.47.13:47432/ --node-cookie /node3/devnet/.cookie --stats-secs 60
