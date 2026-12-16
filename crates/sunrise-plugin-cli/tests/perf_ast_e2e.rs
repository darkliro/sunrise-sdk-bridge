#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
const MINIMAL_CARGO_LOCK: &str =
    "version = 4\n\n[[package]]\nname = \"sunrise-plugin-sdk\"\nversion = \"8.1.2\"\n";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-perf-e2e-{label}-{}-{unique}",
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
    fs::write(root.join("Cargo.lock"), MINIMAL_CARGO_LOCK)
        .unwrap_or_else(|err| panic!("failed to write Cargo.lock: {err}"));
    root
}

fn run_check(root: &Path) -> (Output, Value) {
    let path = root.to_string_lossy().into_owned();
    let output = run_cli(&["check", &path]);
    let json = stdout_json(&output);
    (output, json)
}

fn failed_check_names(report: &Value) -> Vec<String> {
    report["checks"]
        .as_array()
        .or_else(|| report["check"]["checks"].as_array())
        .map(|checks| {
            checks
                .iter()
                .filter(|check| check["passed"] == Value::Bool(false))
                .filter_map(|check| check["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn diagnostic_codes(report: &Value) -> Vec<String> {
    report["diagnostics"]
        .as_array()
        .map(|diagnostics| {
            diagnostics
                .iter()
                .filter_map(|diagnostic| diagnostic["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn diagnostic_lines(report: &Value, code: &str) -> Vec<u64> {
    report["diagnostics"]
        .as_array()
        .map(|diagnostics| {
            diagnostics
                .iter()
                .filter(|diagnostic| diagnostic["code"].as_str() == Some(code))
                .filter_map(|diagnostic| diagnostic["line"].as_u64())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn perf_lock_and_db_open_rules_fail_check_but_on_enable_db_open_is_allowed() {
    let temp = TempDir::new("perf-rules");
    let root = scaffold_fixture(&temp);
    let source = "#![forbid(unsafe_code)]\n\
\n\
use std::sync::{Mutex, RwLock};\n\
\n\
fn on_enable() {\n\
    let _ = rusqlite::Connection::open(\"db.sqlite\");\n\
}\n\
\n\
fn tick_worker() {\n\
    let mu = Mutex::new(Vec::<u8>::new());\n\
    let rw = RwLock::new(0);\n\
    for _ in 0..2 {\n\
        if let Ok(_guard) = mu.lock() {}\n\
        if let Ok(_guard) = rw.write() {}\n\
        let _ = Connection::open(\"x\");\n\
    }\n\
}\n";
    fs::write(root.join("src/lib.rs"), source)
        .unwrap_or_else(|err| panic!("failed to write src/lib.rs: {err}"));

    let on_enable_db_open_line: u64 = source
        .lines()
        .position(|line| line.contains("rusqlite::Connection::open"))
        .expect("on_enable db open line present") as u64
        + 1;

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false), "{report}");
    let codes = diagnostic_codes(&report);
    assert!(
        codes.iter().any(|code| code == "E_PERF_LOCK_IN_LOOP"),
        "diagnostics: {report}"
    );
    assert!(
        codes.iter().any(|code| code == "E_PERF_DB_OPEN_IN_TICK"),
        "diagnostics: {report}"
    );
    assert!(
        failed_check_names(&report)
            .iter()
            .any(|name| name == "rust_analysis"),
        "failed checks: {:?}",
        failed_check_names(&report)
    );
    let db_open_lines = diagnostic_lines(&report, "E_PERF_DB_OPEN_IN_TICK");
    assert!(
        !db_open_lines.contains(&on_enable_db_open_line),
        "on_enable open line {on_enable_db_open_line} flagged: {db_open_lines:?}\nreport: {report}"
    );
}
