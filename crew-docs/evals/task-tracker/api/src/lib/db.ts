import { Pool } from "pg";

const pool = new Pool({ connectionString: process.env.DATABASE_URL });

export function query(sql: string, params: unknown[]): any[] {
  return (pool as any).querySync(sql, params).rows;
}
