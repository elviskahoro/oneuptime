# Modal operations: make it work, keep it fast

## Datastores (fixed)

| Role | Backend |
|------|---------|
| OLTP | **Neon** Postgres (`DATABASE_*`) |
| Analytics | **Hotdata only** (`HOTDATA_*`, `CLICKHOUSE_BACKEND=hotdata`) |
| Cache / queues | **modal-redis** (`VALKEY_*` at runtime) |

No native ClickHouse container or `CLICKHOUSE_HOST` on Modal. `deploy/modal/hotdata-only.env.sh` and
`app.py` enforce this on every deploy and container start.

## What makes cold start slow

1. **Scale from zero** — new container + Neon + modal-redis wake + Rust boot.
2. **Inline migrate** (default upstream) — fixed here via Helm split + `run_db_migrate`.
3. **ClickHouse boot wait** on a Hotdata install — fixed with `CLICKHOUSE_CONNECT_NON_FATAL=true`.
4. **Hitting `/` before `/status/ready`** — React shows “Page Did Not Load”; use startup flow below.

## Speed tiers (pick one)

| Tier | Settings | Cold / idle UX | Cost |
|------|-----------|----------------|------|
| **A — Fastest UX** | `MODAL_WEB_MIN_CONTAINERS=1` on deploy | No scale-to-zero on web; ~seconds | Always-on web |
| **B — Balanced** (default) | `scaledown_window=1800`, Helm migrate | First hit after 30m idle: ~30–90s boot | Web sleeps after 30m |
| **C — Cheapest** | `scaledown_window=300` or `0` | Frequent 1–2 min boots | Lowest |

Set before `modal deploy` / in RWX env:

```bash
export MODAL_WEB_MIN_CONTAINERS=1   # tier A
export SKIP_DB_MIGRATE=1            # app.py-only deploy, same image tag
```

## Deploy paths (wall clock)

| Change | Command | Typical time |
|--------|---------|----------------|
| `deploy/modal/*` only | `rwx dispatch oneuptime-modal-deploy` or `rwx run .rwx/modal-deploy.yml --wait` | 2–5 min incl. migrate + warm |
| Rust binary | `rwx run .rwx/deploy-rust.yml --wait` | Few min (not 25m full image) |
| Frontends / packages | `rwx run .rwx/deploy.yml --wait` | Full image |

**Do not** push to `main` for Modal-only edits if you care about speed — that still triggers `deploy-rust` on GitHub.

## Reliable test order

1. https://elviskahoro--oneuptime-web.us-east.modal.run/status/ready → `{"status":"ok"}`
2. https://elviskahoro--oneuptime-web.us-east.modal.run/dashboard (hard refresh)
3. `deploy/modal/wait-ready.sh` from CI/deploy (automated)

## Helm-style DB (already wired)

- `deploy.sh` → `modal run …::run_db_migrate` then `modal deploy`
- Runtime: `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` (web waits for schema only)
- **Every new image tag** must run deploy (migrate). Do **not** set `SKIP_DB_MIGRATE` on rust publishes.

## Neon tips

- Use Neon **pooler** host in `DATABASE_HOST` when the driver supports it (faster connect from ephemeral Modal IPs).
- Keep one stable `oneuptime_modal` database; cold start does **not** recreate schema.

## modal-redis

Web calls `modal-redis` `ping` before starting the binary so `VALKEY_*` is live. If redis was scaled to zero, first boot pays redis wake + app boot.

## Troubleshooting

| Symptom | Likely cause | Fix |
|---------|----------------|-----|
| Page Did Not Load | Loaded UI before APIs ready (503 on `/api/*`) | Wait for `/status/ready` → `{"status":"ok"}` then hard-reload; if stuck on `PostgreSQL … no answer in time`, redeploy with `DATABASE_CONNECTION_TIMEOUT_MS=30000` (in `deploy.sh`) or wake Neon (suspend) |
| 503 `database migrations` | Old image still inline-migrating | Deploy latest `app.py` + secret flags |
| 404 on `/api/identity/*` | Routes not mounted yet | Wait; check `/status/ready` |
| `manifest unknown` on deploy | Wrong `PUBLISHED_IMAGE_TAG` (need 12 chars) | Match last `deploy-rust` publish SHA prefix |
| deploy-rust on doc commit | `main` push trigger | Use dispatch `modal-deploy` only |

## Post-deploy smoke

```bash
export ONEUPTIME_ORIGIN=https://elviskahoro--oneuptime-web.us-east.modal.run
bash deploy/modal/wait-ready.sh
curl -fsS "$ONEUPTIME_ORIGIN/status/live"
# optional full pipeline:
rwx run .rwx/image.yml --target modal-verify --init origin="$ONEUPTIME_ORIGIN" --wait
```