"""Demo shop: catalog, carts, orders, checkout. Stdlib HTTP server, psycopg pool, OTel spans."""
from __future__ import annotations

import json
import os
import re
import signal
import sys
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

from . import context, telemetry
from .checkout import checkout
from .db import pool, query

ROUTES: list[tuple[str, str, re.Pattern, object]] = []


def route(method: str, pattern: str):
    rx = re.compile("^" + re.sub(r":(\w+)", r"(?P<\1>[^/]+)", pattern) + "$")

    def deco(fn):
        ROUTES.append((method, pattern, rx, fn))
        return fn

    return deco


def rows(sql, params, cols):
    return [dict(zip(cols, r)) for r in query(sql, params)]


@route("GET", "/healthz")
def healthz(p, q, body):
    query("SELECT 1")
    return 200, {"ok": True}


@route("GET", "/api/users/sample")
def users_sample(p, q, body):
    n = min(int(q.get("n", 100)), 2000)
    ids = query("SELECT u.id FROM users u WHERE EXISTS (SELECT 1 FROM orders o WHERE o.user_id = u.id) ORDER BY u.id LIMIT %s", (n,))
    return 200, [r[0] for r in ids]


@route("GET", "/api/products")
def products(p, q, body):
    limit = min(int(q.get("limit", 20)), 100)
    cols = ("id", "sku", "name", "price_cents")
    if q.get("category"):
        return 200, rows("SELECT id, sku, name, price_cents FROM products WHERE category_id = %s ORDER BY id LIMIT %s", (int(q["category"]), limit), cols)
    return 200, rows("SELECT id, sku, name, price_cents FROM products ORDER BY id LIMIT %s", (limit,), cols)


@route("GET", "/api/products/:id")
def product(p, q, body):
    r = rows("SELECT id, sku, name, price_cents, stock, category_id FROM products WHERE id = %s", (int(p["id"]),),
             ("id", "sku", "name", "price_cents", "stock", "category_id"))
    return (200, r[0]) if r else (404, {"error": "not found"})


@route("GET", "/api/users/:id/orders")
def user_orders(p, q, body):
    limit = min(int(q.get("limit", 10)), 50)
    orders = rows(
        "SELECT id, status, total_cents, confirmation, created_at FROM orders WHERE user_id = %s ORDER BY created_at DESC, id DESC LIMIT %s",
        (int(p["id"]), limit),
        ("id", "status", "total_cents", "confirmation", "created_at"),
    )
    # New order history page wants display ready totals.
    return 200, [{**{k: v for k, v in o.items() if k != "total_cents"}, "total": f"{o['total_cents'] / 100:.2f}"} for o in orders]


@route("GET", "/api/orders/:id")
def order(p, q, body):
    oid = int(p["id"])
    o = rows("SELECT id, user_id, status, total_cents, confirmation, created_at FROM orders WHERE id = %s", (oid,),
             ("id", "user_id", "status", "total_cents", "confirmation", "created_at"))
    if not o:
        return 404, {"error": "not found"}
    items = rows("SELECT product_id, qty, unit_price_cents FROM order_items WHERE order_id = %s ORDER BY id", (oid,),
                 ("product_id", "qty", "unit_price_cents"))
    pay = rows("SELECT card_brand, card_last4, amount_cents FROM payments WHERE order_id = %s ORDER BY id LIMIT 1", (oid,),
               ("card_brand", "card_last4", "amount_cents"))
    return 200, {**o[0], "items": items, "payment": pay[0] if pay else None}


@route("GET", "/api/cart/:userId")
def cart(p, q, body):
    return 200, rows("SELECT product_id, qty FROM cart_items WHERE user_id = %s ORDER BY product_id", (int(p["userId"]),), ("product_id", "qty"))


@route("POST", "/api/cart/:userId/items")
def cart_add(p, q, body):
    pid, qty = body.get("product_id"), body.get("qty")
    if not isinstance(pid, int) or not isinstance(qty, int) or qty < 1:
        return 400, {"error": "bad item"}
    query(
        """INSERT INTO cart_items (user_id, product_id, qty) VALUES (%s, %s, %s)
           ON CONFLICT (user_id, product_id) DO UPDATE SET qty = cart_items.qty + EXCLUDED.qty RETURNING 1""",
        (int(p["userId"]), pid, qty),
    )
    return 201, {"ok": True}


@route("POST", "/api/checkout")
def do_checkout(p, q, body):
    if not isinstance(body.get("user_id"), int):
        return 400, {"error": "user_id required"}
    return checkout(body["user_id"])


def _default(v):
    if isinstance(v, datetime):
        return context.iso(v)
    raise TypeError(type(v))


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # Headers and body go out as separate writes; without TCP_NODELAY every keepalive response
    # stalls about 40ms on Nagle plus delayed ACK.
    disable_nagle_algorithm = True

    def _handle(self):
        url = urlsplit(self.path)
        raw = self.rfile.read(int(self.headers.get("content-length", 0) or 0)).decode()
        match = next(((pat, rx.match(url.path), fn) for m, pat, rx, fn in ROUTES if m == self.command and rx.match(url.path)), None)
        if not match:
            return self._send(404, b'{"error":"no route"}')
        pattern, m, fn = match
        params = {k: unquote(v) for k, v in m.groupdict().items()}
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        context.begin_request(self.headers)

        def run():
            try:
                status, out = fn(params, q, json.loads(raw) if raw else {})
            except Exception as e:  # noqa: BLE001
                print(f"error: {e!r}", file=sys.stderr)
                status, out = 500, {"error": "internal"}
            return status, json.dumps(out, default=_default, separators=(",", ":")).encode()

        if pattern == "/healthz":
            status, out = run()
        else:
            status, out = telemetry.traced(self.command, pattern, url.path, url.query, self.headers, raw, run)
        self._send(status, out)

    def _send(self, status: int, body: bytes):
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = _handle

    def log_message(self, *args):
        pass


def main():
    pool.open(wait=True)
    server = ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("PORT", 3000))), Handler)
    server.daemon_threads = True

    def stop(*_):
        telemetry.shutdown()
        pool.close()
        os._exit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    print(f"shop listening on {server.server_port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
