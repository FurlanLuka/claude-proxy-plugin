import express from "express";
import { createTask, updateTask, completeTask, assignTask } from "./tasks/handlers";
import { exportTasksCsv } from "./export/handlers";
import { startReminderJob } from "./reminders/job";

const app = express();
app.use(express.json());

app.post("/tasks", createTask);
app.put("/tasks/:id", updateTask);
app.post("/tasks/:id/complete", completeTask);
app.post("/tasks/:id/assign", assignTask);
app.get("/export/tasks.csv", exportTasksCsv);

startReminderJob();
app.listen(3000);
