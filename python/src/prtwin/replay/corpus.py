"""The recorded corpus lives in a Redis Stream per service."""
from __future__ import annotations

from collections.abc import Iterable

import redis

from .models import RecordedRequest

STREAM_MAX_LEN = 200_000


def append(r: redis.Redis, key: str, reqs: Iterable[RecordedRequest], max_len: int = STREAM_MAX_LEN) -> int:
    """Append to the stream, capped to roughly max_len entries (MAXLEN ~)."""
    pipe = r.pipeline(transaction=False)
    n = 0
    for req in reqs:
        pipe.xadd(key, {"req": req.to_json()}, maxlen=max_len, approximate=True)
        n += 1
    pipe.execute()
    return n


def load(r: redis.Redis, key: str, limit: int) -> list[RecordedRequest]:
    """Newest `limit` requests, sorted by recorded start time. Exporters batch spans, so stream
    order is close to but not exactly request order."""
    entries = r.xrevrange(key, "+", "-", count=limit)
    reqs = [RecordedRequest.from_json(fields[b"req"]) for _, fields in entries if b"req" in fields]
    reqs.sort(key=lambda q: (q.start_unix_nano, q.span_id))
    return reqs


def read_group(r: redis.Redis, key: str, group: str, consumer: str, count: int = 500, block_ms: int = 1000):
    """Tail the stream with a consumer group (continuous corpus maintenance or live mirroring)."""
    try:
        r.xgroup_create(key, group, id="0", mkstream=True)
    except redis.ResponseError as e:
        if "BUSYGROUP" not in str(e):
            raise
    out = []
    for _, entries in r.xreadgroup(group, consumer, {key: ">"}, count=count, block=block_ms) or []:
        for entry_id, fields in entries:
            out.append((entry_id, RecordedRequest.from_json(fields[b"req"])))
    return out
