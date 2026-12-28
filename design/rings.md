# Sharbh Five-Layer ADE Architecture

* **Author:** Sarvex ☠ Jatasra (`sarvex.jatasra@gmail.com`)
* **Version:** `0.0.1`
* **Status:** Accepted (Phase 0A, Phase 1 Storage/Handover, Phase 2A, and Phase 3 Gates Implemented; Decoupling, Phase 2B, and Track H Planned; [ADR-0034](../adr/0034-rings.md))
* **Date:** 2026-12-27
* **Standard:** ASD-STE100 Issue 9 (Simplified Technical English)
* **References:** [Design Index](./README.md) | [Master Architecture](./architecture.md) | [Release Roadmap](./roadmap.md) | [Concept Brief](./sharbh.md) | [Go-to-Market](./gtm.md) | [Business Model](./business.md) | [Landscape](./landscape.md) | [Core Principles](../principles/README.md) | [Normative Specs](../specs/README.md) | [ADR Index](../adr/README.md) | [Feature Freeze](../features/freeze.md) | [Dossier Catalog](../dossiers/README.md) | [Workspace Rules](../AGENTS.md)

---

## Overview

This architecture organizes Sharbh into five monotonic layers (`L0` to `L4`) under `Apache-2.0`.
Each agent edit runs inside an isolated copy-on-write (CoW) worktree.
A host-side reverse proxy (`srx-proxy`) blocks raw secrets from child tool environments.
Deterministic checks test edits before branch merge, and mid-run user input steers work in `<50 ms`.

This design focuses Sharbh on a measurable engineering wedge instead of a UI parity clone:

* **OpenCode** ([dossier](../dossiers/opencode/README.md), audited `2026-12`) ships a Rust GPU shell (`Rune`, `76` crates) and wide client support.
  Its core relies on TS/Bun/`Effect 4` without OS confinement, a secret-injecting proxy, or a verified CoW edit loop.
* **Google Antigravity 2.0** ([dossier](../dossiers/google-antigravity/README.md), audited `2026-12`) ships a closed Electron/VS Code-fork IDE with server-side routing.
  It adds closed source, fixed 5-hour quota lockouts, mandatory cloud telemetry, and no local airgap mode.

Three locked decisions govern this revision (`Path A`, `2026-12-27`):

1. **Lean `v0.1.0` cut (`CUJ 1` only):** Narrow `v0.1.0` to `21` crates (`L0` = `11`, `L1` = `10`).
   Keep `L2` to `L4` behind explicit deferred pointers until `v0.1.0` publishes signed benchmark receipts.
2. **Deterministic-first routing:** Ship in-process FSM, `Cedar`, `Ucb1Router`, and `TabuMemory` behind `DecisionModel` first.
   Add the local `Apache-2.0` `Kev` pointer-head only after logged runs show `>5%` accuracy loss or `>30%` cost waste.
3. **Phase 0A vs. Track H split:** Block Phase 1 only on Phase 0A (runtime critical path).
   Run Track H (`17`-crate `tools/` move, `23` missing dossiers, `18` papers, doc hygiene) in parallel without stall.

**Provenance and Baseline Note:**
This revision applies the Stage 8 Lean Cut from the 5-stage review of commit `75e842b8e` (2026-12-26).
[roadmap.md](./roadmap.md) now uses this `21`-crate `v0.1.0` cut and the `21 + 8 + 5 + 10 = 44` layer partition.
[AGENTS.md](../AGENTS.md) §6 already reserves `0.1.0` for the lean `21`-crate `L0+L1` core.
`L0` to `L4` replaces the deprecated alias `Ring 0–4` to avoid collision with `ADR-0030` `srx_llm::pool::TrustRing`.
On `origin/main`, `ADR-0031` (`federation`), `ADR-0032` (`codemode`), `ADR-0033` (`mandrh`), and `FF-227` to `FF-236` exist.
This design is accepted in [adr/0034-rings.md](../adr/0034-rings.md) (`FF-237+`), and defers `0035-provenance.md` and `0036-durable.md` to `L2+` RFCs.

---

## The Problem

At commit `origin/main 2de6ad0cf` (`2026-12-26`), repository inspection shows four defects:

1. **Scope sprawl with zero runtime proof:** The repo holds `44` workspace members, `17` excluded `crates/srx-*` crates, `897` dossiers, and `74` SQLite tables (`PRAGMA user_version = 10`).
   At that commit, [roadmap.md](./roadmap.md) assigned `38` of `44` crates (`86%`) to `v0.1.0`, while `VERSION` stayed `0.0.1` with zero `ADEMark` receipts.
2. **Monolithic files and runtime stubs:** `crates/srx-ui/src/gpui_app.rs` holds `13,495` LOC and `crates/srxd/src/lib.rs` holds `9,901` LOC.
   `crates/srx-agent/src/types.rs` buffers `Vec<StreamChunk>` until EOF, and `goal.rs:173` halts on literal `"GOAL_COMPLETE"`.
   `srx-verify` spawns only `cvc5` while other lanes parse static JSON files, and `srx-dream` runs `--self-test` only.
   `srx-collab-worker` sleeps in a `50 ms` loop with hardcoded node ID `[1u8; 32]`.
3. **Upward edges, duplicate guards, and doc drift:** `srxd` (`L0`), `srx` (`L1`), and `srx-tui` (`L1`) directly link `L2` to `L4` crates.
   Invisible-character and BiDi helpers diverge across `12` audited runtime crates (omitting `U+034F`, `U+206A..=U+206F`, `U+FFF9..=U+FFFB`, or `U+E0000..=U+E007F`).
   [adr/0002-crdt.md](../adr/0002-crdt.md) and [specs/README.md](../specs/README.md) mix `loro` (`MIT` `Foundation`) with banned `librqbit` (`deny.toml:108`).
4. **First-run friction and jargon leaks:** Default `AirgapLocal` blocks explicit user BYOK keys on the first turn.
   Internal labels (`Bucket D`, `conformal abstention`, `EffectiveCap`, `ATIF+`, `Ring 0–4`, `HolisticCheckpoint`) appear in CLI help and errors.

Staff engineers switch ADEs when one tool delivers zero secret exposure, sandbox-isolated checks that block bypasses, sub-`50 ms` steers, and low idle RSS.

---

## Goals

* **G1 — 60-Second Day-1 Wedge:** Ship one static CLI/TUI binary with an explicit first-run mode prompt (`Cloud API (Secret Vault)` or `Offline Local`).
  Isolate each edit in a CoW worktree, accept mid-run steers in `<50 ms`, run the fastest repo check, and save a Restore Point.
  Keep headless CI runs fail-closed.
* **G2 — Measurable `v0.1.0` Proof Gates (`L0+L1`):** Ship the `21`-crate core with reproducible `ADEMark` receipts, `0` leaked secrets, and `10/10` anti-gaming rejections.
  Record `0` leaked CoW worktrees after `SIGKILL` on a pinned single-branch benchmark subset.
* **G3 — Zero-Tax Monotonic Layers:** Map all `44` workspace members into `L0` to `L4`.
  Enforce the Zero-Tax Layer Invariant: layer `N` adds `0 ms` startup time, `0` config keys, and `0` security loss to layer `N-1`.
* **G4 — Strict Two-Vocabulary UX:** Keep internal identifiers inside `adr/` and Rust code.
  Render plain-English labels in CLI flags, TUI chrome, prompts, and errors (table below).
* **G5 — Split Hygiene and License Wall:** Run Phase 0A checks before Phase 1 and run Track H hygiene in parallel.
  Pass `cargo deny check` with zero excluded licenses.

### Two-Vocabulary UX Mapping

| Internal Term (Code/Docs Only) | User-Facing Label (`v0.1.0`+) | Scope |
| :--- | :--- | :--- |
| `L0`–`L4` (deprecated: `Ring 0`–`4`) | **CLI/TUI (`srx`)**, **Desktop (`srx ui`)**, **Rooms (`srx share`)** | `v0.1.0` (`L0`–`L1`) |
| `Tier 0` / `Tier 1` | **Quick Check** / **Target Tests** | `v0.1.0` |
| `Bucket D` > `Bucket N` | **Verified Checks** vs. **AI Review Notes** | `v0.1.0` |
| `DecisionModel` (System-1) | **Instant Steer** | `v0.1.0` |
| `AirgapLocal` / `ByoProxyInjected` | **Offline Local** / **Cloud API (Secret Vault)** | `v0.1.0` |
| `EffectiveCap` | **Permission Scope** | `v0.1.0` |
| `HolisticCheckpoint` | **Restore Point** | `v0.1.0` |
| `/handoff` / `/fork` | **`/fresh`** / **`/branch`** | `v0.1.0` |
| `srx-oracle` / `pass@k` / `ATIF+` | **Hidden Grading Tests** / **Parallel Attempts** / **Session Replay** | Deferred (`L2`) |
| `Time-Boxed Lease` | **Incident Pass** | Deferred (`L2`) |

*Definitions:* `ADEMark` is Sharbh's internal `srx-verify` benchmark harness.
`Bucket D` denotes deterministic verifier evidence; `Bucket N` denotes non-deterministic LLM review output.
`System-1` is the fast local control tier; `System-2` is the primary coding model.
`ResourceLeaseBroker` arbitrates memory and GPU slots inside `srxd`.
`Track A` is the pure-Rust ADE workspace; `Track B` holds excluded `./shulni` and `./prangri` submodules (`ADR-0009`).

---

## Non-Goals

* **No `v0.1.0` UI parity race:** Defer VS Code, Zed, Sublime, T3 Code, and browser parity until `CUJ 1` receipts publish.
* **No `v0.1.0` RLVR post-training, rooms, or `WASI 0.3` cards:** Defer `srx-dream`, `pass@k`, `ATIF+`, `Harbor`, `Tinker`, `srx-oracle` Tier-2 holdouts, mutation testing, `srx-room`, and UI Cards until `CUJ 1` ships.
* **No laptop weight mutation:** Do not implement online TTT, SEAL, or TTRL LoRA updates inside interactive sessions.
* **No hypervisor or Wi-Fi tensor bets:** Do not build KVM PMC hypervisors (`Dhyv`) or P2P tensor parallelism over Wi-Fi.
* **No autonomous prose-to-spec proofs:** Do not claim automatic formal specifications from free-form prompts.
* **No unmeasured claims:** Do not mark target RSS, latency, or pass-rate budgets as shipped results without signed receipts.

---

## Critical User Journey (`CUJ 1`) and Deferred Blueprint

### CUJ 1: First-Run Solo Staff Engineer (`v0.1.0` Scope)

* **Given:** An engineer installs `srx` on a repository with `ANTHROPIC_API_KEY` in the shell (or no key and no local model) and zero `.srx/` files.
* **When:** The user starts `srx`, chooses `[1] Cloud API (Secret Vault)` or `[2] Offline Local`, asks for a retry-test fix, and types a mid-run note while tokens stream.
* **Then:** An explicit choice (never bare `Enter` under `OrgMdm`, `SRX_AIRGAP=1`, `CI=true`, or `SRX_NONINTERACTIVE=1`) sets a session-scoped mode.
  `srx` reads `*_API_KEY` once, runs `unset` before spawn, and passes the key to `srx-proxy` via file descriptor (`FD`).
  Empty laptops (no key, no local GGUF model) see a guided `srx models pull` or OS-keyring prompt.
  Mid-run prose enqueues as a `SteerDelta` with `<50 ms` `Steered immediately` feedback.
  Child tools receive `0` secret bytes.
  `srx` runs the auto-detected `Quick Check` or `Target Tests` inside a CoW worktree (`Esc` skips), shows a passing diff, and saves a Restore Point on apply.

### Deferred Blueprint (`L2` to `L4` / `v0.2.0+`)

| Deferred Scope | Layer / Target | Owning Document | Deferred Items |
| :--- | :--- | :--- | :--- |
| Parallel repair & RLVR (`CUJ 2`) | `L2` / `v0.2.0` | `design/dream.md` (planned) | `srx-dream`, `pass@k`, `ATIF+`, `srx-oracle` Tier-2, mutation, `Harbor`, `Tinker` |
| Shared rooms (`CUJ 3`) | `L2` / `v0.3.0` | `design/room.md` (planned) | `srx-room` QUIC, sticky taint, Time-Boxed Leases, `OQ-2`, `srx-collab.db` split |
| Zero-Rust extensions (`CUJ 4`, `G6`) | `L4` / `v0.4.0` | [design/plugins.md](./plugins.md) | YAML checks, stdio scripts, `srx-wasm/src/ptc/` (PTC), `WASI 0.3` UI Cards |
| Multi-surface workbench | `L2`–`L3` | [design/workbench.md](./workbench.md) | `GPUI` desktop app (`srx-ui`), `srx-web`, `srx-mobile`, `srx-relay` |

---

## Technical Plan

### 1. Five-Layer Monotonic Topology (`L0` to `L4`)

`cargo xtask arch check` enforces strict monotonic edges: crate in `L_i` may depend only on `L_j` where `j <= i` (`normal` Cargo edges).

```mermaid
flowchart TD
    subgraph Outside_Track_A["Outside Track A (Zero Edges to L0)"]
        T["tools/ (17 Excluded Crates)"]
        TB["Track B Submodules (shulni and prangri)"]
    end
    L4["L4: Capability Packs and Harness (10 crates)"]
    L3["L3: Thin Surfaces and Sync (5 crates)"]
    L2["L2: Rooms, Workbench, Extensions (8 crates)"]
    L1["L1: Core Engine, UI Kit, CLI/TUI (10 crates)"]
    L0["L0: Micro-Kernel (11 crates)"]

    L4 --> L2
    L4 --> L1
    L4 --> L0
    L3 --> L2
    L3 --> L1
    L3 --> L0
    L2 --> L1
    L2 --> L0
    L1 --> L0
```

#### Exhaustive 44-Crate Layer Conservation Table (Closes `OQ-1`)

| Layer | Count | Workspace Member Crates (`origin/main:Cargo.toml`) | `v0.1.0` |
| :--- | ---: | :--- | :--- |
| **`L0`** | `11` | `srx-proto-sys`, `srx-proto`, `srx-sys`, `srx-policy`, `srx-sandbox-sys`, `srx-sandbox`, `srx-pty-sys`, `srx-pty`, `srx-kernel`, `srx-store`, `srxd` | **Yes** |
| **`L1`** | `10` | `srx-vcs`, `srx-llm`, `srx-agent`, `srx-verify`, `srx-lint`, `srx-editor`, `srx-icons`, `srx-kit`, `srx-tui`, `srx` | **Yes** |
| **`L2`** | `8` | `srx-oracle`, `srx-dream`, `srx-mcp`, `srx-collab`, `srx-index-sys`, `srx-index`, `srx-ui`, `srx-debug` | No |
| **`L3`** | `5` | `srx-relay`, `srx-web`, `srx-mobile`, `srx-remote`, `srx-telemetry` | No |
| **`L4`** | `10` | `srx-voice`, `srx-webview`, `srx-bots`, `srx-computer`, `srx-onnx`, `srx-wit`, `srx-wasm`, `srx-cluster`, `srx-design`, `srx-drive` | No |

* **`-sys` leaf rule:** Keep all `*-sys` crates separate so core crates stay `unsafe_code = "forbid"`.
* **Upward edges to sever in Phase 1:**
  * `srxd` (`L0`): remove `srx-mcp` (reconcile `ADR-0029` via IPC dispatch), `srx-collab`, and `srx-remote`.
  * `srx-tui` (`L1`): remove `srx-kit`, `srx-mcp`, `srx-editor`, and `srx-icons`.
  * `srx` (`L1`): remove `srx-kit`, `srx-mcp`, `srx-wit`, `srx-web`, `srx-collab`, `srx-icons`, and `srx-bots`.
  * Higher-layer CLI commands (`share`, `web`, `bots`, `wasm`) dispatch over `srx-proto` IPC or default-off Cargo features.
* **`#![no_std]` Unicode split:** Place pure `is_invisible_format` and `is_bidi_override` helpers in `#![no_std]` `srx-proto` (`default-features = false`).
  Canonical superset includes `\u{034F}`, `\u{2028}..=\u{2029}`, `\u{206A}..=\u{206F}`, `\u{3164}`, `\u{E0000}..=\u{E007F}`, and `\u{FFF9}..=\u{FFFB}`.
  Keep `O_NOFOLLOW`, `O_NONBLOCK`, and symlink-ancestor guards in existing `crates/srx-sys/src/fs.rs` (`508` LOC).
* **Database and `loro` boundaries:** Keep `srx-kernel.db` limited to `L0` tables (zero `L1`/`L2` room tables).
  Separate `loro` (`MIT` `Foundation` scoped to `L2` in `ADR-0002`) from banned `librqbit` (`deny.toml:108`).
  Reuse existing `srx-store::IdentityStore` (`srx-identity.db`, `FF-218`) when `design/room.md` splits legacy `srx-collab.db`.

### 2. Streaming `LlmTransport`, Full-Duplex Steering, and Deterministic `DecisionModel`

* **Canonical `StreamEvent` contract (in `srx-proto`):** Emit `Delta(StreamChunk)`, `Usage(LlmUsage, UsageSource)`, and `Done(FinishReason)`.
  `UsageSource` separates `ProviderExact` from `EstimatedOnCancel` so aborted SSE streams settle `spend_reservations` accurately.
  `AgentStreamHandle` uses a bounded `mpsc` channel with `tokio::select!` cancellation.
* **Strangler migration & tracing:** Add default `stream_events()` on `srx_agent::LlmTransport` (`types.rs:124`).
  Remove `4 MiB` read-to-EOF buffering in `LoopbackProxyTransport::send_http` (`types.rs:692`).
  Add `trace_ctx: Option<[u8; 24]>` to `LlmInferRequest` (`srx-proto/src/llm.rs:299`) and `LlmRequest` (`srx-agent/src/types.rs:94`).
  `WorkerInferReq` (`srx-llm/src/types.rs:146`) already carries `trace_ctx`.
* **6-stage `UnifiedLoopDriver` (`srx-agent/src/runtime.rs`):** `1. Input` to `2. Policy Pre-Mask` to `3. Stream/Steer` to `4. Tool/CoW` to `5. Verify` to `6. Receipt/Commit`.
* **3-Zone append-only KV layout:** Keep `Zone A` (frozen prefix) and `Zone B` (append-only turns) immutable; restrict active deltas to `Zone C`.
  Place cache breakpoints only when `Zone A + Zone B >= provider_min_cache_tokens` (`1,024–4,096`).
  Disable provider caching on tainted or isolated calls when a provider lacks isolated cache keys.
* **Deterministic steering (no remote fast model in `50 ms`):**
  * *Status queries:* Read `srx-kernel` state tables in `<1 ms` (`0` LLM tokens).
  * *Hard aborts:* Trigger only via `Esc`, `Ctrl+C`, or `/stop`.
  * *Soft steers (default for mid-run prose):* Append `SteerDelta` into the next tool-result frame, preserving `Zone A+B`.
* **Exact hard-abort state machine:**
  * Mid-text or partial-tool cancel drops uncommitted `Zone C` deltas with zero synthetic `tool_result`.
  * Tool-execution cancel emits `tool_result{status:"cancelled_by_user_steer"}` for each committed `tool_use_id` without a result and appends a rollback note.
  * `worktree_epoch` fences the CoW worktree so `<50 ms` ack decouples from `<=200 ms` child-group reap (`SIGINT` to `SIGTERM` to `SIGKILL`).
* **Deterministic `DecisionModel` (`srx-agent/src/decision.rs`):** Closed action enum replaces literal `"GOAL_COMPLETE"`.
  Bind `HaltSuccess { verifier_receipt_id, worktree_tree_oid }` to the current CoW tree OID to block TOCTOU edits.
  Run in-process FSM + `Cedar` + `Ucb1Router` + `TabuMemory` (`<5 ms`, zero network calls).
  Use `conformal_p_value_bps: Option<Bps>` (`None` for deterministic mode).
  Batch `DecisionReceipt` writes to `srx-audit.db` asynchronously, flushed synchronously before side effects or `HaltSuccess`.
  A `50 ms` timeout triggers `HaltAbstain` for deterministic runs (or deterministic fallback for future neural backends).

### 3. Live Single-Branch Verification, Containment, and Diagnostics

* **Single-branch live verifier (`srx-verify`):** Auto-detect the fastest repo check (`Quick Check` or `Target Tests`, `<=15 s`, `Esc` skip) inside existing `.srx/config.toml` overrides (no new `srx-env.yaml`).
  Pin `.cargo/config.toml` and gate `build.rs`, proc-macros, `conftest.py`, `pyproject.toml`, `package.json`, and `Makefile` diffs.
  Run static AST anti-gaming checks to reject deleted/ignored tests, tautological assertions, `cfg!(debug_assertions)` shortcuts, `assume`, `admit`, and `#[verifier::external_body]`.
  Record `worktree_leases(pid, start_time, worktree_path)` in `srx-kernel.db` so `srxd` startup reaps orphans after `SIGKILL`.
* **Split-plane Secret Vault (`srx-proxy`):** Isolate the BYOK proxy socket from tool children and allowlist inference paths only (`POST /v1/messages`, `POST /v1/responses`; block `/v1/files`, `/v1/uploads`, `/v1/batches`).
  Mount only lockfile-filtered public-registry subsets read-only (never raw `~/.cargo/registry`, `~/.npm`, or `~/.cache/uv`).
  Coalesce uncached registry requests (cap `<=8` suspended connections) behind a 1-key Denial-to-Cedar grant scoped to `(scheme, host, path_prefix, http_method)`.
  Fail closed (`0 s` wait) in non-interactive CI runs.
* **Platform confinement matrix:** Linux pairs Landlock with `seccomp-bpf` and netns/proxy.
  Windows pairs Job Objects with AppContainer and WFP (or explicit VM/WSL2 boundary).
  macOS Seatbelt records `EgressEnforcement::BestEffort`.
* **Wire, DB, and diagnostics:** Keep `v1.0` `srx-pty` `postcard` `body_bytes` strictly positional and frozen.
  Carry `v1.1+` optional fields in `RpcEnvelope.ext_bytes` TLV tags (never `#[serde(default, skip_serializing_if = "Option::is_none")]`).
  Run an OS CoW pre-DDL backup clone (`clonefile`/`FICLONE`, `<2 ms`, `>=24 h` `.pre-vN.bak` hold) after WAL checkpoint; exempt non-CoW ext4/NTFS one-time upgrade boots from the steady-state cold-start SLA.
  Extend `srx doctor --bundle --redact` with metadata-only defaults (`<4 MiB`: hashes, timings, receipt IDs, error classes; zero prompts, diffs, or user paths).

### 4. Strategic Frameworks Crosswalk

This RFC scopes `v0.1.0` technically without duplicating canonical business documents (`AGENTS.md` §3):

| Framework | Canonical Document | Path A `L0+L1` Delta |
| :--- | :--- | :--- |
| SWOT Analysis | [design/sharbh.md](./sharbh.md) | Removes `8+` concurrent `v0.1.0` bets as the primary weakness. |
| STRIDE Threat Model | [design/sharbh.md](./sharbh.md) | Tightens `srx-proxy` cache/socket isolation and `HaltSuccess` TOCTOU fence. |
| Competitive Positioning & TCO | [design/business.md](./business.md) | Leads with zero-secret proxy, CoW checks, and `<50 ms` steers over UI parity. |
| JTBD, Personas, & Switching Costs | [design/gtm.md](./gtm.md) | Targets solo staff engineers (`CUJ 1`) with a `60 s` install-to-diff loop. |
| FMEA | [design/landscape.md](./landscape.md) | Adds `worktree_epoch`, `UsageSource`, `worktree_leases`, and CoW DB clone. |
| Go-to-Market (GTM) Strategy | [design/gtm.md](./gtm.md) | Gates public launch claims on signed `ADEMark` and benchmark receipts. |

---

## Alternatives Considered

### Alternative 1: Direct "OpenCode for Antigravity" UI Parity Clone
* **Pros:** Targets developers dissatisfied with closed IDE quotas.
* **Cons:** OpenCode (`76` Rust GUI crates) and Google Antigravity (`6` IDEs, TPU-subsidized models) dominate UI distribution.
* **Reason for Rejection:** Lead with OS containment, sandbox-isolated checks, `<50 ms` steering, and low RSS.

### Alternative 2: Immediate Neural `DecisionModel` in `v0.1.0`
* **Pros:** Exercises local pointer-head routing before data collection.
* **Cons:** Adds cold-start latency, out-of-distribution risk, and GPU contention on `16 GiB` unified-memory hosts (`ADR-0011`).
* **Reason for Rejection:** Ship deterministic FSM + `Cedar` + `Ucb1Router` + `TabuMemory` first; gate `Kev` on logged loss/cost data.

### Alternative 3: Ship the `38`-Crate `v0.1.0` Roadmap
* **Pros:** Preserves existing `38+3+0+3 = 44` doc alignment.
* **Cons:** Combines `6+` concurrent architectural rewrites and grows monolithic files with zero runtime receipts.
* **Reason for Rejection:** Narrow `v0.1.0` to the `21`-crate `L0+L1` core until `CUJ 1` publishes receipts.

### Alternative 4: Keep All 4 CUJs in One Spec (Path B)
* **Pros:** Documents `CUJ 1` to `CUJ 4` inside one file.
* **Cons:** Expands `design/rings.md` to `~1,150–1,300` lines and triggers six second-order contradictions (including `ADR-0011` `pass@4` thrash).
* **Reason for Rejection:** Defer `CUJ 2` to `CUJ 4` behind dedicated `L2`–`L4` RFC pointers.

### Policy and License Exclusions

| Excluded Target | Reason | Replacement / Boundary |
| :--- | :--- | :--- |
| Nace.AI `Drex` weights | `Open RAIL-M` cap above `$1M` (`Disqualified`) | Deterministic baseline; data-gated `Apache-2.0` `Kev` |
| `biscuit-auth 7.1.0` | Duplicates `Cedar`, pulls `prost`/`rand 0.8` | `srx-policy` `Cedar` + epoch-bound Ed25519 receipts (`L2`) |
| Direct `difftastic` dep | `tree-sitter 0.26` vs. workspace `0.25` conflict | Clean-room `tree-sitter 0.25` diff or external `Interop` |
| `aya-rs` (`aya-ebpf`) | Nightly, `unsafe`, `gpl_only`, Linux-only | Portable user-space `srx-proxy` capture |
| `ort` (C++ FFI) | C++ supply-chain weight in core | Pure Rust (`srx-llm-local` `local-infer` `candle`) |
| `agent-trace` code | `CC-BY-4.0` (spec-only per `AGENTS.md` §1) | Clean-room `Apache-2.0` structs + `NOTICE` (`L2`) |
| `Mergiraf`, `Stagewise`, `Lightpanda`, `Warp`, `librqbit` | `GPL-3.0`, `AGPL-3.0`, or banned `MPL-2.0` | Clean-room `Apache-2.0` designs only |

---

## Non-Functional Requirements

* **Security:** `0` ambient secret bytes in child tools; `unsafe_code = "forbid"` outside `-sys` leaves; `cargo deny check` green; pre-run consent for cloud egress.
* **Latency & RSS (`ADEMark` strict `<` matching `srx-verify/src/bench.rs:369,381`):**
  * `srxd`: `<150 ms` steady-state cold start (`50 MiB` DB), `<50 MiB` idle RSS, never evicted by `ResourceLeaseBroker`.
  * `srx-pty`: `<=15 MiB` base RSS, `<=50 ms` start, `0` dropped `seq_id` bytes across `srxd` restart handover.
  * Aggregate `L0+L1` interactive RSS: `<=250 MiB` excluding local model weights.
  * Steering: `<50 ms` inline ack; `<5 ms` deterministic `DecisionModel` (`50 ms` ceiling); `<=15 s` interactive check soft cap.
* **Storage & Compatibility:** `>=24 h` `.pre-vN.bak` hold; `srx doctor --bundle --redact` `<4 MiB` metadata-only; positional `v1.0` `postcard` `body_bytes` frozen.

---

## Additional Resources

Wave 10 completes the Track H targeted sweep and admits all `18` queued works with `PRISMA-S` receipts into `research/catalog.yaml` (`Drex`, `GLiDE`, `LoopRoute`, `System Switch`, `Stateful Turn Routing`, `CP-Router`, `SCOPE`, reward-hacking misalignment, `GiGPO`, `Tree-GRPO`, `FoldGRPO`, `SDPO`, `DAPO`, `Dr. GRPO`, `VeruSAGE-Bench`, Google BRT Agent, `EAGLE-3`, and `CodeCRDT`).

## Future Improvements

* **Data-gated `Kev` pointer-head:** Load an `Apache-2.0` scorer in `srx-llm-local` (`ResourcePriority::System1Resident`) only when logged runs prove `>5%` accuracy loss or `>30%` cost waste.
* **Clean-room AST diff/merge:** Implement structural diff and 3-way merge over workspace `tree-sitter 0.25`.
* **Deferred `L2`–`L4` RFCs:** Publish `design/dream.md`, `design/room.md`, and `WASI 0.3` extensions after `CUJ 1` receipts land.

---

## Research Evidence Base

| Paper | Relation | Domain | Grounding in This Design |
| :--- | :--- | :--- | :--- |
| [`10.1145/224056.224075`](https://doi.org/10.1145/224056.224075) | `adopt` | [orchestration](../research/orchestration.md) | Grounds minimal `L0` (`srxd`) with zero upward crate edges. |
| [`10.1145/3649835`](https://doi.org/10.1145/3649835) | `adopt` | [security](../research/security.md) | `Cedar` supplies deny-wins authorization and Denial-to-Cedar grants. |
| [`2503.18813v2`](https://arxiv.org/abs/2503.18813v2) | `adopt` | [security](../research/security.md) | `CaMeL` grounds capability separation and taint-aware boundaries. |
| [`2111.00169v2`](https://arxiv.org/abs/2111.00169v2) | `threat` | [editor](../research/editor.md) | Drives unified `srx-proto` BiDi and invisible-character rejection. |
| [`2403.19708v3`](https://arxiv.org/abs/2403.19708v3) | `adopt` | [decoding](../research/decoding.md) | `CachedAttention` grounds the 3-Zone append-only KV layout. |
| [`2409.14252v1`](https://arxiv.org/abs/2409.14252v1) | `adopt` | [crdt](../research/crdt.md) | `Eg-walker` applies to `L2` chat/plans only, never live agent code. |
| [`2606.11817v3`](https://arxiv.org/abs/2606.11817v3) | `threat` | [decoding](../research/decoding.md) | Grammar constraints guide syntax only, never `Cedar` policy checks. |
| [`2512.15705v2`](https://arxiv.org/abs/2512.15705v2) | `adopt` | [decoding](../research/decoding.md) | `DREX` informs cross-iteration early-exit batch scheduling in `srx-llm`. |
| [`2607.24788v1`](https://arxiv.org/abs/2607.24788v1) | `adopt` | [decoding](../research/decoding.md) | `GLIDE` informs layerwise hybrid KV sizing for long contexts. |
| [`2611.25363v1`](https://arxiv.org/abs/2611.25363v1) | `adopt` | [decoding](../research/decoding.md) | `LoopRoute` triggers slow-model escalation on repeated state-action pairs. |
| [`2610.09683v1`](https://arxiv.org/abs/2610.09683v1) | `validate` | [decoding](../research/decoding.md) | `System Switch` ties fast-actor deferral gates to logged AUROC. |
| [`2610.19292v1`](https://arxiv.org/abs/2610.19292v1) | `adopt` | [decoding](../research/decoding.md) | Stateful turn routing protects append-only KV caches across switches. |
| [`2505.19970v1`](https://arxiv.org/abs/2505.19970v1) | `adopt` | [decoding](../research/decoding.md) | `CP-Router` gates reasoning escalation with training-free conformal prediction. |
| [`2503.01840v3`](https://arxiv.org/abs/2503.01840v3) | `adopt` | [decoding](../research/decoding.md) | `EAGLE-3` informs optional speculative draft heads for `srx-llm-local`. |
| [`2512.15374v3`](https://arxiv.org/abs/2512.15374v3) | `validate` | [memory](../research/memory.md) | `SCOPE` informs tactical and strategic rule consolidation in `srx-dream`. |
| [`2511.18397v1`](https://arxiv.org/abs/2511.18397v1) | `threat` | [security](../research/security.md) | Reward-hacking misalignment motivates deterministic `srx-verify::antigaming` blocks. |
| [`2505.10978v3`](https://arxiv.org/abs/2505.10978v3) | `validate` | [agents](../research/agents.md) | `GiGPO` motivates anchor-state exports in deferred `srx-dream` trajectories. |
| [`2509.21240v3`](https://arxiv.org/abs/2509.21240v3) | `validate` | [agents](../research/agents.md) | `Tree-GRPO` motivates parent node IDs for prefix-shared rollouts. |
| [`2510.11967v1`](https://arxiv.org/abs/2510.11967v1) | `adopt` | [agents](../research/agents.md) | `FoldGRPO` backs compact subagent return summaries inside `Zone B`. |
| [`2601.20802v2`](https://arxiv.org/abs/2601.20802v2) | `validate` | [agents](../research/agents.md) | `SDPO` motivates rich diagnostic retention in `srx-verify` receipts. |
| [`2503.14476v2`](https://arxiv.org/abs/2503.14476v2) | `baseline` | [agents](../research/agents.md) | `DAPO` supplies the open-source RLVR baseline for `srx-dream`. |
| [`2503.20783v2`](https://arxiv.org/abs/2503.20783v2) | `validate` | [agents](../research/agents.md) | `Dr. GRPO` motivates token-efficiency metrics alongside pass rate. |
| [`2512.18436v3`](https://arxiv.org/abs/2512.18436v3) | `baseline` | [verification](../research/verification.md) | `VeruSAGE-Bench` bounds expectations for automated Rust `Verus` proofs. |
| [`2502.01821v2`](https://arxiv.org/abs/2502.01821v2) | `adopt` | [verification](../research/verification.md) | `BRT Agent` backs fail-before-fix reproduction tests in `srx-verify`. |
| [`2510.18893v1`](https://arxiv.org/abs/2510.18893v1) | `counterpoint` | [crdt](../research/crdt.md) | `CodeCRDT` keeps `loro` restricted to `L2` chat and plans. |

---

## Detailed Implementation Plan

Execute runtime phases `0A` to `3` in order. Run Track H in parallel without blocking Phases `1` to `3`.

### Phase 0A — Runtime Critical Path (Blocks Phase 1)

1. `crates/srx-proto/src/unicode.rs` (**Create**), `crates/srx-proto/src/lib.rs` (**Modify**): Add `#![no_std]` `is_bidi_override` and `is_invisible_format` superset (`\u{034F}`, `\u{2028}..=\u{2029}`, `\u{206A}..=\u{206F}`, `\u{3164}`, `\u{E0000}..=\u{E007F}`, `\u{FFF9}..=\u{FFFB}`).
2. `crates/srx-sys/src/fs.rs` (**Modify**, existing `508` LOC), `crates/srx-sys/src/lib.rs` (**Modify**): Re-export `O_NOFOLLOW`, `O_NONBLOCK`, and symlink-ancestor guards.
3. Migrate all `12` audited duplicate crates to `srx-proto`: `crates/srx-store/src/ddl.rs`, `crates/srx-pty/src/lib.rs`, `crates/srx-policy/src/lib.rs`, `crates/srx-telemetry/src/lib.rs`, `crates/srx-oracle/src/lib.rs`, `crates/srx-dream/src/lib.rs`, `crates/srx-bots/src/lib.rs`, `crates/srx-agent/src/lib.rs`, `crates/srx-verify/src/{sbom.rs,main.rs}`, `crates/srx-collab/src/{lib.rs,bin/srx-collab-worker.rs}`, `crates/srx-llm/src/{http.rs,local.rs}`, `crates/srx-vcs/src/audit.rs`.
4. `crates/srx-xtask/src/arch.rs` (**Create**), `crates/srx-xtask/src/lib.rs` and `crates/srx-xtask/src/main.rs` (**Modify**): Implement zero-dep `cargo xtask arch check` enforcing `L_i` to `L_j` (`j <= i`) over `[dependencies]` and `[target.*.dependencies]` using the 44-crate table with a `21`-edge legacy ratchet.
5. `adr/0034-rings.md` (**Create**), `design/rings.md` (**Modify**): Record the 44-crate table, `L0+L1` `18`-crate baseline (amended to `21` in Wave 5), and Path A decisions; change status to `Accepted`.
6. `deny.toml` (**Modify**): Keep global bans (`librqbit`, `biscuit-auth`, `difftastic`, `aya-ebpf`); enforce `L0`/`L1`-only `ort`/`aya-rs` exclusions inside `arch.rs`.

### Track H — Parallel Non-Blocking Hygiene (Required Before `v0.1.0` Tag)

* **Move `17` excluded `crates/srx-*` crates to `tools/*`** (including `srx-brand`, `srx-docgen`, `srx-dossier`, `srx-flow`, `srx-font`, `srx-pitch`, `srx-research`, `srx-site`, `srx-track`, `srx-xtask`, `srx-pqc-sys`, `srx-arcade`, `srx-arcade-sys`, `srx-flagship`, `srx-flagship-sys`, `srx-island`, `srx-island-sys`).
  Update `Cargo.toml`, `.cargo/config.toml`, `REUSE.toml` (add `"tools/**"`), `.github/workflows/*.yml`, `.github/CODEOWNERS`, `AGENTS.md` §1, `design/roadmap.md` §1, and `scripts/README.md:16`.
  Fix `tools/srx-font/src/lib.rs:7–27` and `tools/srx-site/src/lib.rs:7–27` `#[path]` (`../../../crates/srx-icons/src/...`).
  Fix `crates/srx-verify/src/main.rs:2865` (`miri --audit-safety`, not `sbom.rs`).
  Update `tools/srx-xtask/src/{dispatch.rs:255,release.rs:3622,validate.rs:178,1833,enterprise.rs:367}` and `tools/srx-docgen/src/check.rs:1085` for dual `crates/` + `tools/` scanning.
* **Doc & catalog hygiene:** Update `adr/README.md`, `adr/0002-crdt.md`, `adr/0019-licensing.md`, `specs/README.md`, `features/freeze.md` (`FF-237+`), `design/{roadmap,architecture,sharbh,gtm,business}.md`, and `AGENTS.md` §6.
  Downgrade [opencode.md](./opencode.md), [t3code.md](./t3code.md), and [zed.md](./zed.md) to Superseded Pointers; retain [sublime.md](./sublime.md) as a pointer to `workbench.md`.
  Ingest the `18` queued papers via `cargo xtask research` and scaffold the `23` missing dossiers after live `gh api` SPDX checks (`glide`, `aq`, etc.).

### Phase 1 — `L0` + `L1` Decoupling and Storage Safety

7. `crates/srxd/Cargo.toml`, `crates/srxd/src/lib.rs`, `crates/srxd/src/opencode.rs` (**Modify/Rename**): Sever `srx-mcp`, `srx-collab`, and `srx-remote`; forward `CMD_*` opcodes to worker binaries over IPC.
8. `crates/srx-tui/Cargo.toml`, `crates/srx/Cargo.toml` (**Modify**): Sever upward edges (`srx-kit`, `srx-mcp`, `srx-editor`, `srx-icons`, `srx-wit`, `srx-web`, `srx-collab`, `srx-bots`); route `L2`–`L4` subcommands over IPC or default-off features.
9. `crates/srx-store/src/{ddl.rs,kernel_db.rs}` (**Modify**): Add `KERNEL_V13_DDL` `worktree_leases` (`STRICT` table, `pid`/`start_time_ns`/`worktree_path`; `ADR-0032` shipped `v11` `ptc_checkpoints` and Pi Roam shipped `v12`), OS CoW pre-DDL backup clone (`>=24 h` hold), and startup orphan reaper.
10. `crates/srx-pty/src/server.rs` (**Modify**): Freeze `v1.0` positional `postcard` `body_bytes`; reject `skip_serializing_if` on `Option` fields.

### Phase 2 — Streaming, Steering, Deterministic `DecisionModel`, and Onboarding

11. `crates/srx-proto/src/llm.rs`, `crates/srx-llm/src/{types.rs,http.rs,local.rs}` (**Modify**): Add `StreamEvent`, `UsageSource`, `AgentStreamHandle`, and `trace_ctx` on `LlmInferRequest`. Replace `8` `eprintln!` calls in `local.rs` with an `srx-proto` diagnostic sink (zero `srx-telemetry` dep).
12. `crates/srx-agent/src/{types.rs,prompt.rs,runtime.rs,loop_exec.rs,goal.rs,orchestrator.rs}` and `crates/srx-agent/src/decision.rs` (**Create/Modify**):
    Add default `stream_events()` bridge; remove `4 MiB` buffering; wire 3-Zone KV, `worktree_epoch`, exact abort state machine, `DecisionModel` + `HaltSuccess { verifier_receipt_id, worktree_tree_oid }`, static-key removal (`loop_exec.rs:1788`), `tool_subagent`, `tool_todo_write`/`tool_todo_read` (`loop_exec.rs:648,677`), and `PlanExecuteSession`.
13. `crates/srx/src/{main.rs,init.rs,doctor.rs}` (**Modify**): Add explicit `[1] Cloud API (Secret Vault)` vs. `[2] Offline Local` prompt, FD key handoff + `unset`, empty-laptop fallback, Two-Vocabulary copy, and metadata-only `srx doctor --bundle --redact`.

### Phase 3 — Live Single-Branch Verification and `v0.1.0` Proof Receipts

14. `crates/srx-verify/Cargo.toml`, `crates/srx-verify/src/{engine.rs,lanes.rs,gates.rs,main.rs,replay.rs}` (**Modify**): Wire live sandboxed `Quick Check` / `Target Tests` (`<=15 s`, `Esc` skip, host-pinned `.cargo/config.toml` + `build.rs` + non-Rust manifest diff gates) and `10/10` static AST anti-gaming checks.
15. `crates/srx-sandbox/src/proxy.rs` (**Modify**): Isolate BYOK socket from tool children, allowlist inference paths only, filter public-registry subsets by lockfile, and cap coalesced Denial-to-Cedar waits at `<=8`.

### Normative CLI Signatures

| Command | Key Flags | Exit / Output |
| :--- | :--- | :--- |
| `cargo xtask arch check` | `--strict` | `0` if zero upward `L_i` to `L_j` (`j > i`) edges; `1` with edge list |
| `srx` | `--cloud`, `--offline`, `--save-default` | Explicit mode prompt on TTY; fail-closed on `CI=true`/`SRX_AIRGAP=1` |
| `srx doctor --bundle --redact` | `--out <path>` | Writes `<4 MiB` metadata-only bundle; `0` on success |

### Verification Plan

| Gate | Test / Fixture Path | Command | Threshold | Tier |
| :--- | :--- | :--- | :--- | :--- |
| `0A-1` | `crates/srx-proto/tests/unicode.rs` | `cargo test -p srx-proto --no-default-features` | `100%` superset match | CI |
| `0A-2` | `crates/srx-xtask/src/arch.rs` | `cargo xtask arch check` (`--strict` at Phase 1 exit) | `0` new upward edges (`21` ratcheted -> `0`) | CI |
| `0A-3` | Repo docs & license wall | `cargo xtask docs check && cargo deny check` | Exit `0` | CI |
| `H-1` | Track H move & docs | `rg 'crates/srx-(brand|docgen|xtask|pqc-sys)'` + `cargo xtask design check --strict && cargo xtask research check && cargo xtask version check` | `0` stale hits; exit `0` | PR |
| `1-1` | `crates/srx-pty/tests/handover.rs` | `cargo test -p srx-pty --test handover` | `0` dropped `seq_id` bytes | CI |
| `1-2` | `crates/srx-verify/src/bench.rs` | `cargo run -p srx-verify -- ademark` | `<150 ms` start, `<50 MiB` RSS | Perf |
| `2-1` | `crates/srx-agent/tests/decision.rs` | `cargo test -p srx-agent --test decision` | `<5 ms` det. P99; TOCTOU reject | CI |
| `2-2` | `crates/srx-agent/tests/abort.rs` | `cargo test -p srx-agent --test abort` | `0` HTTP-400 orphan `tool_result` | CI |
| `3-1` | `crates/srx-verify/tests/antigaming.rs` | `cargo test -p srx-verify --test antigaming` | `10/10` bypass patches rejected | CI |
| `3-2` | `crates/srx-sandbox/tests/proxy_leak.rs` | `cargo test -p srx-sandbox --test proxy_leak` | `0` secret bytes exposed | CI |

### Rollback and Recovery Procedures

* **Phase 0A:** Revert the atomic commit via `git revert <sha>`; zero user data changes exist.
* **Track H (`tools/` move):** Revert the single relocation commit via `git revert <sha>` before merging other PRs.
* **Phase 1 (`srx-kernel.db`):** Stop `srxd`, remove `-wal` and `-shm` sidecars, and atomically rename `.pre-v13.bak` over `srx-kernel.db`.
* **Phase 2 (`stream_events()`):** Toggle the `srx_agent::LlmTransport` fallback feature to route through legacy batch `stream()` while diagnosing regressions.
* **Phase 3 (`srx-verify` / `srx-proxy`):** Restore the previous `srx` binary; restore user files from the last `srx-vcs` Restore Point.

---

## Delivery Ledger

* **Status summary:** Phase 0A, Phase 1 decoupling, Phase 2A, Phase 2B, and Phase 3 gates are live. Wave 6 clears all `21` upward edges, and `cargo xtask arch check --strict` passes.
* **Delivered scope:**
  * Phase 0A (`c84f25fab`, `87a1e7412`) lands `srx-proto` Unicode unification, `crates/srx-xtask/src/arch.rs`, and [ADR-0034](../adr/0034-rings.md).
  * Phase 1 storage and handover (`4c03b8bc1`) lands `KERNEL_V13`, `worktree_leases_v13.rs`, OS CoW pre-DDL backup, and `crates/srx-pty/tests/handover.rs`.
  * Phase 1 decoupling (`d4790969f` and Wave 2) removes `srxd->remote`, `tui->mcp`, `cli->wit`, `srx-index->onnx`, `srx-drive->onnx`, `srx->bots`, and `srx->web` (`21` to `14`).
  * Phase 1 decoupling Wave 3A lifts pure MCP wire helpers to `srx-kernel::mcp_wire`, decouples `crates/srx/src/mcp.rs`, adds sibling `srx-mcp`, and cuts `srxd->mcp` (`14` to `13`).
  * Wave 3B lifts design modules to `srx-kernel::design` (`srxd->design` severed) and plugin validators to `srx-kernel::plugin` (`srx->mcp` severed, `13` to `12`, zero `srx-mcp` edges left).
  * Wave 4 lifts collab modules to `srx-kernel::collab` and `srx-store::collab`, severs `srxd->collab` and `srx->collab`, and leaves zero `L0` or `srx-collab` upward edges (`12` to `10`).
  * Wave 5 amends [ADR-0034](../adr/0034-rings.md) to place pure headless `srx-icons`, `srx-editor`, and `srx-kit` in `L1` (`L1` = `10`, `L2` = `9`). Wave 5 clears all `5` `L1` upward edges (`10` to `5`) and locks the zero `L0`/`L1` ratchet rule in `arch.rs`.
  * Wave 6 routes `srx-ui` overlays through `srx-kernel::design` and promotes `srx-design` (`L2` to `L4`) and `srx-drive` (`L3` to `L4`) (`5` to `1` edge). Wave 6 adds an inline pure-Rust ASCII SFNT fallback in `crates/srx-webview/src/font.rs`, drops `srx-font`, empties `LEGACY_UPWARD_RATCHET` (`1` to `0`), and passes `cargo xtask arch check --strict`.
  * Wave 7 enforces `cargo xtask arch check --strict` in `.github/workflows/ci.yml`, `cargo xtask validate`, and `.githooks/pre-commit`. Wave 7 removes unused workspace dependencies (`srx-mcp`, `srx-collab`, `srx-remote`), restores `srx-webview` publishability, and places `srx-sandbox` before `srx-relay` and `srx-kernel` in `.github/workflows/release.yml`.
  * Wave 8 adds `cargo xtask bench cuj1` (`crates/srx-xtask/src/cuj1.rs`) to execute live `CUJ 1` `ADEMark` proofs. The macOS `aarch64` `--release` run passes every `ADR-0034` ceiling, `srx-verify bench --ademark-json` (`ShipEligible`), and `srx verify drill`.
  * Wave 9 adds `ADR-0034` amendment headers to ADRs `0002`, `0019`, and `0029`, aligns `adr/0033-mandrh.md`, `adr/README.md`, `design/vyuha.md`, `design/roadmap.md`, `design/rings.md`, and `.agents/rules/sharbh.md` to the `21`-crate core, and re-renders Core 6 agent files.
  * Wave 10 completes the Track H targeted literature sweep (`18/18` queued works resolved via live arXiv API with `PRISMA-S` receipts, `434` to `452` catalog papers, `100.0%` coverage).
  * Wave 11 relocates all `17` excluded crates (`srx-brand`, `srx-docgen`, `srx-dossier`, `srx-flow`, `srx-font`, `srx-pitch`, `srx-research`, `srx-site`, `srx-track`, `srx-xtask`, `srx-pqc-sys`, `srx-arcade`, `srx-arcade-sys`, `srx-flagship`, `srx-flagship-sys`, `srx-island`, `srx-island-sys`) from `crates/` to `tools/` via `git mv`. Wave 11 updates `Cargo.toml`, `.cargo/config.toml`, `REUSE.toml`, `.github/CODEOWNERS`, `#[path]` attributes, dual-root scanners, workflows, Core 6 agent rules, and docs.
  * Wave 12 wires `cuj1-ademark-v<VERSION>-<triple>.json` release receipts into `.github/workflows/release.yml` and `tools/srx-xtask/src/package/manifests.rs`. Wave 12 adds `ADR-0034` pointer banners to [opencode.md](./opencode.md), [t3code.md](./t3code.md), [zed.md](./zed.md), and [sublime.md](./sublime.md), and aligns [architecture.md](./architecture.md), [sharbh.md](./sharbh.md), [gtm.md](./gtm.md), [business.md](./business.md), [specs/README.md](../specs/README.md), and [features/freeze.md](../features/freeze.md) (`FF-249`–`FF-254`).
  * Phase 2A (`676a7ae61`, `d0858fff2`, `5bb07b692`) adds `StreamEvent`, `UsageSource`, `FinishReason`, `trace_ctx`, `LlmDiagSink`, `AgentStreamHandle`, `stream_events()`, `srx-agent::decision`, and gates `2-1` and `2-2`.
  * Phase 2B (`cfa6dd153`, `410f69787`) adds CAS todos, bounded subagents, ephemeral keys, SSE `stream_events()`, `srx doctor --bundle --redact`, and onboarding mode flags.
  * Phase 3 adds `srx-verify::antigaming` (`10/10` bypass patches rejected, Gate `3-1`) and `srx-sandbox::byok_guard` (`0` secret bytes exposed, Gate `3-2`).
* **Live verification:**
  * `srx-proto --lib` passes `70/70`, `unicode` passes `1/1`, and `llm_proto` passes `5/5`.
  * `srx-llm --test llm` passes `37/37` with zero `eprintln!` calls in `local.rs` and zero `srx-telemetry` edge.
  * `srx-agent` passes `decision` `3/3`, `abort` `4/4`, `agent` `14/14`, `agent_runtime` `13/13`, `contract_dispatch` `3/3`, and `phase2b_runtime` `4/4`.
  * `srx-index`, `srx-onnx` (`10/10`), `srx-bots`, and `srx-web` bin (`1/1`) pass tests; `srx-drive` checks clean.
  * `srx-ui` passes `lib` `77/77` and `gpui-headless` overlay test; `srx-webview` passes `23/23` lib, `3/3` bin, and `28/28` integration tests (`hardening` `7/7`, `pdf_security` `4/4`, `webview` `17/17`).
  * `srx-kernel` passes `111/111` default and `--all-features`, `srx-store` passes `83/83`, and `srx-collab` passes `71/71`. `srx-mcp` passes `61/61`, and `srx-design` passes `20/20` default and `4/4` `--no-default-features`.
  * `srx` passes `bin` `159/159`, `cli` `18/18`, `init_cli` `5/5`, and `rings_p2b_cli` `4/4`. `srx` also passes `bots_cli` `2/2`, `web_cli` `1/1`, `mcp_cli` `4/4`, `plugin_cli` `24/24`, `blob_cli` `2/2`, `identity_cli` `8/8`, and `reference_facts` `1/1`.
  * `srxd` passes `lib` `75/75`, `blob_supervision` `25/25`, `identity_rpc` `10/10`, `llm_relay_backpressure` `3/3`, `live_ipc` `18/18`, `ptc_inbound_mcp` `4/4`, and `sync_rpc_concurrency` `5/5`.
  * `srx-verify --test antigaming` passes `3/3`, and `srx-sandbox` passes `proxy_leak` `4/4` and `sandbox` `12/12`.
  * `srx-xtask` passes `278/278` tests (`186` lib, `1` bin, `42` `xtask`, `21` `bench`, `13` `hardening`, `5` `ratchet`, `5` `web`, `4` `tdd`, `1` `clippy_std_smoke`). `cargo xtask validate` and `cargo xtask arch check --strict` report `mapped=44`, `upward_ratcheted=0`, `new_violations=0`, `forbidden=0`, and `strict=true`. `cargo deny` reports `bans ok`, `licenses ok`, and `sources ok`.
  * `cargo xtask bench cuj1 --release --with-drill --json` passes on macOS `aarch64` (`2026-12-27T17:49:24Z`): `srxd` cold start `49 ms` (`<150 ms`), `srxd` idle RSS `13 MiB` (`12,960 KiB`, `<50 MiB`), `srx-pty` start `11 ms` (`<=50 ms`), `srx-pty` RSS `5 MiB` (`5,040 KiB`, `<=15 MiB`), `srx-pty` roundtrip `3 ms` (`<=16 ms`), `L0+L1` RSS `18 MiB` (`<=250 MiB`), hello-tax `44/1000` tokens, `ademark` `ShipEligible` (digest `8b4448d5af210cc3649e0eeb0dd385f8e5679bf13797ed8ed127a37a1c6f6bc4`), and `drill_passed=true`.
* **Planned scope:** Optional `23` Track H dossiers (`glide`, `aq`, etc.) and live `v0.1.0` signed release-tag receipts remain open.
