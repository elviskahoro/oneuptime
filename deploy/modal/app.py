"""OneUptime on Modal: the unified Rust `oneuptime` binary (app/API/ingest/
workers), Postgres on Neon, analytics on Hotdata, cache on modal-redis.

    modal secret create oneuptime --from-dotenv .env.modal   # see README.md
    modal deploy deploy/modal/app.py

The binary image is built on RWX (.rwx/image.yml) and pushed to Cloudflare's
registry; deploy.sh refreshes the `cf-registry` secret before each deploy.
"""
import os
import subprocess

import modal


app = modal.App("oneuptime")
secret = modal.Secret.from_name("oneuptime")

# The registry password is short-lived, so deploy.sh refreshes the
# `cf-registry` secret before each deploy.
IMAGE_REF = os.environ.get("ONEUPTIME_IMAGE", "unset")  # only read at deploy time
registry_secret = modal.Secret.from_name("cf-registry")
image = (
    modal.Image.from_registry(IMAGE_REF, secret=registry_secret, add_python="3.12")
    .workdir("/opt/oneuptime")
)

PORT = 3002


def _runtime_env(extra: dict) -> dict:
    env = {**os.environ, **extra}
    # modal-redis publishes its tunnel address (it changes on every restart)
    # in a Dict, but a scaled-to-zero server leaves a stale address there.
    # Wake the deployed Redis class instead so ping cold-starts it and
    # re-publishes a live address; fall back to the Dict on any failure.
    address = None
    try:
        address = modal.Cls.from_name("modal-redis", "Redis")().ping.remote()
    except Exception as e:  # noqa: BLE001 - wake is best-effort
        print(f"modal-redis wake failed ({e}); falling back to Dict address", flush=True)
    if not address:
        try:
            address = modal.Dict.from_name("modal-redis-meta").get("address")
        except Exception:  # noqa: BLE001
            address = None
    if address:
        host, _, port = address.rpartition(":")
        env["VALKEY_HOST"] = host
        env["VALKEY_PORT"] = port or "6379"
    env.setdefault("DATABASE_SSL_ENABLED", "true")
    env.setdefault("DATABASE_SSL_REJECT_UNAUTHORIZED", "false")
    env.setdefault("CLICKHOUSE_BACKEND", "hotdata")
    env.setdefault("BIND_HOST", "0.0.0.0")
    return env


# No min_containers: scale to zero when idle, like the Langfuse web function.
# First request after idle pays the cold start (migrations + Hotdata schema
# sync); startup_timeout covers it and scaledown_window keeps it warm for
# 610s after traffic. The binary runs every role (app, API, OTLP ingest,
# workers) in one process, so workers pause while scaled to zero and resume
# on the next warm container.
@app.function(
    image=image,
    secrets=[secret],
    cpu=4,
    memory=8192,
    timeout=3600,
    scaledown_window=610,
)
@modal.concurrent(max_inputs=100)
@modal.web_server(PORT, startup_timeout=300)
def web():
    env = _runtime_env({"PORT": str(PORT), "APP_PORT": str(PORT)})
    subprocess.Popen(["/opt/oneuptime/oneuptime"], env=env, cwd="/opt/oneuptime")


@app.local_entrypoint()
def servers() -> None:
    """Print live deployments (the web URL is printed by `modal deploy`)."""
    print("oneuptime web is a @modal.web_server; use `modal app list` for its URL")
