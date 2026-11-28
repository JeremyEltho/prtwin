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


def test_paired_bootstrap_separates_signal_from_noise():
    import random

    from prtwin.replay.diff import DiffConfig, p95_delta_ci

    rng = random.Random(1)
    noise = [rng.lognormvariate(1.3, 0.3) for _ in range(800)]
    same = [x * rng.uniform(0.97, 1.03) for x in noise]
    slower = [x * 1.25 for x in noise]
    lo, hi = p95_delta_ci(noise, same, 500, 0.95)
    assert lo < 0 < hi
    lo, hi = p95_delta_ci(noise, slower, 500, 0.95)
    assert 15 < lo < 25 < hi < 35
    assert DiffConfig().p95_regression_pct == 10.0


def test_cli_builds_the_diff_config_it_was_given():
    from prtwin.replay import cli

    seen = {}

    def fake_execute(settings):
        seen["cfg"] = settings.diff
        return 0

    cli.runner.execute = fake_execute
    assert cli.main(["run", "--run-id", "r1", "--service", "shop", "--warmup", "7", "--p95-regression-pct", "12.5",
                     "--min-abs-ms", "0.5", "--min-samples", "40", "--ignore-json-path", "a.b"]) == 0
    c = seen["cfg"]
    assert (c.warmup, c.p95_regression_pct, c.min_abs_ms, c.min_samples, c.ignore_json_paths) == (7, 12.5, 0.5, 40, ["a.b"])
