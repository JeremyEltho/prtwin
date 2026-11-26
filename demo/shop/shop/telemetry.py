"""OpenTelemetry tracing. With PRTWIN_RECORD=1 every inbound request becomes a server span carrying
enough to replay it later (method, route, target, body, allowlisted headers, status, response hash),
exported over OTLP/HTTP to prtwin-ingest, which appends it to a Redis Stream."""
from __future__ import annotations

import hashlib
import json
import os

from opentelemetry import trace
from opentelemetry.sdk.resources import Resource
from opentelemetry.sdk.trace import TracerProvider
from opentelemetry.trace import SpanKind, Status, StatusCode

RECORDING = os.environ.get("PRTWIN_RECORD") == "1" and bool(os.environ.get("OTEL_EXPORTER_OTLP_ENDPOINT"))
HEADER_ALLOWLIST = ("content-type", "accept")

provider = TracerProvider(resource=Resource.create({"service.name": os.environ.get("OTEL_SERVICE_NAME", "shop")}))
if RECORDING:
    from opentelemetry.exporter.otlp.proto.http.trace_exporter import OTLPSpanExporter
    from opentelemetry.sdk.trace.export import BatchSpanProcessor

    provider.add_span_processor(BatchSpanProcessor(OTLPSpanExporter(), max_queue_size=20000, max_export_batch_size=512, schedule_delay_millis=500))
trace.set_tracer_provider(provider)
tracer = trace.get_tracer("demo-shop")


def shutdown() -> None:
    provider.shutdown()


def traced(method: str, route: str, path: str, query: str, headers, body: str, handle):
    """Run handle() inside a server span; returns (status, body_bytes)."""
    with tracer.start_as_current_span(f"{method} {route}", kind=SpanKind.SERVER) as span:
        span.set_attributes({
            "http.request.method": method,
            "http.route": route,
            "url.path": path,
            "url.query": query,
            "prtwin.request.headers": json.dumps({h: headers[h] for h in HEADER_ALLOWLIST if headers.get(h)}),
            "prtwin.request.body": body if len(body) <= 65536 else "",
        })
        try:
            status, out = handle()
        except Exception as e:
            span.record_exception(e)
            span.set_status(Status(StatusCode.ERROR))
            raise
        span.set_attribute("http.response.status_code", status)
        span.set_attribute("prtwin.response.body_sha256", hashlib.sha256(out).hexdigest())
        return status, out
