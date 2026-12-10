from dataclasses import dataclass

from app.db import execute, fetch_all


@dataclass
class Profile:
    user_id: str
    display_name: str
    timezone: str


def get_profile(user_id: str) -> Profile:
    rows = fetch_all("SELECT user_id, display_name, timezone FROM profiles WHERE user_id = %s", (user_id,))
    return Profile(**rows[0])


def update_profile(user_id: str, body: dict) -> Profile:
    name = body.get("display_name", "").strip()
    if not name:
        raise ValueError("display_name is required")
    execute(
        "UPDATE profiles SET display_name = %s, timezone = %s WHERE user_id = %s",
        (name, body.get("timezone", "UTC"), user_id),
    )
    return get_profile(user_id)
