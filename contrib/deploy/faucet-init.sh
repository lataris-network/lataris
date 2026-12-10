#!/bin/sh
# One-shot container (docker-compose.yml, service faucet-init): on first start, create the faucet's
# wallet in the wallet service. Its password is drawn here and kept in the secrets volume (mode 0600),
# where ltr-faucet reads it. The 24 words go to the recovery volume, which only this container mounts:
# the internet-facing faucet never sees them. Testnet coins have no value, but whoever reads either
# volume can spend the faucet's coins.
set -eu
umask 077
# NETWORK and WALLET_PORT default to the testnet's (devnet, 47434); the staging rehearsal runs regtest.
W="ltr-wallet-cli --network ${NETWORK:-devnet} --datadir /wallet call --rpcconnect ${WALLET_HOST:?} --rpcport ${WALLET_PORT:-47434} --rpcwait 120"
PW=/secrets/wallet.password
WORDS=/recovery/wallet.created.json
OLD=/secrets/wallet.created.json
# Earlier versions of this kit kept the words next to the password: move them out of the faucet's reach.
if [ -e "$OLD" ]; then
  [ -e "$WORDS" ] || cp "$OLD" "$WORDS"
  if cmp -s "$OLD" "$WORDS"; then
    rm -f "$OLD"
    echo "faucet-init: moved the faucet wallet's words from the secrets volume to the recovery volume"
  else
    echo "faucet-init: $OLD and $WORDS differ; keep the right one in the recovery volume and delete $OLD" >&2
    exit 1
  fi
fi
if $W getwalletinfo | grep -q '"loaded": *true'; then
  echo "faucet-init: the faucet's wallet exists"
  [ -s "$PW" ] || { echo "faucet-init: but $PW is missing or empty" >&2; exit 1; }
  exit 0
fi
if [ ! -s "$PW" ]; then
  # A letter first, so the CLI never reads it as a JSON number.
  printf 'ltr-%s' "$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')" >"$PW"
fi
# Words already in the recovery volume may be the only copy of an earlier wallet's: never overwritten.
if [ -s "$WORDS" ]; then
  echo "faucet-init: the wallet is not loaded, but $WORDS holds recovery words from an earlier run; it is never overwritten. Copy them offline and delete them (contrib/deploy/README.md, \"Backups\"), find out why the wallet service has no wallet loaded, then start faucet-init again" >&2
  exit 1
fi
# The password goes in on standard input, not on a command line. The words go to a new file first, so a
# failing command leaves nothing half-written.
TMP="$WORDS.new"
rm -f "$TMP"
if ! $W createwallet - <"$PW" >"$TMP" || [ ! -s "$TMP" ]; then
  rm -f "$TMP"
  echo "faucet-init: creating the faucet's wallet failed" >&2
  exit 1
fi
mv -f "$TMP" "$WORDS"
echo "faucet-init: created the faucet's wallet; its password is in the secrets volume, its words in the recovery volume"
