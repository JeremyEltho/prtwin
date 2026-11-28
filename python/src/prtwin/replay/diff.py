from __future__ import annotations

import json
import math

import numpy as np
from dataclasses import asdict, dataclass, field

from .engine import Observation, Paired
from .models import RecordedRequest

_MISSING = object()


@dataclass
class DiffConfig:
    warmup: int = 200
    p95_regression_pct: float = 10.0
    min_abs_ms: float = 1.0
    min_samples: int = 30
    ignore_json_paths: list[str] = field(default_factory=list)  # dotted; `*` matches any key or index
    bootstrap_resamples: int = 1000
    confidence: float = 0.95


def percentile(sorted_vals: list[float], p: float) -> float:
    """Nearest rank."""
    if not sorted_vals:
        return 0.0
    rank = math.ceil(p / 100 * len(sorted_vals))
    return sorted_vals[min(max(rank, 1), len(sorted_vals)) - 1]


def latency(vals: list[float]) -> dict:
    v = sorted(vals)
    return {
        "p50_ms": percentile(v, 50),
        "p95_ms": percentile(v, 95),
        "p99_ms": percentile(v, 99),
        "mean_ms": sum(v) / len(v) if v else 0.0,
    }


def p95_delta_ci(base: list[float], head: list[float], resamples: int, confidence: float, seed: int = 0) -> tuple[float, float]:
    """Paired bootstrap CI for the relative P95 change. Pairs are resampled together, so host noise
    that hit both sides of a request cancels instead of widening the interval."""
    if len(base) < 2:
        return (0.0, 0.0)
    b, h = np.asarray(base), np.asarray(head)
    idx = np.random.default_rng(seed).integers(0, len(b), size=(resamples, len(b)))
    bp = np.percentile(b[idx], 95, axis=1, method="inverted_cdf")
    hp = np.percentile(h[idx], 95, axis=1, method="inverted_cdf")
    rel = (hp - bp) / np.where(bp > 0, bp, np.nan) * 100
    a = (1 - confidence) / 2 * 100
    lo, hi = np.nanpercentile(rel, [a, 100 - a])
    return (float(lo), float(hi))


def _strip(v, path: list[str]) -> None:
    if not path:
        return
    head, rest = path[0], path[1:]
    if isinstance(v, dict):
        for k in list(v) if head == "*" else [head]:
            if k in v:
                if rest:
                    _strip(v[k], rest)
                else:
                    del v[k]
    elif isinstance(v, list):
        for i in range(len(v)):
            if head == "*" or head == str(i):
                if rest:
                    _strip(v[i], rest)
                else:
                    v[i] = None


def _paths(a, b, at: str, out: list[str]) -> None:
    if len(out) >= 10:
        return
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b)):
            p = f"{at}.{k}" if at else k
            x, y = a.get(k, _MISSING), b.get(k, _MISSING)
            if x is _MISSING or y is _MISSING:
                out.append(p)
            else:
                _paths(x, y, p, out)
    elif isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        for i, (x, y) in enumerate(zip(a, b)):
            _paths(x, y, f"{at}.{i}" if at else str(i), out)
    elif a != b:
        out.append(at or "$")


def compare(base: Observation, head: Observation, ignore: list[list[str]]) -> list[str]:
    """Differing JSON paths between two responses (empty means equivalent)."""
    paths = []
    if base.status != head.status:
        paths.append("<status>")
    try:
        a, b = json.loads(base.body), json.loads(head.body)
    except (ValueError, TypeError):
        if base.body != head.body:
            paths.append("<body>")
        return paths
    for p in ignore:
        _strip(a, p)
        _strip(b, p)
    _paths(a, b, "", paths)
    return paths


def _clip(s: str, n: int = 400) -> str:
    return s if len(s) <= n else s[:n] + "..."


def build(reqs: list[RecordedRequest], paired: Paired, cfg: DiffConfig) -> dict:
    ignore = [p.split(".") for p in cfg.ignore_json_paths]
    per_route: dict[str, dict] = {}
    diffs, total_diffs, errors, status_match = [], 0, 0, 0
    for i, r in enumerate(reqs):
        b, h = paired.base[i], paired.head[i]
        if b.error or h.error:
            errors += 1
        if b.status == r.status:
            status_match += 1
        e = per_route.setdefault(r.route_key, {"base": [], "head": [], "diffs": 0})
        paths = compare(b, h, ignore)
        if paths:
            total_diffs += 1
            e["diffs"] += 1
            if len(diffs) < 100:
                diffs.append({
                    "index": i, "route": r.route_key, "target": f"{r.method} {r.target}",
                    "base_status": b.status, "head_status": h.status, "paths": paths,
                    "base_body": _clip(b.body), "head_body": _clip(h.body),
                })
        if i >= cfg.warmup and not b.error and not h.error:
            e["base"].append(b.latency_us / 1000)
            e["head"].append(h.latency_us / 1000)

    routes, regressions = [], []
    delta = lambda x, y: (y - x) / x * 100 if x > 0 else 0.0
    for route in sorted(per_route):
        e = per_route[route]
        bl, hl = latency(e["base"]), latency(e["head"])
        d95 = delta(bl["p95_ms"], hl["p95_ms"])
        enough = len(e["base"]) >= cfg.min_samples and abs(hl["p95_ms"] - bl["p95_ms"]) >= cfg.min_abs_ms
        lo, hi = p95_delta_ci(e["base"], e["head"], cfg.bootstrap_resamples, cfg.confidence) if enough else (0.0, 0.0)
        # Big enough to matter AND not explainable by noise: the whole CI sits on one side of zero.
        regressed = enough and d95 >= cfg.p95_regression_pct and lo > 0
        improved = enough and d95 <= -cfg.p95_regression_pct and hi < 0
        if regressed:
            regressions.append(
                f"{route}: P95 {bl['p95_ms']:.2f}ms -> {hl['p95_ms']:.2f}ms ({d95:+.0f}%, {cfg.confidence:.0%} CI {lo:+.0f}% to {hi:+.0f}%)"
            )
        routes.append({
            "route": route, "samples": len(e["base"]), "base": bl, "head": hl,
            "p95_delta_pct": d95, "p95_delta_ci": [lo, hi], "p50_delta_pct": delta(bl["p50_ms"], hl["p50_ms"]),
            "regressed": regressed, "improved": improved, "behavioral_diffs": e["diffs"],
        })
    n = max(len(reqs), 1)
    return {
        "requests": len(reqs),
        "warmup": min(cfg.warmup, len(reqs)),
        "errors": errors,
        "behavioral_diffs": total_diffs,
        "identical_responses_pct": 100 * (len(reqs) - total_diffs) / n,
        "status_matches_recording_pct": 100 * status_match / n,
        "routes": routes,
        "diffs": diffs,
        "regressions": regressions,
        "verdict": "pass" if not total_diffs and not regressions and not errors else "fail",
        "replay_ms": paired.elapsed_ms,
        "config": asdict(cfg),
    }
