"""The JSON-RPC client against a real HTTP server on 127.0.0.1 (a stand-in that speaks the services'
framing: Basic auth, JSON-RPC 2.0, batches, 401 after a restart)."""

from __future__ import annotations

import base64
import json
import tempfile
import threading
import unittest
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Dict, List

from lataris_sdk import (
    AuthError,
    Credentials,
    CredentialsError,
    HttpError,
    InsufficientFundsError,
    JsonRpcClient,
    ResponseError,
    RpcError,
    TransportError,
    WalletClient,
    cookie_auth,
    node_cookie_path,
    parse_cookie,
    read_cookie,
    wallet_cookie_path,
)

from .vectors import A


class FakeService:
    """Accepts one password at a time; ``methods`` maps a method to a result or an error dict."""

    def __init__(self) -> None:
        self.password = "a" * 64
        self.requests: List[Any] = []
        self.status = 200
        self.methods: Dict[str, Any] = {
            "getblockcount": 7,
            "getpeerinfo": [{"pingtime": 0.125}],
            "send": {"error": {"code": -6, "message": "insufficient funds"}},
        }
        service = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args: Any) -> None:  # keep the test output clean
                pass

            def do_POST(self) -> None:  # noqa: N802 (http.server's name)
                body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                # As latarisd and ltr-walletd do: anything but JSON could come from a web page.
                media = self.headers.get("Content-Type", "").split(";")[0].strip().lower()
                if media != "application/json":
                    self._send(415, b"")
                    return
                want = "Basic " + base64.b64encode(f"__cookie__:{service.password}".encode()).decode()
                if self.headers.get("Authorization") != want:
                    self._send(401, b"")
                    return
                if service.status != 200:
                    self._send(service.status, b"overloaded")
                    return
                req = json.loads(body)
                service.requests.append(req)
                answer = [service.answer(r) for r in req] if isinstance(req, list) else service.answer(req)
                self._send(200, json.dumps(answer).encode())

            def _send(self, status: int, data: bytes) -> None:
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def answer(self, req: Dict[str, Any]) -> Dict[str, Any]:
        r = self.methods.get(req["method"], {"error": {"code": -32601, "message": "unknown method"}})
        if isinstance(r, dict) and "error" in r:
            return {"jsonrpc": "2.0", "id": req["id"], "error": r["error"]}
        return {"jsonrpc": "2.0", "id": req["id"], "result": r}

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


class Client(unittest.TestCase):
    def setUp(self) -> None:
        self.svc = FakeService()
        self.dir = tempfile.TemporaryDirectory()
        self.cookie = Path(self.dir.name) / ".cookie"
        self.cookie.write_text(f"__cookie__:{self.svc.password}", encoding="utf-8")

    def tearDown(self) -> None:
        self.svc.close()
        self.dir.cleanup()

    def test_call_with_the_cookie(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        self.assertEqual(c.call("getblockcount"), 7)
        self.assertEqual(self.svc.requests[-1], {"jsonrpc": "2.0", "id": 1, "method": "getblockcount", "params": []})

    def test_fractions_are_decimal_never_float(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        self.assertEqual(c.call("getpeerinfo")[0]["pingtime"], Decimal("0.125"))

    def test_a_restarted_service_is_followed_by_re_reading_the_cookie(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        c.call("getblockcount")
        self.svc.password = "b" * 64  # the service restarted and wrote a new cookie
        self.cookie.write_text(f"__cookie__:{self.svc.password}\n", encoding="utf-8")
        self.assertEqual(c.call("getblockcount"), 7)

    def test_fixed_wrong_credentials_fail_once_without_retry(self) -> None:
        c = JsonRpcClient(self.svc.url, Credentials("__cookie__", "wrong"))
        with self.assertRaises(AuthError) as cm:
            c.call("getblockcount")
        self.assertEqual(cm.exception.status, 401)

    def test_error_codes_map_to_classes(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        with self.assertRaises(InsufficientFundsError) as cm:
            c.call("send", {"address": A, "amount": "1"})
        self.assertEqual(cm.exception.code, -6)
        with self.assertRaises(RpcError) as cm2:
            c.call("nosuchmethod")
        self.assertEqual(cm2.exception.code, -32601)

    def test_batch_keeps_order_and_per_call_errors(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        out = c.batch([("getblockcount", []), ("send", {}), ("getblockcount", None)])
        self.assertEqual(out[0], 7)
        self.assertIsInstance(out[1], InsufficientFundsError)
        self.assertEqual(out[2], 7)

    def test_http_errors_and_unreachable_services(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        self.svc.status = 503
        with self.assertRaises(HttpError) as cm:
            c.call("getblockcount")
        self.assertEqual((cm.exception.status, cm.exception.body), (503, "overloaded"))
        url = self.svc.url
        self.svc.close()
        with self.assertRaises(TransportError):
            JsonRpcClient(url, cookie_auth(self.cookie), timeout=2).call("getblockcount")
        self.svc = FakeService()  # for tearDown

    def test_floats_never_leave_the_client(self) -> None:
        c = JsonRpcClient(self.svc.url, cookie_auth(self.cookie))
        with self.assertRaises(TypeError):
            c.call("send", {"address": A, "amount": 1.5})
        self.assertEqual(self.svc.requests, [])

    def test_wallet_client_sends_amounts_as_decimal_strings(self) -> None:
        self.svc.methods["sendmany"] = {"txid": "00" * 32}
        w = WalletClient(JsonRpcClient(self.svc.url, cookie_auth(self.cookie)), "regtest")
        w.send_many([(A, 150_000_000)], fee_rate=2)
        self.assertEqual(self.svc.requests[-1]["params"], {"outputs": {A: "1.5"}, "fee_rate": 2})
        with self.assertRaises(ValueError):
            w.send_many([(A, 1), (A.upper(), 2)])
        with self.assertRaises(InsufficientFundsError):
            w.send(A, "0.5")
        self.assertEqual(self.svc.requests[-1]["params"], {"address": A, "amount": "0.5"})


class Cookies(unittest.TestCase):
    def test_parse(self) -> None:
        self.assertEqual(parse_cookie("__cookie__:ab\n"), Credentials("__cookie__", "ab"))
        for bad in ("", "nocolon", ":x", "x:", "a:b\nc:d"):
            with self.subTest(bad=bad):
                with self.assertRaises(CredentialsError):
                    parse_cookie(bad)
        self.assertNotIn("ab", repr(Credentials("__cookie__", "ab")))

    def test_missing_file(self) -> None:
        with self.assertRaises(CredentialsError):
            read_cookie("/nonexistent/.cookie")

    def test_default_paths(self) -> None:
        self.assertEqual(node_cookie_path("regtest", "/d"), Path("/d/regtest/.cookie"))
        self.assertEqual(wallet_cookie_path("devnet", data_dir="/d"), Path("/d/devnet/wallet/.cookie"))
        self.assertEqual(wallet_cookie_path("main", wallet_dir="/w"), Path("/w/.cookie"))
        with self.assertRaises(ValueError):
            node_cookie_path("testnet")

    def test_malformed_answers(self) -> None:
        from lataris_sdk.rpc import read_response

        for bad in ([], {"id": 2, "result": 1}, {"id": 1}, {"id": 1, "error": {"code": "x", "message": "m"}}):
            with self.subTest(bad=bad):
                with self.assertRaises(ResponseError):
                    read_response(bad, 1, "m")


if __name__ == "__main__":
    unittest.main()
