//! Integration tests for the `sysopt-probe` CLI binary and public library API.

use std::process::Command;
use sysopt::{IoStrategy, OptimizationReport, WorkloadKind};

fn sysopt_probe_bin() -> &'static str {
    env!("CARGO_BIN_EXE_sysopt-probe")
}

#[test]
fn test_cli_json_output_roundtrips() {
    let output = Command::new(sysopt_probe_bin())
        .args(["--path", ".", "--out", ".", "--workload", "mixed", "--json"])
        .output()
        .expect("run sysopt-probe");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("utf-8 json");
    let report: OptimizationReport =
        serde_json::from_str(&stdout).expect("valid OptimizationReport JSON");
    assert_eq!(report.plan.workload, WorkloadKind::MixedPipeline);
    assert!(report.profile.cpu.logical_cores >= 1);
    assert!(report.plan.compute_threads >= 1);
}

#[test]
fn test_cli_overrides_applied_in_json() {
    let output = Command::new(sysopt_probe_bin())
        .args([
            "--workload",
            "compute",
            "--threads",
            "2",
            "--io-strategy",
            "sequential",
            "--memory-budget-mb",
            "256",
            "--compression-level",
            "9",
            "--json",
        ])
        .output()
        .expect("run sysopt-probe with overrides");

    assert!(output.status.success());
    let report: OptimizationReport =
        serde_json::from_slice(&output.stdout).expect("valid OptimizationReport JSON");
    assert_eq!(report.plan.workload, WorkloadKind::ComputeBound);
    assert_eq!(report.plan.compute_threads, 2);
    assert_eq!(report.plan.io_strategy, IoStrategy::Sequential);
    assert_eq!(report.plan.io_concurrency, 1);
    assert_eq!(report.plan.memory_budget_bytes, 256 * 1024 * 1024);
    assert_eq!(report.plan.compression_level, 9);
}

#[test]
fn test_cli_human_readable_help_and_version() {
    let human = Command::new(sysopt_probe_bin())
        .output()
        .expect("run sysopt-probe human output");
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("sysopt Hardware Profile"));
    assert!(text.contains("Adaptive Execution Plan"));

    let help = Command::new(sysopt_probe_bin())
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: sysopt-probe"));

    let ver = Command::new(sysopt_probe_bin())
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn test_cli_rejects_invalid_args() {
    let bad = Command::new(sysopt_probe_bin())
        .arg("--not-a-real-flag")
        .output()
        .expect("run invalid flag");
    assert!(!bad.status.success());

    let bad_workload = Command::new(sysopt_probe_bin())
        .args(["--workload", "invalid-kind"])
        .output()
        .expect("run invalid workload");
    assert!(!bad_workload.status.success());
}
