# Pi Roam (`earendil-works/pi`, `apps/roam`)

* **Author:** Sarvex ☠ Jatasra
* **Version:** `0.0.1`
* **Status:** Active Dossier
* **Standard:** ASD-STE100 Issue 9 (Simplified Technical English)
* **Category:** Section 3. Multi-User Agentic Workstations & Collaborative ADEs
* **Source / Distribution:** [earendil-works/pi (`apps/roam`)](https://github.com/earendil-works/pi/tree/main/apps/roam)
* **Access & License:** Open-source, **MIT** (`https://pi.dev/roam`)
* **Language / Stack:** **TypeScript / Node.js `>=26.15.1`**, React `19.3.0`, `@base-ui/react`, `Chord`, `Pi Durable`, `Elanor`, `quickjs-wasi`, SQLite, SwiftUI + WebKit (macOS), WinUI 3 + WebView2 (Windows)
* **Sharbh Verdict:** **Supersede** *(clean-room deliver pure-Rust Places/Things, 4-rung RBAC, Chat Mode, ReturnsDoc, Handoff, Steps, Session Info, Canvas, declarative Widgets, Inbox, A2A, Onboarding, and 6-surface parity inside `v0.1.0`)*
* **Source Entry:** **Pi Roam** (`earendil-works/pi`, `apps/roam`)
<!-- srx:research:start -->
* **Verified Snapshot:** repo `earendil-works/pi` | SPDX `MIT` | release `v1.12.0` | path `apps/roam` | pushed `2026-12-25` | verified `2026-12-27` (`pi.dev/roam`)
<!-- srx:research:end -->

---

## Surface Audit

| Surface | Support | Notes |
| :--- | :--- | :--- |
| **CLI** | Full | `pi-roam` manages server lifecycle (`start`, `status`, `stop`, `restart`, `apply`, `list`, `paths`), auth, config, and plugins. |
| **TUI** | Indirect | Core `pi` CLI supplies `pi-tui`; Pi Roam moves workflows to Web and native desktop shells. |
| **Desktop GUI** | Partial | Ships SwiftUI + WebKit macOS app (`macOS 26.2+` Apple Silicon) and in-development WinUI 3 + WebView2 Windows app. Linux desktop stays in development. |
| **IDE** | Partial | Built-in Coding app adds file tree, diffs, terminals, and Markdown editors. Lacks native LSP and DAP. |
| **Web** | Full | Primary client requires Navigation API (Chrome `102+`, Safari `26.2+`, Firefox `147+`) with `sw.js` Service Worker cache. |
| **Mobile** | Partial | Mobile browser and installable PWA with swipe drawer, bottom sheets, and chip strip. Dedicated apps stay in development. |
| **Tablet** | Partial | Responsive web PWA layout without native C-ABI binary. |
| **TV** | None | No 10-foot wallboard or read-only kiosk mode ships. |

### Hidden Flags, Environment Variables, and Wrappers

* **Named instances (`--pi <name>`, `--dir <path>`, `--port <n>`):** Isolate multiple local Pi servers (default port `8799`).
* **Reverse-proxy host guard (`--host 0.0.0.0`, `--public-host <name>`):** Rejects unknown `Host` headers to stop DNS rebinding attacks.
* **Machine-only enrollment (`PI_ENV_CODE`):** Installs `pi-env` without Node.js or Pi Roam to connect remote execution hosts to Radius.
* **Device policy paths:** Merges root-owned overrides from `/etc/pi/`, macOS managed preferences (`com.earendil.pi`), and Windows `HKLM\SOFTWARE\Policies\Pi\Policy`.
* **Hot reload (`pi-roam apply`):** Rebuilds changed plugins across server, workers, and browser without a full restart.

---

## Core Concepts and Technical Mechanisms

* **Foundation packages:** Runs on **Chord** (objects, admission, tables, live reload), **Pi Durable** (SQLite crash recovery and idempotent `requestId` calls), and **Elanor** (design tokens and React UI).
* **44 built-in plugins:** Keeps core `src/` small and delivers apps, panes, tools, settings, and chrome as modular plugins.
* **Places and Things:** Organizes work into a tree rooted at `Global` (`Project`, `Session`, or custom places). Typed `Things` hold Content (documents, canvases, widgets) or Configuration (instructions, defaults, tools, providers, SSH hosts, MCP servers) with `Override here`, `Disable here`, and `Inherit things` toggles.
* **4-rung Roles and Ticks:** Maps `Viewer`, `Participant`, `Editor`, and `Admin` roles onto granular ticks (`Read`, `Write`, `Use`, `Work`, `Send`, `Spawn`, `Configure`, `Admin`). Places support `Private` inheritance isolation.
* **Chrome and Apps:** Provides `TitleBarView` (Plugins badge, connection cloud, Account menu), `Home` (`pi.home.app` launcher and first-run setup), `Coding` (`pi.coding.app` rail with `Pinned`, `Places & Things`, `Show all things`, `Archive`, `Inbox`, and `Settings`), and `Plugins` owner UI.
* **PaneLayout session workspace:** Combines Transcript and Composer (`@` mentions, `/` templates, attachments, `ModelPicker`, `LocationPicker`, `Chat Mode`), `StepsPane`, `Subagents`, `FilesPane`/`FilePane`, `Changes`/`VCS`, `Terminals`, collaborative `Markdown Documents`, `Canvas` sketch board, sandboxed `HTML Widgets` (`/x/pi.html-widgets/frame`), and 6-tab `Session Info` (`Overview`, `Trace`, `Prompt`, `Context`, `Data`, `Tasks`).
* **Multiplayer collaboration:** Tracks `SessionPresence` avatars, non-persisted live canvas cursors, per-user `ReadAt` marks, and independent `Chat Mode` (`people` vs `agent`).
* **Queue reclaim and handoff:** `Stop` aborts active runs and moves unconsumed queued prompts into `ReturnsDoc`. `handoff({ text })` writes a `pi.reset` summary up to `100,000` characters while older messages remain visible.
* **Unified Inbox and A2A:** Collects agent `Question`, `Give role`/`Admin`, `Make`, and `Sign in` requests inside transcript cards and the `Inbox` drawer. `agent-to-agent` lets sessions exchange scoped messages.
* **Code Mode and Search:** Runs deferred tools inside `quickjs-wasi` scripts. `search.sqlite` indexes committed message text without worker startup.
* **Onboarding and optional Radius:** Ships a 12-step interactive `Build your Pi` walkthrough. Optional paid **Radius** (`radius.earendil.com`) supplies relay links, remote machines, and port-forward carriers.

```mermaid
flowchart LR
    User["Desktop, Web, or PWA Client"] --> Chrome["TitleBar and Home / Coding Apps"]
    Chrome --> Rail["Places and Things Tree (4-Rung Roles)"]
    Rail --> Durable["Pi Durable + Chord + SQLite"]
    Durable --> Panes["Transcript, Steps, Files, VCS, Terminals"]
    Durable --> Collab["Canvas, Widgets, Inbox, A2A, Search"]
    Durable --> CMode["quickjs-wasi Code Mode + 40+ Providers"]
    Durable -. "Optional" .-> Radius["Radius Relay and Port Forwards"]
```

---

## Release Notes and Feature Evolution

* **`v1.12.0` (`2026-12-25`, Alpha):** Ships `44` built-in plugins on `Chord`, `Pi Durable`, and `Elanor`. Adds `Places` and `Things`, `4`-rung roles, scoped invite links, `Chat Mode`, `ReturnsDoc`, `Handoff`, `Steps`, `6`-tab `Session Info`, `Canvas`, sandboxed `HTML Widgets`, `Inbox`, `agent-to-agent`, `search.sqlite`, `12`-step `Build your Pi` onboarding, macOS SwiftUI + WebKit app, in-development Windows WinUI 3 + WebView2 app, and mobile PWA.

---

## Developer Workflow Analysis

1. **Install and launch:** User runs `install.sh` (or `install.ps1`), starts `pi-roam`, and opens the owner link from `server.sock` or named pipe.
2. **Setup and onboarding:** `Home` guides provider sign-in (`40+` `pi-ai` providers, OAuth, API keys, or login-shell `$NAME` vars) and the 12-step `Build your Pi` walkthrough.
3. **Create places and sessions:** User creates projects and sessions, configures target machine (`This device`, SSH host, or Radius), pins active threads, and uses `Cmd+K` plus `search.sqlite`.
4. **Collaborate with people and agents:** Owner creates scoped invite links (`role`, `max_uses`, `expiry`). Participants toggle `Chat Mode`, sketch on `Canvas`, review VCS line diffs, handle `Inbox` requests, and reclaim aborted prompts via `ReturnsDoc`.
5. **Extend and apply:** Authors run `pi-roam plugin new`, `plugin check`, `plugin install`, and `pi-roam apply` to hot-reload extensions.

---

## Application Settings, Keybindings, and Configuration Schema

| Category | Setting / File | Default / Behavior | Sharbh Mapping |
| :--- | :--- | :--- | :--- |
| **Start app** | `Home` vs `Coding` | `Home` default launcher | `roam_start_app` in `WorkspaceSettingsModel` |
| **Chat mode** | `pi.sessions` Chat Mode | Per-user/session/device toggle | `roam_chat_mode_default` (`auto`/`people`/`agent`) |
| **Transcript** | Detail level | `1`–`4` (default `2`) | `roam_transcript_detail_level` (`1..=4`) |
| **Display** | Text size / Theme / Language | `Mod+=`/`Mod+-`, System/Light/Dark | `roam_text_zoom_pct` (`75..=175`) + `srx-icons` |
| **Hierarchy** | `Show all things` / Inherit | Off / On | `roam_show_all_things`, `roam_place_inherit_default` |
| **Network** | `public-address` / `--public-host` | Loopback only | `roam_public_hosts` (Global only, DNS-rebind guard) |
| **Multi-agent** | `agent-to-agent` | Place-scoped opt-in | `roam_a2a_enabled` (Tighten-only) |
| **Canvas** | Follow peer view | Enabled | `roam_canvas_follow_enabled` |
| **Widgets** | Opaque-origin sandbox | Enabled | `roam_widgets_sandbox_only` (Tighten-only) |
| **Backup** | Incremental store backup | Disabled | `roam_backup_target` (Global only) |
| **Config files** | `pi.json`, `models.json`, `mcp.json`, `keybindings.json` | JSONC + Device Policy merge | `srx import-roam` (passive dry-run default) |

---

## Empirical Metrics and Benchmarks

* **Release snapshot:** `@earendil-works/pi-roam` `1.12.0` (published `2026-12-25`, Alpha status).
* **Built-in plugins:** `44` plugins under `apps/roam/plugins/`.
* **Node.js runtime floor:** `>=26.15.1` on server; WebKit `26.2` (macOS 26.2+ Apple Silicon) or WebView2 (Windows 11).
* **Idle RSS vs. Sharbh:** Node.js + WebKit/WebView2 memory footprint remains `Unmeasured` in Sharbh harnesses; Sharbh targets `<50 MB` `srxd` idle RSS and `<= 180 MiB` `srx-ui` base PSS.

---

## Security Posture, CVEs, and User Pain Points

* **Unencrypted Windows vault key:** Windows installs rely on file permissions around an unencrypted vault key instead of DPAPI.
* **Plaintext proxy hop:** Reverse-proxy deployments terminate TLS at Caddy or nginx and pass plaintext HTTP to Pi Roam.
* **Browser-dependent desktop shells:** macOS requires `macOS 26.2+` Apple Silicon; Linux desktop and native mobile apps stay unfinished.
* **Service Worker and Web Storage exposure:** Web client relies on `sw.js` caching and browser-side token state instead of `0 B JS` strict-CSP SSR.
* **Arbitrary `npm:` plugin supply chain:** `pi-roam plugin install` runs third-party npm and git packages without Sigstore attestation or WASI capability walls.
* **Sandboxed HTML widget execution:** Interactive HTML widgets execute arbitrary JavaScript inside iframes rather than declarative `0 B JS` slots or WASI plugins.

---

## Architectural Trade-offs and Limitations

* **Heavy runtime stack:** Node.js `>=26`, React 19, CodeMirror 6, Shiki, KaTeX, and WebKit/WebView2 increase memory use and slow cold startup.
* **No native mobile C-ABI:** Phone and tablet users rely on a PWA that requires the Navigation API.
* **No built-in OS sandbox or formal verifier:** Core tool execution does not enforce Landlock, Seatbelt, Job Objects, or Cedar policy verification by default.
* **Optional paid Radius dependency:** Remote invite URLs, port forwards, and device sync rely on Earendil's hosted Radius service for turnkey setup.

---

## SWOT Analysis

* **Strengths:** Cohesive multiplayer `Places`/`Things` hierarchy, 4-rung RBAC, `Chat Mode`, `ReturnsDoc`, `Canvas`, `Widgets`, `Inbox`, 12-step onboarding, hot-reload plugins, and `MIT` license.
* **Weaknesses:** Requires Node.js `>=26` and WebKit/WebView2; Windows/Linux desktop and native mobile apps remain unfinished; unencrypted Windows vault key; no default OS sandbox.
* **Opportunities:** Delivers full multiplayer workstation UX in pure Rust across macOS, Linux, Windows, Web (`0 B JS`), TUI, iOS, and Android with lower RSS and stronger security.
* **Threats:** Fast plugin ecosystem growth and optional Radius UX convenience can create strong user habits before native pure-Rust alternatives ship.

---

## Competitive Positioning and TCO

| Dimension | Pi Roam (`v1.12.0` Alpha) | Sharbh `v0.1.0` (`Checkpoint 0K`) |
| :--- | :--- | :--- |
| Primary license | `MIT` | `Apache-2.0` (DCO-only) |
| Server runtime | Node.js `>=26.15.1` | Pure-Rust `srxd` (`<50 MB` idle RSS target) |
| Desktop shell | WebKit (macOS 26.2+ ARM64) / WebView2 (dev) | Native 3-OS GPUI `srx-ui` (`<= 180 MiB` PSS target) |
| Web surface | React SPA + `sw.js` Service Worker | `0 B JS` strict-CSP SSR + `/editor` WASM island |
| Mobile surface | Browser / PWA (native in dev) | Native SwiftUI + Compose over 8-symbol C-ABI |
| Remote relay | Optional paid **Radius** | Self-hosted opt-in `srx-relay` (`AirgapLocal` default) |
| Policy & sandbox | Roles/ticks; no default OS sandbox | `Cedar` + `Landlock`/`Seatbelt`/Job Objects + `4`-rung RBAC |

* **Operational TCO:** Eliminating Node.js upgrades, WebView runtime drift, and paid relay fees reduces fleet maintenance cost per developer seat.

---

## Jobs-to-be-Done, Personas, and Switching Costs

* **Solo builder:** Wants one self-hosted place for coding, notes, sketches, and provider setup from laptop or phone.
* **Small team lead:** Wants link-based sharing with `Viewer` through `Admin` roles, live presence, and `Chat Mode` without exposing secrets.
* **Security engineer:** Wants OS sandboxing, DPAPI/Keychain secrets, DNS-rebinding guards, and `0 B JS` web companions before allowing team rollout.
* **Switching costs:** Low; `srx import-roam` reads `pi.json`, `models.json`, `mcp.json`, and `keybindings.json` passively with dry-run default.

---

## STRIDE Threat Model

| Category | Risk in Pi Roam (`v1.12.0`) | Mitigation in Sharbh (`v0.1.0` `0K`) |
| :--- | :--- | :--- |
| **Spoofing** | Reverse proxy omits `Host` check or leaks invite link | Strict `roam_public_hosts` validation + `/r/<slug>` TTL and `max_uses` |
| **Tampering** | Untrusted repo alters A2A or widget policy | Tighten-only `effective_for_project()` + `KERNEL_V12` `STRICT` constraints |
| **Repudiation** | Role elevations or invites lack immutable audit trail | Append-only hash-chained `srx-audit.db` receipts |
| **Information Disclosure** | Unencrypted Windows key or secret in search/handoff | OS keychain/DPAPI + `LinearSecretMatcher` scrub pre-index and pre-handoff |
| **Denial of Service** | Heavy `npm:` plugin or huge handoff exhausts memory | `<= 48 KiB` inline RPC cap, `<= 100,000 B` handoff cap, `WASI 0.3` walls |
| **Elevation of Privilege** | Agent self-elevates to `Admin` via prompt injection | `check_roam_elevation` requires human `ApprovalReceipt`; `TvKiosk` denied |

---

## Failure-Mode and Effects Analysis (FMEA)

| Failure Mode | Effect | Severity | Detection | Mitigation |
| :--- | :--- | :--- | :--- | :--- |
| Agent requests `Admin` without human grant | Unauthorized config change | High | `check_roam_elevation` denial | Fail closed until human `ApprovalReceipt` arrives |
| Secret committed into message search or handoff | Credential leak to peers | High | `LinearSecretMatcher` hit | Scrub text before `roam_message_search` or `Handoff` write |
| Revoked invite stays valid on remote client | Unauthorized workspace join | High | `revoked_ns` DB check | Atomic revoke in `srx-store` + `srx-relay` push event |
| DNS-rebinding attack hits loopback port | Local daemon CSRF/API access | High | `Host` header validator | Reject unallowlisted `Host` headers with HTTP `403` |
| Aborted run drops queued follow-up prompts | User loses drafted instructions | Medium | `ReturnsDoc` unit test | Return unconsumed queue entries inside stop response |

---

## Go-to-Market (GTM) Strategy

| GTM Dimension | Strategy Analysis |
| :--- | :--- |
| **Target ICP & Buyer** | Indie builders, AI-native teams, and technical families who want multiplayer agentic apps across devices with simple invite links. |
| **Positioning & Messaging** | "Craft anything, with anyone, anywhere" — extends Pi CLI malleability into a shared, self-hosted agentic workstation. |
| **Distribution & Acquisition Channels** | Viral `pi.dev/roam` site, `earendil.com` blog launch, Discord `#pi-roam`, GitHub (`earendil-works/pi`), and one-line `install.sh`/`install.ps1`. |
| **Pricing, Packaging & Monetization** | Core Pi Roam is `MIT` free open source; optional hosted **Radius** service monetizes remote device access, tunneling, and sharing. |
| **Sales Motion & Adoption Loop** | Zero-cost local install, animated `Home` intro, 12-step `Build your Pi` tour, share invite link, then upgrade to Radius for remote roaming. |
| **Ecosystem, Partnerships & Moats** | `44` built-in plugins, `pi-ai` (`40+` providers), `Chord` real-time state, and `Elanor` design tokens drive rapid community plugin output. |
| **Retention, Expansion & Risks** | Plugin lock-in and Radius convenience aid retention. Risks include Node.js/WebView weight, missing Linux/mobile native apps, and security gaps. |

### Sharbh Counter-GTM Playbook

* **Displacement wedge & target trigger:** Reach teams evaluating Pi Roam who need Linux desktop, native iOS/Android, OS sandboxing, `0 B JS` strict-CSP web, or zero SaaS relay lock-in.
* **Migration & proof-of-value motion:** Run `srx import-roam` (dry-run default) to import JSONC configs passively, then run `srx verify drill` and open `/roam/` (`0 B JS`).
* **Counter-messaging:** Keep every multiplayer workflow (`Places`/`Things`, `4`-rung roles, `Chat Mode`, `ReturnsDoc`, `Canvas`, `Widgets`, `Inbox`, `12`-step onboarding) inside one pure-Rust `Apache-2.0` binary family.

---

## How Sharbh Surpasses or Uses This

### What Makes It Effective Today

* `Places` and `Things` unify workspace hierarchy, content, and inherited configuration in one clear mental model.
* `4`-rung roles, scoped invite links, `Chat Mode`, `ReturnsDoc`, `Handoff`, `Steps`, 6-tab `Session Info`, `Canvas`, `Inbox`, and 12-step onboarding make multiplayer agent work approachable.
* Hot-reload plugins and `search.sqlite` fast message search give builders immediate feedback.

### How Sharbh Outperforms or Uses It

* **Native 3-OS GPUI + native iOS/Android + `0 B JS` Web:** Ships desktop (`srx-ui`), Web (`srx-web`), SSH TUI (`srx-tui`), CLI (`srx`), TV kiosk, and native SwiftUI/Compose (`srx-mobile` frozen 8-symbol C-ABI) inside the `44` pure-Rust runtime crates after the lean `v0.1.0` cut.
* **Immutable kernel security:** Enforces `Cedar` policies, OS sandboxes, hash-chained `srx-audit.db` receipts, `LinearSecretMatcher` scrubbing, DNS-rebinding `Host` checks, and tighten-only untrusted repo precedence.
* **Zero SaaS lock-in and zero JS runtime:** Keeps `AirgapLocal` default with opt-in self-hosted `srx-relay`, declarative `0 B JS` widgets, and `WASI 0.3` plugins instead of Node.js, `sw.js`, or arbitrary iframe JavaScript.

### Structural Weaknesses Sharbh Refuses to Inherit

* Never require Node.js, TypeScript, WebKit, or WebView2 inside core server or desktop runtimes.
* Never store unencrypted vault keys on disk or put session secrets inside browser Service Workers or Web Storage.
* Never allow arbitrary `npm:` install scripts, arbitrary iframe JavaScript widgets, or self-elevating agent `Admin` rights.

---

## Primary Sources

* [Pi Roam Official Site](https://pi.dev/roam)
* [earendil-works/pi `apps/roam`](https://github.com/earendil-works/pi/tree/main/apps/roam)
* [Pi Roam Download Matrix](https://pi.dev/download)
* [Pi Roam Setup Docs](https://docs.earendil.com/pi/latest/roam)

---

## Cross-References

* [Pi CLI Dossier](../pi/README.md)
* [Sharbh Pi Roam Parity Design](../../design/roam.md)
* [ADE Landscape Matrix](../../design/landscape.md)
* [Feature Freeze Ledger](../../features/freeze.md)
* [Dossier Catalog](../README.md)
