<!-- srx:plan:meta -->
```toml
schema_version = 1
id = "01a293eb-ad3a-70be-9a6b-acb97f4ccc89"
key = "t-crate-srx-verify-index"
kind = "task"
title = "Implement srx-verify GA lanes"
status = "backlog"
priority = "p1"
epic = "e-cp0f-verify"
depends_on = ["t-crate-srx-agent", "t-crate-srx-vcs"]
labels = ["checkpoint-0f", "verify", "index"]

[ext]
checkpoint = "0F"
crates = ["srx-verify"]
freeze = ["FF-017", "FF-040"]
milestone = "v0.1.0"
spec = "specs/verify.md"
```

# Implement srx-verify GA lanes

## Scope

Close remaining `v0.1.0` `CUJ 1` gaps in `srx-verify`. Keep `srx-index` and `srx-oracle` on the `v0.2.0` backlog.

* Enforce UTF-8 SQL and Lean 4 scanners, bounded `SqliteVerifyCache` with LRU eviction, `base_report` custody checks, `assert_ne!` tautology and widened-timeout detection, and DSSE JSON size/secret caps in `srx-verify`.
* Keep `srx-verify` out of `srxd`.

## Acceptance Criteria

* Satisfy linked specification invariants with fail-closed defaults.
* Keep the Cargo license allowlist and crate isolation walls green.

## Verification

* Pending `cargo test -p srx-verify`.
* Pending `cargo clippy -p srx-verify --all-targets -- -D warnings`.
* Pending `srx-verify --self-test`.
