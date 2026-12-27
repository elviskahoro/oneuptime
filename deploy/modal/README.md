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
rwx image build .rwx/image.yml --target image --init sha=$SHA \
  --push-to registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/oneuptime-modal:${SHA:0:12}
bash deploy/modal/deploy.sh ${SHA:0:12}
```

## Verify

```sh
curl -fsS https://<app>.modal.run/status/ready
# then POST OTLP to /otlp/v1/logs as in Scripts/hotdata-e2e.sh and
# read the rows back from Hotdata / the API.
```

## Known gaps (inherited from HOTDATA.md)

Row deletions, DDL/data migrations, `system.*` reads and materialized-view
rollups are unsupported on the Hotdata backend and fail loudly. OTLP over
gRPC (`:4317`) is not exposed by Modal's HTTP web_server; OTLP over HTTP
works. Workers only run while a container is warm.
