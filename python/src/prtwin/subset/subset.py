"""Subsetting by FK graph traversal.

1. Sample root_count rows of the root table deterministically (md5(pk || seed)).
2. Downward closure to a fixed point: every row that points (transitively) at a selected row,
   so a sampled user keeps all of its orders, order items, payments, addresses. Self references
   and full copy lookup tables do not propagate downward, otherwise one referral chain or one
   popular product drags in the whole database.
3. Upward closure to a fixed point: every parent a selected row needs (referrers, products), so
   the slice has zero dangling foreign keys.
4. Stream each table with COPY into the target, fix sequences, then verify every FK and every
   configured invariant on the target.
"""
from __future__ import annotations

import logging
import time
from dataclasses import asdict, dataclass

import psycopg

from ..sql import qi, ql
from .config import SubsetConfig
from .graph import ForeignKey, Graph

log = logging.getLogger("prtwin.subset")


def sel(table: str) -> str:
    return qi(f"_prtwin_sel_{table}")


def pk_list(cols: list[str], alias: str) -> str:
    return ", ".join(f"{alias}.{qi(c)}" for c in cols)


def join_on(left: str, lcols: list[str], right: str, rcols: list[str]) -> str:
    return " AND ".join(f"{left}.{qi(l)} = {right}.{qi(r)}" for l, r in zip(lcols, rcols))


def downward_sql(g: Graph, fk: ForeignKey) -> str:
    """Insert into sel(child) every child row that references a selected parent row."""
    child, parent = g.tables[fk.child], g.tables[fk.parent]
    return (
        f"INSERT INTO {sel(fk.child)} SELECT {pk_list(child.pk, 'c')} FROM {qi(fk.child)} c "
        f"JOIN {qi(fk.parent)} p ON {join_on('c', fk.child_cols, 'p', fk.parent_cols)} "
        f"JOIN {sel(fk.parent)} s ON {join_on('p', parent.pk, 's', parent.pk)} ON CONFLICT DO NOTHING"
    )


def upward_sql(g: Graph, fk: ForeignKey) -> str:
    """Insert into sel(parent) every parent row referenced by a selected child row."""
    child, parent = g.tables[fk.child], g.tables[fk.parent]
    return (
        f"INSERT INTO {sel(fk.parent)} SELECT DISTINCT {pk_list(parent.pk, 'p')} FROM {sel(fk.child)} s "
        f"JOIN {qi(fk.child)} c ON {join_on('c', child.pk, 's', child.pk)} "
        f"JOIN {qi(fk.parent)} p ON {join_on('c', fk.child_cols, 'p', fk.parent_cols)} ON CONFLICT DO NOTHING"
    )


@dataclass
class TableStat:
    table: str
    source_rows: int
    slice_rows: int
    mode: str


def _exec(conn: psycopg.Connection, sql: str) -> int:
    return conn.execute(sql).rowcount


def run(cfg: SubsetConfig, source: psycopg.Connection, target: psycopg.Connection) -> dict:
    started = time.monotonic()
    g = Graph.load(source)
    g.require_pk(cfg.root_table)
    full, skip = set(cfg.full_copy), set(cfg.skip)
    for t in full | skip:
        if t not in g.tables:
            raise ValueError(f"config names table {t} which does not exist")
    in_slice = lambda t: t not in full and t not in skip

    sliced = [t for t in g.tables if in_slice(t)]
    for t in sliced:
        table = g.require_pk(t)
        cols = ", ".join(qi(c) for c in table.pk)
        source.execute(f"DROP TABLE IF EXISTS {sel(t)}")
        source.execute(f"CREATE TEMP TABLE {sel(t)} AS SELECT {pk_list(table.pk, 'x')} FROM {qi(t)} x WITH NO DATA")
        source.execute(f"ALTER TABLE {sel(t)} ADD PRIMARY KEY ({cols})")

    # 1. Root sample.
    root = g.require_pk(cfg.root_table)
    pkcat = " || ',' || ".join(f"x.{qi(c)}::text" for c in root.pk)
    n = _exec(
        source,
        f"INSERT INTO {sel(cfg.root_table)} SELECT {pk_list(root.pk, 'x')} FROM {qi(cfg.root_table)} x "
        f"ORDER BY md5({pkcat} || {ql(cfg.seed)}) LIMIT {int(cfg.root_count)}",
    )
    log.info("sampled %d root rows from %s", n, cfg.root_table)

    # 2. Downward closure to a fixed point.
    reached = {cfg.root_table}
    while True:
        grew = 0
        for fk in g.fks:
            if fk.is_self_reference or not in_slice(fk.child) or not in_slice(fk.parent) or fk.parent not in reached:
                continue
            added = _exec(source, downward_sql(g, fk))
            if fk.child not in reached:
                reached.add(fk.child)
                grew += 1
            grew += added
            if added:
                log.info("downward %s: %s -> %s +%d", fk.name, fk.parent, fk.child, added)
        if not grew:
            break

    # 3. Upward closure to a fixed point (includes self references).
    while True:
        grew = 0
        for fk in g.fks:
            if not in_slice(fk.child) or not in_slice(fk.parent):
                continue
            added = _exec(source, upward_sql(g, fk))
            if added:
                log.info("upward %s: %s -> %s +%d", fk.name, fk.child, fk.parent, added)
                reached.add(fk.parent)
            grew += added
        if not grew:
            break

    # Fail closed on tables nobody thought about.
    orphans = [t for t in sliced if t not in reached]
    if orphans:
        raise ValueError(
            f"tables {orphans} are not reachable from {cfg.root_table} and are not listed in full_copy or skip; classify them explicitly"
        )

    # 4. Stream data. FK triggers are off during load; integrity is verified explicitly after.
    target.execute("SET session_replication_role = replica")
    stats: list[TableStat] = []
    for name, table in g.tables.items():
        source_rows = source.execute(f"SELECT count(*) FROM {qi(name)}").fetchone()[0]
        if name in skip:
            stats.append(TableStat(name, source_rows, 0, "skip"))
            continue
        if name in full:
            select, mode = f"SELECT * FROM {qi(name)}", "full_copy"
        else:
            select = f"SELECT t.* FROM {qi(name)} t JOIN {sel(name)} s ON {join_on('t', table.pk, 's', table.pk)}"
            mode = "sliced"
        with source.cursor() as sc, target.cursor() as tc:
            with sc.copy(f"COPY ({select}) TO STDOUT") as out, tc.copy(f"COPY {qi(name)} FROM STDIN") as inp:
                for chunk in out:
                    inp.write(chunk)
            slice_rows = tc.rowcount
        log.info("copied %s (%s): %d of %d rows", name, mode, slice_rows, source_rows)
        stats.append(TableStat(name, source_rows, slice_rows, mode))
    target.execute("SET session_replication_role = DEFAULT")

    # Sequences follow the data so new inserts in the PR env do not collide.
    for name, table in g.tables.items():
        for col in table.columns:
            seq = target.execute("SELECT pg_get_serial_sequence(%s, %s)", (qi(name), col.name)).fetchone()[0]
            if seq:
                target.execute(
                    f"SELECT setval({ql(seq)}, coalesce((SELECT max({qi(col.name)}) FROM {qi(name)}), 0) + 1, false)"
                )

    fk_checks = verify_integrity(g, target)
    invariants_checked = verify_invariants(cfg, target)
    root_stat = next(s for s in stats if s.table == cfg.root_table)
    return {
        "root_table": cfg.root_table,
        "root_rows": root_stat.slice_rows,
        "root_source_rows": root_stat.source_rows,
        "root_fraction": root_stat.slice_rows / root_stat.source_rows if root_stat.source_rows else 0.0,
        "tables": [asdict(s) for s in stats],
        "fk_checks": fk_checks,
        "invariants_checked": invariants_checked,
        "elapsed_ms": int((time.monotonic() - started) * 1000),
    }


def verify_integrity(g: Graph, target: psycopg.Connection) -> int:
    """Every FK in the target must resolve. Returns the number of FKs checked."""
    broken = {}
    for fk in g.fks:
        not_null = " AND ".join(f"c.{qi(c)} IS NOT NULL" for c in fk.child_cols)
        n = target.execute(
            f"SELECT count(*) FROM {qi(fk.child)} c WHERE {not_null} AND NOT EXISTS "
            f"(SELECT 1 FROM {qi(fk.parent)} p WHERE {join_on('c', fk.child_cols, 'p', fk.parent_cols)})"
        ).fetchone()[0]
        if n:
            broken[fk.name] = n
    if broken:
        raise ValueError(f"slice has dangling foreign keys: {broken}")
    return len(g.fks)


def verify_invariants(cfg: SubsetConfig, target: psycopg.Connection) -> int:
    for inv in cfg.invariants:
        n = target.execute(inv.sql).fetchone()[0]
        if n:
            raise ValueError(f"invariant {inv.name!r} violated by {n} rows")
        log.info("invariant ok: %s", inv.name)
    return len(cfg.invariants)
