#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-bench-e2e-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)
            .unwrap_or_else(|err| panic!("failed to create {}: {err}", path.display()));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(CLI)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn {CLI} {args:?}: {err}"))
}

fn stdout_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON stdout {stdout:?}: {err}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn scaffold_fixture(temp: &TempDir) -> PathBuf {
    let root = temp.path().join("plugin");
    let root_str = root.to_string_lossy().into_owned();
    let output = run_cli(&["scaffold", "demo-plugin", "--out", &root_str]);
    assert!(
        output.status.success(),
        "scaffold failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    root
}

fn assert_validation_error(args: &[&str], expected_message: &str) {
    let output = run_cli(args);
    assert!(
        !output.status.success(),
        "expected failure for {args:?}, stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = stderr_text(&output);
    assert!(
        stderr.contains(expected_message),
        "expected stderr to contain {expected_message:?}, got {stderr:?}"
    );
}

#[test]
fn bench_argument_validation_reports_clear_errors() {
    assert_validation_error(&["bench"], "bench requires <plugin_dir>");
    assert_validation_error(
        &["bench", "/definitely/not/a/plugin", "--ticks", "0"],
        "ticks must be greater than 0",
    );
    assert_validation_error(
        &[
            "bench",
            "/definitely/not/a/plugin",
            "--events-per-tick",
            "0",
        ],
        "events_per_tick must be greater than 0",
    );
    assert_validation_error(
        &["bench", "/definitely/not/a/plugin", "--slo-p99-ms", "-1"],
        "slo_p99_ms must be a finite positive number",
    );
}

#[test]
fn bench_cli_passes_slo_and_fails_tiny_slo() {
    let temp = TempDir::new("live");
    let root = scaffold_fixture(&temp);
    let root_str = root.to_string_lossy().into_owned();

    let passing = run_cli(&[
        "bench",
        &root_str,
        "--ticks",
        "3",
        "--events-per-tick",
        "4",
        "--slo-p99-ms",
        "250",
        "--slo-max-ms",
        "250",
    ]);
    assert!(
        passing.status.success(),
        "bench failed: stdout {}\nstderr {}",
        String::from_utf8_lossy(&passing.stdout),
        String::from_utf8_lossy(&passing.stderr)
    );
    let report = stdout_json(&passing);
    assert_eq!(report["ok"], Value::Bool(true), "{report}");
    assert_eq!(report["ticks"], 3, "{report}");
    assert_eq!(report["events_per_tick"], 4, "{report}");
    assert_eq!(report["target_tps"], 20, "{report}");
    assert_eq!(report["cadence_ms"].as_f64(), Some(50.0), "{report}");
    assert!(
        report["events_dispatched"].as_u64().unwrap_or(0) >= 12,
        "{report}"
    );
    assert!(
        report["commands_dispatched"].as_u64().unwrap_or(0) >= 1,
        "{report}"
    );
    assert_eq!(report["dropped"], 0, "{report}");
    assert_eq!(report["errors"], Value::Array(Vec::new()), "{report}");
    assert_eq!(
        report["slo_violations"],
        Value::Array(Vec::new()),
        "{report}"
    );
    if cfg!(target_os = "linux") {
        let vm_hwm_mib = report["vm_hwm_mib"].as_f64().unwrap_or(0.0);
        assert!(vm_hwm_mib > 0.0, "expected positive vm_hwm_mib: {report}");
    }

    let failing = run_cli(&[
        "bench",
        &root_str,
        "--ticks",
        "3",
        "--events-per-tick",
        "4",
        "--slo-p99-ms",
        "0.000001",
        "--slo-max-ms",
        "0.000001",
    ]);
    assert_eq!(
        failing.status.code(),
        Some(1),
        "expected exit 1: stdout {}\nstderr {}",
        String::from_utf8_lossy(&failing.stdout),
        String::from_utf8_lossy(&failing.stderr)
    );
    let report = stdout_json(&failing);
    assert_eq!(report["ok"], Value::Bool(false), "{report}");
    let violations = report["slo_violations"]
        .as_array()
        .unwrap_or_else(|| panic!("slo_violations is not an array: {report}"));
    assert!(!violations.is_empty(), "expected SLO violations: {report}");
    assert!(
        violations.iter().any(|violation| {
            violation
                .as_str()
                .is_some_and(|text| text.contains("mspt_p99_ms") || text.contains("mspt_max_ms"))
        }),
        "expected violation mentioning mspt_p99_ms or mspt_max_ms: {violations:?}"
    );
}
