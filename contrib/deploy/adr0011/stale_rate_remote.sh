#!/bin/bash
# The seed-side helper of stale_rate.py, ADR 0011's stale-rate measurement (contrib/deploy/README.md, "ADR 0011:
# the stale-rate measurement"). stale_rate.py copies it to /var/tmp/ltr-adr0011/ on each seed and runs it as
# root over SSH. It reads the node over RPC (stale_rate.py sends only read-only methods), and starts and
# stops two transient systemd units per run, nothing else:
#   ltr-adr0011-miner-<run>   ltr-miner on the local node (DynamicUser, idle CPU priority, a coinbase tag
#                             naming the seed)
#   ltr-adr0011-events-<run>  records the node's /events stream (block, disconnect, lagged), each event
#                             stamped with this machine's clock
# Both end by themselves at the run's deadline (RuntimeMaxSec), even when the operator's machine is gone.
#
# Usage (as root):
#   stale_rate_remote.sh sysinfo                                 tools, units, addresses, NTP state
#   stale_rate_remote.sh rpc PORT                                JSON-RPC request on stdin, answer on stdout
#   stale_rate_remote.sh bench SECS THREADS                      ltr-miner --bench (THREADS 0: CPUs - 1)
#   stale_rate_remote.sh start RUN PORT SECS THREADS ADDRESS TAG start both units; SECS is their deadline
#   stale_rate_remote.sh record RUN PORT UNTIL                   the events unit's command
#   stale_rate_remote.sh status RUN
#   stale_rate_remote.sh stop-miner RUN
#   stale_rate_remote.sh stop RUN|all                            stop the units, delete the run's secret
#   stale_rate_remote.sh events RUN                              print the event log
#   stale_rate_remote.sh miner-log RUN                           print the miner's journal
#   stale_rate_remote.sh cleanup RUN                             delete the run's files
set -euo pipefail
export LC_ALL=C

BASE=/var/tmp/ltr-adr0011
HELPER=$BASE/stale_rate_remote.sh
SECRETS=/run/ltr-adr0011
NODE_ENV=/etc/lataris/node-rpc.env
MINER=/usr/local/bin/ltr-miner
NETWORK=devnet
UNITS_NOT_HERE=(lataris-faucet lataris-explorer lataris-walletd lataris-pool)

die() {
	printf 'stale_rate_remote: %s\n' "$*" >&2
	exit 2
}
check_run() { [[ $1 =~ ^[A-Za-z0-9-]{1,40}$ ]] || die "bad run id: $1"; }
check_uint() { [[ $1 =~ ^[0-9]{1,10}$ ]] || die "not a number: $1"; }
unit() { printf 'ltr-adr0011-%s-%s.service' "$1" "$2"; }
now() { printf '%s' "$EPOCHREALTIME"; }

# The node's fixed RPC user and password (root-only file), into RPC_USER and RPC_PASS. They go to curl in a
# config on a file descriptor and to the miner through an EnvironmentFile: never on a command line.
RPC_USER=
RPC_PASS=
rpc_creds() {
	local line key value
	[ -r "$NODE_ENV" ] || die "cannot read $NODE_ENV"
	while IFS= read -r line || [ -n "$line" ]; do
		line=${line%$'\r'}
		case $line in '' | '#'*) continue ;; esac
		key=${line%%=*}
		value=${line#*=}
		value=${value#\"}
		value=${value%\"}
		case $key in
		LTR_RPCUSER) RPC_USER=$value ;;
		LTR_RPCPASSWORD) RPC_PASS=$value ;;
		esac
	done <"$NODE_ENV"
	[ -n "$RPC_USER" ] && [ -n "$RPC_PASS" ] || die "$NODE_ENV lacks LTR_RPCUSER or LTR_RPCPASSWORD"
	# provision.sh draws hex; anything outside this set would need quoting in curl's config or systemd's
	# EnvironmentFile, so it is refused rather than mangled.
	[[ $RPC_USER$RPC_PASS =~ ^[A-Za-z0-9._~+/=-]+$ ]] || die "the RPC user or password has characters this helper does not pass on"
}
curl_config() { printf 'user = "%s:%s"\n' "$RPC_USER" "$RPC_PASS"; }

cmd_sysinfo() {
	local t u
	printf '@@ helper\n'
	sha256sum "$HELPER" | cut -d' ' -f1
	printf '@@ bash\n%s\n' "$BASH_VERSION"
	printf '@@ hostname\n'
	hostname -f 2>/dev/null || hostname
	printf '@@ addresses\n'
	hostname -I 2>/dev/null || true
	printf '@@ nproc\n'
	nproc
	printf '@@ time\n%s\n' "$(now)"
	printf '@@ tools\n'
	for t in curl systemd-run systemctl journalctl runuser timeout chronyc timedatectl; do
		printf '%s=%s\n' "$t" "$(command -v "$t" || true)"
	done
	printf 'ltr-miner=%s\n' "$([ -x "$MINER" ] && printf '%s' "$MINER" || true)"
	printf '@@ versions\n'
	"$MINER" --version 2>/dev/null || true
	printf '@@ units\n'
	for u in lataris-node "${UNITS_NOT_HERE[@]}"; do
		printf '%s=%s\n' "$u" "$(systemctl is-active "$u.service" 2>/dev/null || true)"
	done
	printf '@@ leftover\n'
	systemctl list-units --all --plain --no-legend 'ltr-adr0011-*' 2>/dev/null || true
	printf '@@ miners\n'
	ps -C ltr-miner -o pid=,user=,etimes= 2>/dev/null || true
	printf '@@ ntp\n'
	timedatectl show -p NTP -p NTPSynchronized 2>/dev/null || true
	printf '@@ timesync\n'
	timedatectl timesync-status 2>/dev/null || true
	printf '@@ chrony\n'
	if command -v chronyc >/dev/null; then chronyc -c tracking 2>/dev/null || true; fi
	printf '@@ node_env\n'
	if [ -r "$NODE_ENV" ]; then echo readable; else echo missing; fi
}

cmd_rpc() {
	check_uint "$1"
	rpc_creds
	curl -sS --fail-with-body --max-time 300 -K <(curl_config) -H 'Content-Type: application/json' \
		--data-binary @- "http://127.0.0.1:$1/"
}

threads_or_default() {
	local n
	if [ "$1" -gt 0 ]; then
		printf '%s' "$1"
	else
		n=$(nproc)
		printf '%s' "$((n > 1 ? n - 1 : 1))"
	fi
}

cmd_bench() {
	check_uint "$1"
	check_uint "$2"
	[ -x "$MINER" ] || die "$MINER is missing"
	runuser -u nobody -- nice -n 19 timeout $(($1 + 60)) "$MINER" --bench "$1" --threads "$(threads_or_default "$2")"
}

cmd_start() {
	local run=$1 port=$2 secs=$3 threads=$4 address=$5 tag=$6 dir sec until
	check_run "$run"
	check_uint "$port"
	check_uint "$secs"
	check_uint "$threads"
	[ "$threads" -ge 1 ] || die "threads must be at least 1"
	[[ $address =~ ^[a-z0-9]{8,120}$ ]] || die "bad address: $address"
	[[ $tag =~ ^/[A-Za-z0-9._-]{1,60}/$ ]] || die "bad tag: $tag"
	[ -x "$MINER" ] || die "$MINER is missing"
	if systemctl is-active --quiet "$(unit miner "$run")" || systemctl is-active --quiet "$(unit events "$run")"; then
		die "run $run is already running"
	fi
	rpc_creds
	dir=$BASE/$run
	sec=$SECRETS/$run
	install -d -o root -g root -m 0755 "$BASE" "$dir"
	install -d -o root -g root -m 0700 "$SECRETS" "$sec"
	(
		umask 077
		printf 'LTR_NODE_RPCUSER=%s\nLTR_NODE_RPCPASSWORD=%s\n' "$RPC_USER" "$RPC_PASS" >"$sec/miner.env"
	)
	until=$((${EPOCHREALTIME%.*} + secs))
	systemd-run --quiet --collect --unit="$(unit events "$run")" \
		-p Description="ADR 0011 measurement: block events (run $run)" \
		-p RuntimeMaxSec="$secs" -p MemoryMax=256M \
		-p ProtectSystem=strict -p ReadWritePaths="$dir" -p ProtectHome=yes -p PrivateDevices=yes \
		-p NoNewPrivileges=yes \
		/bin/bash "$HELPER" record "$run" "$port" "$until"
	systemd-run --quiet --collect --unit="$(unit miner "$run")" \
		-p Description="ADR 0011 measurement: ltr-miner (run $run)" \
		-p RuntimeMaxSec="$secs" -p EnvironmentFile="$sec/miner.env" \
		-p DynamicUser=yes -p Nice=19 -p CPUSchedulingPolicy=idle -p MemoryMax=1G \
		-p NoNewPrivileges=yes -p ProtectSystem=strict -p ProtectHome=yes -p PrivateTmp=yes \
		-p PrivateDevices=yes -p RestrictAddressFamilies="AF_INET AF_INET6 AF_UNIX" \
		"$MINER" --network "$NETWORK" --address "$address" --threads "$threads" --tag "$tag" \
		--node-url "http://127.0.0.1:$port/" --stats-secs 300
	printf 'started=%s\nthreads=%s\n' "$(now)" "$threads"
}

# Each line of the log: "<unix time> block|disconnect|lagged <json>", or "<unix time> connect|eof" around
# each connection to the stream (events between an eof and the next connect were missed).
cmd_record() {
	local run=$1 port=$2 until=$3 log left line ev t data
	check_run "$run"
	check_uint "$port"
	check_uint "$until"
	log=$BASE/$run/events.log
	rpc_creds
	while :; do
		left=$((until - ${EPOCHREALTIME%.*}))
		[ "$left" -gt 0 ] || break
		printf '%s connect\n' "$(now)" >>"$log"
		ev=
		t=
		while IFS= read -r line; do
			line=${line%$'\r'}
			case $line in
			event:*)
				t=$(now)
				ev=${line#event:}
				ev=${ev# }
				;;
			data:*)
				data=${line#data:}
				case $ev in
				block | disconnect | lagged) printf '%s %s %s\n' "$t" "$ev" "${data# }" >>"$log" ;;
				esac
				;;
			esac
		done < <(curl -sSN --max-time "$left" -K <(curl_config) -H 'Accept: text/event-stream' \
			"http://127.0.0.1:$port/events" 2>/dev/null || true)
		printf '%s eof\n' "$(now)" >>"$log"
		sleep 1
	done
}

cmd_status() {
	local run=$1 n
	check_run "$run"
	printf 'time=%s\n' "$(now)"
	printf 'miner=%s\n' "$(systemctl is-active "$(unit miner "$run")" 2>/dev/null || true)"
	printf 'events=%s\n' "$(systemctl is-active "$(unit events "$run")" 2>/dev/null || true)"
	n=$(grep -c ' block ' "$BASE/$run/events.log" 2>/dev/null) || true
	printf 'blocks_seen=%s\n' "${n:-0}"
}

cmd_stop_miner() {
	check_run "$1"
	systemctl stop "$(unit miner "$1")" 2>/dev/null || true
	rm -rf -- "${SECRETS:?}/$1"
	printf 'stopped=%s\n' "$(now)"
}

cmd_stop() {
	local u units=()
	if [ "$1" = all ]; then
		mapfile -t units < <(systemctl list-units --all --plain --no-legend 'ltr-adr0011-*' | cut -d' ' -f1)
		for u in "${units[@]}"; do
			[[ $u =~ ^ltr-adr0011-(miner|events)-[A-Za-z0-9-]+\.service$ ]] || continue
			systemctl stop "$u" 2>/dev/null || true
			printf 'stopped %s\n' "$u"
		done
		rm -rf -- "${SECRETS:?}"
	else
		check_run "$1"
		systemctl stop "$(unit miner "$1")" "$(unit events "$1")" 2>/dev/null || true
		rm -rf -- "${SECRETS:?}/$1"
	fi
	printf 'stopped=%s\n' "$(now)"
}

cmd_events() {
	check_run "$1"
	cat -- "$BASE/$1/events.log"
}

cmd_miner_log() {
	check_run "$1"
	journalctl -u "$(unit miner "$1")" --no-pager -o short-unix 2>/dev/null || true
}

cmd_cleanup() {
	check_run "$1"
	rm -rf -- "${BASE:?}/$1" "${SECRETS:?}/$1"
}

[ "$(id -u)" -eq 0 ] || die "run as root (sudo)"
[ $# -ge 1 ] || die "usage: see the comment at the top of this file"
cmd=$1
shift
case $cmd:$# in
sysinfo:0) cmd_sysinfo ;;
rpc:1) cmd_rpc "$@" ;;
bench:2) cmd_bench "$@" ;;
start:6) cmd_start "$@" ;;
record:3) cmd_record "$@" ;;
status:1) cmd_status "$@" ;;
stop-miner:1) cmd_stop_miner "$@" ;;
stop:1) cmd_stop "$@" ;;
events:1) cmd_events "$@" ;;
miner-log:1) cmd_miner_log "$@" ;;
cleanup:1) cmd_cleanup "$@" ;;
*) die "unknown command or wrong number of arguments: $cmd" ;;
esac
