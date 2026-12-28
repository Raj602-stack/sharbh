<!-- srx:plan:meta -->
```toml
schema_version = 1
id = "01a2a500-1111-7000-8000-000000000001"
key = "e-cp0j-t3code-parity"
kind = "epic"
title = "T3 Code Control-Plane Parity after v0.1.0"
status = "backlog"
priority = "p0"

[ext]
checkpoint = "0J"
milestone = "v0.2.0"
```

# T3 Code Control-Plane Parity after v0.1.0

## Scope

Keep clean-room `Apache-2.0` T3 Code (`pingdotgg/t3code`, `v0.1.17`) parity on the backlog after the lean `v0.1.0` cut (`FF-187`–`FF-194`).
Reuse `srx-web` from `v0.3.0` (`21 + 8 + 5 + 10 = 44`).
Keep all `AGENTS.md` bans: zero Electron or Node.js runtime, zero unsandboxed `t3.json` auto-run hooks, zero hosted relay default, and zero browser storage tokens in `srx-web`.

## Verification Gates

* Pass `srx-proto`, `srx-kernel`, `srxd`, `srx`, `srx-web`, `srx-relay`, `srx-kit`, `srx-tui`, and `srx-ui` tests and clippy checks.
* Pass `cargo xtask docs check`, `cargo xtask backlog check`, `cargo xtask validate`, and `cargo xtask gui check`.
