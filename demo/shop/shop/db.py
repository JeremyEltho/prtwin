import os
from contextlib import contextmanager

from psycopg_pool import ConnectionPool

pool = ConnectionPool(os.environ.get("DATABASE_URL", ""), min_size=2, max_size=10, open=False)


def query(sql: str, params=()) -> list[tuple]:
    with pool.connection() as conn:
        return conn.execute(sql, params).fetchall()


@contextmanager
def tx():
    with pool.connection() as conn, conn.transaction():
        yield conn
