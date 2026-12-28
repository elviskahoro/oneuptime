# OneUptime on Modal

The unified Rust `oneuptime` binary (app/API/OTLP ingest/workers in one
process) on Modal `@modal.web_server`, Postgres on Neon, analytics on
Hotdata (`CLICKHOUSE_BACKEND=hotdata` — see `HOTDATA.md`), cache/queue on
[modal-redis](https://github.com/elviskahoro/bristol-ventures/tree/main/python/modal-redis).
Scale-to-zero when idle, like Langfuse's web function; workers pause while
cold and resume on the next warm container.

## Secrets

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

## Deploy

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
curl -fsS https://<app>.modal.run/status/ready
# then POST OTLP to /otlp/v1/logs as in Scripts/hotdata-e2e.sh and
# read the rows back from Hotdata / the API.
```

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
