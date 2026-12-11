# Service status (`scripts/status_probe.py`)

A status page needs one file that says, for each public service, whether it is working. The probe
asks each service with a timeout and writes that file, `status.json`. It runs anywhere Python 3 runs and
needs only the standard library.

**Where it runs.** The public testnet's deploy kit (contrib/deploy/README.md) runs it on the status machine once
a minute (`lataris-status-probe.timer`; in the Docker variant a container with `--interval 60`), probing
every public service over the internet as a visitor would. Caddy publishes the file at
`https://status.lataris.com/status.json`, readable by the website's pages (CORS for the website's origin
only), and the website's status page (`/status`) draws it. The same round goes to Prometheus through
node_exporter's textfile collector (`--metrics-out`), where the alert rules read it. While there is no
file to read (before the status machine is deployed, or when it is down), the status page says that no
current data is available, never that a service is up.

## Incident notes
The probe says what is working; a person says what is wrong and what is being done. The operator keeps notes in
one file, `incidents.json`, beside `status.json` (the deploy kit serves it at
`https://status.lataris.com/incidents.json`, to the website's origin only), edited with `lataris-incident`
(`contrib/deploy/status/incident.py`: `add`, `update`, `resolve`, `remove`, `list`, `check`; contrib/deploy/README.md,
"Incident notes and the heartbeat"). Every change is validated and renamed into place. The probe never touches
the file. The text is public and plain: a note with a link is refused.
```json
{
  "schema": 1,
  "updated_at": 1765100000,
  "notes": [
    {"id": "2026-12-12-explorer-is-slow", "title": "Explorer is slow", "body": "Blocks are indexed late. We are looking at it.",
     "state": "identified", "started": 1765090000, "updated": 1765099000, "resolved": null, "affects": ["Explorer"]}
  ]
}
```
| Field | |
|---|---|
| `schema` | `1` |
| `updated_at` | when the file was last written, Unix seconds |
| `notes[]` | newest first, at most 50 |
| `.id` | lower-case letters, digits and `-`, unique |
| `.title`, `.body` | plain text of at most 120 and 2,000 characters; no markup is drawn |
| `.state` | `investigating`, `identified`, `monitoring` or `resolved` |
| `.started`, `.updated` | Unix seconds |
| `.resolved` | Unix seconds when `state` is `resolved`, else `null` |
| `.affects` | service names, as `status.json` spells them (may be empty) |

**What a page that draws it does.** It reads the file next to `status.json`, from the same host, and draws
the notes that are not resolved above the live status (title, state, time, body, the services affected),
and the notes resolved in the last 7 days below it. A missing file (404), a file that is not
schema 1 or one older than a day with no open note means no notes, never an error; `updated_at` is the time to
show, not the page's own clock. The text is data: it goes in as text, never as markup.

## The heartbeat
Nothing watches the status machine itself, so an optional heartbeat does: a systemd timer on that machine asks
a URL the operator set (a free monitor such as healthchecks.io or Uptime Kuma, which alerts when the pings stop)
every 5 minutes, only while `status.json` is less than 3 minutes old. A dead machine or a stopped probe sends
nothing, and the monitor tells the operator. The URL is a secret: `provision.sh --heartbeat-url-file`, kept
root-only, never on a command line (contrib/deploy/status/heartbeat.sh).

## Running it
```sh
python3 -I scripts/status_probe.py --config probe.json --out /var/www/status/status.json              # one round
python3 -I scripts/status_probe.py --config probe.json --out /var/www/status/status.json --interval 60 # every 60 s
python3 -I scripts/status_probe.py --config probe.json --out status.json --metrics-out ltr_status.prom  # and for Prometheus
```
One round exits with 0 when every service is `up`, 1 when one is not, and 2 for a configuration it
refuses. With `--interval` it keeps going and replaces the file after every round. The file is
written to `status.json.tmp` and renamed, so a reader never sees half of it; so is `--metrics-out`.
HTTPS answers are checked against the system's CA certificates; `SSL_CERT_FILE` names another bundle (the
staging rehearsal trusts its own CA that way).

## Configuration
```json
{
  "timeout_secs": 5,
  "targets": [
    {"name": "Node",     "kind": "latarisd", "url": "http://127.0.0.1:47432/", "cookie": "~/.lataris/devnet/.cookie"},
    {"name": "Explorer", "kind": "explorer", "url": "http://127.0.0.1:47435"},
    {"name": "Faucet",   "kind": "faucet",   "url": "http://127.0.0.1:47437"},
    {"name": "Pool",     "kind": "pool",     "url": "http://127.0.0.1:47451"},
    {"name": "Website",  "kind": "http",     "url": "https://lataris.com/"},
    {"name": "Seed node 1", "kind": "tcp",   "url": "tcp://seed1.lataris.com:47433"}
  ]
}
```
The deploy kit writes the public testnet's configuration from site.env
(`contrib/deploy/templates/status/status-probe.json`): the website and the documentation (`http`), the
explorer, the faucet and the pool through their public HTTPS addresses, and each seed's P2P port (`tcp`).
- The ports above are the devnet defaults: node RPC 47432, explorer RPC port + 3, faucet RPC port + 5, and the
  pool's stats on its miner port + 1 (devnet 47450 + 1).
- `timeout_secs` (default 5, above 0 and at most 60) applies to every target; a target may set its own
  `timeout_secs`. A service that does not answer in time is `down`.
- `name` is what the page shows, unique. `kind` is one of the six below. `url` is the service's base
  URL (`http://` or `https://`); for `http` the page itself, asked as written; for `tcp`, `tcp://host:port`.
- A `latarisd` target authenticates with the node's `cookie` file (re-read every round, as the node writes
  a new one at each start), or with `user` and `password_env`, the name of an environment variable that
  holds the password. A password in the file itself is refused.

| `kind` | Asks | `up` | `degraded` | `down` |
|---|---|---|---|---|
| `latarisd` | JSON-RPC `gethealth` (`docs/RPC.md`, SPEC [OPS-1]) | `status` is `ok` | `status` is `warning`; the message lists the warning codes (`low_disk`, `no_peers`, `network_inactive`, `stale_tip`, `clock_offset`) | `status` is `error` (the node is stopping after a fatal error), credentials refused, an RPC error, or no answer |
| `explorer` | `GET /api/health` (`docs/EXPLORER.md`) | `ok` is true | `ok` is false: still indexing (the message gives both heights) or refusing a block its node served | not HTTP 200 JSON, or no answer |
| `faucet` | `GET /api/status` (`docs/TESTNET.md`) | answering, no payout problem | `queue.last_error` is set (the faucet's own public message), or its wallet holds less than one payout | not HTTP 200 JSON, or no answer |
| `pool` | `GET /stats` (`docs/POOL.md`) | it has a block template (`job`) | no block template from its node yet | not HTTP 200 JSON, or no answer |
| `http` | `GET` the URL (redirects followed) | HTTP 200 | (never) | any other status, or no answer |
| `tcp` | a TCP connection to the host and port | the connection opens | (never) | refused, the name does not resolve, or no answer |

`ltr-pool` serves `/stats` only on a loopback address and only to a local `Host`, so the probe for a pool
runs on the pool's machine, or reads it through a proxy: the deploy kit's Caddy passes `/stats` on at
`https://pool.lataris.com/stats`.

## `status.json` (schema 1)
```json
{
  "schema": 1,
  "generated_at": 1765100000,
  "overall": "degraded",
  "services": [
    {"name": "Node", "kind": "latarisd", "status": "up", "checked_at": 1765100000, "latency_ms": 4,
     "message": "ok", "details": {"blocks": 42, "tip_age_secs": 30, "peers": 3}},
    {"name": "Pool", "kind": "pool", "status": "degraded", "checked_at": 1765100000, "latency_ms": 2,
     "message": "no block template from its node yet", "details": {"height": null, "workers": 0}}
  ]
}
```
(The figures above show the format; they are not measurements.)

| Field | Meaning |
|---|---|
| `schema` | `1`. A change that removes or renames a field raises it |
| `generated_at` | when the round ended, Unix seconds on the probe's clock |
| `overall` | the worst `status` of all services (`down` over `degraded` over `up`) |
| `services[]` | in the order of the configuration |
| `.name`, `.kind` | from the configuration |
| `.status` | `up`, `degraded` or `down`, by the table above |
| `.checked_at` | when this service was asked, Unix seconds |
| `.latency_ms` | milliseconds from the request to the whole answer; `null` when there was no usable answer |
| `.message` | one short sentence: `ok`, the warning codes, or why it is degraded or down (for example `no answer within 5 s`, `connection refused`, `HTTP 503`, `TLS certificate not accepted`, `the name does not resolve`); it never names a host or an address |
| `.details` | a few facts from the answer, `null` when down: `latarisd` `{blocks, tip_age_secs, peers}`, `explorer` `{height, node_height}`, `faucet` `{network, unpaid, balance_units, amount_units}`, `pool` `{height, workers}`, `http` `{http_status}`, `tcp` `null`; a value the service did not give is `null` |

The file is meant to be published as it is: it carries no URL, address, cookie or password, and of the
node's warnings only the stable codes (their messages can name paths and sizes on the machine). A page
that draws it shows `generated_at`, and treats a file older than a few rounds as "status unknown" rather
than as the last state.

## Metrics (`--metrics-out`)
The round in Prometheus text format, for node_exporter's textfile collector. Every sample is labelled
`service` (the name) and `kind`:

| Metric | |
|---|---|
| `ltr_probe_generated_timestamp_seconds` | when the round ended (no labels) |
| `ltr_probe_status` | 0 up, 1 degraded, 2 down |
| `ltr_probe_latency_seconds` | when there was a usable answer |
| `ltr_probe_faucet_balance_units`, `ltr_probe_faucet_amount_units` | a faucet's confirmed balance and payout |
| `ltr_probe_node_tip_age_seconds`, `ltr_probe_node_peers` | a node's |
| `ltr_probe_height` | an explorer's index, a pool's template or a node's height |

## Tests
`python3 -I scripts/status_probe_test.py` checks every kind against a local stub server (up, degraded,
down, wrong credentials, a slow answer cut off at the timeout, nothing listening), `http` at the URL as
written and `tcp` against a listening and a closed port, failure messages that name no host (a TLS
certificate refused for a host name, a name that does not resolve), the file it writes, the metrics file
(values, escaping, each family declared once), and the configurations it refuses (16 tests).
