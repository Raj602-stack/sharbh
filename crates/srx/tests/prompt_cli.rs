//! Integration tests for Wave 1B `srx` CLI Quick Start, `daemon status`, and live prompt UX.

use std::process::Command;

#[test]
fn help_lists_core_eight_quick_start_commands() {
    let bin = env!("CARGO_BIN_EXE_srx");
    let out = Command::new(bin)
        .arg("--help")
        .output()
        .unwrap_or_else(|e| panic!("run srx --help: {e}"));
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "Quick Start (Core 8):",
        "srx -p",
        "srx auth",
        "srx models",
        "srx sessions",
        "srx approval",
        "srx doctor",
        "srx-ui",
    ] {
        assert!(text.contains(needle), "missing '{needle}' in help:\n{text}");
    }
}

#[test]
fn daemon_status_json_reports_not_running_on_empty_state_dir() {
    let dir = std::env::temp_dir().join(format!("srx-cli-status-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());

    let bin = env!("CARGO_BIN_EXE_srx");
    let out = Command::new(bin)
        .args(["daemon", "status", "--state-dir"])
        .arg(&dir)
        .arg("--json")
        .output()
        .unwrap_or_else(|e| panic!("run srx daemon status: {e}"));
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "parse json: {e} raw={}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    assert_eq!(val["action"], "status");
    assert_eq!(val["running"], false);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_set_egress_persists_and_config_show_reflects_it() {
    let dir = std::env::temp_dir().join(format!("srx-cli-egress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    let cfg = dir.join("config.toml");
    assert!(std::fs::write(&cfg, "# operator note\n[llm]\nkv_quant = \"q8_0\"\n").is_ok());

    let bin = env!("CARGO_BIN_EXE_srx");
    let set_cloud = Command::new(bin)
        .args(["config", "set", "egress", "cloud-proxy", "--config"])
        .arg(&cfg)
        .output()
        .unwrap_or_else(|e| panic!("run config set cloud-proxy: {e}"));
    assert!(
        set_cloud.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&set_cloud.stderr)
    );
    let body = std::fs::read_to_string(&cfg).unwrap_or_else(|e| panic!("read cfg: {e}"));
    assert!(body.contains("# operator note"));
    assert!(body.contains("kv_quant = \"q8_0\""));

    let show_cloud = Command::new(bin)
        .args(["config", "show", "--config"])
        .arg(&cfg)
        .arg("--json")
        .output()
        .unwrap_or_else(|e| panic!("run config show: {e}"));
    assert!(show_cloud.status.success());
    let val_cloud: serde_json::Value =
        serde_json::from_slice(&show_cloud.stdout).unwrap_or_else(|e| panic!("parse json: {e}"));
    assert_eq!(val_cloud["egress"], serde_json::json!(2));

    let set_local = Command::new(bin)
        .args(["config", "set", "egress", "airgap-local", "--config"])
        .arg(&cfg)
        .output()
        .unwrap_or_else(|e| panic!("run config set airgap-local: {e}"));
    assert!(set_local.status.success());
    let show_local = Command::new(bin)
        .args(["config", "show", "--config"])
        .arg(&cfg)
        .arg("--json")
        .output()
        .unwrap_or_else(|e| panic!("run config show local: {e}"));
    assert!(show_local.status.success());
    let val_local: serde_json::Value =
        serde_json::from_slice(&show_local.stdout).unwrap_or_else(|e| panic!("parse json: {e}"));
    assert_eq!(val_local["egress"], serde_json::json!(0));

    let bad = Command::new(bin)
        .args(["config", "set", "egress", "open-internet", "--config"])
        .arg(&cfg)
        .output()
        .unwrap_or_else(|e| panic!("run bad egress: {e}"));
    assert!(!bad.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn models_offline_fallback_outputs_valid_json() {
    let dir = std::env::temp_dir().join(format!("srx-cli-models-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());

    let bin = env!("CARGO_BIN_EXE_srx");
    let out = Command::new(bin)
        .args(["--state-dir"])
        .arg(&dir)
        .args(["models", "--json"])
        .output()
        .unwrap_or_else(|e| panic!("run srx models --json: {e}"));
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "parse models json: {e} raw={}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    assert!(val.is_array() || val.is_object());

    let _ = std::fs::remove_dir_all(&dir);
}
