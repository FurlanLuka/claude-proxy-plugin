export interface TaskInput {
  title: string;
  dueAt?: string;
  ownerEmail?: string;
}

export function validateTask(body: any): TaskInput {
  if (!body || typeof body.title !== "string" || body.title.trim() === "") {
    throw new Error("title is required");
  }
  if (body.dueAt && Number.isNaN(Date.parse(body.dueAt))) {
    throw new Error("dueAt must be a date");
  }
  return { title: body.title.trim(), dueAt: body.dueAt, ownerEmail: body.ownerEmail };
}
