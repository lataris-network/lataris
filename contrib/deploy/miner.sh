#!/bin/sh
# Optional miner (docker-compose.yml, profile "mining"): mines on the testnet and pays the faucet's
# wallet, so a faucet on a new or quiet testnet has coins to give.
set -eu
# NETWORK, WALLET_PORT and RPC_PORT default to the testnet's (devnet, 47434, 47432). NODE_COOKIE is the
# node's credential: the miner's own RPC user (role mining), from docker-secrets.sh in the public
# deployment (roles.compose.yml) and from rpc-init in docker-compose.yml.
W="ltr-wallet-cli --network ${NETWORK:-devnet} --datadir /wallet call --rpcconnect ${WALLET_HOST:?} --rpcport ${WALLET_PORT:-47434} --rpcwait 120"
ADDR="$($W getnewaddress Mining | tr -d '"[:space:]')"
echo "testnet-miner: mining to the faucet's address $ADDR"
exec ltr-miner --network "${NETWORK:-devnet}" --address "$ADDR" --threads "${MINER_THREADS:-1}" \
  --node-url "http://${NODE_HOST:?}:${RPC_PORT:-47432}/" --node-cookie "${NODE_COOKIE:-/node/${NETWORK:-devnet}/.cookie}" --stats-secs 60
