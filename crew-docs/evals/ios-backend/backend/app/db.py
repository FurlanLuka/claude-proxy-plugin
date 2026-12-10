import os

import psycopg

_conn = psycopg.connect(os.environ["DATABASE_URL"])


def fetch_all(sql: str, params: tuple) -> list[dict]:
    with _conn.cursor(row_factory=psycopg.rows.dict_row) as cur:
        cur.execute(sql, params)
        return cur.fetchall()


def execute(sql: str, params: tuple) -> None:
    with _conn.cursor() as cur:
        cur.execute(sql, params)
    _conn.commit()
