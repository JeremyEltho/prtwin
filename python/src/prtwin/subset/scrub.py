"""Fail closed PII and secret scrubbing.

Three gates, any of which aborts the snapshot:
  1. classification: every text like column in the slice must have an explicit strategy;
     `keep` on a column whose name smells sensitive is rejected too.
  2. key: no HMAC key in the environment, no snapshot.
  3. verification: after scrubbing, every text like value in every table is swept with the
     detectors; a single unexpected hit fails the build.
"""
from __future__ import annotations

import hashlib
import hmac
import logging
import os
from dataclasses import asdict, dataclass, field

import psycopg

from ..sql import qi
from . import detect
from .config import ScrubConfig, Strategy
from .graph import Graph

log = logging.getLogger("prtwin.scrub")

TEXTLIKE = {"text", "varchar", "bpchar", "json", "jsonb", "citext", "name"}
SENSITIVE_NAMES = (
    "email", "phone", "ssn", "tax", "password", "passwd", "token", "secret", "card", "pan", "iban", "key",
    "line1", "address", "street", "dob", "birth", "full_name", "first_name", "last_name", "ip",
)
FIRST = ["Alex", "Blair", "Casey", "Devon", "Emery", "Finley", "Harper", "Jordan", "Kai", "Logan", "Morgan", "Quinn", "Riley", "Sage", "Taylor", "Rowan"]
LAST = ["Archer", "Brooks", "Carter", "Ellis", "Foster", "Gray", "Hayes", "Lane", "Monroe", "Parker", "Reed", "Shaw", "Tate", "Vale", "West", "Young"]


def is_textlike(udt: str) -> bool:
    return udt in TEXTLIKE


def looks_sensitive(column: str) -> bool:
    c = column.lower()
    return any(s in c for s in SENSITIVE_NAMES)


def letters(digest: bytes, n: int) -> str:
    """Map hash bytes onto letters only, so pseudonyms never contain digit runs that look like cards or phones."""
    nibbles = [x for b in digest for x in (b >> 4, b & 0x0F)]
    return "".join(chr(ord("a") + x) for x in nibbles[:n])


class Scrubber:
    def __init__(self, key: bytes):
        self.key = key

    @classmethod
    def from_env(cls, cfg: ScrubConfig) -> "Scrubber":
        key = os.environ.get(cfg.key_env)
        if not key:
            raise RuntimeError(f"scrub key {cfg.key_env} is not set; refusing to build a snapshot without it")
        if len(key) < 16:
            raise RuntimeError(f"scrub key {cfg.key_env} is shorter than 16 bytes")
        return cls(key.encode())

    def _mac(self, column: str, value: str) -> bytes:
        return hmac.new(self.key, column.encode() + b"\0" + value.encode(), hashlib.sha256).digest()

    def transform(self, column: str, strategy: Strategy, value: str | None) -> str | None:
        """Deterministic per (key, column, value), so joins on scrubbed columns still line up."""
        if value is None:
            return None
        if strategy.name == "const":
            return strategy.const
        h = self._mac(column, value)
        match strategy.name:
            case "keep" | "keep_reviewed":
                return value
            case "null":
                return None
            case "email":
                return f"user_{letters(h, 16)}@example.test"
            case "name":
                return f"{FIRST[h[0] % 16]} {LAST[h[1] % 16]}"
            case "phone":
                return f"(555) 555-01{h[2] % 100:02d}"
            case "street":
                return f"{100 + int.from_bytes(h[3:5], 'big') % 9000} {LAST[h[5] % 16]} St"
            case "zip":
                return value[:3] + "00"
            case "hash":
                return letters(h, 24)
            case "secret":
                return f"prtwin_redacted_{letters(h, 12)}"
            case "card":
                return f"tok_{letters(h, 16)}"
            case "free_text":
                return detect.redact(value)
        raise ValueError(f"unknown strategy {strategy.name}")


def classify(g: Graph, cfg: ScrubConfig) -> dict[tuple[str, str], Strategy]:
    """Gate 1: every text like column must be classified."""
    plan, missing, unsafe_keep = {}, [], []
    for t, table in g.tables.items():
        for c in table.columns:
            if not is_textlike(c.data_type):
                continue
            key = f"{t}.{c.name}"
            s = cfg.columns.get(key)
            if s is None:
                missing.append(key)
            elif s.name == "keep" and looks_sensitive(c.name):
                unsafe_keep.append(key)
            else:
                plan[(t, c.name)] = s
    if missing or unsafe_keep:
        raise ValueError(
            "scrub classification failed (fail closed).\n"
            f"  unclassified columns: {missing}\n"
            f"  `keep` on sensitive looking columns (use keep_reviewed if truly safe): {unsafe_keep}"
        )
    stale = [k for k in cfg.columns if tuple(k.split(".", 1)) not in plan]
    if stale:
        log.warning("scrub config mentions columns that no longer exist: %s", stale)
    return plan


def apply(g: Graph, cfg: ScrubConfig, scrubber: Scrubber, db: psycopg.Connection) -> dict:
    """Values stream out by PK, get transformed, stream back via COPY into a temp table, and land
    with one UPDATE ... FROM per table."""
    plan = classify(g, cfg)
    report = {"columns_classified": len(plan), "columns_rewritten": 0, "rows_rewritten": 0}
    by_table: dict[str, list[tuple[str, Strategy]]] = {}
    for (t, c), s in plan.items():
        if s.name not in ("keep", "keep_reviewed"):
            by_table.setdefault(t, []).append((c, s))
    for t, cols in by_table.items():
        table = g.tables[t]
        pk_sel = ", ".join(f"{qi(c)}::text" for c in table.pk)
        col_sel = ", ".join(f"{qi(c)}::text" for c, _ in cols)
        rows = db.execute(f"SELECT {pk_sel}, {col_sel} FROM {qi(t)}").fetchall()
        if not rows:
            continue
        tmp = qi(f"_prtwin_scrub_{t}")
        all_cols = [qi(c) for c in table.pk] + [qi(c) for c, _ in cols]
        db.execute(f"DROP TABLE IF EXISTS {tmp}")
        db.execute(f"CREATE TEMP TABLE {tmp} AS SELECT {', '.join(all_cols)} FROM {qi(t)} WITH NO DATA")
        npk = len(table.pk)
        with db.cursor() as cur, cur.copy(f"COPY {tmp} FROM STDIN") as cp:
            for r in rows:
                out = list(r[:npk])
                for j, (c, s) in enumerate(cols):
                    out.append(scrubber.transform(f"{t}.{c}", s, r[npk + j]))
                cp.write_row(out)
        sets = ", ".join(f"{qi(c)} = s.{qi(c)}" for c, _ in cols)
        on = " AND ".join(f"t.{qi(c)} = s.{qi(c)}" for c in table.pk)
        n = db.execute(f"UPDATE {qi(t)} t SET {sets} FROM {tmp} s WHERE {on}").rowcount
        db.execute(f"DROP TABLE {tmp}")
        log.info("scrubbed %s: %d columns, %d rows", t, len(cols), n)
        report["columns_rewritten"] += len(cols)
        report["rows_rewritten"] += n
    return report


@dataclass
class Finding:
    table: str
    column: str
    pk: str
    kind: str
    sample: str


@dataclass
class VerifyReport:
    columns_scanned: int = 0
    values_scanned: int = 0
    total_findings: int = 0
    findings: list[Finding] = field(default_factory=list)

    def to_dict(self) -> dict:
        return asdict(self)


def verify(g: Graph, db: psycopg.Connection) -> VerifyReport:
    """Gate 3: sweep every text like value in every table with the detectors."""
    rep = VerifyReport()
    for t, table in g.tables.items():
        cols = [c.name for c in table.columns if is_textlike(c.data_type)]
        if not cols:
            continue
        pk = " || ',' || ".join(f"{qi(c)}::text" for c in table.pk) if table.pk else "ctid::text"
        sel = ", ".join(f"{qi(c)}::text" for c in cols)
        rep.columns_scanned += len(cols)
        # Server side cursor (needs a transaction): stream rows instead of holding whole tables in memory.
        with db.transaction(), db.cursor(name=f"verify_{t}") as cur:
            cur.itersize = 5000
            cur.execute(f"SELECT {pk}, {sel} FROM {qi(t)}")
            for row in cur:
                for c, v in zip(cols, row[1:]):
                    if v is None:
                        continue
                    rep.values_scanned += 1
                    for h in detect.scan(v):
                        rep.total_findings += 1
                        if len(rep.findings) < 25:
                            rep.findings.append(Finding(t, c, row[0], h.kind, detect.mask(v[h.start:h.end])))
    return rep
