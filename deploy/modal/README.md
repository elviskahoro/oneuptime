# OneUptime on Modal

The unified Rust `oneuptime` binary (app/API/OTLP ingest/workers in one
process) on Modal `@modal.web_server`, Postgres on **Neon**, analytics on
**Hotdata only** (never native ClickHouse — see `HOTDATA.md` and
`hotdata-only.env.sh`), cache/queue on
[modal-redis](https://github.com/elviskahoro/bristol-ventures/tree/main/python/modal-redis).
Scale-to-zero when idle, like Langfuse's web function; workers pause while
cold and resume on the next warm container.

The RWX image task builds Community Dashboard static assets
(`Scripts/modal-build-frontends.sh`, same outputs as `rust/Dockerfile.app`)
into `/usr/src` on the container. `ONEUPTIME_FILES_ROOT=/usr/src` and
`HOST` (default the Modal web hostname) are set in `app.py`.

## Secrets

RWX uses the **`oneuptime-modal` vault** for deploy (Cloudflare, Modal, optional Neon/Hotdata).
See [RWX-VAULT.md](./RWX-VAULT.md) for names and `neon` CLI setup.

Create the `oneuptime` Modal secret (values from Infisical `dev` / Neon):

```sh
modal secret create oneuptime \
  DATABASE_HOST=... DATABASE_PORT=5432 DATABASE_USERNAME=... \
  DATABASE_PASSWORD=... DATABASE_NAME=oneuptime_modal \
  DATABASE_SSL_ENABLED=true DATABASE_SSL_REJECT_UNAUTHORIZED=false \
  HOTDATA_API_KEY=... HOTDATA_WORKSPACE_ID=... HOTDATA_DATABASE_ID=... \
  CLICKHOUSE_BACKEND=hotdata \
  ENCRYPTION_SECRET=... ONEUPTIME_SECRET=...
```

`VALKEY_HOST`/`VALKEY_PORT` are set at runtime from the live modal-redis
tunnel address (the app wakes modal-redis first). `APP_PORT`/`PORT` is
3002 and `BIND_HOST=0.0.0.0` are set by `app.py`.

See [OPERATIONS.md](./OPERATIONS.md) for speed tiers, test order, and troubleshooting.

**Migrations (Helm-style):** `deploy.sh` runs `modal run …::run_db_migrate`
(`oneuptime migrate`) before `modal deploy`. Web and OTLP containers set
`RUN_DATABASE_MIGRATIONS_ON_BOOT=false` and only wait for the schema +
verify `ENCRYPTION_SECRET`, so cold starts avoid the full migrate pipeline.
Set `SKIP_DB_MIGRATE=1` only for app.py-only deploys when the image tag
(and DB schema) are unchanged.

## Deploy

**Rust-only changes** (typical): skip the frontend rebuild; reuse staged `usr/src` from
the `oneuptime-modal-image` tool-cache (~few minutes on RWX).

```sh
export RWX_ACCESS_TOKEN="$RWX_ACCESS_TOKEN_ELVISKAHORO"   # if needed
rwx run .rwx/deploy-rust.yml --wait
```

`main` pushes trigger `.rwx/deploy-rust.yml` automatically. Run the **full** pipeline when
`packages/` or frontends change:

```sh
rwx run .rwx/deploy.yml --wait
```

Full image build (manual / `hotdata-backend` pushes):

```sh
SHA=$(git rev-parse HEAD)
rwx image build .rwx/image.yml --target image --init sha=$SHA --no-pull
# rwx image build's --push-to pushes client-side after a local Docker pull,
# so copy RWX registry -> GHCR with skopeo from an RWX sandbox instead:
#   skopeo copy --src-creds "elvis@elvis.ai:$RWX_ACCESS_TOKEN" \
#     --dest-creds "elviskahoro:$GHCR_TOKEN" \
#     docker://cloud.rwx.com/isabelmay:<image-tag-from-build> \
#     docker://registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/oneuptime-modal:${SHA:0:12}
GHCR_TOKEN=$(gh auth token) bash deploy/modal/deploy.sh ${SHA:0:12}
```

Modal pulls via the `cf-registry` secret, which deploy.sh refreshes
from wrangler every deploy (credentials are short-lived). Keep the image task's cleanup step:
RWX snapshots the whole task filesystem, so without deleting the build
tree the final layer is ~34 GB and registries reject it.

## Verify

```sh
curl -fsS https://elviskahoro--oneuptime-web.us-east.modal.run/status/ready

# RWX (same Neon/Hotdata vault secrets as hotdata-e2e):
rwx run .rwx/image.yml --target modal-verify \
  --init sha=$(git rev-parse HEAD) \
  --init origin=https://elviskahoro--oneuptime-web.us-east.modal.run \
  --wait
```

`Scripts/modal-hotdata-verify.sh` warms `/status/ready`, POSTs OTLP logs to
the public Modal URL, readbacks from Hotdata (`public.logitemv3`), and checks
the `OtlpGrpc` tunnel via `oneuptime-grpc-meta`. Deploy runs it post-publish
with `MODAL_VERIFY_GRPC_SOFT=1` because OtlpGrpc can lag a fresh redeploy.

Each `deploy/modal/deploy.sh` run refreshes the `oneuptime` Modal secret from
RWX (`Neon` + `hotdata-*` secrets) and clears `TELEMETRY_WRITER_URL` so the
unified binary flushes OTLP to Hotdata locally. `MODAL_DEPLOY_STAMP` in
`app.py` forces Modal to redeploy after secret updates.

## Known gaps (inherited from HOTDATA.md)

Row deletions, DDL/data migrations, `system.*` reads and materialized-view
rollups are unsupported on the Hotdata backend and fail loudly. Workers
only run while a container is warm.

OTLP over gRPC (`:4317`) cannot pass Modal's HTTP web_server proxy, so
`app.py` also defines an always-warm `OtlpGrpc` class running a second
binary instance behind a Modal TCP tunnel (unencrypted, like
modal-redis). Read the live `host:port` from the `oneuptime-grpc-meta`
Dict (or call `OtlpGrpc.ping`) and point gRPC exporters there; ingestion
still authenticates via `x-oneuptime-token` metadata. Set
`min_containers=0` on the class to disable this endpoint (and its cost).

Verified 2026-12-28: RWX pipeline run 01a2bb07e3a97caeb1be9d14b3689acc succeeded (ci build 15m24s cold, CF registry publish, Modal deploy); OTLP gRPC tunnel live via oneuptime-grpc-meta Dict.
