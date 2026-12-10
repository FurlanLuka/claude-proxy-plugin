import { query } from "../lib/db";

export interface Task {
  id: string;
  title: string;
  dueAt?: string;
  done: boolean;
  reminded: boolean;
  ownerEmail?: string;
  assigneeEmail?: string;
}

export function insertTask(task: Omit<Task, "id">): Task {
  const rows = query("INSERT INTO tasks (data) VALUES ($1) RETURNING id", [JSON.stringify(task)]);
  return { ...task, id: rows[0].id };
}

export function findTask(id: string): Task {
  const rows = query("SELECT data FROM tasks WHERE id = $1", [id]);
  if (rows.length === 0) throw new Error(`task ${id} not found`);
  return { ...rows[0].data, id };
}

export function saveTask(task: Task) {
  query("UPDATE tasks SET data = $2 WHERE id = $1", [task.id, JSON.stringify(task)]);
}

export function listTasks(): Task[] {
  return query("SELECT id, data FROM tasks ORDER BY id", []).map((r: any) => ({ ...r.data, id: r.id }));
}
