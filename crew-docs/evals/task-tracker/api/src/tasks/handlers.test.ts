import { createTask } from "./handlers";

test("createTask rejects a missing title", () => {
  const res: any = { status: () => res, json: () => res };
  expect(() => createTask({ body: {} } as any, res)).toThrow("title is required");
});
