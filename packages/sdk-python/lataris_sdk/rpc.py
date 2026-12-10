"""JSON-RPC 2.0 over HTTP with Basic auth, for ``latarisd`` (docs/RPC.md) and ``ltr-walletd``
(docs/WALLET.md), with the services' cookie files.

Only the standard library (``urllib``): no third-party HTTP client. Both services listen on loopback
and speak plain HTTP; the cookie is the key to the whole API (the wallet's can spend), so keep the
client on the same machine as the service, or behind your own authenticated tunnel.
"""

from __future__ import annotations

import base64
import json
import os
import socket
import urllib.error
import urllib.request
from dataclasses import dataclass
from decimal import Decimal
from pathlib import Path
from typing import Any, Callable, Dict, List, Mapping, Optional, Sequence, Union

from .errors import (
    AuthError,
    CredentialsError,
    HttpError,
    LtrError,
    ResponseError,
    RpcError,
    TransportError,
    rpc_error,
)
from .network import DEFAULT_RPC_PORT, DEFAULT_WALLET_PORT, check_network

_BODY_SNIPPET = 500
DEFAULT_TIMEOUT = 30.0


@dataclass(frozen=True)
class Credentials:
    """HTTP Basic credentials: for a cookie file, ``__cookie__`` and the hex after the colon."""

    username: str
    password: str

    def __repr__(self) -> str:  # never print the password
        return f"Credentials(username={self.username!r}, password=<hidden>)"


#: Credentials, or a function that reads them (a cookie file, which is new each time the service
#: starts). A function is called for the first request and again once after a 401.
CredentialSource = Union[Credentials, Callable[[], Credentials]]


def default_data_dir() -> Path:
    """``~/.lataris``, the services' default base directory."""
    return Path.home() / ".lataris"


def node_cookie_path(network: str, data_dir: Optional[os.PathLike] = None) -> Path:
    """The node's cookie file: ``<datadir>/<network>/.cookie`` (docs/RPC.md)."""
    return Path(data_dir or default_data_dir()) / check_network(network) / ".cookie"


def wallet_cookie_path(
    network: str, wallet_dir: Optional[os.PathLike] = None, data_dir: Optional[os.PathLike] = None
) -> Path:
    """The wallet service's cookie file: ``<walletdir>/.cookie``, by default
    ``<datadir>/<network>/wallet/.cookie`` (docs/WALLET.md)."""
    base = Path(wallet_dir) if wallet_dir else Path(data_dir or default_data_dir()) / check_network(network) / "wallet"
    return base / ".cookie"


def parse_cookie(text: str) -> Credentials:
    """Credentials from a cookie file's text (``__cookie__:<hex>``, or any ``user:password``)."""
    line = text.strip()
    colon = line.find(":")
    if colon < 1 or colon == len(line) - 1 or "\n" in line or "\r" in line:
        raise CredentialsError("the cookie file does not hold one user:password line")
    return Credentials(line[:colon], line[colon + 1 :])


def read_cookie(path: os.PathLike) -> Credentials:
    """Read a cookie file. ``CredentialsError`` when it is missing or malformed."""
    try:
        text = Path(path).read_text(encoding="utf-8")
    except OSError as e:
        raise CredentialsError(f"cannot read {path}: is the service running, and is this its data directory?") from e
    return parse_cookie(text)


def cookie_auth(path: os.PathLike) -> Callable[[], Credentials]:
    """A credential source that reads ``path`` for the first call and again after a 401, so the client
    follows a service that restarted (and wrote a new cookie) without being restarted itself."""
    return lambda: read_cookie(path)


def _reject_float(value: Any) -> Any:
    raise TypeError("pass amounts as decimal strings of LTR (format_ltr), never float or Decimal")


def to_json(value: Any) -> str:
    """JSON for a request body. A ``float`` (or ``Decimal``) is refused: amounts travel as decimal
    strings of LTR. Beware that the wallet service reads a bare integer amount as whole LTR, not
    units: convert units with ``format_ltr`` (the ``WalletClient`` methods do)."""

    def check(v: Any) -> Any:
        if isinstance(v, (float, Decimal)):
            _reject_float(v)
        if isinstance(v, dict):
            return {k: check(x) for k, x in v.items()}
        if isinstance(v, (list, tuple)):
            return [check(x) for x in v]
        return v

    return json.dumps(check(value), separators=(",", ":"), ensure_ascii=False)


def read_response(body: Any, request_id: int, method: str) -> Any:
    """Check one JSON-RPC response object and return its result, or raise its error."""
    if not isinstance(body, dict):
        raise ResponseError(f"{method}: the answer is not a JSON-RPC response")
    if body.get("id") != request_id:
        raise ResponseError(f"{method}: the answer is for another request (id {body.get('id')!r})")
    err = body.get("error")
    if err is not None:
        if not isinstance(err, dict) or not isinstance(err.get("code"), int) or not isinstance(err.get("message"), str):
            raise ResponseError(f"{method}: malformed error in the answer")
        raise rpc_error(err["code"], err["message"], method)
    if "result" not in body:
        raise ResponseError(f"{method}: the answer has neither a result nor an error")
    return body["result"]


Params = Union[Sequence[Any], Mapping[str, Any]]


class JsonRpcClient:
    """A JSON-RPC 2.0 client for ``latarisd`` or ``ltr-walletd`` (``POST /`` with Basic auth).

    Numbers with a fraction in answers (``pingtime``, for example) are read as ``Decimal``, never
    ``float``; amounts come as decimal strings with integer ``*_units`` beside them.
    """

    def __init__(self, url: str, auth: Optional[CredentialSource] = None, timeout: float = DEFAULT_TIMEOUT) -> None:
        self.url = url
        self._auth = auth
        self._timeout = timeout
        self._credentials: Optional[Credentials] = None
        self._next_id = 1

    def _headers(self, fresh: bool) -> Dict[str, str]:
        h = {"Content-Type": "application/json", "Accept": "application/json"}
        if self._auth is None:
            return h
        if isinstance(self._auth, Credentials):
            self._credentials = self._auth
        elif fresh or self._credentials is None:
            self._credentials = self._auth()
        token = f"{self._credentials.username}:{self._credentials.password}".encode("utf-8")
        h["Authorization"] = "Basic " + base64.b64encode(token).decode("ascii")
        return h

    def _post(self, body: str, what: str, timeout: Optional[float]) -> Any:
        retried = False
        while True:
            req = urllib.request.Request(self.url, data=body.encode("utf-8"), headers=self._headers(retried), method="POST")
            try:
                with urllib.request.urlopen(req, timeout=timeout or self._timeout) as r:
                    status, raw = r.status, r.read()
            except urllib.error.HTTPError as e:
                with e:
                    status, raw = e.code, e.read()
            except (socket.timeout, TimeoutError) as e:
                raise TransportError(self.url, f"{what}: no answer from {self.url} in time", timed_out=True) from e
            except urllib.error.URLError as e:
                timed_out = isinstance(e.reason, (socket.timeout, TimeoutError))
                msg = "no answer from {} in time" if timed_out else "cannot reach {}"
                raise TransportError(self.url, f"{what}: " + msg.format(self.url), timed_out=timed_out) from e
            except OSError as e:
                raise TransportError(self.url, f"{what}: cannot reach {self.url}") from e
            snippet = raw[:_BODY_SNIPPET].decode("utf-8", "replace")
            if status == 401:
                if callable(self._auth) and not retried:
                    retried = True
                    continue
                raise AuthError(401, f"{what}: the credentials were refused (401)", snippet)
            if status != 200:
                raise HttpError(status, f"{what}: HTTP {status} from {self.url}", snippet)
            try:
                return json.loads(raw.decode("utf-8"), parse_float=Decimal)
            except (UnicodeDecodeError, ValueError) as e:
                raise ResponseError(f"{what}: the answer is not JSON") from e

    def call(self, method: str, params: Optional[Params] = None, timeout: Optional[float] = None) -> Any:
        """Call ``method``; returns its result, or raises an ``LtrError`` subclass (``RpcError`` for an
        error answer). The node takes positional parameters only; the wallet service also named ones."""
        request_id = self._next_id
        self._next_id += 1
        p: Any = [] if params is None else (dict(params) if isinstance(params, Mapping) else list(params))
        body = to_json({"jsonrpc": "2.0", "id": request_id, "method": method, "params": p})
        return read_response(self._post(body, method, timeout), request_id, method)

    def batch(self, calls: Sequence[tuple], timeout: Optional[float] = None) -> List[Union[Any, RpcError]]:
        """Several ``(method, params)`` calls in one request. Each answer is the result, or the
        ``RpcError`` of that call; a malformed answer raises ``ResponseError`` for the whole batch."""
        if not calls:
            return []
        ids = []
        reqs = []
        for method, params in calls:
            ids.append(self._next_id)
            reqs.append({"jsonrpc": "2.0", "id": self._next_id, "method": method, "params": params or []})
            self._next_id += 1
        answer = self._post(to_json(reqs), "batch", timeout)
        if not isinstance(answer, list):
            raise ResponseError("batch: the answer is not a list")
        by_id = {a.get("id"): a for a in answer if isinstance(a, dict)}
        out: List[Union[Any, RpcError]] = []
        for request_id, (method, _) in zip(ids, calls):
            if request_id not in by_id:
                raise ResponseError(f"batch: no answer for {method}")
            try:
                out.append(read_response(by_id[request_id], request_id, method))
            except RpcError as e:
                out.append(e)
        return out


def local_url(port: int, host: str = "127.0.0.1") -> str:
    """``http://<host>:<port>/``."""
    return f"http://{host}:{port}/"


def node_client(
    network: str, data_dir: Optional[os.PathLike] = None, port: Optional[int] = None, timeout: float = DEFAULT_TIMEOUT
) -> JsonRpcClient:
    """A client for the local node of ``network``, authenticated by its cookie file."""
    port = port or DEFAULT_RPC_PORT[check_network(network)]
    return JsonRpcClient(local_url(port), cookie_auth(node_cookie_path(network, data_dir)), timeout)


def wallet_client(
    network: str,
    wallet_dir: Optional[os.PathLike] = None,
    data_dir: Optional[os.PathLike] = None,
    port: Optional[int] = None,
    timeout: float = DEFAULT_TIMEOUT,
) -> JsonRpcClient:
    """A client for the local ``ltr-walletd`` of ``network``, authenticated by its cookie file."""
    port = port or DEFAULT_WALLET_PORT[check_network(network)]
    return JsonRpcClient(local_url(port), cookie_auth(wallet_cookie_path(network, wallet_dir, data_dir)), timeout)


__all__ = [
    "Credentials",
    "CredentialSource",
    "JsonRpcClient",
    "LtrError",
    "cookie_auth",
    "default_data_dir",
    "local_url",
    "node_client",
    "node_cookie_path",
    "parse_cookie",
    "read_cookie",
    "read_response",
    "to_json",
    "wallet_client",
    "wallet_cookie_path",
]
