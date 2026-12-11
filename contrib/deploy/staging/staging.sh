#!/usr/bin/env bash
# The staging rehearsal of the public testnet (contrib/deploy/README.md, "Staging"): every role of the
# deploy kit on this machine, on regtest, with Caddy's own CA and *.lataris.test names, and the services'
# RPC users with their roles (explorer: read, pool: mining, walletd: wallet, miner: mining; the shop's
# wallet service: wallet), drawn by the same contrib/deploy/docker-secrets.sh as a real deployment.
#
#   contrib/deploy/staging/staging.sh up         render, build the images (through scripts/heavy.sh), start
#   contrib/deploy/staging/staging.sh smoke      scripts/staging_smoke.sh against the running rehearsal
#   contrib/deploy/staging/staging.sh down       stop it and delete its containers, volumes, network and output
#   contrib/deploy/staging/staging.sh config     the merged compose configuration (also checks it)
#   contrib/deploy/staging/staging.sh ca         print the rehearsal CA's root certificate (PEM)
#   contrib/deploy/staging/staging.sh compose …  any docker compose command, on the rehearsal
#
# Caddy listens on 127.0.0.1:443 and :80 (STAGING_HTTPS_PORT, STAGING_HTTP_PORT move them). A browser on
# this machine reaches the sites with the names mapped to 127.0.0.1 (for Chromium:
# --host-resolver-rules="MAP *.lataris.test 127.0.0.1, MAP lataris.test 127.0.0.1") and the root
# certificate from `ca` trusted. Nothing here touches the real deployment's settings or names.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
deploy="$(dirname "$here")"
repo="$(cd "$deploy/../.." && pwd)"
out="$here/out"
machine=website
# The rehearsal's one Compose project name (site.env's DOCKER_PROJECT, which render.sh also writes into
# compose.env): up, down, the smoke test and a docker compose run by hand with compose.env all name it.
project="$(sed -n 's/^DOCKER_PROJECT=//p' "$here/site.env")"
[ -n "$project" ] || { echo "staging.sh: no DOCKER_PROJECT in $here/site.env" >&2; exit 2; }

export LTR_SECRETS_DIR="$out/secrets"
# The country file the rehearsal's explorer reads for /api/region (make-region-db.py), in place of a download.
export STAGING_REGION_DIR="$out/region"
if [ -f "$out/secrets/pos.token" ]; then STAGING_POS_TOKEN="$(cat "$out/secrets/pos.token")"; export STAGING_POS_TOKEN; fi

# compose_cmd: sets cmd to the rehearsal's docker compose command line. It names each of the machine's
# profiles (compose.env's COMPOSE_PROFILES) with --profile: a --profile given on the command line replaces
# COMPOSE_PROFILES instead of adding to it, and the rehearsal's own services depend on the roles' (the
# user's node on the seed), so a caller's `--profile tools` (the smoke test's second client, down) must
# add to them; alone it leaves a project that does not load.
compose_cmd() {
  [ -f "$out/$machine/compose.env" ] || { echo "staging.sh: not rendered yet: run staging.sh up (or render)" >&2; exit 1; }
  local profiles p
  cmd=(docker compose --project-name "$project" --project-directory "$deploy"
       --env-file "$out/$machine/compose.env" -f "$deploy/roles.compose.yml" -f "$here/compose.yml")
  IFS=',' read -r -a profiles <<< "$(sed -n 's/^COMPOSE_PROFILES=//p' "$out/$machine/compose.env")"
  for p in "${profiles[@]}"; do [ -z "$p" ] || cmd+=(--profile "$p"); done
}
compose() { local cmd; compose_cmd; "${cmd[@]}" "$@"; }

# What is left of the project, by Compose's own labels: containers, volumes, networks.
leftovers() {
  local f="label=com.docker.compose.project=$project"
  docker ps -aq --filter "$f" | sed 's/^/container /'
  docker volume ls -q --filter "$f" | sed 's/^/volume /'
  docker network ls -q --filter "$f" | sed 's/^/network /'
}

# down: docker compose down, then whatever still carries the project's label (a rehearsal whose output
# is gone, a container a killed smoke test left), so it is complete and can run any number of times.
# Nothing outside the project is touched.
down() {
  local f="label=com.docker.compose.project=$project" ids
  if [ -f "$out/$machine/compose.env" ]; then
    compose --profile tools down --volumes --remove-orphans --timeout 20 \
      || echo "staging.sh: docker compose down failed; removing by the project's label" >&2
  fi
  mapfile -t ids < <(docker ps -aq --filter "$f")
  [ ${#ids[@]} -eq 0 ] || docker rm -f -v "${ids[@]}" >/dev/null
  mapfile -t ids < <(docker volume ls -q --filter "$f")
  [ ${#ids[@]} -eq 0 ] || docker volume rm "${ids[@]}" >/dev/null
  mapfile -t ids < <(docker network ls -q --filter "$f")
  [ ${#ids[@]} -eq 0 ] || docker network rm "${ids[@]}" >/dev/null
  rm -rf "$out"
  local left; left="$(leftovers)"
  if [ -n "$left" ]; then
    echo "staging.sh: still left of project $project:" >&2; echo "$left" >&2; exit 1
  fi
  echo "staging.sh: down; no container, volume or network of project $project is left"
}

render() {
  "$deploy/render.sh" --env "$here/site.env" --out "$out" --target docker "$machine"
  # The rehearsal's secrets, in out/secrets (0700; never committed: out/ is ignored), written as a real
  # deployment's are, but without root: what a container reads is 0644 inside the 0700 directory (a bind
  # mount does not traverse it), where provision.sh gives it to the container's group, 0640. The node's
  # settings are 0640 in this user's group, which the node's container joins (LTR_SECRETS_GID, written to
  # compose.env so a docker compose run by hand has it too). The miner
  # (MINER_THREADS is 0 here) gets its RPC user all the same, so the node is set up as on a faucet machine.
  "$deploy/docker-secrets.sh" --rendered "$out/$machine" --sec "$out/secrets" --unprivileged \
    --client miner:mining --client shop:wallet
  echo "LTR_SECRETS_GID=$(id -g)" >> "$out/$machine/compose.env"
  mkdir -p "$out/region"
  python3 -I "$here/make-region-db.py" "$out/region/country.mmdb"
  chmod 0755 "$out/region"; chmod 0644 "$out/region/country.mmdb"
  if [ ! -s "$out/secrets/pos.token" ]; then
    ( umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$out/secrets/pos.token" )
  fi
  STAGING_POS_TOKEN="$(cat "$out/secrets/pos.token")"; export STAGING_POS_TOKEN
}

case "${1:-}" in
  up)
    render
    compose_cmd
    # The image build is the heavy part (a Rust release build and every web app): one at a time.
    HEAVY_LABEL="${HEAVY_LABEL:-staging-build}" "$repo/scripts/heavy.sh" "${cmd[@]}" build
    "${cmd[@]}" up -d --wait --wait-timeout 300
    echo "staging.sh: up (project $project). Next: contrib/deploy/staging/staging.sh smoke"
    ;;
  render) render ;;
  smoke) shift; exec "$repo/scripts/staging_smoke.sh" "$@" ;;
  down) down ;;
  config) render >/dev/null; compose config ;;
  ca) compose exec -T caddy cat /data/caddy/pki/authorities/local/root.crt ;;
  compose) shift; compose "$@" ;;
  *) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
