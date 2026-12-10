"""The status probe (docs/STATUS.md): asks each configured service whether it is well, with a
timeout, and writes one status.json for a status page to draw.

  python3 -I scripts/status_probe.py --config probe.json --out status.json             (once)
  python3 -I scripts/status_probe.py --config probe.json --out status.json --interval 60
  python3 -I scripts/status_probe.py --config probe.json --out status.json --metrics-out ltr_status.prom

Kinds of target, and what each is asked:
  latarisd  JSON-RPC `gethealth` (SPEC [OPS-1]), with the node's cookie file or a user whose
            password is read from an environment variable (never from the config file)
  explorer  GET /api/health
  faucet    GET /api/status
  pool      GET /stats (ltr-pool's stats server answers only on loopback: run the probe there, or
            through a reverse proxy that passes /stats on, as the deploy kit's pool site does)
  http      GET the URL itself: a web page or static site answers 200
  tcp       a TCP connection to tcp://host:port opens (a seed node's P2P port)

Each service is `up`, `degraded` or `down`, with when it was checked, how long it took to answer
and a short message. status.json carries no URL, address or credential: it can be published as
it is. --metrics-out also writes the round in Prometheus text format, for node_exporter's
textfile collector (alert rules in contrib/deploy). The deploy kit (contrib/deploy/README.md)
runs it on a systemd timer; elsewhere, where it runs and who publishes it is the operator's choice.
HTTPS answers are checked against the system's CA certificates (SSL_CERT_FILE names another bundle).
Standard library only.
"""
import argparse
import base64
import json
import os
import pathlib
import socket
import ssl
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SCHEMA = 1
KINDS = ("latarisd", "explorer", "faucet", "pool", "http", "tcp")
STATES = ("up", "degraded", "down")
DEFAULT_TIMEOUT = 5.0
MAX_BODY = 1 << 20


class ConfigError(Exception):
    """A configuration the probe refuses."""


class Down(Exception):
    """The service did not give a usable answer; the message says why."""


def load_config(path, env=None):
    """The targets of a JSON config file, checked: `{"timeout_secs": 5, "targets": [...]}`."""
    env = os.environ if env is None else env
    try:
        cfg = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        raise ConfigError(f"{path}: {e}") from e
    if not isinstance(cfg, dict) or not isinstance(cfg.get("targets"), list) or not cfg["targets"]:
        raise ConfigError(f"{path}: needs a non-empty 'targets' list")
    timeout = cfg.get("timeout_secs", DEFAULT_TIMEOUT)
    if not isinstance(timeout, (int, float)) or not 0 < timeout <= 60:
        raise ConfigError("timeout_secs must be a number of seconds above 0, at most 60")
    targets, names = [], set()
    for i, t in enumerate(cfg["targets"]):
        where = f"targets[{i}]"
        if not isinstance(t, dict):
            raise ConfigError(f"{where}: not an object")
        name, kind, url = t.get("name"), t.get("kind"), t.get("url")
        if not isinstance(name, str) or not name.strip():
            raise ConfigError(f"{where}: needs a name")
        if name in names:
            raise ConfigError(f"{where}: name {name!r} used twice")
        names.add(name)
        if kind not in KINDS:
            raise ConfigError(f"{where}: kind must be one of {', '.join(KINDS)}")
        if kind == "tcp":
            if not isinstance(url, str) or tcp_endpoint(url) is None:
                raise ConfigError(f"{where}: a tcp target's url is tcp://host:port")
        elif not isinstance(url, str) or not url.startswith(("http://", "https://")):
            raise ConfigError(f"{where}: url must start with http:// or https://")
        if "password" in t:
            raise ConfigError(f"{where}: put the password in an environment variable and name it in password_env")
        own = t.get("timeout_secs", timeout)
        if not isinstance(own, (int, float)) or not 0 < own <= 60:
            raise ConfigError(f"{where}: timeout_secs must be a number of seconds above 0, at most 60")
        # An http target is asked at its URL as written; the others get their API path appended.
        target = {"name": name, "kind": kind, "url": url if kind == "http" else url.rstrip("/"),
                  "timeout": float(own)}
        if kind == "latarisd":
            target["auth"] = node_auth(t, env, where)
        targets.append(target)
    return targets


def node_auth(t, env, where):
    """The Basic credentials for a node: its cookie file (`user:password`, re-read every round as
    the node writes a new one at each start) or `user` and the variable `password_env`."""
    if "cookie" in t:
        return {"cookie": str(pathlib.Path(t["cookie"]).expanduser())}
    if "user" in t and "password_env" in t:
        password = env.get(t["password_env"])
        if password is None:
            raise ConfigError(f"{where}: environment variable {t['password_env']} is not set")
        return {"basic": f"{t['user']}:{password}"}
    raise ConfigError(f"{where}: a latarisd target needs 'cookie', or 'user' and 'password_env'")


def tcp_endpoint(url):
    """`(host, port)` of `tcp://host:port` (IPv6 in brackets), or None."""
    if not url.startswith("tcp://"):
        return None
    try:
        u = urllib.parse.urlsplit(url)
        port = u.port
    except ValueError:
        return None
    if not u.hostname or port is None or u.path not in ("", "/") or u.query or u.fragment or u.username:
        return None
    return u.hostname, port


def why_unreachable(reason, timeout):
    """A short reason for a failed connection, naming no host or address (the file is published,
    and a TLS error can quote the host name)."""
    if isinstance(reason, (TimeoutError, socket.timeout)):
        return f"no answer within {timeout:g} s"
    if isinstance(reason, ConnectionRefusedError):
        return "connection refused"
    if isinstance(reason, ssl.SSLCertVerificationError):
        return "TLS certificate not accepted"
    if isinstance(reason, ssl.SSLError):
        return "TLS handshake failed"
    if isinstance(reason, socket.gaierror):
        return "the name does not resolve"
    if isinstance(reason, OSError):
        return f"unreachable: {reason.strerror or reason.__class__.__name__}"
    return "unreachable"


def request(url, timeout, data=None, headers=None):
    """`(status, body, seconds)` of one request (redirects followed). Raises Down when no answer
    came."""
    req = urllib.request.Request(url, data=data, headers=headers or {}, method="POST" if data else "GET")
    start = time.monotonic()
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:  # noqa: S310 (http/https only, checked)
            status, body = r.status, r.read(MAX_BODY + 1)
    except urllib.error.HTTPError as e:
        status, body = e.code, b""
        e.close()
    except (TimeoutError, socket.timeout):
        raise Down(f"no answer within {timeout:g} s") from None
    except urllib.error.URLError as e:
        raise Down(why_unreachable(e.reason, timeout)) from None
    except (ConnectionError, OSError) as e:
        if isinstance(e, ssl.SSLError):
            raise Down(why_unreachable(e, timeout)) from None
        raise Down(f"connection failed: {e.__class__.__name__}") from None
    return status, body, time.monotonic() - start


def fetch(url, timeout, data=None, headers=None):
    """`(status, parsed JSON, seconds)`. Raises Down when no JSON answer came."""
    status, body, seconds = request(url, timeout, data, headers)
    if status == 401:
        raise Down("credentials refused (HTTP 401)")
    if status != 200:
        raise Down(f"HTTP {status}")
    if len(body) > MAX_BODY:
        raise Down("answer too large")
    try:
        return status, json.loads(body), seconds
    except ValueError:
        raise Down("the answer is not JSON") from None


def check_latarisd(t):
    auth = t["auth"]
    if "cookie" in auth:
        try:
            cred = pathlib.Path(auth["cookie"]).read_text(encoding="utf-8").strip()
        except OSError:
            raise Down("the node's cookie file cannot be read (is the node running?)") from None
    else:
        cred = auth["basic"]
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "gethealth", "params": []}).encode()
    headers = {"Content-Type": "application/json",
               "Authorization": "Basic " + base64.b64encode(cred.encode()).decode()}
    _, v, seconds = fetch(t["url"] + "/", t["timeout"], body, headers)
    if not isinstance(v, dict):
        raise Down("not a JSON-RPC answer")
    if v.get("error"):
        code = v["error"].get("code") if isinstance(v["error"], dict) else None
        raise Down(f"gethealth failed (RPC error {code})")
    h = v.get("result")
    if not isinstance(h, dict) or h.get("status") not in ("ok", "warning", "error"):
        raise Down("gethealth answered without a status")
    chain = h.get("chain") or {}
    peers = h.get("peers") or {}
    details = {"blocks": chain.get("blocks"), "tip_age_secs": chain.get("tip_age_secs"),
               "peers": peers.get("connections")}
    # Only the stable warning codes: their messages may name paths or sizes of the machine.
    codes = [w.get("code") for w in h.get("warnings") or [] if isinstance(w, dict)]
    if h["status"] == "error":
        return "down", "the node stopped after a fatal error", details, seconds
    if h["status"] == "warning":
        return "degraded", "warnings: " + ", ".join(str(c) for c in codes), details, seconds
    return "up", "ok", details, seconds


def check_explorer(t):
    _, v, seconds = fetch(t["url"] + "/api/health", t["timeout"])
    if not isinstance(v, dict) or "ok" not in v:
        raise Down("/api/health answered without 'ok'")
    details = {"height": v.get("height"), "node_height": v.get("node_height")}
    if v["ok"] is True:
        return "up", "ok", details, seconds
    if v.get("rejected"):
        return "degraded", "refusing a block its node served (see the explorer's /api/health)", details, seconds
    return "degraded", f"indexing: at block {v.get('height')} of the node's {v.get('node_height')}", details, seconds


def check_faucet(t):
    _, v, seconds = fetch(t["url"] + "/api/status", t["timeout"])
    if not isinstance(v, dict):
        raise Down("/api/status is not an object")
    queue, wallet, limits = v.get("queue") or {}, v.get("wallet") or {}, v.get("limits") or {}
    balance, amount = wallet.get("balance_units"), v.get("amount_units")
    budget, claimed = limits.get("hourly_budget_units"), limits.get("claimed_last_hour_units")
    details = {"network": v.get("network"), "unpaid": queue.get("unpaid"),
               "balance_units": balance if isinstance(balance, int) else None,
               "amount_units": amount if isinstance(amount, int) else None,
               "budget_units": budget if isinstance(budget, int) and not isinstance(budget, bool) else None,
               "claimed_hour_units": claimed if isinstance(claimed, int) and not isinstance(claimed, bool) else None}
    if queue.get("last_error"):
        return "degraded", str(queue["last_error"]), details, seconds
    if isinstance(balance, int) and isinstance(amount, int) and balance < amount:
        return "degraded", "the faucet's wallet holds less than one payout", details, seconds
    return "up", "ok", details, seconds


def check_pool(t):
    _, v, seconds = fetch(t["url"] + "/stats", t["timeout"])
    if not isinstance(v, dict):
        raise Down("/stats is not an object")
    job = v.get("job")
    details = {"height": job.get("height") if isinstance(job, dict) else None,
               "workers": (v.get("workers") or {}).get("connected")}
    if not job:
        return "degraded", "no block template from its node yet", details, seconds
    return "up", "ok", details, seconds


def check_http(t):
    status, _, seconds = request(t["url"], t["timeout"])
    if status != 200:
        raise Down(f"HTTP {status}")
    return "up", "ok", {"http_status": status}, seconds


def check_tcp(t):
    host, port = tcp_endpoint(t["url"])
    start = time.monotonic()
    try:
        with socket.create_connection((host, port), timeout=t["timeout"]):
            seconds = time.monotonic() - start
    except OSError as e:
        raise Down(why_unreachable(e, t["timeout"])) from None
    return "up", "ok", None, seconds


CHECKS = {"latarisd": check_latarisd, "explorer": check_explorer, "faucet": check_faucet, "pool": check_pool,
          "http": check_http, "tcp": check_tcp}


def probe(t, now=time.time):
    """One target's entry."""
    checked_at = int(now())
    try:
        state, message, details, seconds = CHECKS[t["kind"]](t)
        latency = round(seconds * 1000)
    except Down as e:
        state, message, details, latency = "down", str(e), None, None
    return {"name": t["name"], "kind": t["kind"], "status": state, "checked_at": checked_at,
            "latency_ms": latency, "message": message, "details": details}


def overall(services):
    """The worst state of any service."""
    return max((s["status"] for s in services), key=STATES.index, default="down")


def write_atomically(path, text):
    """Replace `path` with `text` so a reader never sees half a file (world-readable: both files
    are meant to be published or scraped)."""
    path = pathlib.Path(path)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(text, encoding="utf-8")
    os.chmod(tmp, 0o644)
    os.replace(tmp, path)


def label(value):
    """A Prometheus label value, escaped."""
    return str(value).replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")


def metrics_text(doc):
    """The round in Prometheus text format: when it ended, each service's state (0 up, 1 degraded,
    2 down) and latency, and the figures alerts need (a faucet's balance, payout and hourly budget, a node's tip
    age and peers, an explorer's and a pool's height)."""
    families = {
        "ltr_probe_generated_timestamp_seconds": ("gauge", "When the status probe's last round ended.", []),
        "ltr_probe_status": ("gauge", "Each service's state: 0 up, 1 degraded, 2 down.", []),
        "ltr_probe_latency_seconds": ("gauge", "Seconds from the request to the whole answer.", []),
        "ltr_probe_faucet_balance_units": ("gauge", "The faucet wallet's confirmed balance, in units.", []),
        "ltr_probe_faucet_amount_units": ("gauge", "The faucet's payout per claim, in units.", []),
        "ltr_probe_faucet_budget_units": ("gauge", "The faucet's hourly budget, in units.", []),
        "ltr_probe_faucet_claimed_hour_units": ("gauge", "Units the faucet granted in the last hour.", []),
        "ltr_probe_node_tip_age_seconds": ("gauge", "Seconds since the node's tip block's time.", []),
        "ltr_probe_node_peers": ("gauge", "The node's connected peers.", []),
        "ltr_probe_height": ("gauge", "The height a service reports (explorer index, pool template, node).", []),
    }
    families["ltr_probe_generated_timestamp_seconds"][2].append(("", doc["generated_at"]))
    for s in doc["services"]:
        lab = f'{{service="{label(s["name"])}",kind="{label(s["kind"])}"}}'
        families["ltr_probe_status"][2].append((lab, STATES.index(s["status"])))
        if s["latency_ms"] is not None:
            families["ltr_probe_latency_seconds"][2].append((lab, s["latency_ms"] / 1000))
        d = s["details"] or {}
        for key, family in (("balance_units", "ltr_probe_faucet_balance_units"),
                            ("amount_units", "ltr_probe_faucet_amount_units"),
                            ("budget_units", "ltr_probe_faucet_budget_units"),
                            ("claimed_hour_units", "ltr_probe_faucet_claimed_hour_units"),
                            ("tip_age_secs", "ltr_probe_node_tip_age_seconds"),
                            ("peers", "ltr_probe_node_peers"),
                            ("height", "ltr_probe_height"),
                            ("blocks", "ltr_probe_height")):
            v = d.get(key)
            if isinstance(v, (int, float)) and not isinstance(v, bool):
                families[family][2].append((lab, v))
    lines = []
    for name, (kind, help_text, samples) in families.items():
        if not samples:
            continue
        lines += [f"# HELP {name} {help_text}", f"# TYPE {name} {kind}"]
        lines += [f"{name}{lab} {v}" for lab, v in samples]
    return "\n".join(lines) + "\n"


def run_once(targets, out, now=time.time, metrics_out=None):
    """Probe every target and replace `out` (and `metrics_out`, if given) with the result."""
    services = [probe(t, now) for t in targets]
    doc = {"schema": SCHEMA, "generated_at": int(now()), "overall": overall(services), "services": services}
    write_atomically(out, json.dumps(doc, indent=2, ensure_ascii=False) + "\n")
    if metrics_out:
        write_atomically(metrics_out, metrics_text(doc))
    return doc


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--config", required=True, help="JSON file of targets (docs/STATUS.md)")
    ap.add_argument("--out", required=True, help="status.json to write")
    ap.add_argument("--interval", type=float, default=0,
                    help="seconds between rounds (0, the default: one round and exit)")
    ap.add_argument("--metrics-out",
                    help="also write the round in Prometheus text format (for node_exporter's textfile collector)")
    args = ap.parse_args(argv)
    try:
        targets = load_config(args.config)
    except ConfigError as e:
        print(f"status_probe: {e}", file=sys.stderr)
        return 2
    while True:
        doc = run_once(targets, args.out, metrics_out=args.metrics_out)
        if args.interval <= 0:
            return 0 if doc["overall"] == "up" else 1
        time.sleep(max(args.interval, 1))


if __name__ == "__main__":
    sys.exit(main())
