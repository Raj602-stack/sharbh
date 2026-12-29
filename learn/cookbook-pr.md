---
diataxis: howto
scope: shipped_001
paths:
  - "tools/srx-xtask/Cargo.toml"
  - "tools/srx-site/Cargo.toml"
symbols:
  - "cargo xtask install-hooks"
  - "cargo xtask docs check"
  - "cargo xtask learn"
diagnostics:
  - "STE-001"
---
# Cookbook: Ship Your First Signed PR in 15 Minutes

* **Author:** Sarvex Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-28
* **Version:** `0.0.1`
* **Status:** Active
* **Standard:** ASD-STE100 Issue 9

Use this cookbook to prepare a clean worktree, verify local checks, and submit a signed DCO pull request.
All steps run offline with stable Rust `1.92.0+`.

## Prerequisites

* Fork and clone `Tantrh/sharbh`, then install stable Rust `1.92.0+`.
* Check your Rust toolchain version first.

```sh verify=external
rustup --version
```

```sh verify=output
rustup 1.28.0
```

## Step 1: Create a Clean Branch and Enable Hooks

Create a feature branch or dedicated worktree, then install repository Git hooks:

```sh verify=cmd
cargo xtask install-hooks
```

Check your contributor identity for the DCO `Signed-off-by:` trailer:

```sh verify=external
git config user.name
git config user.email
```

## Step 2: Verify Documentation Rules

Check ASD-STE100 headers, generated sync blocks, and reference links before you commit:

```sh verify=cmd
cargo xtask docs check
```

## Step 3: List Onboarding Katas

Confirm all offline `rustc_test` katas are registered:

```sh verify=cmd
cargo xtask learn list
```

## Step 4: Check Excluded Tooling Crates

Build and test `tools/srx-xtask` or `tools/srx-site` directly with `--manifest-path`:

```sh verify=external
cargo test --manifest-path tools/srx-site/Cargo.toml --lib
```

## Step 5: Commit with DCO Sign-Off

Stage only your owned files and commit with `-s`:

```sh verify=external
git add <owned-paths>
git commit -s -m "docs(learn): describe your change"
```

Push your branch to your fork and open a pull request on GitHub.

## Next Steps

* Practice [Onboarding Katas](./katas.yaml) in `.srx/learn-scratch/`.
* Return to the [Sharbh Learning Hub](./README.md) or [Cookbook: Verify](./cookbook-verify.md).
