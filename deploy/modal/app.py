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

# 0 = scale to zero (after scaledown_window). 1 = always-on web (fastest UX).
_WEB_MIN_CONTAINERS = int(os.environ.get("MODAL_WEB_MIN_CONTAINERS", "0") or "0")

# Modal never runs native ClickHouse; analytics go through Hotdata only.
_CLICKHOUSE_STRIP = (
    "CLICKHOUSE_HOST",
    "CLICKHOUSE_PORT",
    "CLICKHOUSE_USER",
    "CLICKHOUSE_PASSWORD",
    "CLICKHOUSE_DATABASE",
    "CLICKHOUSE_CLUSTER_NAME",
    "CLICKHOUSE_URL",
    "CLICKHOUSE_READ_HOST",
    "CLICKHOUSE_READ_PORT",
    "CLICKHOUSE_READ_USER",
    "CLICKHOUSE_READ_USERNAME",
    "CLICKHOUSE_READ_PASSWORD",
)
_HOTDATA_REQUIRED = ("HOTDATA_API_KEY", "HOTDATA_WORKSPACE_ID", "HOTDATA_DATABASE_ID")


def _wake_neon(env: dict) -> None:
    """TCP+TLS to Neon so suspend compute wakes before the Rust pool connect (5s default)."""
    host = (env.get("DATABASE_HOST") or "").strip()
    if not host:
        return
    try:
        port = int(env.get("DATABASE_PORT") or "5432")
    except ValueError:
        port = 5432
    import socket
    import ssl

    try:
        raw = socket.create_connection((host, port), timeout=30)
        ctx = ssl.create_default_context()
        secure = ctx.wrap_socket(raw, server_hostname=host)
        secure.close()
        print(f"neon wake ok {host}:{port}", flush=True)
    except Exception as e:  # noqa: BLE001
        print(f"neon wake failed ({e})", flush=True)


def _wake_valkey() -> str | None:
    """Wake modal-redis and return host:port for VALKEY_*."""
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
    return address


def _apply_hotdata_only(env: dict) -> None:
    backend = (env.get("CLICKHOUSE_BACKEND") or "").strip().lower()
    if backend and backend != "hotdata":
        raise RuntimeError(f"Modal requires CLICKHOUSE_BACKEND=hotdata, not {env.get('CLICKHOUSE_BACKEND')!r}")
    for key in _CLICKHOUSE_STRIP:
        env.pop(key, None)
    env["CLICKHOUSE_BACKEND"] = "hotdata"
    env["CLICKHOUSE_CONNECT_NON_FATAL"] = "true"
    env["TELEMETRY_WRITER_URL"] = ""
    missing = [k for k in _HOTDATA_REQUIRED if not (env.get(k) or "").strip()]
    if missing:
        raise RuntimeError(f"Modal requires Hotdata secrets: missing {', '.join(missing)}")


def _runtime_env(extra: dict) -> dict:
    env = {**os.environ, **extra}
    address = _wake_valkey()
    if address:
        host, _, port = address.rpartition(":")
        env["VALKEY_HOST"] = host
        env["VALKEY_PORT"] = port or "6379"
    env.setdefault("DATABASE_SSL_ENABLED", "true")
    env.setdefault("DATABASE_SSL_REJECT_UNAUTHORIZED", "false")
    env.setdefault("BIND_HOST", "0.0.0.0")
    env.setdefault("ONEUPTIME_FILES_ROOT", "/usr/src")
    # Neon suspend + Modal cold start often exceeds the Rust default 5s connect timeout.
    env.setdefault("DATABASE_CONNECTION_TIMEOUT_MS", "30000")
    env["APP_ROLE"] = "all"
    host = os.environ.get("ONEUPTIME_HOST") or os.environ.get("HOST") or DEFAULT_HOST
    env["HOST"] = host.removeprefix("https://").removeprefix("http://").split("/")[0]
    # Required in env.js; without this the SPA builds http:// API URLs on https:// Modal → blocked fetches.
    env["HTTP_PROTOCOL"] = "https"
    env["RUN_DATABASE_MIGRATIONS_ON_BOOT"] = "false"
    env.setdefault("DATABASE_MIGRATION_WAIT_TIMEOUT_MS", "90000")
    _apply_hotdata_only(env)
    _wake_neon(env)
    return env


@app.function(image=image, secrets=[secret, registry_secret], timeout=300)
def probe_neon_tcp() -> str:
    """Agent/CI: test Postgres reachability from the same image as web."""
    import socket
    import ssl
    import time

    env = _runtime_env({})
    host = env.get("DATABASE_HOST", "")
    port = int(env.get("DATABASE_PORT") or "5432")
    t0 = time.monotonic()
    try:
        raw = socket.create_connection((host, port), timeout=30)
        ctx = ssl.create_default_context()
        secure = ctx.wrap_socket(raw, server_hostname=host)
        secure.close()
        return f"ok {host}:{port} tls in {time.monotonic() - t0:.2f}s"
    except Exception as e:  # noqa: BLE001
        return f"fail {host}:{port} after {time.monotonic() - t0:.2f}s: {e}"


@app.local_entrypoint()
def probe_neon():
    """modal run deploy/modal/app.py (needs ONEUPTIME_IMAGE + cf-registry secret)."""
    print(probe_neon_tcp.remote(), flush=True)


@app.function(image=image, secrets=[secret], timeout=120)
def _wake_valkey_cli():
    """Deploy-time helper: cold-start modal-redis before migrate."""
    addr = _wake_valkey()
    print(f"valkey address: {addr}", flush=True)


@app.function(
    image=image,
    secrets=[secret],
    cpu=2,
    memory=8192,
    timeout=60 * 45,
)
def run_db_migrate():
    """One-shot `oneuptime migrate` before each deploy (like a Helm migrate Job)."""
    env = _runtime_env({})
    binary = _find_binary()
    print(f"run_db_migrate: {binary}", flush=True)
    completed = subprocess.run(
        [binary, "migrate"],
        env=env,
        cwd=os.path.dirname(binary),
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(f"oneuptime migrate exited {completed.returncode}")


# Scale to zero when idle; scaledown_window keeps the web container up for 30 minutes
# after the last request (post-boot). Cold start is faster without inline migrate.
_web_kwargs: dict = {
    "image": image,
    "secrets": [secret],
    "cpu": 4,
    "memory": 8192,
    "timeout": 3600,
    "scaledown_window": 1800,
}
if _WEB_MIN_CONTAINERS > 0:
    _web_kwargs["min_containers"] = _WEB_MIN_CONTAINERS


@app.function(**_web_kwargs)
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
