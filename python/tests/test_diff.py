from prtwin.replay.diff import compare, latency
from prtwin.replay.engine import Observation


def obs(status, body):
    return Observation(status, body, 1000)


def test_json_equivalence_ignores_key_order_and_ignored_paths():
    a = obs(200, '{"a":1,"b":{"t":"x"},"items":[{"u":1,"k":2}]}')
    b = obs(200, '{"b":{"t":"y"},"a":1,"items":[{"k":2,"u":9}]}')
    assert compare(a, b, [["b", "t"], ["items", "*", "u"]]) == []
    assert compare(a, b, []) == ["b.t", "items.0.u"]


def test_status_and_raw_body_diffs():
    assert compare(obs(200, "ok"), obs(500, "ok"), []) == ["<status>"]
    assert compare(obs(200, "ok"), obs(200, "no"), []) == ["<body>"]


def test_percentiles_nearest_rank():
    l = latency([float(x) for x in range(1, 101)])
    assert (l["p50_ms"], l["p95_ms"], l["p99_ms"]) == (50.0, 95.0, 99.0)
