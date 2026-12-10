"""Tests of scripts/status_probe.py against a local stub server (no node, no network beyond
127.0.0.1, a few seconds).

  python3 -I scripts/status_probe_test.py
"""
import base64
import http.server
import importlib.util
import json
import pathlib
import socket
import ssl
import tempfile
import threading
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


probe = load("status_probe")

COOKIE = "__cookie__:" + "ab" * 32


def health(status="ok", warnings=()):
    return {"jsonrpc": "2.0", "id": 1, "result": {
        "status": status, "time": 1, "chain": {"chain": "devnet", "blocks": 42, "tip_age_secs": 30},
        "peers": {"connections": 3}, "fatal_error": "disk full at /secret/path" if status == "error" else None,
        "warnings": [{"code": c, "message": f"{c} at /secret/path"} for c in warnings]}}


class Stub:
    """An HTTP server on 127.0.0.1 answering `routes[(method, path)] = (status, body, delay)`; a
    body that is not bytes is sent as JSON. POST / needs the cookie's Basic credentials."""

    def __init__(self):
        self.routes = {}
        self.seen = []
        stub = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def answer(self, method):
                stub.seen.append((method, self.path, self.headers.get("Authorization")))
                if method == "POST":
                    n = int(self.headers.get("Content-Length") or 0)
                    req = json.loads(self.rfile.read(n))
                    assert req["method"] == "gethealth"
                    want = "Basic " + base64.b64encode(COOKIE.encode()).decode()
                    if self.headers.get("Authorization") != want:
                        self.send_response(401)
                        self.end_headers()
                        return
                status, body, delay = stub.routes.get((method, self.path), (404, b"", 0))
                time.sleep(delay)
                data = body if isinstance(body, bytes) else json.dumps(body).encode()
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except OSError:
                    pass  # the probe gave up

            def do_GET(self):
                self.answer("GET")

            def do_POST(self):
                self.answer("POST")

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class Base(unittest.TestCase):
    def setUp(self):
        self.stub = Stub()
        self.dir = tempfile.TemporaryDirectory()
        self.cookie = pathlib.Path(self.dir.name) / ".cookie"
        self.cookie.write_text(COOKIE + "\n")

    def tearDown(self):
        self.stub.close()
        self.dir.cleanup()

    def target(self, kind, timeout=2.0, **extra):
        t = {"name": kind, "kind": kind, "url": self.stub.url + "/", "timeout": timeout}
        if kind == "latarisd":
            t["auth"] = {"cookie": str(self.cookie)}
        t.update(extra)
        t["url"] = t["url"].rstrip("/")
        return t

    def check(self, kind, route, answer, **extra):
        self.stub.routes[route] = answer
        return probe.probe(self.target(kind, **extra))


class Node(Base):
    def test_up_degraded_and_down_follow_gethealth(self):
        e = self.check("latarisd", ("POST", "/"), (200, health(), 0))
        self.assertEqual((e["status"], e["message"]), ("up", "ok"))
        self.assertEqual(e["details"], {"blocks": 42, "tip_age_secs": 30, "peers": 3})
        self.assertIsInstance(e["latency_ms"], int)
        self.assertIsInstance(e["checked_at"], int)
        e = self.check("latarisd", ("POST", "/"), (200, health("warning", ["no_peers", "stale_tip"]), 0))
        self.assertEqual((e["status"], e["message"]), ("degraded", "warnings: no_peers, stale_tip"))
        e = self.check("latarisd", ("POST", "/"), (200, health("error", ["fatal_error"]), 0))
        self.assertEqual(e["status"], "down")
        # The node's own words (paths, sizes) stay out of a file meant to be published.
        self.assertNotIn("secret", json.dumps(e))

    def test_credentials(self):
        self.stub.routes[("POST", "/")] = (200, health(), 0)
        self.cookie.write_text("__cookie__:wrong")
        e = probe.probe(self.target("latarisd"))
        self.assertEqual((e["status"], e["message"]), ("down", "credentials refused (HTTP 401)"))
        self.cookie.unlink()
        e = probe.probe(self.target("latarisd"))
        self.assertEqual(e["status"], "down")
        self.assertIn("cookie file", e["message"])
        # A user and a password from the environment.
        user, pw = COOKIE.split(":")
        t = self.target("latarisd")
        t["auth"] = probe.node_auth({"user": user, "password_env": "PW"}, {"PW": pw}, "t")
        self.assertEqual(probe.probe(t)["status"], "up")

    def test_rpc_errors_and_odd_answers_are_down(self):
        for body, why in [({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "x"}}, "RPC error -32601"),
                          ({"jsonrpc": "2.0", "id": 1, "result": {"status": "fine"}}, "without a status"),
                          (b"<html>", "not JSON")]:
            e = self.check("latarisd", ("POST", "/"), (200, body, 0))
            self.assertEqual(e["status"], "down")
            self.assertIn(why, e["message"])
            self.assertIsNone(e["latency_ms"])


class Services(Base):
    def test_explorer(self):
        route = ("GET", "/api/health")
        e = self.check("explorer", route, (200, {"ok": True, "rejected": None, "height": 9, "node_height": 9}, 0))
        self.assertEqual((e["status"], e["details"]), ("up", {"height": 9, "node_height": 9}))
        e = self.check("explorer", route, (200, {"ok": False, "rejected": None, "height": 5, "node_height": 9}, 0))
        self.assertEqual((e["status"], e["message"]), ("degraded", "indexing: at block 5 of the node's 9"))
        e = self.check("explorer", route, (200, {"ok": False, "rejected": "block 6: bad", "height": 5, "node_height": 9}, 0))
        self.assertEqual(e["status"], "degraded")
        self.assertIn("refusing", e["message"])
        e = self.check("explorer", route, (503, {"error": "x"}, 0))
        self.assertEqual((e["status"], e["message"]), ("down", "HTTP 503"))

    def test_faucet(self):
        route = ("GET", "/api/status")
        ok = {"network": "devnet", "amount_units": 100, "queue": {"unpaid": 0, "last_error": None},
              "wallet": {"balance_units": 1000}}
        e = self.check("faucet", route, (200, ok, 0))
        self.assertEqual(e["status"], "up")
        self.assertEqual(e["details"], {"network": "devnet", "unpaid": 0, "balance_units": 1000, "amount_units": 100,
                                        "budget_units": None, "claimed_hour_units": None})
        limits = dict(ok, limits={"hourly_budget_units": 3000, "claimed_last_hour_units": 3000})
        e = self.check("faucet", route, (200, limits, 0))
        self.assertEqual((e["details"]["budget_units"], e["details"]["claimed_hour_units"]), (3000, 3000))
        odd = dict(ok, limits={"hourly_budget_units": True, "claimed_last_hour_units": "3000"})
        e = self.check("faucet", route, (200, odd, 0))
        self.assertEqual((e["details"]["budget_units"], e["details"]["claimed_hour_units"]), (None, None))
        failing = dict(ok, queue={"unpaid": 2, "last_error": "The last payout round failed."})
        e = self.check("faucet", route, (200, failing, 0))
        self.assertEqual((e["status"], e["message"]), ("degraded", "The last payout round failed."))
        empty = dict(ok, wallet={"balance_units": 99})
        e = self.check("faucet", route, (200, empty, 0))
        self.assertEqual((e["status"], e["message"]), ("degraded", "the faucet's wallet holds less than one payout"))
        unknown = dict(ok, wallet={"balance_units": None})
        self.assertEqual(self.check("faucet", route, (200, unknown, 0))["status"], "up")

    def test_pool(self):
        route = ("GET", "/stats")
        e = self.check("pool", route, (200, {"job": {"height": 7}, "workers": {"connected": 2}}, 0))
        self.assertEqual((e["status"], e["details"]), ("up", {"height": 7, "workers": 2}))
        e = self.check("pool", route, (200, {"job": None, "workers": {"connected": 0}}, 0))
        self.assertEqual(e["status"], "degraded")

    def test_a_slow_service_is_down_after_its_timeout(self):
        start = time.monotonic()
        e = self.check("pool", ("GET", "/stats"), (200, {"job": {"height": 1}}, 1.5), timeout=0.3)
        self.assertLess(time.monotonic() - start, 1.2, "the probe waited past its timeout")
        self.assertEqual((e["status"], e["message"], e["latency_ms"]), ("down", "no answer within 0.3 s", None))

    def test_nothing_listening_is_down(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        e = probe.probe({"name": "x", "kind": "explorer", "url": f"http://127.0.0.1:{port}", "timeout": 1})
        self.assertEqual((e["status"], e["message"]), ("down", "connection refused"))


class WebAndTcp(Base):
    def test_http_is_up_on_200_at_the_url_as_written(self):
        self.stub.routes[("GET", "/why/")] = (200, b"<!doctype html>", 0)
        e = probe.probe({"name": "Website", "kind": "http", "url": self.stub.url + "/why/", "timeout": 2})
        self.assertEqual((e["status"], e["message"], e["details"]), ("up", "ok", {"http_status": 200}))
        self.assertEqual(self.stub.seen[-1][:2], ("GET", "/why/"))
        e = probe.probe({"name": "Website", "kind": "http", "url": self.stub.url + "/gone", "timeout": 2})
        self.assertEqual((e["status"], e["message"], e["details"]), ("down", "HTTP 404", None))
        self.stub.routes[("GET", "/")] = (503, b"", 0)
        e = probe.probe({"name": "Site", "kind": "http", "url": self.stub.url + "/", "timeout": 2})
        self.assertEqual((e["status"], e["message"]), ("down", "HTTP 503"))

    def test_tcp_is_up_when_the_port_accepts(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        s.listen(1)
        port = s.getsockname()[1]
        try:
            e = probe.probe({"name": "Seed", "kind": "tcp", "url": f"tcp://127.0.0.1:{port}", "timeout": 2})
            self.assertEqual((e["status"], e["message"], e["details"]), ("up", "ok", None))
            self.assertIsInstance(e["latency_ms"], int)
        finally:
            s.close()
        e = probe.probe({"name": "Seed", "kind": "tcp", "url": f"tcp://127.0.0.1:{port}", "timeout": 2})
        self.assertEqual((e["status"], e["message"], e["latency_ms"]), ("down", "connection refused", None))

    def test_tcp_endpoints(self):
        self.assertEqual(probe.tcp_endpoint("tcp://seed1.example:47433"), ("seed1.example", 47433))
        self.assertEqual(probe.tcp_endpoint("tcp://[2001:db8::1]:47433"), ("2001:db8::1", 47433))
        for bad in ("tcp://host", "http://host:1", "tcp://:1", "tcp://h:1/x", "tcp://h:99999", "tcp://u@h:1"):
            self.assertIsNone(probe.tcp_endpoint(bad), bad)

    def test_failure_messages_name_no_host(self):
        e = ssl.SSLCertVerificationError(1, "certificate verify failed")
        e.verify_message = "Hostname mismatch, certificate is not valid for 'secret.example'."
        self.assertEqual(probe.why_unreachable(e, 5), "TLS certificate not accepted")
        self.assertEqual(probe.why_unreachable(socket.gaierror(-2, "Name or service not known"), 5),
                         "the name does not resolve")
        self.assertEqual(probe.why_unreachable(socket.timeout(), 2.5), "no answer within 2.5 s")


class File(Base):
    def test_writes_one_publishable_status_json(self):
        self.stub.routes[("POST", "/")] = (200, health(), 0)
        self.stub.routes[("GET", "/stats")] = (200, {"job": None}, 0)
        cfg = pathlib.Path(self.dir.name) / "probe.json"
        out = pathlib.Path(self.dir.name) / "status.json"
        cfg.write_text(json.dumps({"timeout_secs": 2, "targets": [
            {"name": "Node", "kind": "latarisd", "url": self.stub.url + "/", "cookie": str(self.cookie)},
            {"name": "Pool", "kind": "pool", "url": self.stub.url},
        ]}))
        self.assertEqual(probe.main(["--config", str(cfg), "--out", str(out)]), 1, "not all up")
        doc = json.loads(out.read_text())
        self.assertEqual(doc["schema"], 1)
        self.assertEqual(doc["overall"], "degraded")
        self.assertEqual([(s["name"], s["status"]) for s in doc["services"]], [("Node", "up"), ("Pool", "degraded")])
        self.assertEqual(set(doc["services"][0]), {"name", "kind", "status", "checked_at", "latency_ms", "message", "details"})
        text = out.read_text()
        for private in (self.stub.url, "127.0.0.1", "__cookie__", str(self.cookie)):
            self.assertNotIn(private, text)
        self.assertFalse(out.with_name("status.json.tmp").exists())

    def test_writes_metrics_for_the_alert_rules(self):
        self.stub.routes[("GET", "/api/status")] = (200, {
            "network": "devnet", "amount_units": 100000000, "queue": {"unpaid": 0, "last_error": None},
            "wallet": {"balance_units": 250000000},
            "limits": {"hourly_budget_units": 3000000000, "claimed_last_hour_units": 1200000000}}, 0)
        self.stub.routes[("POST", "/")] = (200, health(), 0)
        cfg = pathlib.Path(self.dir.name) / "probe.json"
        out = pathlib.Path(self.dir.name) / "status.json"
        prom = pathlib.Path(self.dir.name) / "ltr_status.prom"
        cfg.write_text(json.dumps({"targets": [
            {"name": 'Faucet "main"', "kind": "faucet", "url": self.stub.url},
            {"name": "Node", "kind": "latarisd", "url": self.stub.url, "cookie": str(self.cookie)},
            {"name": "Gone", "kind": "explorer", "url": self.stub.url + "/nothing"},
        ]}))
        self.assertEqual(probe.main(["--config", str(cfg), "--out", str(out), "--metrics-out", str(prom)]), 1)
        text = prom.read_text()
        lines = set(text.splitlines())
        doc = json.loads(out.read_text())
        self.assertIn(f"ltr_probe_generated_timestamp_seconds {doc['generated_at']}", lines)
        self.assertIn('ltr_probe_status{service="Faucet \\"main\\"",kind="faucet"} 0', lines)
        self.assertIn('ltr_probe_faucet_balance_units{service="Faucet \\"main\\"",kind="faucet"} 250000000', lines)
        self.assertIn('ltr_probe_faucet_amount_units{service="Faucet \\"main\\"",kind="faucet"} 100000000', lines)
        self.assertIn('ltr_probe_faucet_budget_units{service="Faucet \\"main\\"",kind="faucet"} 3000000000', lines)
        self.assertIn('ltr_probe_faucet_claimed_hour_units{service="Faucet \\"main\\"",kind="faucet"} 1200000000', lines)
        self.assertIn('ltr_probe_status{service="Node",kind="latarisd"} 0', lines)
        self.assertIn('ltr_probe_node_tip_age_seconds{service="Node",kind="latarisd"} 30', lines)
        self.assertIn('ltr_probe_node_peers{service="Node",kind="latarisd"} 3', lines)
        self.assertIn('ltr_probe_height{service="Node",kind="latarisd"} 42', lines)
        self.assertIn('ltr_probe_status{service="Gone",kind="explorer"} 2', lines)
        self.assertNotIn('ltr_probe_latency_seconds{service="Gone"', text)
        # Every family is declared once, before its samples.
        for fam in ("ltr_probe_status", "ltr_probe_faucet_balance_units"):
            self.assertEqual(text.count(f"# TYPE {fam} gauge"), 1)
            self.assertLess(text.index(f"# TYPE {fam} gauge"), text.index(fam + "{"))
        self.assertFalse(prom.with_name("ltr_status.prom.tmp").exists())
        self.assertNotIn(self.stub.url, text)

    def test_overall_is_the_worst(self):
        s = lambda *states: [{"status": x} for x in states]  # noqa: E731
        self.assertEqual(probe.overall(s("up", "up")), "up")
        self.assertEqual(probe.overall(s("up", "degraded")), "degraded")
        self.assertEqual(probe.overall(s("degraded", "down", "up")), "down")

    def test_refuses_bad_configs(self):
        cfg = pathlib.Path(self.dir.name) / "probe.json"
        bad = [
            {"targets": []},
            {"targets": [{"name": "a", "kind": "wallet", "url": "http://x"}]},
            {"targets": [{"name": "a", "kind": "pool", "url": "ftp://x"}]},
            {"targets": [{"name": "a", "kind": "pool", "url": "http://x"}, {"name": "a", "kind": "pool", "url": "http://y"}]},
            {"targets": [{"name": "a", "kind": "latarisd", "url": "http://x", "user": "u", "password": "p"}]},
            {"targets": [{"name": "a", "kind": "latarisd", "url": "http://x"}]},
            {"targets": [{"name": "a", "kind": "latarisd", "url": "http://x", "user": "u", "password_env": "UNSET_X"}]},
            {"timeout_secs": 0, "targets": [{"name": "a", "kind": "pool", "url": "http://x"}]},
            {"targets": [{"name": "a", "kind": "pool", "url": "http://x", "timeout_secs": 600}]},
            {"targets": [{"name": "a", "kind": "tcp", "url": "http://x:1"}]},
            {"targets": [{"name": "a", "kind": "tcp", "url": "tcp://x"}]},
            {"targets": [{"name": "a", "kind": "http", "url": "tcp://x:1"}]},
        ]
        for c in bad:
            cfg.write_text(json.dumps(c))
            with self.subTest(c), self.assertRaises(probe.ConfigError):
                probe.load_config(cfg, env={})
        self.assertEqual(probe.main(["--config", str(cfg), "--out", str(cfg) + ".out"]), 2)


if __name__ == "__main__":
    unittest.main()
