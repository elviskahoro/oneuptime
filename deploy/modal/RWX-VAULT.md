# RWX `oneuptime-modal` vault

Modal deploy tasks use this vault (unlock it before deploy). Analytics are **Hotdata only** — do
not put `CLICKHOUSE_HOST` / `CLICKHOUSE_*` connection settings in the vault (they are stripped at
runtime). Store **all** Modal/Neon/Hotdata
credentials here so GitHub and CLI runs see the same secrets (the old `default` vault
`neon-host` keys are not used).

## Required today (deploy + publish)

| Secret | Purpose |
|--------|---------|
| `CLOUDFLARE_API_TOKEN` | Registry push/pull |
| `CLOUDFLARE_ACCOUNT_ID` | Registry path |
| `MODAL_TOKEN_ID` | Modal deploy |
| `MODAL_TOKEN_SECRET` | Modal deploy |

## Recommended for agents (`neon` CLI + checks)

| Secret | Purpose |
|--------|---------|
| `NEON_API_KEY` | `neon` CLI in RWX / sandbox (`rwx run .rwx/neon-check.yml`). Start with an org-wide key if needed; replace with a **project-scoped** key once stable. |
| `NEON_HOST` | Endpoint hostname (e.g. `ep-….neon.tech`) for TCP checks |

## Full set (optional `modal-secret-sync` + deploy refresh)

| Secret |
|--------|
| `NEON_PORT` (usually `5432`) |
| `NEON_DATABASE` |
| `NEON_ROLE` |
| `NEON_PASSWORD` |
| `HOTDATA_API_KEY` |
| `HOTDATA_WORKSPACE_ID` |
| `HOTDATA_DATABASE_ID` |

Values are usually copied from Infisical `dev` (`ONEUPTIME_NEON_*` → `NEON_*`) and from the live Modal `oneuptime` secret for Hotdata. After you scope a new Neon API key to project **`oneuptime-modal`** (rename from `oneuptime-hotdata-e2e`), update only `NEON_API_KEY` in this vault.

Create an API key in the [Neon console](https://console.neon.tech/app/settings/api-keys), then:

```sh
export RWX_ACCESS_TOKEN="$RWX_ACCESS_TOKEN_ELVISKAHORO"
rwx vaults secrets set --vault oneuptime-modal \
  NEON_API_KEY='…' \
  NEON_HOST='ep-….neon.tech'
```

In a sandbox with the key in env (never paste keys into chat):

```sh
npm i -g neon@latest
echo "$NEON_API_KEY" | neon profile create agent --api-key -
export NEON_PROFILE=agent
bash Scripts/rwx-neon-check.sh
```

When all secrets above are set:

```sh
rwx run .rwx/modal-secret-sync.yml --wait   # refresh Modal secret `oneuptime`
rwx run .rwx/neon-check.yml --wait          # neon + Modal smoke
```

`modal-secret-sync` keeps existing `ENCRYPTION_SECRET` / `ONEUPTIME_SECRET` unless you add them to the vault; defaults are e2e placeholders — do not sync to production until real values are stored.

## Browser login (laptop vs cloud sandbox)

- **Mac / laptop:** `neon login` or `neon profile create rwx-agent --mint` (callback on localhost works).
- **Cloud agent sandbox:** `neon login` listens on `127.0.0.1` **on the sandbox**; use an API key in
  `oneuptime-modal` vault instead, or port-forward the callback port from the sandbox to your machine.