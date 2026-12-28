<!-- srx:plan:meta -->
```toml
schema_version = 1
id = "01a293f0-0001-7000-8000-000000000001"
key = "e-cp0h-zed-parity"
kind = "epic"
title = "Zed Editor Parity after v0.1.0"
status = "backlog"
priority = "p0"

[ext]
checkpoint = "0H"
milestone = "v0.2.0"
```

# Zed Editor Parity after v0.1.0

## Scope

Keep clean-room Zed Editor and Zed Delta parity on the backlog after the lean `v0.1.0` `CUJ 1` cut.
Ship `srx-collab` in `v0.2.0`. Ship `srx-remote` in `v0.3.0`.
Refuse all `GPL-3.0`/`AGPL-3.0` crates (`zed`, `delta-claude`), proprietary `DeltaDB`, Zed Cloud billing, and telemetry.

## Verification Gates

* Pass all workspace checks, clippy, and unit tests for every wave task.
* Pass `cargo xtask docs check`, `cargo xtask track check`, and `cargo xtask validate`.
