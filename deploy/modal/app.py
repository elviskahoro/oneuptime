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

# Cloudflare registry pull credentials, refreshed by deploy.sh (short-lived).
IMAGE_REF = os.environ.get("ONEUPTIME_IMAGE", "unset")  # only read at deploy time
registry_secret = modal.Secret.from_name("cf-registry")
image = (
    modal.Image.from_registry(IMAGE_REF, secret=registry_secret, add_python="3.12")
    .workdir("/opt/oneuptime")
)

PORT = 3002
OTLP_GRPC_PORT = 4317
# Public web hostname (no scheme); used for links, cookies, and frontend env.
DEFAULT_HOST = "elviskahoro--oneuptime-web.us-east.modal.run"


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
    env.setdefault("ONEUPTIME_FILES_ROOT", "/usr/src")
    host = os.environ.get("ONEUPTIME_HOST") or os.environ.get("HOST") or DEFAULT_HOST
    env["HOST"] = host.removeprefix("https://").removeprefix("http://").split("/")[0]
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
    binary = _find_binary()
    print(f"starting {binary}", flush=True)
    subprocess.Popen([binary], env=env, cwd=os.path.dirname(binary))


def _find_binary() -> str:
    # RWX snapshots the whole task FS, so the staged binary may sit under
    # the stage prefix instead of /opt. Locate it and log what exists.
    candidates = [
        "/opt/oneuptime/oneuptime",
        "/tmp/stage/opt/oneuptime/oneuptime",
        "/workspace/opt/oneuptime/oneuptime",
    ]
    binary = next((c for c in candidates if os.path.exists(c)), None)
    if binary is None:
        import subprocess as sp

        print(sp.run(["find", "/", "-name", "oneuptime", "-type", "f"], capture_output=True, text=True, timeout=120).stdout[:2000], flush=True)
        raise FileNotFoundError("oneuptime binary not found at any candidate path")
    return binary


@app.local_entrypoint()
def servers() -> None:
    """Print live deployments (the web URL is printed by `modal deploy`)."""
    print("oneuptime web is a @modal.web_server; use `modal app list` for its URL")


# OTLP over gRPC (:4317) cannot go through the HTTP web_server proxy above.
# A second, always-warm instance of the same binary serves it via a Modal
# TCP tunnel (the modal-redis pattern): clients connect to the host:port
# published in the `oneuptime-grpc-meta` Dict. min_containers=1 is required
# — external gRPC clients cannot wake a scaled-to-zero class, and the
# tunnel only exists while a container is up. Set min_containers=0 to
# disable the gRPC endpoint entirely. The tunnel is unencrypted; ingestion
# still authenticates with the x-oneuptime-token metadata.
@app.cls(
    image=image,
    secrets=[secret],
    cpu=2,
    memory=4096,
    timeout=24 * 3600,
    min_containers=1,
    scaledown_window=3600,
)
class OtlpGrpc:
    @modal.enter()
    def start(self):
        self.forward = modal.forward(OTLP_GRPC_PORT, unencrypted=True)
        tunnel = self.forward.__enter__()
        host, port = tunnel.tcp_socket
        self.address = f"{host}:{port}"
        modal.Dict.from_name("oneuptime-grpc-meta", create_if_missing=True)["address"] = self.address
        binary = _find_binary()
        env = _runtime_env({"PORT": str(PORT), "APP_PORT": str(PORT)})
        print(f"otlp-grpc: starting {binary} for tunnel {self.address}", flush=True)
        self.proc = subprocess.Popen([binary], env=env, cwd=os.path.dirname(binary))

    @modal.method()
    def ping(self) -> str:
        """Return the live tunnel address (also wakes the warm container)."""
        return self.address

    @modal.exit()
    def stop(self):
        self.proc.terminate()


# Bumped by deploy/modal/deploy.sh so Modal redeploys after secret refreshes.
MODAL_DEPLOY_STAMP = "initial"
