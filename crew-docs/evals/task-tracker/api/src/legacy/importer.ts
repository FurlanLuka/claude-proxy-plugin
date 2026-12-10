// Old one-off import from the previous tool. Nothing calls it any more.
export function importFromTrello(dump: string) {
  return dump.split("\n").filter(Boolean).map((line) => ({ title: line.trim() }));
}
