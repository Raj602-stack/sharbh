<!-- srx:plan:meta -->
```toml
schema_version = 1
id = "01a29f00-2222-7000-8000-000000000001"
key = "e-v01-opencode"
kind = "epic"
title = "OpenCode, Desktop, and Mobile Parity after v0.1.0"
status = "backlog"
priority = "p0"

[ext]
checkpoint = "0I"
milestone = "v0.2.0"
```

# OpenCode, Desktop, and Mobile Parity after v0.1.0

## Scope

Keep clean-room OpenCode parity on the backlog after the lean `v0.1.0` `CUJ 1` cut.
Ship desktop parity in `v0.2.0`. Ship mobile parity in `v0.3.0`.

## Verification Gates

* Pass unit, integration, clippy, and isolation checks for every crate touched by OpenCode parity.
* Keep `srxd` free of `rustls`, `iroh`, `wasmtime`, `libwebkit*`, and `openssl-sys`.
* Keep Section 12 refusals enforced across CLI, desktop, web, and mobile surfaces.
