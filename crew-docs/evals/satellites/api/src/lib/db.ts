import { Pool } from 'pg';

const pool = new Pool();

export const db = {
    query: (sql: string, params: unknown[]) => pool.query(sql, params).then((r) => r.rows),
    find: (table: string, id: string) => pool.query(`select * from ${table} where id = $1`, [id]).then((r) => r.rows[0]),
    insert: (table: string, row: object) => pool.query(`insert into ${table} values ($1) returning *`, [row]).then((r) => r.rows[0]),
    update: (table: string, id: string, patch: object) => pool.query(`update ${table} set data = $2 where id = $1`, [id, patch]),
    remove: (table: string, id: string) => pool.query(`delete from ${table} where id = $1`, [id]),
};
