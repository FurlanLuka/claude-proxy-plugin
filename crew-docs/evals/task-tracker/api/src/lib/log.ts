export function logEvent(name: string, taskId: string) {
  console.log(JSON.stringify({ at: new Date().toISOString(), event: name, task: taskId }));
}
