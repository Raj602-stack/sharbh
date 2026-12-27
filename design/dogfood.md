# Sharbh Milestone 1 Self-Hosting Execution Spine

* **Author:** Sarvex ☠ Jatasra (@sarvex)
* **Date:** 2026-12-27
* **Version:** `0.0.1`
* **Status:** Draft
* **Standard:** ASD-STE100 Issue 9
* **References:** [Design Index](./README.md) | [Desktop Workbench Authority](./workbench.md) | [OpenCode Dossier](../dossiers/opencode/README.md) | [OpenCode Surfaces](./opencode.md) | [Protocol Spec](../specs/proto.md) | [Surfaces Spec](../specs/surfaces.md)

---

## Glossary and Invariants

| Term or ID | Definition |
| :--- | :--- |
| `AirgapLocal` | Default `EgressTier` that permits only local loopback traffic and blocks internet egress. |
| `BYO` / `ACP` | Bring-your-own external CLI (`claude`, `codex`, `gemini`, `opencode`) over stdio JSON-RPC (`Agent Client Protocol`). |
| `CAS` (blob) | Content-addressed local blob store indexed by digest inside `srxd`-owned `state_dir/chat-cas`. |
| `compare-and-swap` | Atomic state transition check on one SQLite row. Spelled out everywhere to avoid collision with `CAS` (blob). |
| `CapFlags::CHAT_STREAM_V1` | Capability bit `1 << 41` in `srx-proto` that gates `0x0099`, `0x0380..=0x0387`, and additive optional fields. |
| `DeclassificationReceipt` | Single-use Ed25519-signed receipt (`crates/srx-proto/src/policy.rs`) bound to `source_digest = blake3(body_bytes)`. |
| `Dormant0Hz` | Desktop idle state with zero active frame ticks and zero wakeups per minute. |
| `EgressTier` | User-global network policy enum (`AirgapLocal`, `LanVpnMesh`, `InternetRelay`). |
| `EXT_TAG_TRACE_CTX` | Non-critical 24-byte wire TLV (`TraceId(16)` + `SpanId(8)`) in `RpcEnvelope::ext_bytes`; scrubbed before external egress. |
| `GhostOdbManager` | Clean-room shadow-Git checkpoint engine (`crates/srx-vcs/src/ghost.rs`) inside per-worktree `srx-agent`. |
| `INV-SURF-02` | Policy invariant that blocks untrusted repository configs from enabling egress, ACP paths, or launcher overrides. |
| `JCS` | JSON Canonicalization Scheme (RFC 8785) used for deterministic digest computation. |
| `K-INV-12` | Security invariant that mandates secret redaction across chunk boundaries before output reaches any client surface. |
| `KERNEL_V14` | Additive SQLite `STRICT` migration in `srx-kernel.db` that adds `chat_turns`. |
| `Lane::Serial` | Single-permit admission lane in `crates/srxd/src/rpc_lanes.rs`. |
| `PlainFolder` | Non-Git directory detected by `PlainFolderGuard` inside `crates/srx-vcs`. |
| `PSS` / `RSS` | Proportional Set Size / Resident Set Size memory metrics in `MiB`. |
| `RW` | Read-write filesystem permission inside a confined process boundary. |
| `resolve_helper_bin` | Helper function in `srx-sys` that locates and validates executable paths without symlink or traversal risk. |
| `SafetyCapsule` / `VER-SURF-27` | `Esc`-immune Zone-0 Tier-3 Cedar approval prompt bound to `payload_blake3` with `500 ms` GUI dwell against clickjacking. |
| `srxd::sup` | Daemon supervisor actor (`crates/srxd/src/sup.rs`) that spawns, monitors, and reaps worker processes. |
| `taint_lane` | Monotonic per-session flag that records untrusted external reads (`TrustRank::UntrustedExternal`). |
| `Tier-3` | Highest Cedar risk level for workspace mutations and command execution; requires explicit operator approval. |
| `TOCTOU` | Time-of-check to time-of-use race between policy check or diff preview and disk mutation. |
| `tree_oid` | Canonical Git tree object identifier (`oid_algo` SHA-1 or SHA-256) used for revert drift detection. |
| `ttft_ms` | Milliseconds from prompt submit to first streamed assistant token. |
| `Zone-0` | Highest-priority opaque UI layer that never blurs, dims, or yields to drawers. |

---

## Overview

Sharbh contains 44 workspace crates and detailed design specifications. None of its three primary surfaces (`srx -p`, `srx-tui`, `srx-ui`) can complete one live coding turn against the Sharbh repository root.

This document defines the Milestone 1 cross-surface delivery slice as a Layer 4 design. It connects CLI, TUI, and GPUI Desktop through one isolated multi-process spine modeled on `anomalyco/opencode` core workflows. Layer 3 ([workbench.md](./workbench.md)) governs GPUI Desktop shell chrome and `workbench-layout.v2.json`. Layer 2 ([proto.md](../specs/proto.md), [surfaces.md](../specs/surfaces.md)) governs wire framing and cross-surface invariants.

Milestone 1 delivers in four gated vertical waves (`Wave 1A -> Wave 1B -> Wave 1C -> Wave 1D`).

### Layer 2 and Layer 3 Reconciliation Amendments

This document explicitly amends six clauses from [workbench.md](./workbench.md) and [proto.md](../specs/proto.md). Wave 1D updates those documents in lockstep.

| Clause | Prior Draft (`workbench.md`) | Amended Milestone 1 Contract (`dogfood.md`) |
| :--- | :--- | :--- |
| Prompt cap | `256 KiB` with direct client CAS writes | `48 KiB` inline cap on `client.sock` (zero direct client disk writes). |
| Mock driver | `BackendDriver` mock echo seam | Deleted. Clients connect to live `srxd` (tests use a loopback HTTP stub). |
| Worker opcodes | `0x0350..=0x0353` | `0x0380..=0x0387` (adds approval resume, checkpoint, revert, and receipt mint; avoids `protocols.md`). |
| Keychain reload | `srx-proxy` reload/restart on key change | In-process `RwLock` cache refreshed via `spawn_blocking` (zero dropped SSE streams). |
| `0x00CE` ring | `256`-event ring at `48 KiB`/frame | Fixed `256`-slot delta `broadcast` + lossless per-subscriber control `mpsc` + `SnapshotReset`. |
| Desktop chrome | Horizontal tabs, swipe, auto-hide in M1 | Deferred to Milestone 2. M1 keeps paste fix, composer, Markdown, `SafetyCapsule`, `Stop`, and Diff drawer. |

`ChatErrorCode` in [workbench.md](./workbench.md) also adds `ContextOverflow` and `WorkerCrashed`.

---

## The Problem

Five root failures keep Sharbh non-functional across 44 workspace crates:

1. **Unconnected chat execution and buffered streaming:** `handle_chat_prompt` in `crates/srxd/src/opencode.rs:930-1058` writes a static placeholder string. The `/btw` branch returns a static stub, and `handle_chat_interrupt` (`1071-1079`) writes only an audit row. In `crates/srx-agent/src/types.rs:711-975` and `crates/srx-agent/src/loop_exec.rs:3284-3310`, HTTP calls buffer full bodies to EOF, drop native OpenAI and Anthropic `tool_calls` and reasoning SSE deltas, and emit one `AssistantDelta` at turn end.
2. **Deadlocked and unresumable Cedar approvals:** `evaluate_tool_policy` in `crates/srx-agent/src/loop_exec.rs:3970-4024` hardcodes `human_approved: false` and turns `PolicyVerdict::RequireApproval` into immediate denial. Compiled `srx-proto` stops at `CMD_MCP_CALL` (`0x0345`); even the proposed `0x0350..=0x0353` set in [workbench.md](./workbench.md) omits a reverse approval-decision opcode (`0x0384`). `crates/srxd/src/rpc_lanes.rs:53-81` routes chat, cancel, approval, revert, and backend-list RPCs into 1-permit `Lane::Serial`. `crates/srxd/src/server.rs:1337-1505` drops `0x00CE` events silently on queue saturation or lag without `SnapshotReset`.
3. **Missing command execution, unconfined subprocesses, and SQLite-only revert:** `ZONE0_FROZEN_TOOLS` (`crates/srx-agent/src/prompt.rs:21-32`) omits `run_command` (`bash`). `OsCommandRunner` (`crates/srx-agent/src/loop_exec.rs:1395-1555`) ignores `_sandbox_tier` and `_egress_tier`, spawns bare `Command::new` with ambient secrets, kills only the direct PID, ignores `CancelToken`, buffers stdout, and times out after `30 s`. `handle_chat_revert` (`crates/srxd/src/opencode.rs:1082-1244`) truncates only SQLite rows and never restores disk files.
4. **Broken cold-start, auth, and multi-repo behavior:** `srx -p` prints a static placeholder (`"Accepted prompt"`) and exits `0` without `--state-dir`. `srx`, `srx-tui`, and `srx-ui` do not auto-start `srxd`. `srx-proxy` contains only `InMemoryBrokerResolver`, with no OS keychain backend and mismatched URI prefixes (`keychain:` at `opencode.rs:48-57` vs. `keychain://` in `broker.rs`). `srx config` lacks an egress opt-out command. `srxd` binds one global `workspace_root`, unlinks sockets without an exclusive lock, and discards `stderr` to `Stdio::null()`.
5. **Volatile turn state and monolith risk:** `StoredNodePayload` drops structured tool calls, tool outputs, and turn status. SQLite `sessions.agent_mode` `CHECK` accepts only `Build`, `Plan`, `General`, and `Explore`, not `Agent` or `Fast`. `CMD_CHAT_SESSION_GET` lacks cursor pagination under the `64 KiB` client cap. Monoliths (`crates/srx-ui/src/gpui_app.rs` `13,495` LOC, `crates/srxd/src/lib.rs` `9,901` LOC, `crates/srx/src/main.rs` `7,064` LOC) risk further growth if Milestone 1 places logic inline.

---

## Goals

* **Strict multi-process spine:** Route `srx -p`, `srx-tui`, and `srx-ui` through zero-LLM, zero-TLS `srxd` (`< 50 MiB` idle RSS) to per-worktree broker `srx-agent`, which connects to local loopback engines, `srx-llm serve`, `srx-proxy`, or filesystem-confined `BYO ACP` CLIs.
* **Three surfaces and three backend families:** Deliver CLI, TUI, and GPUI Desktop across gated waves `1A -> 1B -> 1C -> 1D`. Support local loopback engines (`Ollama`, `llama-server`, `MLX`), direct cloud APIs via `srx-proxy` (`Anthropic`, `OpenAI`, `OpenRouter`), and one certified `BYO ACP` reference CLI (`claude`, with manifests ready to expand).
* **Core OpenCode coding loop:** Ship incremental token and tool output streaming (`K-INV-12` two-state scrubber), native structured tool calls (`read_file`, `write_file`, dual-mode `edit_file`, `grep_search`, `glob_files`, `list_dir`, confined `run_command`/`bash`), hybrid Cedar approval pause and resume (`0x0384` + `KERNEL_V14` `chat_turns`), advisory-locked `srxd` auto-start with per-session `cwd`, disk-level shadow-Git `/undo` via `GhostOdbManager`, and startup crash recovery.
* **Strict secrets and egress boundary:** Keep `srx-proxy` as sole OS keychain owner (`keychain://`, macOS/Windows `srx-sandbox-sys::keychain`), require per-request daemon-signed `DeclassificationReceipt` headers (`0x0387`), keep `AirgapLocal` as default, and forbid `--yolo` bypass flags.
* **Self-hosting acceptance bar:** Run Sharbh on the Sharbh repository root across CLI, TUI, and GPUI Desktop. Search and read Rust code, edit files with Cedar approval, run `cargo test -p srx-proto`, inspect the diff, and revert or keep changes with zero residual drift.

---

## Non-Goals

* MCP external tool server execution (`srx-mcp` live loop integration).
* Automatic background context compaction and summarization loops.
* Multi-agent subagent jobs, `/work`, `/loop`, and `/hyperplan` swarm orchestration.
* Custom user-defined agent personas and plugin marketplace integration.
* Code Mode (`PTC` / `srx-wasm`), live LSP runtime diagnostics, and `apply_patch` (covered by dual-mode `edit_file` in M1).
* HTML artifact sandboxes (`srx-webview`), Mobile (`srx-mobile`), Web (`srx-web`), and TV kiosk changes.
* Vendor edits to `vendor/gpui_platform_apple/` or `anomalyco/rune` crate linkage.
* `BackendDriver` mock echo seam and direct client writes to `0o700` `state_dir/chat-cas`.
* Unix `proxy.sock` transport, `ArcSwap` crate addition, Linux `oo7`/`zbus` backend, `srx-telemetry` `AdeSpanEvent` export, `srx diag top` expansion, Google Gemini `alt=sse`, `/btw` implementation (returns explicit `NotImplemented` error in M1), `GhostOdbManager` warm index, `PlainFolder` disk undo, and symmetric SQLite `/redo` turn re-linking (all deferred past Milestone 1).
* GPUI Desktop horizontal titlebar tabs, pill-collapse math, 2-finger swipe gestures, auto-hide overlay sheets, and 22-theme contact sheets (deferred to Milestone 2).

---

## Open Questions

None. Key architecture decisions are locked in [Locked Decisions](#locked-decisions-2026-12-27): four vertical waves without mock seams, hybrid `0x0384` + `KERNEL_V14` approvals, and a `48 KiB` inline prompt cap with `GhostOdbManager` inside per-worktree `srx-agent`.

---

## Critical User Journeys (CUJs)

### CUJ 1: Cold Start Under `AirgapLocal`

* **Given:** A developer builds Sharbh and launches `srx -p`, `srx` (TUI), or `srx-ui` inside the Sharbh repository root with no `--state-dir` flag and default `AirgapLocal` policy.
* **When:** The surface starts its first request.
* **Then:** The client uses `default_state_dir()`, auto-starts `srxd` under `srxd.lock`, and sends canonical `cwd` and Git repo root. `srxd` runs `CMD_CHAT_BACKEND_LIST` (`0x0099`) within `150 ms` with zero non-loopback packets. If a verified loopback model responds, Sharbh selects it with a `Local` badge. If zero backends exist, all surfaces present three onboarding paths (start local model, configure cloud API key plus egress opt-in, or attach a `BYO ACP` CLI) while typed composer text stays intact. If `srx-ui` lacks `--features gpui-native`, it exits non-zero with an explicit message.

### CUJ 2: Live Multi-Turn Self-Hosting Loop and Dual-Mode Approvals

* **Given:** A session connects to a local, cloud, or `BYO ACP` backend on the Sharbh repository root.
* **When:** The developer asks Sharbh to inspect Rust code, edit a file, and run `cargo test -p srx-proto`.
* **Then:** `srx-agent` streams `K-INV-12`-scrubbed tokens incrementally and executes sequential native `tool_calls`. Read-only tools run with zero approval prompts. Mutating tools (`edit_file`, `write_file`, confined `run_command`) emit `ApprovalRequired` bound to `payload_blake3`. Interactive TTY `srx -p` (after `tcflush` and `500 ms` dwell), `srx-tui`, and `srx-ui` render an `Esc`-immune `SafetyCapsule` (safe default `Deny`) and resume via `0x0384` on approval. Non-TTY piped `srx -p` fails closed immediately with exit code `4` and structured JSON remediation.

### CUJ 3: Disk-Level Shadow-Git Undo

* **Given:** A session edits tracked Rust files and creates an untracked file inside a Git repository.
* **When:** The developer invokes `/undo`, and tests manual post-turn edits.
* **Then:** The first mutating tool triggers a lazy `GhostOdbManager` snapshot inside per-worktree `srx-agent` (refuses `$HOME` and `/`, caps untracked files at `2 MiB`, keeps excluded paths in `excluded_files`, and saves a pre-rollback commit for manual safety). `/undo` passes `-e <path>` exclusions to `git clean -fd` so skipped `> 2 MiB` files stay untouched, restores tracked and small untracked files, and lists exact restored filenames. Manual post-turn edits trigger `expected_tree_oid` drift and abort `/undo` with a conflict message. Outside Git (`PlainFolder`), Sharbh warns and performs SQLite-only rollback.

### CUJ 4: Cloud Keychain Auth (`srx-proxy`) and Filesystem-Confined `BYO ACP`

* **Given:** A developer enables `Anthropic`, `OpenAI`, `OpenRouter`, or reference `BYO ACP` CLI (`claude`).
* **When:** The developer runs `srx auth login`, runs `srx config set egress cloud-proxy` (maps to `EgressTier::InternetRelay`), and submits a prompt.
* **Then:** `srx auth login` pipes the masked key over stdin to `srx-proxy --keychain-set` and stores only `keychain://<service>/<account>` in `srxd`. `srx-proxy` refreshes its in-memory `RwLock` cache via `spawn_blocking` without dropping active `300 s` SSE streams. Before each HTTP request, `srx-agent` calls `0x0387` to obtain a fresh single-use `DeclassificationReceipt` bound to `blake3(body_bytes)`. Confined `BYO ACP` runs with worktree `RW`, narrow per-CLI auth subpath `RW`, `$HOME` read-only/denied, mandatory `session/request_permission -> SafetyCapsule`, and pre/post `GhostOdbManager` snapshots.

### CUJ 5: Crash Recovery, `0x00CE` Lag Resync, and Multi-Surface Handoff

* **Given:** A session runs a turn or pauses at `AwaitingApproval` while CLI, TUI, or Desktop connects.
* **When:** `srx-agent` or `srxd` receives `SIGKILL`, or a slow client lags past the `256`-slot delta broadcast.
* **Then:** On restart, `srxd` reloads `KERNEL_V14` `chat_turns` and `session_nodes`, marks `Running` and `ToolExecuting` turns `WorkerCrashed`, keeps partial text, and keeps valid `AwaitingApproval` rows pending. A second surface calls `CMD_APPROVAL_DECIDE` and respawns `srx-agent` via `0x0381` (`resume_pending_tool`). Lagged `0x00CE` subscribers receive a sticky `SnapshotReset` ahead of deltas and re-read authoritative state via `CMD_CHAT_SESSION_GET`. `EXT_TAG_TRACE_CTX` propagates across local hops, and workers write scrubbed rotating `0o600` logs under `state_dir/logs/`.

---

## Technical Plan (Architecture)

### 1. Multi-Process Topology and Confinement Boundaries

All three Milestone 1 surfaces share one control plane (`srxd`) and one per-worktree broker (`srx-agent`). OS sandboxes on macOS (`sandbox-exec`) and Linux (`Landlock`/`seccomp`) are non-nestable and monotonic, so `srx-agent` runs as an unsandboxed worktree-scoped broker (scrubbed env and `0o600` socket ACLs) that confines every untrusted child under its minimal `JailPlan`.

```mermaid
flowchart LR
  subgraph Surfaces["Thin Clients (Zero LLM, Zero TLS, Zero Keychain)"]
    CLI["srx -p (prompt_run.rs)"]
    TUI["srx-tui (chat_stream.rs)"]
    UI["srx-ui (daemon_chat.rs)"]
  end

  subgraph Control["Resident Control Plane"]
    SRXD["srxd (Under 50 MiB RSS, SQLite, chat-cas, Cedar, Push Bus)"]
  end

  subgraph PerWorktree["Per-Worktree Broker (Max 4, 300 s Idle Reap)"]
    AGENT["srx-agent worker (ConfinedDir, GhostOdbManager, Child Spawner)"]
  end

  subgraph Children["OS-Confined Children and Backends"]
    CMD["run_command (JailPlan, worktree RW, TMPDIR)"]
    ACP["BYO ACP CLI (Filesystem JailPlan + auth RW)"]
    LLM["Local Loopback or srx-llm serve"]
    PROXY["srx-proxy (rustls, Loopback TCP, Sole Keychain Owner)"]
  end

  CLI <-->|"client.sock (RPC + Dedicated 0x00CE)"| SRXD
  TUI <-->|"client.sock (RPC + Dedicated 0x00CE)"| SRXD
  UI <-->|"client.sock (3-Lane + Dedicated 0x00CE)"| SRXD
  SRXD <-->|"worker.sock (0x0380..=0x0387)"| AGENT
  AGENT -->|"spawn_confined_process"| CMD
  AGENT -->|"spawn_confined_process + stdio"| ACP
  AGENT -->|"Loopback HTTP/1.1"| LLM
  AGENT -->|"Loopback HTTP/1.1 + Receipt"| PROXY
```

**Crate dependency walls:**

* `srxd`: keeps existing dependencies (`srx-proto`, `srx-policy`, `srx-kernel`, `srx-store`, `srx-sys`, `srx-mcp`, `srx-pty-sys`, `srx-collab`, `srx-remote`, `srx-sandbox-sys`, `srx-sandbox` with `default-features = false`). Adds zero `srx-vcs`, `gix`, `srx-llm`, `srx-agent`, `srx-telemetry`, or `rustls`.
* `srx-agent`: keeps existing dependencies (`srx-proto`, `srx-policy`, `srx-kernel`, `srx-sys`, `tokio`) and adds `srx-sandbox-sys`, `srx-vcs` (`default-features = false`, zero `gix`), and `tokio` feature `"process"`. Holds zero `srx-sandbox`, `rustls`, or keychain access.
* `srx-proxy` (`crates/srx-sandbox/src/bin/srx_proxy.rs`, `--features proxy`): sole binary that enables `srx-sandbox-sys/keychain` (macOS/Windows) and `rustls`.
* `srx-sys`: remains a zero-`srx-*` OS leaf crate.
* `srx-kit`: hosts unconditional, `no_std`-compatible, `tokio`-free, clock-free `ChatTurnReducer` (`crates/srx-kit/src/chat_stream.rs`).
* `srx-tui` and `srx-ui`: remain `tokio`-free. `srx-ui` uses 3-lane RPC (`SafetyInput`, control, bulk reads) plus 1 push socket (`4` sockets per window).

---

### 2. Wire Protocol, Admission Lanes, and Push Stream

Milestone 1 freezes `CapFlags::CHAT_STREAM_V1 = 1 << 41` after `ROAM_PARITY_V1 = 1 << 38` and the `protocols.md` reservation (`1 << 39..=40`). New optional fields on existing strict DTOs (`ChatSessionCreateReq`, `ChatPromptReq`, `ChatPromptResp`, `ChatRevertResp`, `EventsSubscribeReq`, `ApprovalDecideReq`) require `CHAT_STREAM_V1` negotiation.

#### Client-Plane Opcodes (`SocketPlane::Client`, `<= 48 KiB` Inline Cap)

| Opcode | Name | Direction | Status | Codec | Contract Delta / Purpose |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `0x0050` | `CMD_APPROVAL_LIST` | `Client -> srxd` | Reused | JSON | Merges pending chat approvals (`srx-kernel.db`) and non-chat approvals (`srx-orchestration.db`). |
| `0x0051` | `CMD_APPROVAL_DECIDE` | `Client -> srxd` | Reused | JSON | Moves to `Lane::Safety`. Adds optional `allow_session` and reuses existing `payload_blake3`. |
| `0x0080` | `CMD_CHAT_SESSION_CREATE` | `Client -> srxd` | Reused | JSON | Adds optional `worktree_root: Option<String>` stored in `sessions.repo_id` (canonical path). |
| `0x0082` | `CMD_CHAT_SESSION_GET` | `Client -> srxd` | Reused | JSON | Uses new `ChatSessionGetReq` (`session_id`, `before_turn`, `limit`). Adds pagination and active `chat_turns` projection (`<= 48 KiB`). |
| `0x0087` | `CMD_CHAT_PROMPT` | `Client -> srxd` | Reused | JSON | `48 KiB` inline cap. Commits `Queued` row and returns `turn_id` + `status: "queued"` in `< 5 ms`. `/btw` returns typed `not_implemented`. |
| `0x0089` | `CMD_CHAT_INTERRUPT` | `Client -> srxd` | Reused | JSON | Uses new `ChatInterruptReq` (`session_id`, `turn_id`). Moves to `Lane::Safety`. |
| `0x008A` | `CMD_CHAT_REVERT` | `Client -> srxd` | Reused | JSON | Uses `tree_oid` in `ChatRevertReq.expected_worktree_digest`. Adds `restored_files` and `excluded_files` on `ChatRevertResp`. |
| `0x0094` | `CMD_AUTH_PROVIDER` | `Client -> srxd` | Reused | JSON | Accepts strictly `keychain://<service>/<account>`. Rejects `env:`. Triggers async cache refresh in `srx-proxy`. |
| `0x00C4` | `CMD_WORKTREE_DIFF_SUMMARY` | `Client -> srxd` | Reused | JSON | Serves Desktop Diff drawer summaries over `SocketPlane::Client`. |
| `0x00C5` | `CMD_WORKTREE_DIFF_FILE` | `Client -> srxd` | Reused | JSON | Serves Desktop per-file diff pages (`<= 48 KiB`). |
| `0x00CE` | `CMD_EVENTS_SUBSCRIBE` | `Client -> srxd` | Reused | JSON | Dedicated push socket. Adds optional `session_id` filter on `EventsSubscribeReq`. Emits `SnapshotReset` on lag. |
| `0x0099` | `CMD_CHAT_BACKEND_LIST` | `Client -> srxd` | New | JSON | Probes same-UID loopback `/v1/models` and `/api/tags` (`<= 50 ms`/port, `5 s` cache, zero non-loopback packets) plus `resolve_helper_bin`. |

#### Worker-Plane Opcodes (`SocketPlane::Worker`, `WORKER_ID_CHAT_AGENT`)

| Opcode | Name | Direction | Status | Codec | Contract Delta / Purpose |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `0x0380` | `CMD_CHAT_WORKER_REGISTER` | `srx-agent -> srxd` | New | JSON | Registers worker PID, `worktree_root`, `worker_epoch`, and `CapFlags`. Verified against peer UID/PID. |
| `0x0381` | `CMD_CHAT_WORKER_TURN_START` | `srxd -> srx-agent` | New | JSON | Sends `session_id`, `turn_id`, `worker_epoch`, `worktree_root`, `prompt`, `history_nodes`, `taint_lane`, `agent_mode`, `egress_tier`, `backend_profile`, `proxy_loopback_port`, and optional `resume_pending_tool`. |
| `0x0382` | `CMD_CHAT_WORKER_CANCEL` | `srxd -> srx-agent` | New | JSON | Cancels `turn_id` and terminates active command or `ACP` process group within `250 ms`. |
| `0x0383` | `CMD_CHAT_WORKER_EVENT` | `srx-agent -> srxd` | New | JSON | Carries `worker_epoch` and `ChatStreamEventKind` (`<= 8 KiB` chunk). `srxd` tees `ToolCallOutput` (`<= 4 MiB`) into `state_dir/chat-cas`. |
| `0x0384` | `CMD_CHAT_WORKER_APPROVAL_DECISION` | `srxd -> srx-agent` | New | JSON | Sends `turn_id`, `approval_id`, `tool_call_id`, `allow`, `allow_session`, and `payload_blake3` to resume a paused tool call. |
| `0x0385` | `CMD_CHAT_WORKER_CHECKPOINT` | `srx-agent -> srxd` | New | JSON | Carries `worker_epoch`, `checkpoint_id`, `oid_algo`, `pre_tree_oid`, `post_tree_oid`, `phase`, and `excluded_files`. |
| `0x0386` | `CMD_CHAT_WORKER_REVERT` | `srxd -> srx-agent` | New | JSON | Runs `GhostOdbManager::rollback_to_ghost` inside the worktree broker; returns `restored_files`, `excluded_files`, and `restored_tree_oid`. |
| `0x0387` | `CMD_CHAT_WORKER_MINT_RECEIPT` | `srx-agent -> srxd` | New | JSON | Requests one single-use `DeclassificationReceipt` bound to `source_digest = blake3(body_bytes)`, `destination_scope`, `session_id`, and `turn_id`. |

#### Normative Wire DTOs and Worker IDs

* **Deterministic worker IDs (`crates/srx-proto/src/llm.rs`):** `WORKER_ID_CHAT_AGENT_BYTES` (`...0009`) and `WORKER_ID_PROXY_BYTES` (`...000A`).
* **`ChatPromptResp` queued defaults (`0x0087`):** `turn_id: Some(uuid_v7_str)`, `status: Some("queued")`, `assistant_text: ""`, `turn_index: Some(n)`, `tainted: session.tainted`.
* **`ChatSessionDetailResp` pagination (`0x0082`):** adds `has_more: bool`, `next_before_turn: Option<u32>`, and `active_turn: Option<ChatTurnSummaryDto>`. Nodes above `48 KiB` return a `4 KiB` preview plus `cas_digest_hex`.
* **`ChatStreamEventKind` (`0x0383` and `0x00CE`):** `TurnStarted`, `TextDelta`, `ReasoningDelta`, `ToolCallStart`, `ToolCallOutput`, `ToolCallDone`, `ApprovalRequired { approval_id, turn_id, tool_call_id, tool_name, summary, payload_blake3, action_risk }`, `ApprovalResolved { approval_id, turn_id, allow }`, `TurnCompleted`, `TurnFailed { code: ChatErrorCode, detail }`, `TurnCancelled`, and `SnapshotReset { reason, current_seq }`.
* **`BackendCandidateDto` (`0x0099`):** `{ id, label, trust_tier: "local" | "cloud" | "byo_acp", provider, model_id, endpoint_kind, available, reason }`.
* **`DeclassificationReceipt` (`0x0387`):** reuses existing `srx_proto::DeclassificationReceipt` unchanged with canonical `destination_scope = "proxy:{provider}:{target_host}:{credential_slot}:{turn_id}"` and `source_digest = blake3(http_body_bytes)`.
* **`TOOL_OUTPUT_CAS_SPILL_BYTES`:** hoisted to `crates/srx-proto/src/daemon_rpc.rs` (`4_096` bytes); imported in `srx-agent`, `srxd`, and `srx-ui`.
* **CLI machine schemas:**
  * Non-TTY exit `4` stderr JSON: `{ "error": "approval_required", "approval_id": "<id>", "tool": "<name>", "payload_blake3": "<hex>", "remediation": "Re-run interactively, use --mode plan, or decide with srx approval decide <id> --allow|--deny" }`.
  * `--output-format stream-json`: one NDJSON `DaemonEventFrame` per line.
  * `srx-proxy --keychain-set` stdin: `{ "service": "<svc>", "account": "<acct>", "secret": "<value>" }` (`<= 16 KiB`); exits `0` on success, `10` on `KeychainLocked`, `11` on `KeyMissing`, `2` on invalid input.

#### Admission Lanes, Socket Quotas, and Reliable `0x00CE` Push

* **`Lane::Safety` (4 permits):** `CMD_APPROVAL_DECIDE`, `CMD_APPROVAL_LIST`, `CMD_CHAT_INTERRUPT`.
* **`Lane::Chat` (8 permits):** non-blocking `CMD_CHAT_PROMPT`, `CMD_CHAT_BACKEND_LIST`, `CMD_CHAT_SESSION_GET`, `CMD_CHAT_SESSION_LIST`.
* **Per-plane connection quotas:** raise `MAX_CONCURRENT_CONNS` from `64` to `72` (`48 Client` = 12 Desktop windows at 4 sockets each, `16 Worker`, `8 Admin`).
* **Single authoritative `0x00CE` recovery path:** separate one small lossless per-subscriber control `mpsc` (`ApprovalRequired`, `ApprovalResolved`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`) from one fixed `256`-slot `Arc<[u8]>` lossy delta `broadcast`. Track a sticky `pending_snapshot_reset: AtomicBool` sent ahead of deltas on lag or saturation. Clients resync solely via `CMD_CHAT_SESSION_GET`. Never advance `last_seq` on send failure.

---

### 3. Turn State Machine, `srx-kernel.db` `KERNEL_V14`, and Crash Recovery

```mermaid
flowchart LR
  S0["Start"] -->|"0x0087 CMD_CHAT_PROMPT"| Q["Queued"]
  Q -->|"0x0381 TurnStart"| R["Running"]
  Q -->|"0x0089 Interrupt"| C["Cancelled"]
  R -->|"0x0383 ApprovalRequired"| AA["AwaitingApproval"]
  AA -->|"0x0384 Allow + payload_blake3"| TE["ToolExecuting"]
  AA -->|"0x0384 Deny"| R
  AA -->|"0x0089 Interrupt wins"| C
  R -->|"Auto-permitted tool"| TE
  TE -->|"ToolCallDone"| R
  R -->|"0x0383 TurnCompleted"| OK["Completed"]
  R -->|"0x0089 Interrupt"| C
  TE -->|"0x0382 Kill process group"| C
  TE -->|"WorkerCrashed or tool error"| F["Failed"]
  R -->|"ChatErrorCode or WorkerCrashed"| F
  AA -->|"TTL expiry (900 s)"| F
```

* **Single-DB transactional owner (`srx-kernel.db`):** Chat turn lifecycle and pending chat approvals live solely in `chat_turns` (`srx-kernel.db`), eliminating cross-DB split-brain with `srx-orchestration.db`. `CMD_APPROVAL_LIST` merges both stores in memory; `CMD_APPROVAL_DECIDE` routes chat approval IDs to `chat_turns` and non-chat IDs to `OrchestrationStore`.
* **Sequential tool batch and atomic race handling:** Enforce one active turn per `session_id` via partial `UNIQUE` index on `chat_turns(session_id) WHERE state IN ('Queued','Running','AwaitingApproval','ToolExecuting')` (concurrent prompts return `TurnAlreadyActive`). Serialize `Interrupt` vs. `ApprovalDecide` inside one `srx-kernel.db` transaction; the first commit succeeds and the second receives `turn_state_conflict`. Milestone 1 executes model `tool_calls` strictly sequentially using `(pending_tool_batch_json, pending_tool_index)`.
* **Hybrid approval durability and `payload_blake3`:** On `PolicyVerdict::RequireApproval`, `srx-agent` computes `payload_blake3` over canonical `JCS` args plus pre-image digest (single file: BLAKE3; new file `write_file`: `absent`; `run_command`: `cwd` + `tree_oid`). Approval TTL equals `DEFAULT_APPROVAL_TTL_NS` (`900 s`). Live workers resume on `0x0384`. Under pool pressure (`max 4` worktree workers), `srxd` may LRU-evict the oldest `AwaitingApproval` worker (`worker_epoch` cleared, state preserved in `chat_turns`); `CMD_APPROVAL_DECIDE` respawns a worker with `0x0381` (`resume_pending_tool`), validates `payload_blake3` and pre-image drift (emitting `ToolPreimageDrift` on mismatch), and executes or denies without re-invoking the LLM.
* **`KERNEL_V14` additive DDL (`crates/srx-store/src/ddl.rs` + `kernel_db.rs`):** Add `STRICT` table `chat_turns` with `turn_id BLOB(16) PK`, `session_id BLOB(16) FK`, `turn_index INTEGER`, `UNIQUE (session_id, turn_index)`, `worker_epoch INTEGER`, `state CHECK (...)`, `error_code TEXT NULL`, `backend_kind TEXT`, `model_id TEXT`, `pre_ghost_id BLOB(16) NULL`, `post_ghost_id BLOB(16) NULL`, `oid_algo INTEGER NOT NULL DEFAULT 1 CHECK (oid_algo IN (1, 2))`, `pre_tree_oid BLOB(32) NULL`, `post_tree_oid BLOB(32) NULL`, `excluded_files_json TEXT NOT NULL DEFAULT '[]'`, `pending_approval_id BLOB(16) NULL`, `pending_tool_batch_json TEXT NULL`, `pending_tool_index INTEGER NULL`, `created_ns`, `updated_ns`, plus canonical SHA-1 zero-padding `CHECK` on `pre_tree_oid` and `post_tree_oid`. Keep `sessions.agent_mode` `CHECK` unchanged; map Desktop aliases (`Agent -> Build`, `Plan -> Plan`, `Fast -> General`) in `srx-proto`.
* **`StoredNodePayload` v2:** Add optional `turn_id`, `tool_calls`, `tool_results`, and `cas_digest` fields; project optional tool fields onto `ChatNodeRecord` while reading v1 rows transparently.
* **Startup crash recovery (`srxd` boot):** Mark `Running` and `ToolExecuting` rows `WorkerCrashed` (keep partial text). Keep valid `AwaitingApproval` rows pending. Reconcile open `tool_exec_journal` rows via `reconcile_open`. On first worktree worker spawn, run `GhostOdbManager::recover_on_startup()`.

---

### 4. `srx-agent` Worker, Incremental Streaming, and Core Tools

Place new logic in sibling modules under `crates/srx-agent/src/` and keep `loop_exec.rs` free of new bulk code.

* **`worker_loop.rs`:** Extends existing `AgentIpcClient` (`crates/srx-agent/src/ipc.rs`) handshake for `srx-agent worker --worker-sock <path> --worktree <path>`. Handles `0x0380..=0x0386`, calls `0x0387` before each cloud request, enforces `worker_epoch` fencing (daemon kills prior worker process group before spawning `epoch + 1`), and exits after a flat `300 s` idle TTL.
* **`proxy_transport.rs`:** Async incremental HTTP/1.1 + SSE parser (`60 s` idle-read, `300 s` max duration) for OpenAI-compatible SSE (`Ollama`, `llama-server`, `MLX`, `OpenAI`, `OpenRouter`: `delta.content`, `delta.reasoning_content`, `delta.tool_calls`) and Anthropic SSE (`text_delta`, `thinking_delta`, `content_block_start`, `input_json_delta`), plus ```` ```srx-tool ```` fallback strictly for local models without native tool calling. Calls loopback engines directly (or `srx-llm serve` when spawned by `srxd`). Enforces loopback-only target URLs inside `proxy_transport.rs`.
* **Two-state `K-INV-12` scrubber (`crates/srx-policy/src/stream_scrub.rs`):** Hoist existing `crates/srx-sandbox/src/scrub.rs` (`StreamingSecretScrubber`) into `srx-policy` and re-export it in `srx-sandbox`. Keep `decode_variants` scoped to `srx-proxy` egress scanning. In streaming token mode, use a small prefix window (`32..=64 B`) plus an `O(1)` `Redacting` latch that emits `[REDACTED]` once and discards bytes until terminator or safety cap (never flushing raw secret tails on PEM or JWT overflow).
* **In-process file tools and core schema:** Guard every in-process file tool (`read_file` default `200`-line window, `write_file`, dual-accept `edit_file` reusing `crates/srx-agent/src/edit.rs` with `old_text`/`new_text` plus range anchors and `+-5`-line fresh anchors on mismatch, `grep_search`, `glob_files`, `list_dir`) with `srx_sys::ConfinedDir`. Add `run_command` (`bash`) to `ZONE0_FROZEN_TOOLS`. Hide stubbed `todo_read` and `ask_question`.
* **Confined `OsCommandRunner`:** Run every command via `srx_sandbox_sys::spawn_confined_process` + `scrub_child_env` with worktree `RW`, ephemeral `0o700` per-worktree `TMPDIR` (reaped on exit), minimal curated env (`PATH`, `TMPDIR`, `CARGO_HOME`, `RUSTUP_HOME`), `CARGO_NET_OFFLINE=true` under `AirgapLocal`, `120 s` default timeout (`600 s` max), streaming `<= 8 KiB` scrubbed stdout/stderr chunks to `0x0383` (`srxd` tees `<= 4 MiB` to `chat-cas` and sends `<= 4 KiB` inline preview to `0x00CE`), and `terminate_process_group` on timeout or `CancelToken` (`<= 250 ms`).
* **Real Cedar engine:** Replace the dummy verifying key in `loop_exec.rs:1814` and `main.rs:163` with session policy context from `0x0381`. Raise default `max_output_tokens` to `4096` (`8192` when supported).

---

### 5. Disk Shadow-Git Snapshots (`GhostOdbManager` in `srx-agent`)

* **Scope and location:** Store `ghost-odb` strictly under `state_dir/ghost-odb/<repo_id>` (excluded from child `RW` mounts), never `$XDG_DATA_HOME`. Feature-gate `gix` in `crates/srx-vcs/Cargo.toml` (`default = ["gix-read"]`) and move `probe_repo_algo`/`probe_ref_backend` out of `gix_reader.rs` so `srx-agent` depends on `srx-vcs` with `default-features = false`.
* **Safety guards:** Refuse `$HOME`, `/`, and drive roots. On `PlainFolder`, emit a warning and execute SQLite-only rollback. Honor `.gitignore` and skip untracked files `> 2 MiB`, recording them in `excluded_files`.
* **Lazy capture and safe `/undo`:** Skip snapshots on read-only turns. On the first mutating tool call (`write_file`, `edit_file`, `run_command`, or `BYO ACP`), capture a cold `.gitignore`-filtered `GhostCommit`. On `/undo` (`0x0386`): verify live `tree_oid == expected_tree_oid` (fail closed on drift), capture a pre-rollback commit for manual safety, compute `restored_files` via `diff-tree`, pass `-e <path>` for every `excluded_files` entry into `git clean -fd`, persist metadata via `0x0385`, and return `restored_files` and `excluded_files`.

---

### 6. Cloud Keychain (`srx-proxy`) and Filesystem-Confined `BYO ACP`

* **OS keychain (`srx-sandbox-sys::keychain`):** Add feature-gated `crates/srx-sandbox-sys/src/keychain.rs` under crate-level `#![deny(unsafe_code)]` with scoped `#[allow(unsafe_code)]` and `// SAFETY:` comments for macOS raw `Security`/`CoreFoundation` framework FFI and Windows `DPAPI`/`CredReadW` (`zeroize::Zeroizing<String>`).
* **In-process key cache (`srx-proxy`):** Add `--keychain-set` and `--keychain-delete` over private stdin. Use `std::sync::RwLock<BTreeMap<String, Zeroizing<String>>>` (never held across `.await`) refreshed in `tokio::task::spawn_blocking` (`5 s` timeout -> `KeychainLocked`) on cache miss or `0x0094` reload hint. Stay on receipt-authenticated loopback TCP. Reset flat `300 s` idle timer on each `0x0387` receipt mint and skip reaping while `active_cloud_turns > 0`.
* **Provider header table:**

| Provider | Allowed Host | Auth Header | Required Extra Header or Policy |
| :--- | :--- | :--- | :--- |
| `Anthropic` | `api.anthropic.com` | `x-api-key` | `anthropic-version: 2023-06-01` |
| `OpenAI` | `api.openai.com` | `Authorization: Bearer` | JSON SSE streaming |
| `OpenRouter` | `openrouter.ai` | `Authorization: Bearer` | `provider.data_collection = "deny"` |

* **Egress opt-in and URI:** Store `egress_tier` under `[network]` in `~/.config/srx/config.toml` (`airgap-local` -> `EgressTier::AirgapLocal`, `cloud-proxy` -> `EgressTier::InternetRelay`). Standardize `0x0094` strictly on `keychain://<service>/<account>`; auto-normalize legacy `keychain:` in CLI with a deprecation warning.
* **Filesystem-confined `BYO ACP` (`crates/srx-agent/src/acp_client.rs`):** Milestone 1 enforces OS filesystem confinement (worktree `RW`, narrow per-CLI auth subpath `RW`, all other `$HOME` read-only/denied), `scrub_child_env`, max `2` concurrent children per session, `terminate_process_group`, mandatory `session/request_permission -> SafetyCapsule`, and pre/post `GhostOdbManager` snapshots. OS-level outbound hostname filtering is not enforceable by Seatbelt/Landlock and is deferred past Milestone 1 (residual risk recorded in STRIDE).

| CLI | Binary | Narrow Auth Subpath `RW` | Gate 1C Target |
| :--- | :--- | :--- | :--- |
| Claude Code | `claude` | `~/.claude`, `~/.claude.json` | Reference CLI |
| Codex CLI | `codex` | `~/.codex` | Post-M1 |
| Gemini CLI | `gemini` | `~/.gemini` | Post-M1 |
| OpenCode | `opencode` | `~/.config/opencode`, `~/.local/share/opencode` | Post-M1 |

---

### 7. Shared Boot Helper, Client Adapters, and Traceability

* **Zero-dep OS boot primitives (`crates/srx-sys/src/daemon_boot.rs`):** Export advisory-lock (`srxd.lock`), stale-socket reap on `ECONNREFUSED`, `AlreadyRunning` retry/backoff helper, Windows Named Pipe parity stub, and bounded `0o600` rotating log writer accepting `probe_ready: impl Fn(&Path) -> bool` and an optional scrubber callback. Callers pass `CMD_PING` + `CHAT_STREAM_V1` probes and `LinearSecretMatcher`.
* **Shared pure reducer (`crates/srx-kit/src/chat_stream.rs`):** Unconditional `no_std`-compatible `ChatTurnReducer` consumed identically by CLI, TUI, and Desktop.
* **Surface thin adapters:**
  * **CLI (`crates/srx/src/prompt_run.rs`):** Merge `srx -p` and `srx chat`. Remove static `"Accepted prompt"` output. Stream over dedicated `0x00CE`. TTY renders `SafetyCapsule` after `tcflush(TCIFLUSH)` + `500 ms` dwell; non-TTY fails closed with exit code `4`. Add interactive masked `srx auth login`, real `srx config show`, `srx config set egress <airgap-local|cloud-proxy>`, live `srx models`, and minimal `srx daemon status` (PID, RSS, active workers). Group `srx --help` Quick Start around 8 core commands (`srx`, `srx -p`, `srx auth`, `srx models`, `srx sessions`, `srx approval`, `srx doctor`, `srx-ui`).
  * **TUI (`crates/srx-tui/src/chat_stream.rs`):** Library booted by `srx`. Runs `0x00CE` and prompt calls on a background std thread feeding `ChatTurnReducer`. Adds 3-path onboarding panel, `Ctrl+C` (cancel; double press to quit), macOS-safe `Ctrl+K a` and `/approve` alongside `Alt+A`, `48 KiB` inline composer cap, plain-English `ChatErrorCode` banners, and `/undo` restored-file list.
  * **Desktop (`crates/srx-ui/src/daemon_chat.rs`):** Connects directly to live `srxd` (zero mock seam). Implements [workbench.md](./workbench.md) core chat deltas (remove `self.ag`/`self.zed_agent`, fix `<`/`>` paste, `RopeBuffer` composer, `pulldown-cmark` timeline, `SafetyCapsule`, `Stop`, Diff drawer using `0x008A`/`0x00C4`/`0x00C5`). Exits non-zero with an explicit message if launched interactively without `--features gpui-native`.
* **Trace preservation:** Preserve `EXT_TAG_TRACE_CTX` inside `extract_req_id` and `encode_opt_req_id` (`crates/srxd/src/server.rs:3025-3043`) across all local hops; scrub before external egress.

---

## Alternatives Considered

### Alternative A: In-Process Single-Binary `srx` Loop
* **Pros:** Skips worker-socket IPC framing for a CLI-only prototype.
* **Cons:** Breaks multi-process isolation, duplicates paths across CLI, TUI, and Desktop, prevents shared approvals, and forces a later rewrite.
* **Reason for Rejection:** Violates Sharbh's multi-process boundary and prevents one shared execution spine across all three surfaces.

### Alternative B: Single-Phase Parallel Build of Three Surfaces and Three Backends
* **Pros:** Targets full scope without intermediate gates.
* **Cons:** Repeats the 44-crate horizontal spread with zero runnable checkpoint and creates high merge-conflict risk across `srxd`, `srx-agent`, `srx-tui`, and `srx-ui`.
* **Reason for Rejection:** Four vertical gated waves (`1A -> 1B -> 1C -> 1D`) deliver a live coding loop at Gate 1B.

### Alternative C: `BackendDriver` Mock Echo Seam
* **Pros:** Lets GPUI tests compile before backend workers finish.
* **Cons:** Repeats the `self.ag` mock-card failure mode where UI compiles while live chat stays broken.
* **Reason for Rejection:** Clients connect directly to live `srxd`; automated tests use a loopback HTTP stub.

### Alternative D: Direct Client Writes to `state_dir/chat-cas`
* **Pros:** Supports `256 KiB` prompts without a CAS-upload RPC.
* **Cons:** Breaks `0o700` single-owner integrity and fails for remote SSH `srx-tui` clients.
* **Reason for Rejection:** Milestone 1 enforces a `48 KiB` inline prompt cap. A chunked client CAS-upload RPC waits until remote clients require prompts above `48 KiB`.

### Alternative E: Host `GhostOdbManager` Inside `srxd`
* **Pros:** Avoids worker opcodes `0x0385` and `0x0386`.
* **Cons:** Adds `srx-vcs` into `srxd`, risks pushing `srxd` above `50 MiB` idle RSS, and runs Git outside a per-worktree broker.
* **Reason for Rejection:** `GhostOdbManager` stays inside per-worktree `srx-agent`; `srxd` stores only metadata via `0x0385`.

### Alternative F: SQLite-Only and RAM-Only Revert
* **Pros:** Avoids `GhostOdbManager` integration.
* **Cons:** Truncates chat history while leaving edited Rust files on disk and loses undo frames on restart.
* **Reason for Rejection:** Fails the disk-level `/undo` self-hosting bar.

### Alternative G: Whole-Turn Buffering for `K-INV-12`
* **Pros:** Reuses one `redact()` call after EOF.
* **Cons:** Makes `ttft_ms` equal total turn duration (`10–30 s`).
* **Reason for Rejection:** Replaced with hoisted two-state `StreamingSecretScrubber` (`32..=64 B` prefix window + `O(1)` `Redacting` latch).

### Alternative H: Restart `srx-proxy` on Keychain Update or Add `ArcSwap`
* **Pros:** Reuses boot-only `InMemoryBrokerResolver` (or lock-free `ArcSwap` crate).
* **Cons:** Restart aborts active `300 s` SSE streams. `ArcSwap` adds an external crate and `deny.toml` audit for 1–4 keys read a few times per minute.
* **Reason for Rejection:** `std::sync::RwLock<BTreeMap<String, Zeroizing<String>>>` plus `spawn_blocking` refresh prevents dropped streams with zero new crates.

### Alternative I: Add `CONNECT` Forward Tunnel to `srx-proxy` for `BYO ACP`
* **Pros:** Adds hostname filtering for opt-in `BYO ACP` CLIs.
* **Cons:** Expands `proxy_server.rs` (`2,167` LOC) attack surface (SSRF, port abuse, smuggling) while external CLIs handle `HTTPS_PROXY` inconsistently across OAuth flows.
* **Reason for Rejection:** Milestone 1 scopes `BYO ACP` honestly to OS filesystem confinement and records residual outbound-network risk in STRIDE.

### Alternative J: Ship GPUI Tabs, Swipe Gestures, and Auto-Hide in Milestone 1
* **Pros:** Completes all Desktop polish items in one pass.
* **Cons:** Delays live self-hosting behind tab math, swipe latching, hover timers, and 22-theme sheets.
* **Reason for Rejection:** Deferred to Milestone 2. M1 Desktop ships paste fix, composer, Markdown, `SafetyCapsule`, `Stop`, and Diff drawer.

---

## Non-Functional Requirements

### Multi-Process Memory and Lifecycle Budgets

| Process | Startup Mode | Idle Budget | Active Budget | Idle Reap TTL |
| :--- | :--- | :--- | :--- | :--- |
| `srxd` | Auto-start (`srxd.lock`) | `< 50 MiB` RSS | `< 80 MiB` RSS | Resident |
| `srx-agent worker` | Lazy per worktree (max `4`) | `0 B` at boot | `<= 64 MiB` PSS (measure with `srx-vcs`) | `300 s` (LRU-evictable when `AwaitingApproval`) |
| `srx-proxy` | Lazy on cloud opt-in | `0 B` at boot | `<= 24 MiB` PSS | `300 s` (pinned while `active_cloud_turns > 0`) |
| `srx-llm serve` | Lazy on local turn | `0 B` at boot | Model-dependent | `300 s` |
| `srx-tui` | User launch via `srx` | `< 30 MiB` RSS | `< 50 MiB` RSS | User exit |
| `srx-ui` | User launch (`gpui-native`) | `<= 180 MiB` PSS | `<= 320 MiB` PSS | User exit |

### Latency, Caps, Security, and Compatibility

* **Latency:** `0x0087` returns `status: "queued"` in `< 5 ms`. `0x0099` finishes in `<= 150 ms`. Safe token prefixes flush immediately. `0x0089` terminates command or `ACP` process groups in `<= 250 ms`. GPUI Frame 0 stays `< 100 ms` with `Dormant0Hz` at rest.
* **Caps:** `client.sock` inline prompt cap `48 KiB`. `srx-agent` `0x0383` chunk cap `<= 8 KiB`; `srxd` `chat-cas` tee cap `<= 4 MiB`; `0x00CE` inline preview `<= 4 KiB`. `MAX_CONCURRENT_CONNS = 72` (`48 Client`, `16 Worker`, `8 Admin`). Batch SQLite and CAS `fsync` at turn and tool boundaries.
* **Security:** Default to `AirgapLocal`. Enforce `INV-SURF-02`, `VER-SURF-27` (`Esc`-immune, `payload_blake3`, `500 ms` dwell), `K-INV-12` two-state redaction, `ConfinedDir`, `spawn_confined_process`, `scrub_child_env`, `terminate_process_group`, `keychain://` sole ownership in `srx-proxy`, and per-request `0x0387` `DeclassificationReceipt`.
* **Compatibility:** Gate additive optional fields on `CapFlags::CHAT_STREAM_V1 = 1 << 41`. Preserve `workbench-layout.v2.json`, SQLite `sessions.agent_mode` `CHECK`, `srx-mobile` C-ABI, and `srx-web` zero-storage rules.

---

## Risks, STRIDE, and FMEA

| Risk or Threat | STRIDE / Class | Failure Mode | Mitigation |
| :--- | :--- | :--- | :--- |
| Blocking RPC starves approvals | Availability / Deadlock | `0x0087` blocks `0x0051` on `Lane::Serial`. | Move safety and chat RPCs to `Lane::Safety` and `Lane::Chat`; return `queued` immediately. |
| Dropped `0x00CE` control event | Availability / Integrity | Delta burst evicts `ApprovalRequired` or `TurnCompleted`. | Separate lossless control `mpsc` from `256`-slot delta `broadcast`; send sticky `SnapshotReset`. |
| `Interrupt` races with `Allow` | Tampering / Race | Cancel lands after edit approval commits. | Serialize `(session_id, turn_id)` inside one `srx-kernel.db` transaction; loser gets `turn_state_conflict`. |
| `srx-agent` or `ACP` crash | Availability / Leak | Orphaned `rustc` or `ACP` child holds locks. | Terminate process group; mark `Running`/`ToolExecuting` `WorkerCrashed`; keep `AwaitingApproval` pending. |
| Unconfined `bash` execution | Elevation of Privilege | `OsCommandRunner` leaks secrets or writes outside repo. | Run inside `JailPlan`, `scrub_child_env`, ephemeral `0o700` `TMPDIR`, and `CARGO_NET_OFFLINE=true`. |
| Residual `BYO ACP` egress risk | Information Disclosure | External `BYO ACP` CLI lacks OS hostname filtering. | Apply OS filesystem confinement + `scrub_child_env` + `SafetyCapsule`; document residual risk explicitly. |
| Long secret across SSE chunks | Information Disclosure | Fixed `256 B` window leaks PEM or JWT tail. | Use hoisted two-state `StreamingSecretScrubber` with `O(1)` `Redacting` latch. |
| `git clean -fd` deletes `> 2 MiB` file | Availability / Data Loss | Skipped untracked file is deleted on `/undo`. | Pass `-e <path>` exclusions for every `excluded_files` entry into `git clean -fd`. |
| Concurrent `srxd` auto-start race | Availability / Corruption | Two clients unlink a live socket or exit on lock. | Hold `state_dir/srxd.lock` before socket bind; losing clients poll `CMD_PING` with backoff. |
| Plain-text `<`/`>` paste loss | Tampering / UX | HTML stripping deletes Rust generics (`Vec<T>`). | Split `DropPasteGuard` into plain-text and HTML paths per [workbench.md](./workbench.md). |

---

## Detailed Implementation Plan

All changes execute in four vertical waves (`1A -> 1B -> 1C -> 1D`). Monolith files receive dispatcher calls only; new logic lives in sibling modules.

### Target Files to Create or Modify

#### Wave 1A — Protocol Freeze and Core Execution Spine

1. **Modify** `crates/srx-proto/src/version.rs`: Add `CapFlags::CHAT_STREAM_V1 = 1 << 41` after `ROAM_PARITY_V1` (`protocols.md` reserves `39..=40`). Mirror `0x0099` and `0x0380..=0x0387` in `rpc_kind`.
2. **Modify** `crates/srx-proto/src/llm.rs`: Add `WORKER_ID_CHAT_AGENT_BYTES` and `WORKER_ID_PROXY_BYTES`.
3. **Modify** `crates/srx-proto/src/daemon_rpc.rs`: Add `0x0099`, `0x0380..=0x0387`, `TOOL_OUTPUT_CAS_SPILL_BYTES = 4_096`, `ChatErrorCode` (`ContextOverflow`, `WorkerCrashed`), `ChatStreamEventKind`, `SnapshotReset`, `BackendCandidateDto`, `ChatSessionGetReq`, `ChatInterruptReq`, and `CHAT_STREAM_V1`-gated optional fields on `ChatSessionCreateReq`, `ChatPromptReq`, `ChatPromptResp`, `ChatSessionDetailResp`, `ChatRevertResp`, `EventsSubscribeReq`, and `ApprovalDecideReq`.
4. **Create** `crates/srx-policy/src/stream_scrub.rs`; **Modify** `crates/srx-policy/src/lib.rs`, `crates/srx-sandbox/src/scrub.rs`, and `crates/srx-sandbox/src/lib.rs`: Move `StreamingSecretScrubber` into `srx-policy` and re-export in `srx-sandbox`. Upgrade streaming redaction to a two-state automaton (prefix window + `O(1)` `Redacting` latch); keep `decode_variants` for `srx-proxy` egress only.
5. **Modify** `crates/srx-store/src/ddl.rs`, `crates/srx-store/src/kernel_db.rs`, and `crates/srx-store/src/lib.rs`: Add `KERNEL_V14` `VACUUM INTO` migration for `STRICT` `chat_turns` (with `oid_algo`, SHA-1 zero-padding `CHECK`, partial `UNIQUE` active-turn index, `pending_tool_batch_json`, `pending_tool_index`, `excluded_files_json`). Implement single-DB approval compare-and-swap transitions and startup crash recovery.
6. **Create** `crates/srx-kit/src/chat_stream.rs`; **Modify** `crates/srx-kit/src/lib.rs`: Add unconditional `no_std`-compatible `ChatTurnReducer` and plain-English `ChatErrorCode` mapping.
7. **Modify** `Cargo.toml` (add `srx-vcs` to `[workspace.dependencies]`), `crates/srx-vcs/Cargo.toml` (feature-gate `gix` under `default = ["gix-read"]`), `crates/srx-vcs/src/gix_reader.rs`, and `crates/srx-vcs/src/ghost.rs`: Move `probe_repo_algo`/`probe_ref_backend` out of `gix_reader.rs` so `srx-agent` builds `srx-vcs` with `default-features = false` (zero `gix`).
8. **Modify** `crates/srx-agent/Cargo.toml`: Add `srx-sandbox-sys`, `srx-vcs` (`default-features = false`), and `tokio` feature `"process"`.
9. **Create** `crates/srx-agent/src/worker_loop.rs` and `crates/srx-agent/src/proxy_transport.rs`; **Modify** `crates/srx-agent/src/lib.rs`, `crates/srx-agent/src/main.rs`, `crates/srx-agent/src/prompt.rs`, `crates/srx-agent/src/types.rs`, and `crates/srx-agent/src/loop_exec.rs`:
   * Register `srx-agent worker` extending `AgentIpcClient` (`ipc.rs`) with `0x0380..=0x0387`, `worker_epoch` fencing, and flat `300 s` idle TTL.
   * Implement incremental SSE parser (OpenAI-compatible and Anthropic) plus native `tool_calls` accumulation and loopback-only URL check.
   * Replace duplicate `TOOL_OUTPUT_CAS_SPILL_BYTES` in `loop_exec.rs:57` with `srx_proto` import.
   * Replace dummy verifying key at `loop_exec.rs:1814` and `main.rs:163` with session policy context.
   * Add `run_command` (`bash`) to `ZONE0_FROZEN_TOOLS`, extend `edit.rs` dual-accept `edit_file`, hide stubbed `todo_read`/`ask_question`, guard file tools with `srx_sys::ConfinedDir`, confine `OsCommandRunner` (`spawn_confined_process`, `scrub_child_env`, `0o700` `TMPDIR`, `CARGO_NET_OFFLINE=true`, `120 s`/`600 s` timeout, `terminate_process_group`), add sequential `ApprovalGate` (`0x0384`), and raise `max_output_tokens` to `4096..=8192`.
10. **Create** `crates/srxd/src/chat/mod.rs`, `crates/srxd/src/chat/dispatch.rs`, `crates/srxd/src/chat/events.rs`, `crates/srxd/src/chat/backends.rs`, and `crates/srxd/src/chat/revert.rs`; **Modify** `crates/srxd/src/rpc_lanes.rs`, `crates/srxd/src/server.rs`, `crates/srxd/src/sup.rs`, `crates/srxd/src/opencode.rs`, `crates/srxd/src/orchestration.rs`, and `crates/srxd/src/lib.rs`:
    * Add `Lane::Safety` (4 permits) and `Lane::Chat` (8 permits). Raise `MAX_CONCURRENT_CONNS` to `72` (`48/16/8`).
    * Acquire `state_dir/srxd.lock` before socket unlink/bind. Supervise `WORKER_ID_CHAT_AGENT` (max `4`, LRU-evict oldest `AwaitingApproval` under pressure).
    * Implement non-blocking `0x0087` (`status: "queued"`), `/btw` `not_implemented`, `0x0099` loopback metadata probe (`<= 50 ms`, `5 s` cache), `0x0383` daemon-side `chat-cas` stream tee (`<= 4 MiB`), `0x0387` receipt mint, lossless control `mpsc` + `256`-slot delta `broadcast` + sticky `SnapshotReset`, paginated `0x0082`, startup recovery, and `EXT_TAG_TRACE_CTX` preservation in `extract_req_id`/`encode_opt_req_id` (`server.rs:3025-3043`).

#### Wave 1B — Local Loopback, Disk Shadow-Git Undo, and CLI/TUI Gate

11. **Modify** `crates/srx-vcs/src/ghost.rs`: Add `$HOME`, `/`, and drive-root refusal, `.gitignore` respect, `2 MiB` untracked cap, `excluded_files`, `-e <path>` exclusions in `git clean -fd`, `diff-tree` `restored_files`, `state_dir/ghost-odb/` path helper, and pre-rollback safety commit.
12. **Create** `crates/srx-sys/src/daemon_boot.rs`; **Modify** `crates/srx-sys/src/lib.rs`: Add zero-dep advisory lock (`srxd.lock`), stale-socket reap, `AlreadyRunning` backoff helper, Windows Named Pipe stub, and bounded `0o600` rotating log writer with `probe_ready` and optional scrubber callbacks.
13. **Create** `crates/srx/src/prompt_run.rs`; **Modify** `crates/srx/src/client.rs`, `crates/srx/src/opencode_cli.rs`, and `crates/srx/src/main.rs`: Default `srx`, `srx -p`, and `srx chat` to `default_state_dir()` + auto-start + canonical `cwd`. Merge `srx -p` and `srx chat`. Remove static `"Accepted prompt"` output. Stream via `ChatTurnReducer` over dedicated `0x00CE`. Add TTY `SafetyCapsule` (`tcflush` + `500 ms` dwell), non-TTY exit code `4` JSON, `--output-format stream-json`, top-8 Quick Start help, and `srx daemon status` (PID, RSS, active workers).
14. **Create** `crates/srx-tui/src/chat_stream.rs`; **Modify** `crates/srx-tui/src/lib.rs`, `crates/srx-tui/src/daemon.rs`, `crates/srx-tui/src/runtime.rs`, and `crates/srx-tui/src/render.rs`: Offload prompt and `0x00CE` onto a background std thread feeding `ChatTurnReducer`. Add 3-path onboarding panel, `Ctrl+C` cancel/double-quit, macOS-safe `Ctrl+K a` and `/approve`, `48 KiB` composer cap, plain-English error banners, and `/undo` restored-file list.

#### Wave 1C — Cloud Keychain (`srx-proxy`) and Filesystem-Confined `BYO ACP`

15. **Modify** `crates/srx-sandbox-sys/Cargo.toml` (add `zeroize`, `Win32_Security_Credentials`, `Win32_Security_Cryptography`) and `crates/srx-sandbox-sys/src/lib.rs`; **Create** `crates/srx-sandbox-sys/src/keychain.rs`: Feature-gated macOS raw `Security`/`CoreFoundation` FFI and Windows `DPAPI`/`CredReadW` returning `Zeroizing<String>`.
16. **Modify** `crates/srx-sandbox/Cargo.toml`, `crates/srx-sandbox/src/broker.rs`, `crates/srx-sandbox/src/proxy_server.rs`, and `crates/srx-sandbox/src/bin/srx_proxy.rs`: Enable `srx-sandbox-sys/keychain` under `proxy`. Add `--keychain-set`/`--keychain-delete` stdin JSON handler, `std::sync::RwLock<BTreeMap<String, Zeroizing<String>>>` cache + `spawn_blocking` refresh (`5 s` timeout -> `KeychainLocked`), 3-provider header table (`Anthropic`, `OpenAI`, `OpenRouter`), `DeclassificationReceipt` verification, and explicit `SseIdleTimeout`/`SseMaxDuration` frames.
17. **Modify** `crates/srx-kernel/src/config.rs`, `crates/srxd/src/opencode.rs`, `crates/srxd/src/sup.rs`, `crates/srx/src/opencode_cli.rs`, and `crates/srx/src/main.rs`: Add `[network].egress_tier` mapping (`airgap-local` / `cloud-proxy`), enforce `keychain://` in `0x0094` (auto-normalize legacy `keychain:` in CLI), supervise `WORKER_ID_PROXY` with ephemeral Ed25519 receipt keypair (`active_cloud_turns` reap guard), upgrade `srx auth login` to pipe masked stdin to `srx-proxy --keychain-set`, fix `srx config show`, add `srx config set egress`, and wire `srx models` to `0x0099`.
18. **Create** `crates/srx-agent/src/acp_client.rs`; **Modify** `crates/srx-agent/src/lib.rs`: Filesystem-confined `BYO ACP` adapter with per-CLI manifest (`claude` certified at Gate 1C), narrow auth subpath `RW`, `scrub_child_env`, max `2` children, `terminate_process_group`, mandatory `session/request_permission -> SafetyCapsule`, and pre/post `GhostOdbManager` snapshots.

#### Wave 1D — GPUI Desktop Convergence (`srx-ui`)

19. **Modify** `Cargo.toml`, `crates/srx-ui/Cargo.toml`, `deny.toml`, and `NOTICE`: Add `pulldown-cmark` (`MIT`, `default-features = false`) with `NOTICE` attribution.
20. **Create** `crates/srx-ui/src/daemon_chat.rs`; **Modify** `crates/srx-kit/src/shell.rs`, `crates/srx-ui/src/state.rs`, and `crates/srx-ui/src/lib.rs`: Connect to live `srxd` via `srx-sys` boot helper and dedicated `0x00CE` thread feeding `ChatTurnReducer`. Reconcile duplicate `WorkbenchLayoutV2` onto `srx-ui`'s existing on-disk schema (`workbench-layout.v2.json` unchanged). Stop writing `quota-panel.v1.json`.
21. **Create** `crates/srx-ui/src/gpui/composer.rs` and `crates/srx-ui/src/gpui/markdown.rs`; **Modify** `crates/srx-ui/src/gpui/mod.rs`, `crates/srx-ui/src/security.rs`, `crates/srx-ui/src/gpui/input.rs`, `crates/srx-ui/src/gpui/thread.rs`, `crates/srx-ui/src/gpui/capsule.rs`, `crates/srx-ui/src/gpui/inspector.rs`, `crates/srx-ui/src/gpui_app.rs`, and `crates/srx-ui/src/main.rs`: Remove `self.ag` and `self.zed_agent` legacy chat state. Fix plain-text `<`/`>` paste. Mount `RopeBuffer` composer (`48 KiB`), `pulldown-cmark` timeline (`gpui::list`), `SafetyCapsule`, `Stop`, and Diff drawer (`0x008A`/`0x00C4`/`0x00C5`). Exit non-zero if launched interactively without `--features gpui-native`.

#### Cross-Cutting Documentation and Test Files

22. **Modify** `design/workbench.md`, `design/opencode.md`, `specs/proto.md`, `specs/surfaces.md`, and `design/README.md`: Sync all six Layer 3 amendments into `workbench.md`, fix `0x00C9` -> `0x00CE` in `opencode.md`, register `0x0099`, `0x0380..=0x0387`, and `CHAT_STREAM_V1` in `specs/proto.md`, align `surfaces.md` `48 KiB` prompt cap, and update the `dogfood.md` summary row in `design/README.md`.
23. **Tests:**
    * **Create** `crates/srx-proto/tests/chat_stream_compat.rs` (`CHAT_STREAM_V1` optional fields, `DeclassificationReceipt` scope).
    * **Create** `crates/srx-policy/tests/stream_scrub.rs` (two-state PEM/JWT cross-chunk split-secret proptests).
    * **Create** `crates/srx-store/tests/chat_turns.rs` (`KERNEL_V14` migration, `oid_algo` CHECK, `Interrupt`/`Allow` compare-and-swap race).
    * **Create** `crates/srx-vcs/tests/ghost_guards.rs` (`$HOME`/`/` refusal, `3 MiB` untracked file survival on `/undo`, `diff-tree` `restored_files`).
    * **Create** `crates/srx-agent/tests/worker_stream.rs` (loopback SSE streaming, OpenAI/Anthropic `tool_calls`, `0x0384` resume, `ConfinedDir`).
    * **Create** `crates/srxd/tests/chat_spine.rs` (`Lane::Safety` non-deadlock, `0x00CE` `SnapshotReset`, `chat-cas` tee, `SIGKILL` recovery, `srxd.lock` race).
    * **Create** `crates/srx/tests/prompt_cli.rs` (TTY vs. non-TTY exit `4`, `stream-json`).
    * **Create** `crates/srx-tui/tests/tui_stream.rs` (background `0x00CE`, approval modal, `/undo` output).
    * **Modify** `crates/srx-ui/src/gpui/tests.rs` (loaded via `#[path]` in `gpui_app.rs`) and `crates/srx-ui/tests/live_desktop.rs` (`<`/`>` paste, `VisualTestContext` composer/IME, live loopback E2E).

---

### Verification Plan

#### CI Format, Lint, Walls, and Docs (Every Wave)

1. `cargo fmt --all -- --check`
2. `cargo check -p srx-kit --no-default-features`
3. `cargo deny --config deny.toml check`
4. `cargo xtask gui wall`
5. `cargo xtask track check`
6. `cargo xtask docs check`

#### Wave 1A Exit Gate (Protocol and Core Spine)

1. `cargo tree -p srxd --no-default-features` (confirm zero `srx-vcs`, `gix`, `srx-llm`, `srx-agent`, `srx-telemetry`, `rustls`).
2. `cargo tree -p srx-agent` (confirm zero `srx-sandbox`, `gix`, `rustls`).
3. `cargo clippy -p srx-proto -p srx-policy -p srx-store -p srx-vcs -p srx-kit -p srx-agent -p srxd --all-targets -- -D warnings`
4. `cargo test -p srx-proto -p srx-policy -p srx-store -p srx-vcs -p srx-kit -p srx-agent -p srxd`

#### Wave 1B Exit Gate (Local Loopback, Disk Undo, CLI and TUI)

1. `cargo clippy -p srx-sys -p srx -p srx-tui --all-targets -- -D warnings`
2. `cargo test -p srx-sys -p srx -p srx-tui`
3. **Gate 1B (Sharbh repo root, local loopback):** Run `srx -p` and `srx` (auto-start `srxd`), read/grep Rust code, edit a file with Cedar approval, run `cargo test -p srx-proto`, verify `/undo` preserves a `3 MiB` untracked file and restores edits, `SIGKILL` `srx-agent` and `srxd` mid-turn, verify session history and `AwaitingApproval` reload, and confirm zero orphan child PIDs via `pgrep -f "srx-agent|cargo"`.

#### Wave 1C Exit Gate (Cloud Keychain and `claude` Reference `BYO ACP`)

1. `cargo test -p srx-sandbox-sys --features keychain`
2. `cargo test -p srx-sandbox --features proxy`
3. `cargo build -p srxd -p srx-agent -p srx-sandbox --features srx-sandbox/proxy`
4. **Gate 1C:** Verify `AirgapLocal` denies cloud egress before `srx config set egress cloud-proxy`. Rotate a key with `srx auth login` during an active SSE stream (confirm zero drop). Complete read/edit/`cargo test -p srx-proto`/`/undo` on one cloud provider and reference `BYO ACP` CLI (`claude`).

#### Wave 1D Exit Gate (GPUI Desktop and Resource Budgets)

1. `cargo test -p srx-ui --features gpui-headless`
2. `cargo test -p srx-ui --features gpui-headless --test live_desktop`
3. `cargo build -p srx-ui --features gpui-native`
4. **Gate 1D:** Run read/edit/`cargo test -p srx-proto`/`/undo` inside `srx-ui`. Confirm `srx daemon status --json` reports `srxd` idle RSS `< 50 MiB` and `srx-agent` PSS `<= 64 MiB`. Confirm `srx-ui --headless-bench --json` reports `<= 180 MiB` idle PSS and `Dormant0Hz` at rest.

---

## Research Evidence Base

| Paper | Relation | Domain | Grounding in This Document |
| :--- | :--- | :--- | :--- |
| [`10.1145/1476589.1476628`](https://doi.org/10.1145/1476589.1476628) | `adopt` | [editor](../research/editor.md) | Response-time thresholds (`100 ms`) drive non-blocking `0x0087` queueing and off-thread `0x00CE` streaming. |
| [`2310.06770`](https://arxiv.org/abs/2310.06770) | `baseline` | [agents](../research/agents.md) | Repository-level patch evaluation informs the self-hosting edit, test, diff, and disk `/undo` bar. |
| [`2111.00169v2`](https://arxiv.org/abs/2111.00169v2) | `threat` | [editor](../research/editor.md) | Trojan Source BiDi risks require `is_invisible_or_control` guards across paths and streamed output. |
| [`2412.06090v1`](https://arxiv.org/abs/2412.06090v1) | `threat` | [terminal](../research/terminal.md) | Terminal injection risks drive `DropPasteGuard`, `scrub_child_env`, and `SafetyCapsule` `tcflush` dwell. |

---

### Locked Decisions (2026-12-27)

1. **Wave staging and Desktop scope:** Four vertical waves (`1A -> 1B -> 1C -> 1D`); `BackendDriver` mock seam deleted; Desktop tabs, swipe gestures, and auto-hide deferred to Milestone 2.
2. **Approval durability:** Hybrid live suspend (`0x0384`) plus `KERNEL_V14` `srx-kernel.db` `chat_turns` durability (`AwaitingApproval` survives worker eviction/crash).
3. **Prompt cap and `GhostOdbManager` host:** `48 KiB` inline prompt cap on `client.sock` (zero direct client `chat-cas` writes); `GhostOdbManager` hosted inside per-worktree `srx-agent` (`default-features = false`, zero `gix`).

*Drafted with EGM*
