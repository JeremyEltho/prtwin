from __future__ import annotations

import json
from dataclasses import asdict, dataclass, field


@dataclass
class RecordedRequest:
    trace_id: str
    span_id: str
    service: str
    start_unix_nano: int
    duration_nano: int
    method: str
    route: str  # templated, e.g. /api/orders/:id; latency is aggregated per method + route
    path: str
    query: str = ""
    headers: dict[str, str] = field(default_factory=dict)
    body: str = ""
    status: int = 0
    response_sha256: str = ""

    @property
    def target(self) -> str:
        return f"{self.path}?{self.query}" if self.query else self.path

    @property
    def route_key(self) -> str:
        return f"{self.method} {self.route}"

    @property
    def frozen_time_ms(self) -> int:
        return self.start_unix_nano // 1_000_000

    def to_json(self) -> str:
        return json.dumps(asdict(self), separators=(",", ":"))

    @staticmethod
    def from_json(raw: str | bytes) -> "RecordedRequest":
        return RecordedRequest(**json.loads(raw))


def stream_key(service: str) -> str:
    return f"prtwin:traffic:{service}"
