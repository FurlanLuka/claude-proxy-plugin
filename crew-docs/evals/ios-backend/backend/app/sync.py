from dataclasses import dataclass

from app.db import execute, fetch_all


@dataclass
class Change:
    id: str
    entity: str
    payload: dict
    version: int


def pull_changes(user_id: str, since: int) -> list[Change]:
    """Everything that changed for this user after the given version, oldest first."""
    rows = fetch_all(
        "SELECT id, entity, payload, version FROM changes WHERE user_id = %s AND version > %s ORDER BY version",
        (user_id, since),
    )
    return [Change(**row) for row in rows]


def push_changes(user_id: str, batch: dict) -> dict:
    """Applies offline edits from a device. Later versions win; older ones are reported as conflicts."""
    conflicts = []
    for change in batch.get("changes", []):
        if not apply_change(user_id, change):
            conflicts.append(change["id"])
    return {"conflicts": conflicts}


def apply_change(user_id: str, change: dict) -> bool:
    current = fetch_all("SELECT version FROM changes WHERE id = %s", (change["id"],))
    if current and current[0]["version"] >= change["version"]:
        return False
    execute(
        "INSERT INTO changes (id, user_id, entity, payload, version) VALUES (%s, %s, %s, %s, %s) "
        "ON CONFLICT (id) DO UPDATE SET payload = EXCLUDED.payload, version = EXCLUDED.version",
        (change["id"], user_id, change["entity"], change["payload"], change["version"]),
    )
    return True
