"""prtwin-replay: run a replay for the control plane, or diff two environments by hand."""
from __future__ import annotations

import argparse
import json
import logging
import os
import sys

import redis

from . import corpus, diff, engine, report, runner
from .models import stream_key


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="prtwin-replay", description=__doc__)
    p.add_argument("--redis", default=os.environ.get("PRTWIN_REDIS_URL", "redis://127.0.0.1:6379"))
    sub = p.add_subparsers(dest="cmd", required=True)

    def thresholds(sp):
        sp.add_argument("--max-requests", type=int, default=20000)
        sp.add_argument("--warmup", type=int, default=200)
        sp.add_argument("--p95-regression-pct", type=float, default=20.0)
        sp.add_argument("--min-abs-ms", type=float, default=1.0)
        sp.add_argument("--min-samples", type=int, default=30)
        sp.add_argument("--ignore-json-path", action="append", default=[])

    r = sub.add_parser("run", help="execute a queued run (spawned by the control plane)")
    r.add_argument("--run-id", required=True)
    r.add_argument("--control-url", default="http://127.0.0.1:8080")
    r.add_argument("--service", required=True)
    r.add_argument("--github-api", default="https://api.github.com")
    r.add_argument("--github-token-env")
    r.add_argument("--dashboard-url")
    thresholds(r)

    d = sub.add_parser("diff", help="replay the corpus against two URLs and print the report")
    d.add_argument("--service", required=True)
    d.add_argument("--base", required=True)
    d.add_argument("--head", required=True)
    d.add_argument("--json", action="store_true")
    thresholds(d)

    st = sub.add_parser("stats", help="recorded requests per service")
    st.add_argument("--service", required=True)

    a = p.parse_args(argv)
    logging.basicConfig(level=logging.INFO, stream=sys.stderr, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    dcfg = lambda: diff.DiffConfig(
        warmup=a.warmup, p95_regression_pct=a.p95_regression_pct, min_abs_ms=a.min_abs_ms,
        min_samples=a.min_samples, ignore_json_paths=a.ignore_json_path,
    )

    if a.cmd == "run":
        return runner.execute(runner.RunSettings(
            run_id=a.run_id, control_url=a.control_url, redis_url=a.redis, service=a.service,
            max_requests=a.max_requests, diff=dcfg(), github_api=a.github_api,
            github_token=runner.token_from_env(a.github_token_env), dashboard_url=a.dashboard_url,
        ))
    if a.cmd == "stats":
        print(json.dumps({"service": a.service, "recorded": redis.Redis.from_url(a.redis).xlen(stream_key(a.service))}))
        return 0
    reqs = corpus.load(redis.Redis.from_url(a.redis), stream_key(a.service), a.max_requests)
    logging.info("loaded %d recorded requests", len(reqs))
    paired = engine.replay_paired(reqs, a.base, a.head, progress=lambda i, n: logging.info("%d/%d", i, n))
    rep = diff.build(reqs, paired, dcfg())
    print(json.dumps(rep, indent=2) if a.json else report.markdown(rep, f"{a.base} vs {a.head}"))
    return 0 if rep["verdict"] == "pass" else 2


if __name__ == "__main__":
    sys.exit(main())
