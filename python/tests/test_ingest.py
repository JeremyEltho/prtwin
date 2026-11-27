from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest
from opentelemetry.proto.common.v1.common_pb2 import AnyValue, KeyValue
from opentelemetry.proto.trace.v1.trace_pb2 import Span

from prtwin.replay.ingest import from_json, from_protobuf

ATTRS = {
    "http.request.method": "POST",
    "http.route": "/api/checkout",
    "url.path": "/api/checkout",
    "prtwin.request.body": '{"user_id":1}',
    "prtwin.request.headers": '{"content-type":"application/json","authorization":"Bearer x"}',
}


def check(r):
    assert len(r) == 1
    assert r[0].service == "shop" and r[0].status == 201
    assert r[0].duration_nano == 5_000_000
    assert r[0].frozen_time_ms == 1_700_000_000_000
    assert "authorization" not in r[0].headers


def test_otlp_json():
    attrs = [{"key": k, "value": {"stringValue": v}} for k, v in ATTRS.items()]
    attrs.append({"key": "http.response.status_code", "value": {"intValue": 201}})
    body = {"resourceSpans": [{
        "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "shop"}}]},
        "scopeSpans": [{"spans": [
            {"traceId": "aa", "spanId": "bb", "kind": 2, "startTimeUnixNano": "1700000000000000000",
             "endTimeUnixNano": "1700000000005000000", "attributes": attrs},
            {"traceId": "cc", "spanId": "dd", "kind": 3, "attributes": []},
        ]}],
    }]}
    check(from_json(body))


def test_otlp_protobuf():
    req = ExportTraceServiceRequest()
    rs = req.resource_spans.add()
    rs.resource.attributes.append(KeyValue(key="service.name", value=AnyValue(string_value="shop")))
    sp = rs.scope_spans.add().spans.add()
    sp.trace_id, sp.span_id, sp.kind = bytes.fromhex("aa" * 16), bytes.fromhex("bb" * 8), Span.SPAN_KIND_SERVER
    sp.start_time_unix_nano, sp.end_time_unix_nano = 1_700_000_000_000_000_000, 1_700_000_000_005_000_000
    for k, v in ATTRS.items():
        sp.attributes.append(KeyValue(key=k, value=AnyValue(string_value=v)))
    sp.attributes.append(KeyValue(key="http.response.status_code", value=AnyValue(int_value=201)))
    r = from_protobuf(req.SerializeToString())
    check(r)
    assert r[0].trace_id == "aa" * 16
