#![forbid(unsafe_code)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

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
            "sunrise-plugin-launcher-e2e-{label}-{}-{unique}",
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

fn mutate_file(path: &Path, from: &str, to: &str) {
    let content = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let mutated = content.replace(from, to);
    assert_ne!(
        content,
        mutated,
        "expected pattern {from:?} in {}",
        path.display()
    );
    fs::write(path, mutated)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", path.display()));
}

fn write_tampered_smod(root: &Path, out: &Path) {
    let file = fs::File::create(out)
        .unwrap_or_else(|err| panic!("failed to create {}: {err}", out.display()));
    let mut zip = ZipWriter::new(file);
    let read = |name: &str| {
        fs::read(root.join(name))
            .unwrap_or_else(|err| panic!("failed to read fixture file {name}: {err}"))
    };
    let entries: Vec<(&str, Vec<u8>)> = vec![
        ("sunrise-mod.toml", read("sunrise-mod.toml")),
        ("Cargo.toml", read("Cargo.toml")),
        ("Cargo.lock", read("Cargo.lock")),
        ("README.md", read("README.md")),
        ("src/lib.rs", read("src/lib.rs")),
        ("LICENSE", Vec::new()),
        ("libdemo_plugin.so", b"fake-cdylib-bytes".to_vec()),
    ];
    for (name, bytes) in entries {
        zip.start_file(name, SimpleFileOptions::default())
            .unwrap_or_else(|err| panic!("failed to start entry {name}: {err}"));
        zip.write_all(&bytes)
            .unwrap_or_else(|err| panic!("failed to write entry {name}: {err}"));
    }
    zip.finish()
        .unwrap_or_else(|err| panic!("failed to finish archive {}: {err}", out.display()));
}

#[test]
fn scaffolded_plugin_passes_check_and_doctor_without_cargo() {
    let temp = TempDir::new("positive");
    let root = scaffold_fixture(&temp);

    let (check_output, check_json) = run_check(&root);
    assert!(
        check_output.status.success(),
        "check failed: {check_json}\nstderr: {}",
        String::from_utf8_lossy(&check_output.stderr)
    );
    assert_eq!(check_json["ok"], Value::Bool(true), "{check_json}");
    assert!(
        failed_check_names(&check_json).is_empty(),
        "failed checks: {:?}",
        failed_check_names(&check_json)
    );

    let root_str = root.to_string_lossy().into_owned();
    let doctor_output = run_cli(&["doctor", &root_str]);
    let doctor_json = stdout_json(&doctor_output);
    assert!(
        doctor_output.status.success(),
        "doctor failed: {doctor_json}\nstderr: {}",
        String::from_utf8_lossy(&doctor_output.stderr)
    );
    assert_eq!(doctor_json["ok"], Value::Bool(true), "{doctor_json}");
}

#[test]
fn empty_license_fails_check() {
    let temp = TempDir::new("empty-license");
    let root = scaffold_fixture(&temp);
    fs::write(root.join("LICENSE"), "").unwrap_or_else(|err| panic!("{err}"));

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        failed_check_names(&report)
            .iter()
            .any(|name| name == "license"),
        "failed checks: {:?}",
        failed_check_names(&report)
    );
    assert!(
        diagnostic_codes(&report)
            .iter()
            .any(|code| code == "E_LAUNCHER_LICENSE_INVALID"),
        "diagnostics: {report}"
    );
}

#[test]
fn readme_missing_clean_room_wording_fails_check() {
    let temp = TempDir::new("bad-readme");
    let root = scaffold_fixture(&temp);
    fs::write(
        root.join("README.md"),
        "# Demo Plugin\n\nA Sunrise plugin.\n",
    )
    .unwrap_or_else(|err| panic!("{err}"));

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        failed_check_names(&report)
            .iter()
            .any(|name| name == "readme_clean_room"),
        "failed checks: {:?}",
        failed_check_names(&report)
    );
}

#[test]
fn wrong_manifest_capabilities_fail_check() {
    let temp = TempDir::new("wrong-capabilities");
    let root = scaffold_fixture(&temp);
    mutate_file(
        &root.join("sunrise-mod.toml"),
        "capabilities = [\"registries\"]",
        "capabilities = [\"registries\", \"commands\"]",
    );

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        diagnostic_codes(&report)
            .iter()
            .any(|code| code == "E_LAUNCHER_CAPABILITIES"),
        "diagnostics: {report}"
    );
}

#[test]
fn wrong_manifest_api_fails_check() {
    let temp = TempDir::new("wrong-api");
    let root = scaffold_fixture(&temp);
    mutate_file(
        &root.join("sunrise-mod.toml"),
        "api = \"0.2\"",
        "api = \"0.3\"",
    );

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        diagnostic_codes(&report)
            .iter()
            .any(|code| code == "E_LAUNCHER_API"),
        "diagnostics: {report}"
    );
}

#[test]
fn path_sdk_dependency_fails_check() {
    let temp = TempDir::new("path-dep");
    let root = scaffold_fixture(&temp);
    mutate_file(
        &root.join("Cargo.toml"),
        "sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }",
        "sunrise-plugin-sdk = { path = \"../sunrise-plugin-sdk\" }",
    );

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        diagnostic_codes(&report)
            .iter()
            .any(|code| code == "E_LAUNCHER_DEPENDENCY_PATH"),
        "diagnostics: {report}"
    );
}

#[test]
fn lifecycle_unwrap_and_std_fs_write_fail_check_with_ast_diagnostics() {
    let temp = TempDir::new("lifecycle");
    let root = scaffold_fixture(&temp);
    fs::write(
        root.join("src/lib.rs"),
        "#![forbid(unsafe_code)]\n\nfn on_enable() {\n    let _ = Some(1).unwrap();\n    let _ = std::fs::write(\"state.txt\", \"dirty\");\n}\n",
    )
    .unwrap_or_else(|err| panic!("{err}"));

    let (output, report) = run_check(&root);
    assert!(!output.status.success());
    assert_eq!(report["ok"], Value::Bool(false));
    let codes = diagnostic_codes(&report);
    assert!(
        codes.iter().any(|code| code == "E_LIFECYCLE_UNWRAP"),
        "diagnostics: {report}"
    );
    assert!(
        codes.iter().any(|code| code == "E_BLOCKING_FS"),
        "diagnostics: {report}"
    );
    assert!(
        failed_check_names(&report)
            .iter()
            .any(|name| name == "rust_analysis"),
        "failed checks: {:?}",
        failed_check_names(&report)
    );
}

#[test]
fn verify_tampered_smod_with_empty_license_fails() {
    let temp = TempDir::new("tampered-smod");
    let root = scaffold_fixture(&temp);
    let smod = temp.path().join("tampered.smod");
    write_tampered_smod(&root, &smod);

    let smod_str = smod.to_string_lossy().into_owned();
    let output = run_cli(&["verify", &smod_str]);
    let report = stdout_json(&output);
    assert!(
        !output.status.success(),
        "verify unexpectedly passed: {report}"
    );
    assert_eq!(report["ok"], Value::Bool(false));
    assert!(
        failed_check_names(&report)
            .iter()
            .any(|name| name == "license"),
        "missing failed license check: {report}"
    );
    let errors = report["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(
        errors
            .iter()
            .any(|error| error.contains("smod archive verification failed")),
        "errors: {errors:?}"
    );
}
