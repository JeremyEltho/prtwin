"""Foreign key dependency graph, read from pg_catalog."""
from __future__ import annotations

from dataclasses import dataclass, field

import psycopg


@dataclass
class ForeignKey:
    name: str
    child: str
    child_cols: list[str]
    parent: str
    parent_cols: list[str]

    @property
    def is_self_reference(self) -> bool:
        return self.child == self.parent


@dataclass
class Column:
    name: str
    data_type: str
    nullable: bool


@dataclass
class Table:
    name: str
    pk: list[str]
    columns: list[Column] = field(default_factory=list)


@dataclass
class Graph:
    tables: dict[str, Table] = field(default_factory=dict)
    fks: list[ForeignKey] = field(default_factory=list)

    @staticmethod
    def load(conn: psycopg.Connection) -> "Graph":
        g = Graph()
        for name, pk in conn.execute(
            """SELECT c.relname,
                      coalesce((SELECT array_agg(a.attname::text ORDER BY k.ord)
                         FROM pg_index i
                         CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, ord)
                         JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                        WHERE i.indrelid = c.oid AND i.indisprimary), '{}')
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p')
                ORDER BY 1"""
        ):
            g.tables[name] = Table(name, list(pk))
        for t, col, udt, nullable in conn.execute(
            """SELECT table_name::text, column_name::text, udt_name::text, is_nullable = 'YES'
                 FROM information_schema.columns WHERE table_schema = 'public'
                ORDER BY table_name, ordinal_position"""
        ):
            if t in g.tables:
                g.tables[t].columns.append(Column(col, udt, nullable))
        for row in conn.execute(
            """SELECT con.conname::text, ch.relname::text,
                      (SELECT array_agg(a.attname::text ORDER BY k.ord) FROM unnest(con.conkey) WITH ORDINALITY k(n, ord)
                         JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.n),
                      pa.relname::text,
                      (SELECT array_agg(a.attname::text ORDER BY k.ord) FROM unnest(con.confkey) WITH ORDINALITY k(n, ord)
                         JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.n)
                 FROM pg_constraint con
                 JOIN pg_class ch ON ch.oid = con.conrelid
                 JOIN pg_class pa ON pa.oid = con.confrelid
                 JOIN pg_namespace n ON n.oid = ch.relnamespace
                WHERE con.contype = 'f' AND n.nspname = 'public'
                ORDER BY 1"""
        ):
            g.fks.append(ForeignKey(row[0], row[1], list(row[2]), row[3], list(row[4])))
        return g

    def require_pk(self, table: str) -> Table:
        t = self.tables.get(table)
        if t is None:
            raise ValueError(f"table {table} does not exist")
        if not t.pk:
            raise ValueError(f"table {table} has no primary key; subsetting needs one")
        return t
