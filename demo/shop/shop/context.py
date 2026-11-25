"""Request scoped clock and RNG. In replay mode PRTwin freezes both per request
(x-prtwin-frozen-time, x-prtwin-seed) so base and PR environments produce byte identical
responses unless the code under test actually changed behavior."""
from __future__ import annotations

import os
import random
from contextvars import ContextVar
from datetime import datetime, timezone

DETERMINISTIC = os.environ.get("PRTWIN_DETERMINISTIC") == "1"
_now_ms: ContextVar[int | None] = ContextVar("now_ms", default=None)
_rng: ContextVar[random.Random] = ContextVar("rng", default=random.Random())


def begin_request(headers) -> None:
    frozen = headers.get("x-prtwin-frozen-time") if DETERMINISTIC else None
    seed = headers.get("x-prtwin-seed") if DETERMINISTIC else None
    _now_ms.set(int(frozen) if frozen and frozen.isdigit() else None)
    # String seeds hash with SHA-512 inside random.Random, so this is stable across processes.
    _rng.set(random.Random(seed) if seed else random.Random())


def now() -> datetime:
    ms = _now_ms.get()
    return datetime.fromtimestamp(ms / 1000, timezone.utc) if ms is not None else datetime.now(timezone.utc)


def rand() -> float:
    return _rng.get().random()


def iso(dt: datetime) -> str:
    return dt.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
