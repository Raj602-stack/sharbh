---
diataxis: howto
scope: shipped_001
paths:
  - "tools/srx-site/Cargo.toml"
  - "tools/srx-site/src/learn.rs"
symbols:
  - "cargo xtask site check"
  - "cargo xtask docs check"
  - "cargo xtask learn"
diagnostics:
  - "STE-001"
---
# Cookbook: Build and Verify the Static Portal

* **Author:** Sarvex Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-27
* **Version:** `0.0.1`
* **Status:** Active
* **Standard:** ASD-STE100 Issue 9

Use this cookbook to verify documentation checks, static portal targets, and all onboarding katas.
All commands run locally with stable Rust `1.92.0+`.

## Prerequisites

* Clone `sharbh` and install stable Rust `1.92.0+`.
* Check your Rust toolchain version first.

```sh verify=external
rustup --version
```

```sh verify=output
rustup 1.28.0
```

## Step 1: Verify Documentation Rules

Check ASD-STE100 headers, generated blocks, and reference links:

```sh verify=cmd
cargo xtask docs check
```

## Step 2: Check Static Portal Targets

Build and verify website and GitHub Pages static outputs offline:

```sh verify=cmd
cargo xtask site check
```

## Step 3: List Onboarding Katas

Confirm all offline `rustc_test` katas are registered:

```sh verify=cmd
cargo xtask learn list
```

## Step 4: Inspect Pending Approvals

Confirm no stale approval records remain in local state:

```sh verify=cmd
cargo run -p srx -- approval list
```

## Next Steps

* Practice [Onboarding Katas](./katas.yaml) in `.srx/learn-scratch/`.
* Return to the [Sharbh Learning Hub](./README.md) or [Cookbook: Policy](./cookbook-policy.md).
