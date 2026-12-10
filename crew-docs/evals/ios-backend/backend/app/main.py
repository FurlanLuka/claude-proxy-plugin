from fastapi import FastAPI

from app.profile import get_profile, update_profile
from app.sync import pull_changes, push_changes

app = FastAPI()


@app.get("/sync/changes")
def sync_changes(user_id: str, since: int):
    return pull_changes(user_id, since)


@app.post("/sync/push")
def sync_push(user_id: str, batch: dict):
    return push_changes(user_id, batch)


@app.get("/profile")
def read_profile(user_id: str):
    return get_profile(user_id)


@app.put("/profile")
def write_profile(user_id: str, body: dict):
    return update_profile(user_id, body)
