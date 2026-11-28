"""A replay run, driven against the control plane API: fresh base and head envs from the same
snapshot, paired replay of the recorded corpus, diff, GitHub report, teardown, result."""
from __future__ import annotations

import logging
import os
from dataclasses import dataclass

import httpx
import redis

from . import corpus, diff, engine, github, report
from .models import stream_key

log = logging.getLogger("prtwin.runner")


@dataclass
class RunSettings:
    run_id: str
    control_url: str
    redis_url: str
    service: str
    max_requests: int
    diff: diff.DiffConfig
    github_api: str = "https://api.github.com"
    github_token: str | None = None
    dashboard_url: str | None = None


class Control:
    def __init__(self, url: str):
        self.c = httpx.Client(base_url=url.rstrip("/"), timeout=600, trust_env=False)

    def run(self, run_id: str) -> dict:
        return self._ok(self.c.get(f"/v1/runs/{run_id}"))

    def status(self, run_id: str, status: str, **extra) -> None:
        self.c.post(f"/v1/runs/{run_id}/status", json={"status": status, **extra})

    def result(self, run_id: str, body: dict) -> None:
        self._ok(self.c.post(f"/v1/runs/{run_id}/result", json=body))

    def create_env(self, repo: str, pr: int, sha: str, role: str) -> dict:
        return self._ok(self.c.post("/v1/envs", json={"repo": repo, "pr": pr, "ref": sha, "role": role}))

    def destroy_env(self, env_id: str) -> None:
        self.c.delete(f"/v1/envs/{env_id}", params={"reason": "run_finished"})

    @staticmethod
    def _ok(resp: httpx.Response) -> dict:
        if resp.status_code >= 300:
            raise RuntimeError(f"{resp.request.method} {resp.request.url.path}: {resp.status_code} {resp.text}")
        return resp.json() if resp.content else {}


def execute(s: RunSettings) -> int:
    ctl = Control(s.control_url)
    run = ctl.run(s.run_id)
    repo, pr, base_sha, head_sha = run["repo"], run["pr"], run["base_sha"], run["head_sha"]
    envs: list[dict] = []
    try:
        ctl.status(s.run_id, "provisioning")
        base_env = ctl.create_env(repo, pr, base_sha, "base")
        envs.append(base_env)
        head_env = ctl.create_env(repo, pr, head_sha, "head")
        envs.append(head_env)

        ctl.status(s.run_id, "replaying")
        reqs = corpus.load(redis.Redis.from_url(s.redis_url), stream_key(s.service), s.max_requests)
        if not reqs:
            raise RuntimeError(f"no recorded traffic for service {s.service}")
        log.info("replaying %d requests", len(reqs))
        paired = engine.replay_paired(
            reqs, base_env["app_url"], head_env["app_url"],
            progress=lambda i, n: ctl.status(s.run_id, "replaying", progress=i, total=n),
        )
        rep = diff.build(reqs, paired, s.diff)
        if rep["errors"] > max(1, len(reqs) // 100):
            raise RuntimeError(
                f"{rep['errors']} of {len(reqs)} requests failed at the transport level; "
                "an environment went away mid replay, so this run proves nothing"
            )
    except Exception as e:  # noqa: BLE001
        log.exception("run failed")
        ctl.result(s.run_id, {"error": str(e)})
        return 1
    finally:
        for env in envs:
            ctl.destroy_env(env["id"])

    link = f"{s.dashboard_url.rstrip('/')}/runs/{s.run_id}" if s.dashboard_url else None
    md = report.markdown(rep, f"`{repo}#{pr}`: base `{base_sha[:12]}` vs PR `{head_sha[:12]}`", link)
    if not rep["regressions"] and not rep["behavioral_diffs"]:
        line = f"{rep['requests']} requests replayed, no regressions"
    elif not rep["regressions"]:
        line = f"{rep['behavioral_diffs']} behavioral diffs, 0 latency regressions"
    else:
        line = f"{rep['behavioral_diffs']} behavioral diffs, {len(rep['regressions'])} latency regressions: " + "; ".join(rep["regressions"])
    gh = github.report(s.github_api, s.github_token, repo, pr, head_sha, rep["verdict"], line, md, link)
    timing = lambda e: {k: e.get(k) for k in ("id", "clone_ms", "db_ready_ms", "app_ready_ms")}
    ctl.result(s.run_id, {
        "verdict": rep["verdict"],
        "requests": rep["requests"],
        "summary": {
            "requests": rep["requests"], "behavioral_diffs": rep["behavioral_diffs"], "regressions": rep["regressions"],
            "identical_responses_pct": rep["identical_responses_pct"], "replay_ms": rep["replay_ms"],
            "base_env": timing(base_env), "head_env": timing(head_env), "line": line,
        },
        "report": rep,
        "markdown": md,
        "github": gh,
    })
    log.info("run %s finished: %s", s.run_id, rep["verdict"])
    return 0


def token_from_env(name: str | None) -> str | None:
    return os.environ.get(name) if name else None
