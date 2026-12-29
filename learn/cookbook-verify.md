---
diataxis: howto
scope: shipped_001
paths:
  - "Cargo.toml"
  - "research/catalog.yaml"
symbols:
  - "cargo xtask docs check"
  - "cargo xtask validate"
  - "cargo xtask learn"
diagnostics:
  - "STE-001"
---
# Cookbook: Verify Docs, Integrity, and Katas

* **Author:** Sarvex Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-27
* **Version:** `0.0.1`
* **Status:** Active
* **Standard:** ASD-STE100 Issue 9

Use this cookbook to verify documentation rules, repository integrity, audit summaries, and onboarding katas.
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

Confirm ASD-STE100 style rules, headers, and generated sync markers:

```sh verify=cmd
cargo xtask docs check
```

## Step 2: Run Workspace Validation

Run lint, documentation, research, and integrity checks offline:

```sh verify=cmd
cargo xtask validate
```

## Step 3: Print Read-Only Audit Summary

Inspect local confinement and audit ledger status:

```sh verify=cmd
cargo run -p srx -- audit report
```

## Step 4: List Onboarding Katas

List all offline `rustc_test` katas registered in `learn/katas.yaml`:

```sh verify=cmd
cargo xtask learn list
```

## Next Steps

* Practice [Onboarding Katas](./katas.yaml) in `.srx/learn-scratch/`.
* Continue to [Cookbook: Site](./cookbook-site.md) or return to the [Sharbh Learning Hub](./README.md).
