# PRTwin

Every pull request gets its own isolated environment on a sanitized slice of production data, and
recorded production traffic is replayed against it to catch behavioral and performance regressions
before merge.

```
                 GitHub (webhook in, commit status + PR comment out)
                                   |
   prod replica --> prtwin-subset --+--> golden snapshot (sealed PGDATA)        [Python]
   (read only)      FK traversal    |        |  zfs clone / overlay clone, ~ms
                    + scrub gates   |        v
                                    |   +---------------- per PR env ----------------+
   OTel app --OTLP/HTTP--> prtwin-ingest  | Postgres on CoW clone  +  app @ PR commit   |
   (prod)      spans       |        |   | (Docker locally, namespace per env on K8s)  |
                           v        |   +---------------------------------------------+
                    Redis Stream    |        ^  idle -> suspend, request -> wake,
                prtwin:traffic:svc  |        |  PR closed / abandoned -> destroy
                           |        |        |
                           +--> prtwin-replay: base env vs PR env, paired, frozen clock,  [Python]
                                seeded RNG -> behavioral diff + per route P50/P95/P99
                                         |
                                Next.js dashboard  <--  Axum control plane API  [Rust]

Split: the Rust control plane owns environments (clones, runtimes, lifecycle, cost, API). The Python
plane owns data and traffic (subsetting, scrubbing, ingest, replay, diffing, GitHub reports) and
talks to the control plane over its API.
```

## What is in here

| Path | What |
|---|---|
| `crates/prtwin-control` | Rust (Axum, Tokio) control plane: provisioning, lifecycle reaper, cost meter, webhooks, run records, scale to zero reverse proxy |
| `crates/prtwin-control/src/storage` | Copy on write snapshot stores: `zfs` (snapshot + clone) and `overlay` (overlayfs lower/upper) behind one trait |
| `crates/prtwin-control/src/runtime` | Runtimes: `docker` and `kubernetes` (kube rs, namespace + quota + Deployments per env, suspend = scale to 0) |
| `python/src/prtwin/subset` | `prtwin-subset`: relational subsetting by FK graph traversal (psycopg 3, streamed COPY) and fail closed PII/secret scrubbing |
| `python/src/prtwin/replay` | `prtwin-ingest` (OTLP/HTTP JSON or protobuf into Redis Streams) and `prtwin-replay` (paired deterministic replay with httpx, JSON aware diffing, latency stats, GitHub statuses and comments) |
| `dashboard` | Next.js dashboard (runs, route latency, diffs, envs, cost) |
| `demo/shop` | The app under test: a small Python shop (stdlib HTTP, psycopg pool), OTel instrumented, with a request scoped frozen clock and seeded RNG |
| `demo/pr-42`, `demo/pr-43` | Two "innocent" PRs: an N+1 checkout refactor and a response contract change |
| `deploy/k8s` | Control plane on Kubernetes with ZFS storage nodes |
| `scripts/e2e.py` | Everything, end to end, with assertions |

## How the pieces work

**Golden snapshot.** `prtwin snapshot --repo acme/shop` starts a throwaway Postgres on a fresh
snapshot directory (a ZFS dataset or a plain dir), runs the subsetter against the production
source, scrubs, verifies, does a clean shutdown (so clones start without crash recovery), and seals it.
Any gate failing discards the snapshot. Nothing half sanitized is ever published.

**Subsetting** (`python/src/prtwin/subset/subset.py`). Reads the FK graph from `pg_catalog`, samples N
root rows deterministically (`md5(pk || seed)`), then:
1. downward closure to a fixed point: every row pointing at a selected row (user to orders to
   order items, payments). Self references and full copy lookup tables do not propagate down,
   otherwise one referral chain or one popular product drags in the whole database;
2. upward closure to a fixed point: every parent a selected row needs, including self references
   (the sampled users' referrers);
3. streamed `COPY` per table, sequence repair, then a dangling FK check on every constraint plus
   configurable domain invariants ("every order has its payment", "order totals equal their line items").
   Tables nobody classified (not reachable, not full copy, not skipped) abort the build.

**Scrubbing, fail closed** (`python/src/prtwin/subset/scrub.py`). Three gates:
1. every text like column must have an explicit strategy, and `keep` on a column whose name looks
   sensitive (`email`, `card`, `token`, ...) is rejected unless marked `keep_reviewed`;
2. no HMAC key in the environment, no snapshot;
3. after scrubbing, every text value in every table is swept with detectors (email, phone, SSN,
   Luhn checked card numbers, AWS keys, Stripe keys, GitHub tokens, JWTs, private keys). One hit fails the build.

Pseudonyms are deterministic HMACs mapped to letters only, so joins on scrubbed columns still line
up and the output can never look like a card or phone number to the verifier.

**Environments** (`prtwin-control/src/envs.rs`). Clone the latest snapshot, start Postgres on the
clone, start the app image built at the PR commit. Timings are recorded per env: clone, clone to
queryable Postgres, clone to healthy app. The reaper meters running seconds and clone bytes,
suspends previews idle past `idle_suspend_secs` (compute stops, the clone stays), destroys envs for
closed PRs or ones abandoned past `abandon_after_secs`, and garbage collects orphaned containers
and clones after a crash. Requests through `/envs/{id}/proxy/...` wake a suspended env first.

**Recording.** The app emits one OTel server span per request carrying method, templated route,
path, query, allowlisted headers, body, status and a response hash. It exports OTLP/HTTP (protobuf from
the Python SDK; JSON is accepted too) to `prtwin-ingest`, which drops credentials and appends a
`RecordedRequest` to the Redis Stream `prtwin:traffic:<service>` (capped with `MAXLEN ~`). Consumer
group tailing is in `corpus.read_group`.

**Deterministic replay** (`prtwin-replay run`). The control plane records the run and spawns the
worker; the worker asks the control plane for fresh base and PR envs (clones of the same snapshot),
replays, diffs, posts to GitHub, destroys the envs and reports the result back.
Requests go out in recorded order, each with `x-prtwin-frozen-time` (its recorded timestamp) and
`x-prtwin-seed` (its trace id); the app reads time and randomness only through a request scoped
clock and RNG. Same data, same order, same clock, same randomness, so any response difference is the
code's doing. Requests are paired (base and PR back to back, order flipped by a per request coin) so
host noise hits both sides. Latency stats exclude a warmup window; a route regresses when P95 rises
past the threshold with enough samples and a minimum absolute delta.

## Run it

Needs Docker, Rust, Python 3.11+, Node 22 (dashboard only), and the Postgres 16 client tools.
`scripts/e2e.py` creates `python/.venv` and installs the Python plane on first run.

```bash
python3 scripts/e2e.py
```

Then the dashboard:

```bash
cd dashboard && npm ci && npm run build && npm start
```

Open http://localhost:3001. The API is on :8080 (`GET /v1/envs`, `/v1/runs`, `/v1/costs`, ...).

## Measured results

All from `scripts/e2e.py` and repeated runs, on a 4 vCPU cloud VM, overlay store, Docker runtime,
with the Python demo shop as the app under test.

| Claim | Measured |
|---|---|
| Postgres clone, CoW | 1 to 3 ms (overlay mount of a 150 MB sealed PGDATA) |
| Clone to queryable Postgres | 345 to 414 ms |
| Clone to healthy app | 2.2 to 2.6 s (Python shop boot included) |
| Wake a suspended env on request | 731 to 834 ms cold start through the proxy |
| Golden snapshot build | about 20 to 25 s: 10,080 of 250,000 users (4.03%: 10,000 sampled + 80 referrers via the self FK), 40,053 orders, 40,053 payments, 100,153 order items, 12 FKs and 3 invariants verified |
| Scrub verifier | 337,020 values swept in the slice, 0 findings; same sweep on raw prod flags 1,804,993 |
| Recorded corpus | 12,500 requests: OTel spans over OTLP/protobuf into `prtwin-ingest`, then a Redis Stream |
| Control run, main vs main | 3 of 3 pass: 12,500 requests, 100.00% byte identical responses, every route within about 3% P95 |
| PR 42 (N+1 checkout) | caught 4 of 4: checkout P95 +18%, +21%, +23%, +25% (paired bootstrap 95% CI lower bound +14% to +16%), P50 a steady +17%, 0 behavioral diffs |
| PR 43 (totals as dollars) | 1,756 behavioral diffs (every order history request), 0 latency regressions |
| GitHub | failing commit status + PR comment posted (to a local mock API) |
| Cost meter | always on rate $0.074 per env hour (1.5 vCPU, 1.5 GiB at list prices); effective rate falls with the suspended fraction |

## Honest limits

* **ZFS and Kubernetes were not exercised live in the build environment** (a Firecracker VM with
  no ZFS kernel module, and downloading kind/kubectl binaries was not allowed). The overlay store and
  Docker runtime ran everything above. The ZFS store is tested against a shim that asserts the exact
  `zfs create/snapshot/clone/destroy` sequence, and the Kubernetes runtime's manifests are tested by
  deserializing them into typed `k8s-openapi` objects. First thing to do on a real cluster: `kind`
  with a ZFS backed node, `deploy/k8s/prtwin.yaml`, then `scripts/e2e.py` pointed at it.
* Replay is sequential and paired, which is what makes writes deterministic. That caps throughput
  at roughly 400 to 450 paired requests per second here; partitioned concurrency (per user keys with
  disjoint writes) is the next step.
* Regression detection is a P95 threshold (10%) gated by a paired bootstrap CI that must exclude
  zero. An earlier fixed 20% threshold without the gate missed this N+1 in 1 of 3 runs, because the
  effect (+17% median) sits close to P95 noise. The gate is what makes 10% safe: the control runs
  stay clean.
* Determinism needs the app's cooperation: time and randomness must come from the request scoped
  clock and RNG (`demo/shop/shop/context.py`). Database side `now()` or `random()` would leak.
* Cost is computed from configured unit prices (`[pricing]`) times metered running hours and clone
  bytes. It is a meter, not a cloud bill.
