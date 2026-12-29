"""One-off: TCP+TLS to Neon using Modal secret `oneuptime` (same as web)."""
import os
import socket
import ssl
import time

import modal

app = modal.App("oneuptime-neon-probe")
secret = modal.Secret.from_name("oneuptime")


@app.function(secrets=[secret], timeout=120)
def main() -> str:
    host = (os.environ.get("DATABASE_HOST") or "").strip()
    port = int(os.environ.get("DATABASE_PORT") or "5432")
    t0 = time.monotonic()
    try:
        raw = socket.create_connection((host, port), timeout=30)
        ctx = ssl.create_default_context()
        secure = ctx.wrap_socket(raw, server_hostname=host)
        secure.close()
        return f"ok {host}:{port} in {time.monotonic() - t0:.2f}s"
    except Exception as e:  # noqa: BLE001
        return f"fail {host}:{port} after {time.monotonic() - t0:.2f}s: {e}"