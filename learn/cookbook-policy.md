---
diataxis: howto
scope: shipped_001
paths:
  - "Cargo.toml"
  - "crates/srx-policy/policies/baseline.cedar"
symbols:
  - "srx"
  - "cargo xtask docs check"
diagnostics:
  - "STE-001"
---
# Cookbook: Audit Policy and Verify Katas

* **Author:** Sarvex Jatasra (`sarvex.jatasra@gmail.com`)
* **Date:** 2026-12-27
* **Version:** `0.0.1`
* **Status:** Active
* **Standard:** ASD-STE100 Issue 9

Use this cookbook to preview tighten-only policy rules, scan local exposure, and verify onboarding katas.
All commands run locally with stable Rust `1.92.0+`.

## Prerequisites

* Clone `sharbh` and install stable Rust `1.92.0+`.
* Verify your Rust toolchain version first.

```sh verify=external
rustup --version
```

```sh verify=output
rustup 1.28.0
```

## Step 1: Preview Tighten-Only Configuration

Run `srx init --dry-run` to preview `.srx/policy.cedar` and `.srx/config.toml` without file writes:

```sh verify=cmd
cargo run -p srx -- init --dry-run
```

## Step 2: Scan Local Agent Exposure

Run `srx scan` on the repository root to detect key, MCP, dotenv, and sandbox risks:

```sh verify=cmd
cargo run -p srx -- scan --path .
```

## Step 3: List Onboarding Katas

List all offline `rustc_test` katas registered in `learn/katas.yaml`:

```sh verify=cmd
cargo xtask learn list
```

## Step 4: Verify Documentation Rules

Confirm ASD-STE100 style rules, headers, and generated markers:

```sh verify=cmd
cargo xtask docs check
```

## Next Steps

* Practice [Onboarding Katas](./katas.yaml) in `.srx/learn-scratch/`.
* Return to the [Sharbh Learning Hub](./README.md) or [Cookbook: Wrap](./cookbook-wrap.md).
