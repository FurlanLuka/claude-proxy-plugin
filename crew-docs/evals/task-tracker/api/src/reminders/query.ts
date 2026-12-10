import { query } from "../lib/db";

export function findDueTasks(now: Date, windowMinutes: number) {
  const until = new Date(now.getTime() + windowMinutes * 60_000);
  return query(
    "SELECT id, data FROM tasks WHERE NOT (data->>'done')::bool AND NOT (data->>'reminded')::bool AND (data->>'dueAt')::timestamptz <= $1",
    [until.toISOString()],
  ).map((r: any) => ({ ...r.data, id: r.id }));
}

export function markReminded(id: string) {
  query("UPDATE tasks SET data = jsonb_set(data, '{reminded}', 'true') WHERE id = $1", [id]);
}
