import { Request, Response } from "express";
import { listTasks, Task } from "../tasks/store";

export function exportTasksCsv(_req: Request, res: Response) {
  res.setHeader("Content-Type", "text/csv");
  res.send(toCsv(listTasks()));
}

export function toCsv(tasks: Task[]): string {
  const header = "id,title,due_at,done";
  const rows = tasks.map((t) => [t.id, quote(t.title), t.dueAt ?? "", t.done ? "yes" : "no"].join(","));
  return [header, ...rows].join("\n");
}

function quote(value: string): string {
  return `"${value.replace(/"/g, '""')}"`;
}
