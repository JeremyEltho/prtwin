"""Commit statuses and PR comments."""
from __future__ import annotations

import httpx


def report(api_url: str, token: str | None, repo: str, pr: int, head_sha: str, verdict: str,
           summary: str, markdown: str, target_url: str | None) -> dict:
    if not token:
        return {"skipped": "no GitHub token configured"}
    headers = {
        "authorization": f"Bearer {token}",
        "accept": "application/vnd.github+json",
        "user-agent": "prtwin",
        "x-github-api-version": "2022-11-28",
    }
    base = api_url.rstrip("/")
    out = {}
    with httpx.Client(headers=headers, timeout=15) as c:
        calls = {
            "status": (f"{base}/repos/{repo}/statuses/{head_sha}", {
                "state": "success" if verdict == "pass" else "failure",
                "context": "prtwin/replay",
                "description": summary[:140],
                "target_url": target_url,
            }),
            "comment": (f"{base}/repos/{repo}/issues/{pr}/comments", {"body": markdown}),
        }
        for name, (url, body) in calls.items():
            try:
                out[name] = {"http_status": c.post(url, json=body).status_code}
            except httpx.HTTPError as e:
                out[name] = {"error": str(e)}
    return out
