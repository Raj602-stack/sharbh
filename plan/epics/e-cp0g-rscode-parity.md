<!-- srx:plan:meta -->
```toml
schema_version = 1
id = "01a2a21b-7898-760e-b071-513bfec7e9a4"
key = "e-cp0g-rscode-parity"
kind = "epic"
title = "RSCode Pure-Rust IDE Parity after v0.1.0"
status = "backlog"
priority = "p0"

[ext]
checkpoint = "0G"
milestone = "v0.2.0"
```

# RSCode Pure-Rust IDE Parity after v0.1.0

## Scope

Deliver complete clean-room pure-Rust IDE parity with RSCode (`rokartur/rscode`) after the lean `v0.1.0` `CUJ 1` cut.
Keep `srx-debug` on `v0.2.0`. Keep `srx-wasm` and `srx-wit` on `v0.4.0`.
Keep all `AGENTS.md` bans: zero Bun/Node `exthost`, zero C `onig`/`textmate`, zero `wasmtime` tree-sitter in the editor loop, zero bundled `OFL-1.1` fonts, and zero in-process OS WebViews inside `srx-ui`.

## Verification Gates

* Pass `VER-SURF-55` and `VER-SURF-68` across `srx-editor`, `srx-index`, `srx-kit`, `srx-ui`, `srx-debug`, `srx-webview`, and `srx-wasm`.
* Pass `cargo xtask docs check`, `cargo xtask backlog check`, `cargo xtask flow agents check`, and Cargo license checks.
