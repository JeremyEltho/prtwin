"""prtwin-ingest: OTLP/HTTP trace receiver (JSON or protobuf) that turns recordable server spans
into RecordedRequests on the service's Redis Stream.

Point an OTel SDK at it with OTEL_EXPORTER_OTLP_ENDPOINT=http://host:4318.
"""
from __future__ import annotations

import argparse
import json
import logging
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import redis
from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest, ExportTraceServiceResponse

from . import corpus
from .models import RecordedRequest, stream_key

log = logging.getLogger("prtwin.ingest")
SPAN_KIND_SERVER = 2
DROP_HEADERS = {"authorization", "cookie"}


def _json_value(v: dict) -> str | None:
    for k in ("stringValue", "intValue", "boolValue", "doubleValue"):
        if k in v:
            x = v[k]
            return str(x).lower() if isinstance(x, bool) else str(x)
    return None


def _proto_value(v) -> str | None:
    kind = v.WhichOneof("value")
    if kind in ("string_value", "int_value", "double_value"):
        return str(getattr(v, kind))
    if kind == "bool_value":
        return str(v.bool_value).lower()
    return None


def _record(service: str, trace_id: str, span_id: str, start: int, end: int, a: dict[str, str]) -> RecordedRequest | None:
    method, route, path = a.get("http.request.method"), a.get("http.route"), a.get("url.path")
    if not (method and route and path):
        return None
    try:
        headers = json.loads(a.get("prtwin.request.headers", "{}"))
    except ValueError:
        headers = {}
    return RecordedRequest(
        trace_id=trace_id,
        span_id=span_id,
        service=service,
        start_unix_nano=start,
        duration_nano=max(end - start, 0),
        method=method,
        route=route,
        path=path,
        query=a.get("url.query", ""),
        # Never replay credentials, even if an app forgot to drop them.
        headers={k: v for k, v in headers.items() if k.lower() not in DROP_HEADERS},
        body=a.get("prtwin.request.body", ""),
        status=int(a.get("http.response.status_code", "0") or 0),
        response_sha256=a.get("prtwin.response.body_sha256", ""),
    )


def from_json(body: dict) -> list[RecordedRequest]:
    out = []
    for rs in body.get("resourceSpans", []):
        res = {x["key"]: _json_value(x.get("value", {})) for x in rs.get("resource", {}).get("attributes", [])}
        service = res.get("service.name") or "unknown"
        for ss in rs.get("scopeSpans", []):
            for sp in ss.get("spans", []):
                if sp.get("kind") not in (SPAN_KIND_SERVER, "SPAN_KIND_SERVER"):
                    continue
                a = {x["key"]: _json_value(x.get("value", {})) for x in sp.get("attributes", [])}
                rec = _record(service, sp.get("traceId", ""), sp.get("spanId", ""),
                              int(sp.get("startTimeUnixNano", 0)), int(sp.get("endTimeUnixNano", 0)),
                              {k: v for k, v in a.items() if v is not None})
                if rec:
                    out.append(rec)
    return out


def from_protobuf(raw: bytes) -> list[RecordedRequest]:
    req = ExportTraceServiceRequest()
    req.ParseFromString(raw)
    out = []
    for rs in req.resource_spans:
        res = {x.key: _proto_value(x.value) for x in rs.resource.attributes}
        service = res.get("service.name") or "unknown"
        for ss in rs.scope_spans:
            for sp in ss.spans:
                if sp.kind != SPAN_KIND_SERVER:
                    continue
                a = {x.key: _proto_value(x.value) for x in sp.attributes}
                rec = _record(service, sp.trace_id.hex(), sp.span_id.hex(), sp.start_time_unix_nano, sp.end_time_unix_nano,
                              {k: v for k, v in a.items() if v is not None})
                if rec:
                    out.append(rec)
    return out


def store(r: redis.Redis, reqs: list[RecordedRequest]) -> int:
    by_service: dict[str, list[RecordedRequest]] = {}
    for q in reqs:
        by_service.setdefault(q.service, []).append(q)
    return sum(corpus.append(r, stream_key(s), qs) for s, qs in by_service.items())


def make_handler(r: redis.Redis):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        # Headers and body go out as separate writes; without TCP_NODELAY every keepalive response
        # stalls about 40ms on Nagle plus delayed ACK.
        disable_nagle_algorithm = True

        def _send(self, code: int, body: bytes, ctype: str) -> None:
            self.send_response(code)
            self.send_header("content-type", ctype)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            self._send(200, b"ok", "text/plain") if self.path == "/healthz" else self._send(404, b"", "text/plain")

        def do_POST(self):
            raw = self.rfile.read(int(self.headers.get("content-length", 0)))
            if self.path != "/v1/traces":
                return self._send(404, b"", "text/plain")
            ctype = self.headers.get("content-type", "")
            try:
                if ctype.startswith("application/x-protobuf"):
                    n = store(r, from_protobuf(raw))
                    return self._send(200, ExportTraceServiceResponse().SerializeToString(), "application/x-protobuf")
                if ctype.startswith("application/json"):
                    n = store(r, from_json(json.loads(raw)))
                    return self._send(200, b"{}", "application/json")
                return self._send(415, b"send OTLP/HTTP as JSON or protobuf", "text/plain")
            except Exception as e:  # noqa: BLE001
                log.exception("ingest failed")
                return self._send(400, str(e).encode(), "text/plain")
            finally:
                if "n" in locals() and n:
                    log.debug("stored %d recorded requests", n)

        def log_message(self, *args):
            pass

    return Handler


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="prtwin-ingest", description=__doc__)
    p.add_argument("--listen", default=os.environ.get("PRTWIN_INGEST_LISTEN", "0.0.0.0:4318"))
    p.add_argument("--redis", default=os.environ.get("PRTWIN_REDIS_URL", "redis://127.0.0.1:6379"))
    a = p.parse_args(argv)
    logging.basicConfig(level=logging.INFO, stream=sys.stderr, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    host, port = a.listen.rsplit(":", 1)
    server = ThreadingHTTPServer((host, int(port)), make_handler(redis.Redis.from_url(a.redis)))
    log.info("OTLP/HTTP ingest on %s -> %s", a.listen, a.redis)
    server.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
