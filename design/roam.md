# Sharbh 0.1.0 Pi Roam Multiplayer Workspace Parity

* **Author:** Sarvex ☠ Jatasra
* **Version:** `0.0.1`
* **Status:** Implemented (Checkpoint `0K`; VER-SURF-98–105)
* **Date:** 2026-12-27
* **Standard:** ASD-STE100 Issue 9 (Simplified Technical English)
* **References:** [Design Index](./README.md) | [Workbench RFC](./workbench.md) | [T3 Code Parity](./t3code.md) | [OpenCode Surfaces](./opencode.md) | [Feature Freeze](../features/freeze.md) | [Roadmap](./roadmap.md) | [Surfaces Spec](../specs/surfaces.md) | [Pi Roam Dossier](../dossiers/pi-roam/README.md)

---

## Overview

This document specifies clean-room pure-Rust parity with Pi Roam (`https://pi.dev/roam`, `earendil-works/pi` `apps/roam`, `v1.12.0`, `MIT`) after the lean Sharbh `v0.1.0` cut (`FF-241`–`FF-248`). Repository `VERSION` stays at `0.0.1` until readiness gates flip to `0.1.0`. All work stays inside the frozen `44` runtime crates.

Sharbh delivers Pi Roam parity across seven dimensions: Views, Workflows, UI, UX, DX, Settings, and Website. It runs strictly under `Apache-2.0` (`ADR-0019`) with zero Node.js, zero TypeScript, zero `WebKit`/`WebView2` inside `srx-ui` (`ADR-0001`), zero `sw.js` or Web Storage in `srx-web` (`INV-SURF-06`), and zero hosted Radius lock-in (`AirgapLocal` default plus opt-in self-hosted `srx-relay`).

---

## Architecture

`srxd` owns Roam state, RBAC checks, `KERNEL_V12` `STRICT` SQLite tables, and push broker events. `srx-kit::roam` compiles into every client surface outside `#[cfg(feature = "editor")]`, so `srx-mobile` links zero editor code.

```mermaid
flowchart LR
    CLI["srx CLI (list, paths, place, invite, inbox, import-roam)"] --> SRXD["srxd Control Plane (0x00D9..=0x00E8)"]
    SRXD --> POL["srx-policy::roam (4-Rung RBAC, Host Guard, Scrub)"]
    SRXD --> DB["srx-store KERNEL_V12 (9 STRICT Tables)"]
    SRXD --> GUI["Desktop GUI (srx-ui, 6 PartRegion Entities)"]
    SRXD --> TUI["SSH TUI (srx-tui Slash Commands)"]
    SRXD --> RLY["Opt-In Relay (srx-relay /api/v1/roam/*)"]
    RLY --> WEB["Web Companion (srx-web, 0 B JS SSR)"]
    RLY --> MOB["Mobile (srx-mobile Frozen 8-Symbol C-ABI)"]
    KIT["srx-kit::roam (Compile-Time Shared Models)"] -.-> GUI
    KIT -.-> TUI
    KIT -.-> WEB
    KIT -.-> MOB
```

---

## Seven-Dimension Parity Matrix

| Dimension | Pi Roam (`pi.dev/roam` `v1.12.0`) | Sharbh `v0.1.0` (`0K`) |
| :--- | :--- | :--- |
| **Views** | `Home`, `Coding` rail, `Steps`, `Files`, `VCS`, `Terminals`, `Canvas`, `Widgets`, `6`-tab `Session Info`, `Inbox`, `Search`, `Plugins` | All views across Desktop GPUI, `0 B JS` Web SSR, native iOS/Android, TUI, and read-only TV KPIs |
| **Workflows** | `Places`/`Things` inheritance, `4`-rung roles, invite links, `Chat Mode`, `ReturnsDoc`, `Handoff`, `A2A`, `12`-step onboarding | Full workflows backed by `srx-store` `v12`, `Cedar` approval receipts, and `srx-audit.db` |
| **UI** | React 19 + WebKit (macOS) / WebView2 (Windows dev) / PWA | Native 3-OS GPUI `srx-ui`, `0 B JS` SSR `srx-web`, native SwiftUI & Compose, Ratatui `srx-tui` |
| **UX** | `Cmd+K` palette, `Alt+Enter` queue, `Mod+Enter` send, `Mod+Shift+Enter` chat mode, `Mod+=`/`Mod+-` zoom, `ReadAt` | Same shortcuts via `KeybindingResolver`, `CommandPalette`, `Presence`, and `ReturnsDoc` reclaim |
| **DX** | `pi-roam` (`list`, `paths`, `stop`, `restart`, `apply`, `config check`, `--public-host`) | `srx list/paths/stop/restart/apply/config check/place/invite/roles/inbox/search-msg/handoff/onboard` plus `srx import-roam` |
| **Settings** | `Home`/`Coding` start, Chat Mode, detail `1..4`, zoom, public hosts, A2A, Canvas, Widgets, backup | `12` persisted keys in `WorkspaceSettingsModel` with tighten-only untrusted repo rules |
| **Website** | `https://pi.dev/roam` showcase, downloads, docs | `0 B JS` `/roam/`, `/migrate/roam/`, `/guides/roam/`, `/docs/guides/roam/`, `/schema/roam.json` |

---

## Six-Surface Capability Matrix

| Capability | Desktop (`srx-ui`) | Web (`srx-web`, `0 B JS`) | Mobile (`srx-mobile` + Apple/Android) | TUI (`srx-tui`) | CLI (`srx`) | TV (`--kiosk-tv`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`Home` + `12`-step Onboarding** | `MainStage` launcher & card | `GET /roam` + step POST | Home & Onboarding sheet | `/onboard` status/step | `srx onboard` | Hidden |
| **`Places` & `Things`** | `WorkspaceRail` tree + `Show all` | `GET /places` + POST forms | Swipe drawer + Content/All | `/place` commands | `srx place` | Hidden |
| **`Roles` & `Invites`** | Share modal (`Viewer..Admin`) | `GET /invites` + `/r/<slug>` | Invite & Roles bottom sheet | `/invite`, `/roles` | `srx invite`, `srx roles` | Hidden |
| **`Chat Mode` + `ReturnsDoc`** | Composer toggle & reclaim banner | Form mode + reclaim banner | Composer toggle & banner | `/chatmode` + abort list | Thread commands | Hidden |
| **`Steps` & `6`-tab `Session Info`** | `ToolDrawer` panes | `GET /steps`, `/session-info` | Chip strip (`Steps`, `Info`) | `/steps`, `/info` | `srx thread inspect` | Hidden |
| **`Canvas` & `Widgets`** | Sketch board & `UiSlotTree` | SVG preview + `0 B JS` cards | Canvas chip + summary sheet | Text summary & actions | `srx roam` | Hidden |
| **`Inbox` & `Message Search`** | `ToolDrawer` + `Cmd+K` search | `GET /inbox`, `GET /search` | Inbox sheet + search bar | `/inbox`, `/search-msg` | `srx inbox`, `srx search-msg` | Read-only KPI only |

---

## Workbench Integration (`workbench.md` Wave 3)

Roam integrates strictly inside the single-authority `6` `PartRegion` topology (`TopBar`, `WorkspaceRail`, `MainStage`, `ToolDrawer`, `TerminalDock`, `StatusBar`) and `DesktopShell` state host:

* **`TopBar`:** Instance/Place switcher pill, Home/Coding toggle, Presence avatar count pill, and Inbox dot beside the non-stealing `Alt+A` Approval Beacon.
* **`WorkspaceRail`:** `Places & Things` tree (`Pinned`, content-first, `Show all things` toggle, `Archive` restore/delete, unread `ReadAt` marks, `+ New` controls).
* **`MainStage`:** `Home` launcher, `12`-step **Craft Your Sharbh** onboarding card, Thread composer (`Chat Mode`, `Alt+Enter` queue, `ReturnsDoc` reclaim, `Quote`, `Detail 1..4`, `Handoff`), and collaborative `Canvas`.
* **`ToolDrawer`:** `Steps` timeline, `6`-tab `Session Info` (`Overview`, `Trace`, `Prompt`, `Context`, `Data`, `Tasks`), unified `Inbox` cards, and declarative `Widgets`.
* **`OverlayHost` / `Settings`:** Share/Invite modal, `Cmd+K` message search, and all `12` Roam settings in `Cmd+,`.
* **`kiosk_tv` guard:** Blocks every mutating Roam action under `TvKioskReadOnly`.

---

## Protocol (`CapFlags::ROAM_PARITY_V1 = 1 << 38`)

`DaemonRuntime::handshake` intersects `CapFlags::ROAM_PARITY_V1` (`1 << 38`). Opcodes `0x00D9..=0x00EE` are disjoint from `CMD_MEDIA_RENDER_PREVIEW` (`0x00D8`) and all higher ranges.

| Opcode | Name | Inline Cap / Rule |
| :--- | :--- | :--- |
| `0x00D9` | `CMD_ROAM_PLACE_LIST` | `<= 48 KiB` tree page |
| `0x00DA` | `CMD_ROAM_PLACE_UPSERT` | Create/update/pin/archive Place |
| `0x00DB` | `CMD_ROAM_THING_UPSERT` | Content or Config Thing (`Inherit`, `OverrideHere`, `DisableHere`) |
| `0x00DC` | `CMD_ROAM_ROLE_SET` | Requires human `ApprovalReceipt` for `Admin` elevation |
| `0x00DD` | `CMD_ROAM_INVITE_CREATE` | Role, `max_uses`, `ttl_secs`; audit receipt written |
| `0x00DE` | `CMD_ROAM_INVITE_REVOKE` | Instant revoke + `DaemonEventBroker` push |
| `0x00DF` | `CMD_ROAM_INVITE_LIST` | Active and revoked invites (`<= 48 KiB`) |
| `0x00E0` | `CMD_ROAM_PRESENCE_SYNC` | Live peer avatars & optional canvas cursor |
| `0x00E1` | `CMD_ROAM_READ_MARK` | Per-user `ReadAt` answered timestamp |
| `0x00E2` | `CMD_ROAM_INBOX_LIST` | Pending `Question`, `Elevation`, `MakeThing`, `SignIn` |
| `0x00E3` | `CMD_ROAM_INBOX_RESPOND` | Submit/decline/grant with fail-closed elevation check |
| `0x00E4` | `CMD_ROAM_STEPS_INFO` | `Steps` timeline + `6`-tab `Session Info` |
| `0x00E5` | `CMD_ROAM_CANVAS_OP` | Bounded stroke/shape/text/undo/snapshot op |
| `0x00E6` | `CMD_ROAM_HANDOFF_RESET` | `<= 100,000` bytes; secret-scrubbed; preserves prior messages |
| `0x00E7` | `CMD_ROAM_SEARCH_MESSAGES` | Token search over `roam_message_search` (`<= 48 KiB`) |
| `0x00E8` | `CMD_ROAM_ONBOARDING_SYNC` | `12`-step mask, current step, dismissed flag |
| `0x00E9` | `CMD_ROAM_PLUGIN_LIST` | Lists `44` built-in and local plugins |
| `0x00EA` | `CMD_ROAM_PLUGIN_TOGGLE` | Turns an optional plugin on or off |
| `0x00EB` | `CMD_ROAM_PLUGIN_APPLY` | Reloads discovered plugins without restart |
| `0x00EC` | `CMD_ROAM_DOCS_READ` | Reads plugin docs, outline, or section |
| `0x00ED` | `CMD_ROAM_PLACE_MOVE` | Moves Place subtree with `MovePreview` |
| `0x00EE` | `CMD_ROAM_PLACE_ARCHIVE` | Archives or restores a Place subtree |

---

## Plugin Engine, `Opens with`, and UI Extension Points

Sharbh ships `44` clean-room built-in Roam plugins (`6` required, `38` optional). Required plugins cannot turn off: `srx.auth`, `srx.things`, `srx.sessions`, `srx.harness`, `srx.control`, and `srx.chrome`.

* **Manifest bounds (`MANIFEST_BOUNDS`):** `plugin.json` is capped at `16 KiB`. Plugin name allows `128` bytes, version `256` bytes, title `200` bytes, description `600` bytes, and view ID `256` bytes.
* **Discovery policy:** `srx-policy::roam` validates manifests as plain JSON without code execution. Higher-priority roots shadow lower roots; duplicate names in one root fail closed.
* **Overrides:** Optional plugin toggle overrides persist in `roam_things` (`kind = SessionDefaults`) with zero DDL changes. `srx-kernel.db` stays at `77` `STRICT` tables.
* **`Opens with` resolution:** `srx-kit::roam::pick_app` resolves `?view=` before `?app=`, deepest `opens_with`, and `pick_home_app`. Apps cannot combine `custom_chrome` and `extend_into_title_bar`.
* **Subtree move and archive:** `CMD_ROAM_PLACE_MOVE` rejects cycles and returns a `MovePreview` with lost inherited Things and principal counts. `CMD_ROAM_PLACE_ARCHIVE` archives or restores the full subtree.
* **Twelve UI extension points:** `RoamUiExtensionRegistry` defines `12` declarative zero-JS slots (`AnswerFoot`, `ComposerFooterView`, `MessageFoot`, `RunHead`, `RunLine`, `SessionHeaderPart`, `SessionSidePart`, `ComposerPart`, `EntryRenderer`, `ToolCard`, `FileViewer`, `CommandGroup`). Each slot holds at most `64` entries.

---

## Storage (`KERNEL_V12_USER_VERSION = 12`)

`srx-kernel.db` migrates forward `11 -> 12` with `9` `STRICT` tables (`68 + 9 = 77` tables total). `srx-audit.db` stays frozen at `user_version = 1`.

1. `roam_places`
2. `roam_things`
3. `roam_place_roles`
4. `roam_invites`
5. `roam_read_marks`
6. `roam_inbox_requests`
7. `roam_canvas_ops`
8. `roam_message_search` (scrubbed committed message text; zero FTS5 shadow-table drift)
9. `roam_onboarding_state`

---

## Settings (`WorkspaceSettingsModel`)

All `12` additive keys serialize with `#[serde(default)]` and synchronize via `CMD_SETTINGS_GET` / `CMD_SETTINGS_UPDATE`.

| Setting Key | Default | Untrusted Repo Rule |
| :--- | :--- | :--- |
| `roam_start_app` | `"home"` | Override allowed |
| `roam_chat_mode_default` | `"auto"` | Override allowed |
| `roam_transcript_detail_level` | `2` (`1..=4`) | Override allowed |
| `roam_text_zoom_pct` | `100` (`75..=175`) | Override allowed |
| `roam_show_all_things` | `false` | Override allowed |
| `roam_place_inherit_default` | `true` | Override allowed |
| `roam_public_hosts` | `[]` | Global only |
| `roam_a2a_enabled` | `false` | Tighten-only (cannot enable) |
| `roam_canvas_follow_enabled` | `true` | Override allowed |
| `roam_widgets_sandbox_only` | `true` | Tighten-only (cannot disable) |
| `roam_backup_target` | `"disabled"` | Global only |
| `roam_onboarding_completed` | `false` | Override allowed |

---

## Frozen `srx-mobile` C-ABI Tail Order

`crates/srx-mobile/include/srx_mobile.h` and `app/apple/Sources/CSrxMobile/include/srx_mobile.h` remain byte-identical at `8` symbols (`SRX_MOBILE_ABI_VERSION = 1`). New `postcard` variants append strictly at the enum tails after `GetSrsSummary`, `SrsSummaryState`, and `SrsDueUpdated`:

* `MobileRequest::RoamFrame { frame: srx_kit::RoamFrameRequest }`
* `MobileResponse::RoamFrameReply { response: srx_kit::RoamFrameResponse }`
* `MobileEvent::RoamUpdated { response: srx_kit::RoamFrameResponse }` (Delta lane)
* `MobileEvent::RoamInboxRequestReady { request_id: [u8; 16], kind: u8 }` (non-droppable Control lane)

---

## Security and Clean-Room Refusals

* **No Node.js, WebKit, or WebView2 in core:** `srxd` and `srx-ui` stay pure Rust.
* **No `sw.js` or browser storage:** `srx-web` keeps `script-src 'none'`, zero inline `style`, zero cookies, and zero Web Storage on all Roam routes.
* **DNS-rebinding defense:** `srx-relay` and `srx-web` reject non-loopback `Host` headers outside `roam_public_hosts` with HTTP `403`.
* **No arbitrary JS widgets or `npm:` install scripts:** Widgets stay declarative `UiSlotTree` (`0 B JS`) with user-confirmed downloads. `srx import-roam` runs dry-run by default and rejects hooks and `npm:` scripts.
* **Fail-closed elevation and scrubbing:** Agents cannot self-elevate to `Admin`. `LinearSecretMatcher` scrubs search text and `Handoff` summaries before persistence.

---

## Verification Gates (`VER-SURF-98`–`105`)

* **`VER-SURF-98`:** `Places`/`Things` inheritance plus tighten-only untrusted repo rules.
* **`VER-SURF-99`:** `4`-rung `RoamRole`/`ThingTick`, Invite TTL/`max_uses`/instant revoke, and `Cedar` elevation receipt.
* **`VER-SURF-100`:** Multiplayer `Chat Mode`, `Stop -> ReturnsDoc` reclaim, and secret-scrubbed `Handoff` (`<= 100,000` bytes).
* **`VER-SURF-101`:** `Steps`, `6`-tab `Session Info`, `Canvas` ops/follow, declarative `Widgets` (`0 B JS`), `Inbox`, and message search.
* **`VER-SURF-102`:** Desktop `6`-`PartRegion` shell compliance, `Cmd+K` Roam actions, `12`-step Onboarding, and zero WebKit/WebView linkage.
* **`VER-SURF-103`:** Web `0 B JS` strict CSP across all Roam routes, DNS-rebinding `Host` guard, and `TvKiosk` `403`.
* **`VER-SURF-104`:** Mobile frozen `8`-symbol `srx_mobile.h` byte-identity, golden `postcard` tail vectors, non-droppable `RoamInboxRequestReady`, and zero `srx-editor`.
* **`VER-SURF-105`:** Website `/roam/`, `/migrate/roam/`, `/guides/roam/`, `/docs/guides/roam/`, `/schema/roam.json`, `0 B JS`, and zero broken links.

---

## Delivery Ledger

* **Status summary:** Checkpoint `0K` Pi Roam multiplayer workspace parity is live across protocol, daemon, CLI, web, desktop, mobile, and site surfaces.
* **Delivered scope:**
  * Four slices cover protocol, RBAC, v12 storage, daemon RPCs, CLI, DNS-rebinding guards, zero-JS web views, TUI, GPUI desktop, mobile, and `/roam/`.
* **Key commits:** `858db7acf`, `331621450`, `5deeb3c7b`, `00f02acaf`, `ddfd48909`, and `45949e744`.
* **Live verification:**
  * `srx-proto --lib roam` passes `1/1`.
  * `srx-kit --lib roam` passes `1/1`.
  * `srx-policy --lib roam` passes `1/1`.
  * `srx-store --test roam_v12` passes `1/1`.
  * `srx-web --lib roam` passes `1/1`.
  * `srx-mobile --test abi_parity` passes `20/20`.

---

## Research Evidence Base

| Paper | Relation | Domain | Grounding in This Document |
| :--- | :--- | :--- | :--- |
| [`10.1145/224056.224075`](https://doi.org/10.1145/224056.224075) | `adopt` | [orchestration](../research/orchestration.md) | Microkernel minimality justifies keeping `srxd` small with disposable workers and shared `srx-kit::roam` models. |
| [`10.1145/3649835`](https://doi.org/10.1145/3649835) | `adopt` | [security](../research/security.md) | `Cedar` anchors fail-closed `4`-rung RBAC, elevation approval receipts, and DNS-rebinding guards. |
| [`2409.14252v1`](https://arxiv.org/abs/2409.14252v1) | `adopt` | [crdt](../research/crdt.md) | Eg-walker underpins collaborative state synchronization across multiplayer `Canvas` and workspace views. |
