# Bombadil

[Bombadil](https://github.com/antithesishq/bombadil) explores the served
surface of the OneUptime Modal deployment (`/status`, `/status/ready`,
`/api/admin/health`, `/`) and checks for unhandled promise rejections.
On Modal, the RWX image includes built Dashboard assets under `/usr/src`,
so `/` should return HTML after deploy. `noHttpErrorCodes` is not asserted
because intentional 401/404 JSON responses are still part of the API surface.

```bash
rwx run .rwx/bombadil.yml --target bombadil-ui --init sha=<commit> --wait
```

Artifacts (traces, `bombadil browser inspect <dir>`) land in the run's
artifacts.

Verified 2026-12-28: run
<https://cloud.rwx.com/isabelmay/runs/01a2bab5df527c369741c3cb54735634>
succeeded — warm-up `/status/ready` 200, 2m exploration across
`/status`, `/status/ready`, `/api/admin/health`, `/`, exit 0, no
unhandled promise rejections. Chrome (Chrome for Testing) and Bombadil are pinned with
checksums in `.rwx/bombadil.yml`; bump version and sha256 together.
