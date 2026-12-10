import { Request, Response } from "express";
import { insertTask, findTask, saveTask } from "./store";
import { validateTask } from "./validate";
import { logEvent } from "../lib/log";
import { sendEmail } from "../lib/mail";

export function createTask(req: Request, res: Response) {
  const input = validateTask(req.body);
  const task = insertTask({ ...input, done: false, reminded: false });
  logEvent("task.created", task.id);
  res.status(201).json(task);
}

export function updateTask(req: Request, res: Response) {
  const task = findTask(req.params.id);
  const changes = validateTask({ ...task, ...req.body });
  saveTask({ ...task, ...changes });
  logEvent("task.updated", task.id);
  res.json(task);
}

export function completeTask(req: Request, res: Response) {
  const task = findTask(req.params.id);
  saveTask({ ...task, done: true });
  logEvent("task.completed", task.id);
  if (task.ownerEmail) {
    sendEmail(task.ownerEmail, "Task done", `"${task.title}" was completed.`);
  }
  res.json({ ok: true });
}

export function assignTask(req: Request, res: Response) {
  const task = findTask(req.params.id);
  saveTask({ ...task, assigneeEmail: req.body.email });
  sendEmail(req.body.email, "New task", `You were assigned "${task.title}", due ${task.dueAt}.`);
  res.json({ ok: true });
}
