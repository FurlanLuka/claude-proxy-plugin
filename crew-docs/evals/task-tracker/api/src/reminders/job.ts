import cron from "node-cron";
import { findDueTasks, markReminded } from "./query";
import { sendEmail } from "../lib/mail";
import { logEvent } from "../lib/log";

const WINDOW_MINUTES = 60;

export function startReminderJob() {
  cron.schedule("*/5 * * * *", () => runReminders(new Date()));
}

// Emails the assignee once when a task is due within the next hour.
export function runReminders(now: Date) {
  const due = findDueTasks(now, WINDOW_MINUTES);
  for (const task of due) {
    const to = task.assigneeEmail ?? task.ownerEmail;
    if (!to) continue;
    sendEmail(to, "Task due soon", `"${task.title}" is due at ${task.dueAt}.`);
    markReminded(task.id);
    logEvent("task.reminded", task.id);
  }
}
