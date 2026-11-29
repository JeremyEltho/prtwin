#!/usr/bin/env python3
"""PRTwin end to end (Rust control plane + Python data and replay plane).

Infra, production seed, golden snapshot, traffic recording, three replay runs (control, latency
regression, behavioral regression) and the env lifecycle (idle suspend, wake on request, signed
webhook teardown). Exits nonzero the moment any claim fails. Stdlib only, so it can bootstrap the
Python plane's virtualenv itself.
"""
from __future__ import annotations

import hashlib
import hmac
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STATE = ROOT / ".state"
API = "http://127.0.0.1:8080"
VENV = ROOT / "python" / ".venv" / "bin"
ENV = {
    **os.environ,
    "PRTWIN_SCRUB_KEY": os.environ.get("PRTWIN_SCRUB_KEY", "dev-only-scrub-key-0123456789"),
    "PRTWIN_GITHUB_TOKEN": os.environ.get("PRTWIN_GITHUB_TOKEN", "test-token"),
    "PRTWIN_WEBHOOK_SECRET": os.environ.get("PRTWIN_WEBHOOK_SECRET", "whsec-demo"),
    "RUST_BACKTRACE": "0",
}
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class Failed(Exception):
    pass


def log(msg: str) -> None:
    print(f"\n== {msg}", flush=True)


def check(cond: bool, what: str) -> None:
    if not cond:
        raise Failed(what)


def sh(*cmd: str, stdin: bytes | None = None, quiet: bool = False) -> str:
    out = subprocess.run(cmd, cwd=ROOT, env=ENV, input=stdin, capture_output=True)
    if out.returncode:
        raise Failed(f"{' '.join(cmd)} failed: {out.stderr.decode()[-2000:]}")
    text = out.stdout.decode()
    if not quiet and text.strip():
        print(text.rstrip())
    return text


def spawn(logfile: str, *cmd: str) -> None:
    subprocess.Popen(cmd, cwd=ROOT, env=ENV, stdout=open(STATE / logfile, "w"), stderr=subprocess.STDOUT, start_new_session=True)


def call(method: str, path: str, body: dict | None = None, headers: dict | None = None, raw: bytes | None = None, base: str = API):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(base + path, data=data, method=method, headers={"content-type": "application/json", **(headers or {})})
    try:
        with NO_PROXY.open(req, timeout=900) as resp:
            content = resp.read()
            try:
                parsed = json.loads(content) if content else None
            except ValueError:
                parsed = content.decode()
            return resp.status, dict(resp.headers), parsed
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read().decode()


def ok(method: str, path: str, body: dict | None = None):
    status, _, out = call(method, path, body)
    check(status < 300, f"{method} {path} -> {status}: {out}")
    return out


def up(url: str) -> bool:
    try:
        return call("GET", "/healthz", base=url)[0] == 200
    except OSError:
        return False


def wait(what: str, cond, timeout: float = 600, every: float = 1.0) -> None:
    deadline = time.monotonic() + timeout
    while not cond():
        if time.monotonic() > deadline:
            raise Failed(f"timed out waiting for {what}")
        time.sleep(every)


def psql(sql: str) -> str:
    return sh("docker", "exec", "-i", "prtwin-infra-pg", "psql", "-U", "postgres", "-tAq", "-c", sql, quiet=True).strip()


def redis(*args: str) -> str:
    return sh("docker", "exec", "prtwin-redis", "redis-cli", *args, quiet=True).strip()


def infra() -> None:
    log("infra")
    sh("docker", "compose", "up", "-d", quiet=True)
    wait("postgres", lambda: subprocess.run(["docker", "exec", "prtwin-infra-pg", "pg_isready", "-U", "postgres"], capture_output=True).returncode == 0)
    if psql("SELECT 1 FROM pg_database WHERE datname = 'shop_source'") != "1":
        log("seeding synthetic production database (about 2 minutes)")
        sh("docker", "exec", "-i", "prtwin-infra-pg", "psql", "-q", "-U", "postgres", "-v", "ON_ERROR_STOP=1",
           stdin=(ROOT / "scripts" / "seed-source.sql").read_bytes(), quiet=True)
    if psql("SELECT 1 FROM pg_database WHERE datname = 'prtwin_control'") != "1":
        psql("CREATE DATABASE prtwin_control")


def build() -> None:
    log("demo repo")
    sh(str(ROOT / "scripts" / "make-demo-repo.sh"))
    log("build: Rust control plane + Python data/replay plane")
    sh("cargo", "build", "--release", "-q")
    if not (VENV / "prtwin-replay").exists():
        sh(sys.executable, "-m", "venv", str(VENV.parent))
        sh(str(VENV / "pip"), "install", "-q", "-e", "python[dev]", quiet=True)
    print(sh(str(VENV / "pytest"), "-q", "python/tests", quiet=True).strip().splitlines()[-1])


def services() -> None:
    log("control plane and ingest")
    if up(API):
        for e in ok("GET", "/v1/envs")["envs"]:
            call("DELETE", f"/v1/envs/{e['id']}")
    for pattern in ("target/release/prtwin serve", "prtwin-ingest"):
        subprocess.run(["pkill", "-f", pattern])
    time.sleep(1)
    if subprocess.run(["pgrep", "-f", "github_mock.py"], capture_output=True).returncode:
        spawn("github-mock.out", sys.executable, "scripts/github_mock.py", str(STATE / "github-mock.jsonl"))
    (STATE / "github-mock.jsonl").write_text("")
    spawn("ingest.log", str(VENV / "prtwin-ingest"), "--listen", "0.0.0.0:4318")
    spawn("control.log", str(ROOT / "target" / "release" / "prtwin"), "serve")
    wait("control plane and ingest", lambda: up(API) and up("http://127.0.0.1:4318"), timeout=60, every=0.5)


def snapshot() -> dict:
    log("golden snapshot: subset + scrub + verify + seal")
    ok("POST", "/v1/snapshots", {"repo": "acme/shop"})
    snap = ok("GET", "/v1/snapshots")["snapshots"][0]
    s = snap["report"]["subset"]
    print(json.dumps({k: s[k] for k in ("root_rows", "root_source_rows", "root_fraction", "fk_checks", "invariants_checked", "elapsed_ms")}))
    check(snap["report"]["verify"]["total_findings"] == 0, "snapshot has PII findings")
    return snap


def record() -> int:
    log("record production traffic: OTel spans -> prtwin-ingest -> Redis Streams")
    redis("DEL", "prtwin:traffic:shop")
    env = ok("POST", "/v1/envs", {"repo": "acme/shop", "pr": 0, "ref": "main", "role": "record"})
    sh(str(VENV / "python"), "scripts/loadgen.py", env["app_url"], "12500", "7")
    wait("12500 recorded spans", lambda: int(redis("XLEN", "prtwin:traffic:shop")) >= 12500, timeout=60)
    call("DELETE", f"/v1/envs/{env['id']}")
    n = int(redis("XLEN", "prtwin:traffic:shop"))
    print(f"recorded {n} requests")
    return n


def run(pr: int, base: str, head: str) -> dict:
    rid = ok("POST", "/v1/runs", {"repo": "acme/shop", "pr": pr, "base": base, "head": head})["id"]
    wait(f"run {rid}", lambda: ok("GET", f"/v1/runs/{rid}")["status"] in ("done", "failed"), timeout=900, every=2)
    r = ok("GET", f"/v1/runs/{rid}")
    print(r["verdict"], (r["summary"] or {}).get("line"), r["error"] or "")
    check(r["status"] == "done", f"run {rid} failed: {r['error']}")
    return r


def checkout(r: dict) -> dict:
    return next(x for x in r["report"]["routes"] if x["route"] == "POST /api/checkout")


def replays() -> dict:
    log("replay: main vs main (control: must be identical, no regressions)")
    r0 = run(0, "main", "main")
    check(r0["verdict"] == "pass", "control run did not pass")
    log("replay: PR 42 (checkout refactor)")
    r42 = run(42, "main", "pr-42")
    check(checkout(r42)["regressed"], "PR 42 checkout regression not caught")
    check(r42["report"]["behavioral_diffs"] == 0, "PR 42 should not change behavior")
    log("replay: PR 43 (order totals as dollars)")
    r43 = run(43, "main", "pr-43")
    check(r43["report"]["behavioral_diffs"] > 0, "PR 43 behavior change not caught")
    check('"/repos/acme/shop/issues/42/comments"' in (STATE / "github-mock.jsonl").read_text(), "no PR comment posted")
    return {"control": r0, "pr42": r42, "pr43": r43}


def lifecycle() -> dict:
    log("lifecycle: preview env, idle auto suspend, wake on request, PR closed webhook")
    env = ok("POST", "/v1/envs", {"repo": "acme/shop", "pr": 42, "ref": "pr-42"})
    print(json.dumps({k: env[k] for k in ("id", "clone_ms", "db_ready_ms", "app_ready_ms")}))
    print("waiting for idle suspend...")
    wait("idle suspend", lambda: ok("GET", f"/v1/envs/{env['id']}")["env"]["status"] == "suspended", timeout=300, every=2)
    status, headers, _ = call("GET", f"/envs/{env['id']}/proxy/api/products/1")
    cold = {k.lower(): v for k, v in headers.items()}.get("x-prtwin-cold-start-ms")
    check(status == 200 and cold is not None, "suspended env did not wake on request")
    print(f"woke on request, cold start {cold} ms")
    body = json.dumps({"action": "closed", "number": 42, "repository": {"full_name": "acme/shop"},
                       "pull_request": {"head": {"sha": "x"}, "base": {"sha": "y"}, "title": "t"}}).encode()
    bad = call("POST", "/v1/github/webhook", raw=body, headers={"x-github-event": "pull_request", "x-hub-signature-256": "sha256=00"})
    check(bad[0] == 401, "unsigned webhook was accepted")
    sig = hmac.new(ENV["PRTWIN_WEBHOOK_SECRET"].encode(), body, hashlib.sha256).hexdigest()
    status, _, out = call("POST", "/v1/github/webhook", raw=body, headers={"x-github-event": "pull_request", "x-hub-signature-256": f"sha256={sig}"})
    print(out)
    final = ok("GET", f"/v1/envs/{env['id']}")
    check(final["env"]["status"] == "destroyed", "env not destroyed on PR close")
    return {"env": final["env"], "cost": final["cost"], "cold_start_ms": int(cold)}


def summarize(snap: dict, runs: dict, life: dict) -> dict:
    def r(x):
        return {
            "id": x["id"], "verdict": x["verdict"], "line": x["summary"]["line"], "requests": x["requests"],
            "identical_pct": x["report"]["identical_responses_pct"],
            "checkout_p95_delta_pct": round(checkout(x)["p95_delta_pct"], 1),
            "checkout_p95_delta_ci": [round(v, 1) for v in checkout(x).get("p95_delta_ci", [0, 0])],
            "base_env": x["summary"]["base_env"], "head_env": x["summary"]["head_env"],
        }
    e = life["env"]
    return {
        "snapshot": {"name": snap["name"], "build_ms": snap["build_ms"], "subset": snap["report"]["subset"],
                     "verify": {k: v for k, v in snap["report"]["verify"].items() if k != "findings"}},
        "runs": {k: r(v) for k, v in runs.items()},
        "lifecycle": {"env": e["id"], "clone_ms": e["clone_ms"], "db_ready_ms": e["db_ready_ms"], "app_ready_ms": e["app_ready_ms"],
                      "cold_start_ms": life["cold_start_ms"], "destroy_reason": e["destroy_reason"], "cost": life["cost"]},
    }


def main() -> int:
    STATE.mkdir(exist_ok=True)
    for tool in ("docker", "cargo", "psql", "pg_dump"):
        if not shutil.which(tool):
            print(f"missing required tool: {tool}", file=sys.stderr)
            return 1
    try:
        infra()
        build()
        services()
        snap = snapshot()
        record()
        runs = replays()
        life = lifecycle()
    except Failed as e:
        print(f"E2E FAILED: {e}", file=sys.stderr)
        return 1
    out = STATE / "e2e-summary.json"
    out.write_text(json.dumps(summarize(snap, runs, life), indent=2))
    log(f"PASS. summary in {out.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
