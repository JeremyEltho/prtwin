def markdown(r: dict, title: str, link: str | None = None) -> str:
    """Markdown for a PR comment."""
    out = [f"### PRTwin replay: {'PASS' if r['verdict'] == 'pass' else 'FAIL'}", "", title, ""]
    out.append(
        f"Replayed **{r['requests']}** recorded requests against base and PR environments cloned from the "
        "same sanitized snapshot, with frozen clocks and seeded randomness.\n"
    )
    out += [
        "| | |", "|---|---|",
        f"| Behavioral diffs | {r['behavioral_diffs']} ({r['identical_responses_pct']:.2f}% identical) |",
        f"| Latency regressions | {len(r['regressions'])} |",
        f"| Errors | {r['errors']} |",
        f"| Replay time | {r['replay_ms'] / 1000:.1f}s |", "",
    ]
    if r["regressions"]:
        out.append(f"**Latency regressions** (P95, paired replay, paired bootstrap CI, warmup {r['warmup']} excluded):\n")
        out += [f"- `{line}`" for line in r["regressions"]] + [""]
    out += ["| Route | n | base P50 | PR P50 | base P95 | PR P95 | P95 delta | diffs |", "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for rt in r["routes"]:
        if not rt["samples"] and not rt["behavioral_diffs"]:
            continue
        flag = " **regressed**" if rt["regressed"] else " improved" if rt["improved"] else ""
        b, h = rt["base"], rt["head"]
        out.append(
            f"| `{rt['route']}` | {rt['samples']} | {b['p50_ms']:.2f}ms | {h['p50_ms']:.2f}ms | {b['p95_ms']:.2f}ms | "
            f"{h['p95_ms']:.2f}ms | {rt['p95_delta_pct']:+.1f}%{flag} | {rt['behavioral_diffs']} |"
        )
    if r["diffs"]:
        out.append("\n<details><summary>First behavioral diffs</summary>\n")
        for d in r["diffs"][:5]:
            out.append(
                f"`{d['target']}` status {d['base_status']} vs {d['head_status']}, paths {d['paths']}\n"
                f"```\nbase: {d['base_body']}\nPR:   {d['head_body']}\n```"
            )
        out.append("</details>")
    if link:
        out.append(f"\n[Full report]({link})")
    return "\n".join(out) + "\n"
