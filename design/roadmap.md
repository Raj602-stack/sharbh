# Sharbh Release Roadmap (`v0.1.0` to `v1.0.0`)

* **Author:** Sarvex (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-28
* **Version:** `0.0.1`
* **Status:** Approved (ADR-0034 lean `v0.1.0` `CUJ 1` cut)
* **Standard:** ASD-STE100 Issue 9 (Simplified Technical English)
* **Cross-References:** [architecture.md](./architecture.md) | [sharbh.md](./sharbh.md) | [rings.md](./rings.md) | [ADR-0034](../adr/0034-rings.md) | [INDEX.md](../dossiers/README.md) | [features/freeze.md](../features/freeze.md) | [features/plan.md](../features/plan.md) | [specs/README.md](../specs/README.md) | [adr/README.md](../adr/README.md) | [AGENTS.md](../AGENTS.md)

---

## 1. Release Principles

* **Version-tier rule:** Keep `VERSION` at `0.0.1` (optional `0.0.x`) during pre-ADE foundation work. Start `0.1.0-alpha.1` only when the lean `L0+L1` CLI/TUI ADE passes the readiness gate. Ship `0.1.0` GA only after signed `ADEMark`, secret-leak, and anti-gaming receipts publish.
* **Lean `v0.1.0` cut:** [ADR-0034](../adr/0034-rings.md) and [rings.md](./rings.md) set `v0.1.0` to the `21`-crate `L0+L1` core. That cut covers `CUJ 1`: first-run solo engineer, CLI, TUI, CoW worktrees, secret proxy, and deterministic checks.
* **Deferred parity:** Desktop (`srx-ui`), mobile, web, TV, hidden holdouts (`srx-oracle`), MCP, index, and IDE parity wait until `v0.1.0` publishes signed receipts. Those crates stay in the `44`-crate workspace.
* **Self-hosting gate:** Checkpoint `0C` ships a 3-OS TUI + `srx-agent` + `srx-vcs` loop from the `L0+L1` set. Sharbh builds later layers inside Sharbh after `v0.1.0` receipts publish.
* **Exact crate conservation:** All `44` workspace crates map across four minor releases (`21 + 8 + 5 + 10 = 44`). Layer `L2` ships in `v0.2.0`, layer `L3` ships in `v0.3.0`, and layer `L4` ships in `v0.4.0`.
* **Fail-closed safety floor:** `v0.1.0` ships zero silent downgrades, zero default Full Access, zero plaintext secrets, and zero auto-trusted repository configs.
* **Unmeasured budgets:** Idle RSS, cold-start, and token figures stay `Unmeasured` until shared-hardware receipts publish. Do not treat target budgets as shipped results.

---

## 2. Milestone Flow

```mermaid
flowchart LR
    V00["v0.0.1 (Design Hold)"] --> C0A["0.0.x (0A: Foundation, 6 Crates)"]
    C0A --> C0B["0.0.x (0B: Sandbox, PTY, Icons, CLI, +7)"]
    C0B --> C0C["0.0.x (0C: Self-Host TUI/VCS/Agent)"]
    C0C --> V01["v0.1.0 (CUJ 1: 21-crate L0+L1 core)"]
    V01 --> V02["v0.2.0 (L2: Desktop, Oracle, Index, MCP, Collab, +8 = 29)"]
    V02 --> V03["v0.3.0 (L3: Mobile, Relay, Web, Remote, Telemetry, +5 = 34)"]
    V03 --> V04["v0.4.0 (L4: Voice, WASM, Cluster, Design, Drive, +10 = 44)"]
    V04 --> V10["v1.0.0 (GA Soak, Fuzz, Schema Freeze)"]
```

---

## 3. Exact 44-Crate Partition (`21 + 8 + 5 + 10 = 44`)

| Release | Checkpoint | Count | Crates / Binaries | Platform Scope |
| :--- | :--- | ---: | :--- | :--- |
| **`v0.1.0`** | `0A` (`0.0.x` Pre-ADE Foundation) | 6 | `srx-proto`, `srx-proto-sys`, `srx-policy`, `srx-sys`, `srx-kernel`, `srx-store` | macOS + Linux + Windows |
| **`v0.1.0`** | `0B` (`0.0.x` Pre-ADE Foundation) | 7 | `srx-sandbox-sys`, `srx-sandbox` (`srx-proxy`, `srx-jail`), `srxd`, `srx-pty-sys`, `srx-pty`, `srx`, `srx-icons` | macOS + Linux + Windows (ConPTY + Job Objects) |
| **`v0.1.0`** | `0C` (`0.0.x` Pre-ADE Self-Host) | 5 | `srx-tui`, `srx-llm`, `srx-agent`, `srx-vcs`, `srx-lint` | macOS + Linux + Windows |
| **`v0.1.0`** | `0F` (`v0.1.0` `CUJ 1` GA) | 3 | `srx-verify`, `srx-editor`, `srx-kit` | macOS + Linux + Windows |
| **`v0.2.0`** | `L2` workbench and verify extras | 8 | `srx-oracle`, `srx-dream`, `srx-mcp`, `srx-collab`, `srx-index-sys`, `srx-index`, `srx-ui`, `srx-debug` | macOS + Linux + Windows |
| **`v0.3.0`** | `L3` thin surfaces and sync | 5 | `srx-relay`, `srx-web`, `srx-mobile`, `srx-remote`, `srx-telemetry` | iOS, Android, Web, SSH |
| **`v0.4.0`** | `L4` capability packs | 10 | `srx-voice`, `srx-webview`, `srx-bots`, `srx-computer`, `srx-onnx`, `srx-wit`, `srx-wasm`, `srx-cluster`, `srx-design`, `srx-drive` | AX, WASI, optional K8s |
| **`v1.0.0`** | GA Graduation | 0 | All `44` crates frozen under `1.0` wire and DDL compatibility | All supported targets |

`v0.1.0` crate count is `6 + 7 + 5 + 3 = 21`. Checkpoint `0C` cumulative count is `18` crates. The scanner records that `0C` running total as the self-host checkpoint.

### 3.1 `v0.1.0` `CUJ 1` Scope

* **CLI and TUI (`srx`, `srx-tui`, `srxd`):** First-run mode prompt, `srx doctor`, `srx scan`, `srx wrap`, `srx demo`, and interactive TUI on a TTY.
* **Secret containment:** Child tools receive zero raw API keys. `ScopedReverseProxy` injects tokens only on pinned routes.
* **CoW worktrees (`srx-vcs`):** Isolate each agent edit. Save a Restore Point on apply.
* **Deterministic checks (`srx-verify`):** Run the fastest repo check or target tests before merge. `Bucket D` stays above `Bucket N`.
* **Headless editor kit (`srx-editor`, `srx-kit`, `srx-icons`):** Keep TUI frames local. Desktop `gpui` (`srx-ui`) waits for `v0.2.0`.
* **Out of `v0.1.0`:** `srx-oracle`, `srx-mcp`, `srx-index`, `srx-ui`, mobile, web, TV, WASM, voice, and IDE parity clones.

### 3.2 Later-Layer Scope

* **`v0.2.0` (`L2`):** Desktop workbench, hidden holdouts, semantic index, MCP, collab rooms, debugger, and dream consolidation.
* **`v0.3.0` (`L3`):** Mobile companion, relay, web workspace, remote hosts, and telemetry.
* **`v0.4.0` (`L4`):** Voice, out-of-process webview, bots, computer use, ONNX, WASM/WIT, cluster, design mode, and CI drive harness.
* **Parity RFCs:** Zed, RSCode, OpenCode, T3 Code, Sublime, Outliner, and Pi Roam stay deferred until the matching layer ships.

### 3.3 Cargo Decoupling and Isolation Walls

* **Separate `srx-sandbox` binary build:** Build `srx-proxy` and `srx-jail` with `--bins --features proxy,jail` apart from `srxd`.
* **`gix` `default-features = false`:** Lock `srx-vcs` to local object, ref, and index features.
* **Layer ratchet:** `cargo xtask arch check` rejects upward `L_i -> L_j` edges where `j > i`.
* **`srx-mcp` stays `L2`:** `v0.1.0` `srxd` talks to MCP through IPC after the lean cut, not through an `L0` Cargo edge.

### 3.4 `v0.1.0` Safety and Ergonomics Floor

* **Edit rollback:** Save `CAS` pre-image backups and keep `/undo` after the toast expires.
* **Autonomy caps:** Default startup stays at `Manual` or `PairXp`. `DarkFactory` requires explicit opt-in.
* **Protected-path write guard:** Deny unapproved writes to `.srx/`, `Cargo.toml`, `deny.toml`, and `.github/workflows/`.
* **OS confinement transparency:** Record `BestEffort` when macOS Seatbelt or Windows Job Objects cannot enforce airgap alone.
* **Same-UID residual risk:** Record same-UID compromise risk when the OS cannot isolate ptrace peers.

---

## 4. Milestone Exit Gates

### Checkpoint `0A` (`0.0.x` Pre-ADE Foundation — 6 Crates)

* `cargo test -p srx-proto-sys -p srx-proto -p srx-policy -p srx-sys -p srx-kernel -p srx-store` passes on macOS, Linux, and Windows.
* `srx-audit.db` creates the append-only hash-chained tables and passes JCS golden vectors.
* `srx-policy` passes protected-path denial tests and secret-matcher parity checks.

### Checkpoint `0B` (`0.0.x` Pre-ADE Foundation — 7 Crates, Cumulative 13)

* `srxd` starts under the `<50 MB` idle RSS target. Publish a measured receipt before GA.
* `srx-pty` survives `srxd` restart across UDS and Windows Named Pipes.
* `srx doctor` prints `EgressEnforcement` on a clean `HOME`.

### Checkpoint `0C` (`0.0.x` Pre-ADE Self-Hosting Milestone — +5 = 18 Crates)

* `srx-tui`, `srx-llm`, `srx-agent`, `srx-vcs`, and `srx-lint` build on macOS, Linux, and Windows.
* `srx-vcs` passes CoW worktree cloning and `PlainFolder` config restriction.
* No packaged installer ships at `0C`. Source builds remain experimental at `VERSION 0.0.1`.

### `v0.1.0` `CUJ 1` GA (`21` Crates)

* The `21` `L0+L1` crates pass the readiness gate on macOS, Linux, and Windows.
* Signed `ADEMark` receipts publish idle RSS, cold start, and token overhead.
* Secret-canary runs report `0` leaked secret bytes from child tools.
* Anti-gaming checks reject test skips and assertion drops.
* Desktop, mobile, web, TV, `srx-oracle`, and MCP stay deferred.

### `v0.2.0` (`L2` — +8 = 29 Crates)

* Ships `srx-ui`, `srx-oracle`, `srx-index`, `srx-index-sys`, `srx-mcp`, `srx-collab`, `srx-debug`, and `srx-dream`.
* Desktop workbench and hidden holdouts start only after `v0.1.0` receipts publish.

### `v0.3.0` (`L3` — +5 = 34 Crates)

* Ships `srx-mobile`, `srx-relay`, `srx-web`, `srx-remote`, and `srx-telemetry`.
* Public `app.sharbh.dev` blind-relay access stays Access-Gated.

### `v0.4.0` (`L4` — +10 = 44 Crates)

* Ships voice, webview, bots, computer use, ONNX, WASM/WIT, cluster, design, and drive.
* `cargo tree` keeps Kubernetes crates inside `srx-cluster`.

### `v1.0.0` General Availability Graduation

* Freeze wire protocol `1.0` and primary SQLite schemas with documented deprecation windows.
* Complete fuzz, Miri, soak, SBOM, and `sigstore` attestation gates.
* `VERSION` stays below `1.0.0` until those gates pass.

---

## 5. Pre-Kickoff Freeze Checklist

Complete these items in the kickoff PR (`0.0.x` Pre-ADE Foundation):

### 5.1 Wire Protocol, Cross-Platform IPC, and Storage Freeze

* Derive `serde_repr` on every unit `#[repr(u8)]` enum in `srx-proto`.
* Use `srx_proto::OwnedIpcHandle` and `SocketOwnershipProbe` for cross-platform IPC.
* Freeze `srx-audit.db` JCS golden vectors. Do not run `ALTER TABLE` on `srx-audit.db`.
* Keep `gix` `default-features = false` inside `srx-vcs`.

### 5.2 License and `cargo-deny` Freeze

* Keep the SPDX allowlist in [AGENTS.md](../AGENTS.md). Ban `openssl-sys`, `onig`, and bundled `OFL-1.1` fonts.
* Keep `librqbit`, `biscuit-auth`, `difftastic`, and `aya-ebpf` on the deny list.

### 5.3 Open Question Triggers

* Pin `gpui` only when `v0.2.0` desktop work starts ([adr/0001-ui.md](../adr/0001-ui.md)).
* Record `BestEffort` for macOS Seatbelt and Windows Job Objects.
* Limit `srx-mobile` C ABI work to `v0.3.0`.

---

## Research Evidence Base

| Paper | Relation | Domain | Grounding in This Document |
| :--- | :--- | :--- | :--- |
| [`10.1145/224056.224075`](https://doi.org/10.1145/224056.224075) | `adopt` | [orchestration](../research/orchestration.md) | Microkernel minimality justifies the lean `L0+L1` `v0.1.0` cut. |
| [`10.1145/3649835`](https://doi.org/10.1145/3649835) | `adopt` | [security](../research/security.md) | `Cedar` anchors staged policy enforcement across `v0.1.0` to `v1.0.0` milestones. |
| [`10.1145/3381052.3381315`](https://doi.org/10.1145/3381052.3381315) | `adopt` | [security](../research/security.md) | Firecracker proves lightweight microVM isolation works for untrusted roadmap tiers. |
| [`2409.14252v1`](https://arxiv.org/abs/2409.14252v1) | `adopt` | [crdt](../research/crdt.md) | Eg-walker underpins `loro` sync planning for `v0.2.0` collab. |
