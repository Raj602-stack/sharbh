# Sharbh Learning Hub

* **Author:** Sarvex Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-26
* **Version:** `0.0.1`
* **Status:** Active
* **Standard:** ASD-STE100 Issue 9

Choose the entry door that matches your goal today.

## Three Entry Doors

| Goal | First Step | Next Link |
| :--- | :--- | :--- |
| **Run it in 5 minutes** | Run `cargo run -p srx -- demo --json` offline. | [quickstart.md](./quickstart.md) |
| **Practice local katas** | Run `cargo xtask learn list` in `.srx/learn-scratch/` (not an OS sandbox). | [katas.yaml](./katas.yaml) |
| **Submit your first PR** | Fork on GitHub, run `cargo xtask install-hooks`, and commit with `git commit -s`. | [CONTRIBUTING.md](../CONTRIBUTING.md) |
| **Work with an AI agent** | Open the repo in your agent runtime and run `/onboard` or `/start <slug>`. | [.agents/doors/onboard.md](../.agents/doors/onboard.md) |

## Plain-English Key Terms

| Term | Meaning |
| :--- | :--- |
| **Vyuha** | Four sibling repos under `Tantrh`: `sharbh` (ADE), `shulni` (language), `prangri` (GUI toolkit), and `mandrh` (agentic OS). |
| **Trika** | Three standalone repos: `sharbh` (agent environment), `prangri` (GUI toolkit), and `shulni` (systems language). |
| **DCO (`Signed-off-by:`)** | Commit trailer confirming `Apache-2.0` contribution rights with zero CLA. |
| **Cedar** | Fail-closed policy engine (`cedar-policy`) enforcing allow and forbid rules on agent actions. |
| **CAS** | Content-Addressable Storage recording immutable files and agent snapshots by hash. |
| **ASD-STE100** | Simplified Technical English Issue 9 style standard for authored documentation. |
| **Stage-8 Arcade** | Existing 18 procedural WebGL2 triage games in `srx-arcade` (frozen in maintenance mode). |
| **Tier-2 Flagship** | Excluded clean-room WebGL2 PBR multi-genre games defined in [design/flagship.md](../design/flagship.md). |

## Role Handbooks

| Guide | Audience | Focus |
| :--- | :--- | :--- |
| [quickstart.md](./quickstart.md) | New users and evaluators | One offline smoke command in under 5 minutes. |
| [cookbook-wrap.md](./cookbook-wrap.md) | New users and evaluators | Run `srx doctor`, `srx demo --json`, and `srx wrap` offline. |
| [cookbook-policy.md](./cookbook-policy.md) | Security and policy contributors | Inspect `baseline.cedar`, preview `srx init`, and verify katas offline. |
| [cookbook-verify.md](./cookbook-verify.md) | All contributors | Verify docs, research citations, flagship budgets, and all katas. |
| [cookbook-site.md](./cookbook-site.md) | Web and portal contributors | Verify agent sync, docs checks, and `srx-site` unit tests locally. |
| [cookbook-pr.md](./cookbook-pr.md) | First-time contributors | Create a branch, run hooks, verify katas, and open a DCO PR in 15 minutes. |
| [troubleshooting.md](./troubleshooting.md) | All contributors | Four-part cards for DCO hooks, `STE-001`, `SRX_NO_PREBUILT`, and macOS posture. |
| [intern.md](./intern.md) | New contributors | Local-first mental model, verdict tiers, and safe fork PR loop. |
| [developer.md](./developer.md) | Runtime and policy engineers | Prompt budgets, `/undo` checkpoints, and Cedar policy rules. |
| [architect.md](./architect.md) | Systems architects | Four-plane isolation, IPC contracts, ADRs, and blind relay. |
| [manager.md](./manager.md) | Product and engineering leads | Release roadmap, crate partition, and license boundaries. |

## Sibling Vyuha Repositories (Active Pointers)

* **Prangri (`pn` GUI toolkit):** [Tantrh/prangri](https://github.com/Tantrh/prangri) | [prangri.dev/learn/](https://prangri.dev/learn/)
* **Shulni (`sn` systems language):** [Tantrh/shulni](https://github.com/Tantrh/shulni) | [shulni.dev/learn/](https://shulni.dev/learn/)
* **Mandrh (`mn` agentic OS):** [Tantrh/mandrh](https://github.com/Tantrh/mandrh) | [mandrh.dev/learn/](https://mandrh.dev/learn/)
