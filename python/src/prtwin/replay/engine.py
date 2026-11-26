from __future__ import annotations

import hashlib
import time
from collections.abc import Callable
from dataclasses import dataclass

import httpx

from .models import RecordedRequest


@dataclass
class Observation:
    status: int
    body: str
    latency_us: int
    error: str | None = None


@dataclass
class Paired:
    base: list[Observation]
    head: list[Observation]
    elapsed_ms: int


def client(timeout: float = 10.0) -> httpx.Client:
    # Environments are local or in cluster; never route replay through an egress proxy.
    return httpx.Client(timeout=timeout, trust_env=False, limits=httpx.Limits(max_keepalive_connections=4))


def send(c: httpx.Client, base_url: str, r: RecordedRequest) -> Observation:
    headers = {"x-prtwin-frozen-time": str(r.frozen_time_ms), "x-prtwin-seed": r.trace_id, "x-prtwin-replay": "1", **r.headers}
    t0 = time.perf_counter_ns()
    try:
        resp = c.request(r.method, base_url.rstrip("/") + r.target, headers=headers, content=r.body.encode() if r.body else None)
        return Observation(resp.status_code, resp.text, (time.perf_counter_ns() - t0) // 1000)
    except httpx.HTTPError as e:
        return Observation(0, "", (time.perf_counter_ns() - t0) // 1000, str(e) or type(e).__name__)


def base_first(r: RecordedRequest) -> bool:
    """Deterministic per request coin: which side goes first."""
    return hashlib.sha256(r.span_id.encode()).digest()[0] & 1 == 0


def replay_paired(
    reqs: list[RecordedRequest],
    base_url: str,
    head_url: str,
    progress: Callable[[int, int], None] | None = None,
    timeout: float = 10.0,
) -> Paired:
    """Replay every request against both environments, back to back, in recorded order."""
    base: list[Observation] = []
    head: list[Observation] = []
    t0 = time.monotonic()
    with client(timeout) as c:
        for i, r in enumerate(reqs, 1):
            if base_first(r):
                base.append(send(c, base_url, r))
                head.append(send(c, head_url, r))
            else:
                head.append(send(c, head_url, r))
                base.append(send(c, base_url, r))
            if progress and (i % 500 == 0 or i == len(reqs)):
                progress(i, len(reqs))
    return Paired(base, head, int((time.monotonic() - t0) * 1000))
