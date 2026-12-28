# Bombadil

[Bombadil](https://github.com/antithesishq/bombadil) explores the served
surface of the OneUptime Modal deployment (`/status`, `/status/ready`,
`/api/admin/health`, `/`) and checks for unhandled promise rejections.
The Rust binary serves JSON APIs; the dashboard frontend is the separate
TS app, so there is no HTML UI to fuzz yet — `noHttpErrorCodes` is not
asserted because intentional 401/404 JSON responses are part of the API.

```bash
rwx run .rwx/bombadil.yml --target bombadil-ui --init sha=<commit> --wait
```

Artifacts (traces, `bombadil browser inspect <dir>`) land in the run's
artifacts. Chrome (Chrome for Testing) and Bombadil are pinned with
checksums in `.rwx/bombadil.yml`; bump version and sha256 together.
