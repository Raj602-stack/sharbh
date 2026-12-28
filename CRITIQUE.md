# Sharbh Veteran Critique

* **Author:** Sarvex ☠ Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-28
* **Version:** `0.0.1`
* **Status:** Recorded critique
* **Standard:** ASD-STE100 Issue 9 (Simplified Technical English)

This file records the skeptical industry-veteran critique of Sharbh from 2026-12-28.
The body keeps the original critique voice.

---

I spent the last pass treating the pitch as a claim, then checking the tree, the CLI, and the live host. The short version: **the problem is real, the security instinct is right, and the project is currently a documentation and mythology machine with a large experimental binary attached.**

## Verdict

Sharbh is trying to replace Cursor, Claude Code, Zed, VS Code, tmux, Orca, OpenCode, and a CISO control plane in one Apache-2.0 Rust stack. After nine days of calendar time it has **3,939 commits**, **~900k lines of Rust**, **1,413 Markdown files**, **1,004 dossiers**, and **`VERSION 0.0.1`**. There is no signed installer, no ADEMark receipt, and no measured idle-RSS number. `plan/README.md` still says **61/61 tasks done**, including the `v1.0.0` GA epic. That dashboard is fiction.

A skeptical buyer does not buy a 76-file design index. They buy a tool that edits code, keeps secrets off the child process, and starts faster than Electron. Sharbh has not yet proved the third claim, and the first claim is buried under parity theater.

## 1. Scope is the product, and the product is unfinished

The freeze ledger locks parity with ORCA, RSCode, OpenCode, Zed, T3 Code, Sublime, Logseq, Pi Roam, and Antigravity. The CLI help lists **97 top-level commands**. The README still talks about six surfaces, TV kiosks, BLE mesh, BitTorrent blobs, post-quantum identity, arcade labs, and a `$200M` ARR enterprise horizon.

That is not a roadmap. That is a catalog of every adjacent market the author has read about.

The project’s own `design/rings.md` already diagnosed this on 26 December: 44 workspace crates, 86% of them assigned to `v0.1.0`, `VERSION` stuck at `0.0.1`, zero ADEMark receipts. Two days later the repo is still adding outliner journals, whiteboard forms, and Mandrh submodule bumps. The lean 21-crate `CUJ 1` cut exists on paper. The commit log does not behave like a team that believes it.

**What a veteran hears:** you do not have a wedge. You have a research program wearing a product costume.

## 2. The security story is the only real wedge, and this Mac already punches holes in it

I ran the local binary. `srx demo --json` passed. That proves a canned four-layer drill can emit a DSSE hash. It does not prove a developer workstation is contained.

On this host:

- `srx doctor` reports `backend: worktree-only`
- `sandbox-exec` is unavailable
- `airgap_alone: false`
- `srx wrap --dry-run` reports `enforcement=none` and `same_uid_ptrace_isolated=false`
- `srx scan` finds reachable `~/.ssh/id_ed25519`, Docker config, and GitHub credentials for any unsandboxed agent

The docs are honest in the fine print: macOS Seatbelt is `BestEffort`. The marketing line is still **“Zero leaked secrets.”** Those two sentences cannot both be the product.

Same-UID is the actual threat on a laptop. If `srxd`, the UI, the agent, and a Tier-3 child share one user, Cedar and a reverse proxy help, and they do not close the hole. The architecture docs know this. The README hero does not lead with it.

**What a CISO hears:** you built a policy costume around an OS sandbox you do not fully control, then asked me to trust a demo JSON file.

## 3. The code already looks like the architecture it claims to forbid

`P-07` wants a minimal resident kernel. `srxd` is documented as `<50 MB` idle and “zero LLM, UI, K8s, or proxy linkage.” The live file is **12,210 lines** in `crates/srxd/src/lib.rs`. Rings cited 9,901 lines on 26 December. The daemon grew after the diagnosis.

Other files that should embarrass a systems team:

| File | Lines |
| :--- | ---: |
| `crates/srx-web/src/server.rs` | 20,032 |
| `crates/srxd/src/lib.rs` | 12,210 |
| `crates/srx-store/src/kernel_db.rs` | 9,840 |
| `crates/srx/src/main.rs` | 8,000 |
| `crates/srx-llm/src/main.rs` | 7,147 |

`srx-collab-worker` still has the idle path Rings called out: join a room, then `sleep(50ms)` until timeout. `srx-dream` still presents `--self-test` as its public CLI. `LlmTransport::stream` still returns `Vec<StreamChunk>`. Goal halt still keys off the literal `"GOAL_COMPLETE"`. Kernel schema is already at **V13** while sibling Mandrh docs still freeze `srx-audit.db` at `user_version = 1`.

This is how platforms rot: the spec says microkernel, the tree grows god-files, and the next ADR adds another opcode range.

## 4. The repository cannot keep its own story straight

A veteran reads three documents and stops trusting the rest.

- `README.md` and `design/roadmap.md`: `v0.1.0` is a **38-crate** Desktop + TUI + Mobile + Verify ADE with RSCode/Zed/OpenCode/T3 parity.
- `design/rings.md` and `ADR-0034`: `v0.1.0` is a **21-crate** `L0+L1` cut, and UI parity waits.
- `plan/README.md`: every epic through `v1.0.0` is **done**.
- `specs/README.md`: still labeled **Pre-Code Freeze**.
- `CHANGELOG.md`: still narrates a 450-dossier world.
- `dossiers/README.md`: **1,004** dossiers.
- `features/unified.md`: **38,077 lines**.

When the freeze ledger, the roadmap, the lean-cut ADR, the generated backlog, and the changelog disagree, the project has lost configuration management. STE-100 headers and `srx:sync` markers do not fix that. They make the drift look official.

## 5. Process volume is substituting for product evidence

Nine days. One lead maintainer on every area in `MAINTAINERS.md`. About **3,500 commits** from one identity. Goldfish reviews, EGM swarms, six analytical frameworks on a thousand dossiers, 452 papers, 35 ADRs, a pitch deck, an investors page, LinkedIn architecture, merchandise isolation, and a 3D containment arcade.

That is a lot of ceremony for a binary that still has no measured cold start.

`design/gtm.md` marks idle RSS, activation time, and expansion as **`Unmeasured`**. That honesty is the best sentence in the GTM doc. The rest of the public surface still talks as if the budgets were a product.

A thousand dossiers do not make a terminal. A Cedar invariant does not make an editor. A DSSE receipt from `srx demo` does not make a daily driver.

## 6. The commercial plan is a second company sitting on a first product that does not exist

`design/business.md` and `design/enterprise.md` describe Regime 1 bootstrapping, Regime 2 `$20M–$200M` ARR, OrgMdm packs, SOC 2 evidence, Gateway routing, and a private `sharbh-enterprise` repo after Pilot #1 signs an LOI.

There is no Pilot #1 in this tree. There is no packaged runtime. There is no customer. Writing a five-horizon enterprise architecture before `0.1.0-alpha` is how founders rehearse a company instead of shipping a binary.

The intended land wedge is actually sane: wrap Claude Code / Codex / OpenCode, strip ambient secrets, prove containment offline. That wedge dies the moment the same repo also promises Zed parity, a TV wallboard, and a federated marketplace.

## 7. Clean-room purity is a real constraint, and also a hiding place

Apache-2.0, DCO-only, SPDX allowlist, no copyleft linkage: that is adult supply-chain hygiene. It is also expensive. Rebuilding Zed, VS Code, tmux, and Orca clean-room, in Rust, across six surfaces, is a multi-year program for a funded team. Doing it in nine days produces either stubs, ports with new names, or both.

Vendored `gpui_platform_apple` and `zed-font-kit` patches already sit in `vendor/`. The desktop story depends on Zed’s UI stack while the marketing story says first-party replacement. That is a normal engineering choice. It is a bad slogan.

## What is actually good

A fair veteran does not pretend the whole thing is empty.

- The failure modes in the README are the right ones: Electron RAM, token tax, secret inheritance, test cheating, Docker lock-in.
- Fail-closed defaults, scoped proxy injection, taint gates, hidden holdouts, and CAS undo are the correct security shape.
- `srx scan`, `srx wrap`, and `srx demo` are a plausible first product if the rest of the cathedral were frozen.
- The project does label some claims `Unmeasured` and `BestEffort`. That is rarer than it should be.
- `design/rings.md` is the first document that sounds like someone looked at the tree and got angry.

Those are the seeds of a company. They are currently buried under a mythology stack: Trika, Vyuha, Manikya, Padmaraga, Trishula axes, Eight Flight Rules, 90/10 Act-1/Act-2, and a pronunciation guide.

## What I would do if this landed on my desk

1. Freeze every parity epic. No Zed, no RSCode, no Roam, no TV, no arcade, no Mandrh coupling.
2. Ship one binary path: `srx wrap -- claude` / `codex` / `opencode`, with a receipt a skeptic can rerun.
3. Publish measured numbers on one Mac and one Linux box: idle RSS, cold start, secret-canary result, same-UID residual risk.
4. Split or quarantine the 8k–20k line files before adding another opcode.
5. Make `plan/`, `README.md`, `roadmap.md`, and `rings.md` tell the same `v0.1.0` story, or delete the ones that lie.
6. Stop writing enterprise ARR documents until a stranger can install the tool without cloning the universe.

Until that happens, I would not adopt Sharbh, I would not fund it, and I would not put it in front of a CISO. I would watch the wrap-and-contain wedge, and I would ignore the rest of the Vyuha until that wedge has users who did not write the repo.
