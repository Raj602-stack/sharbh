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
