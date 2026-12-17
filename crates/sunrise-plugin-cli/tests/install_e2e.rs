#![forbid(unsafe_code)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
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
            "sunrise-plugin-install-e2e-{label}-{}-{unique}",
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

fn write_valid_smod(root: &Path, out: &Path) {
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
        ("LICENSE", read("LICENSE")),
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

fn sha256_file(path: &Path) -> String {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .unwrap_or_else(|err| panic!("failed to run sha256sum: {err}"));
    assert!(
        output.status.success(),
        "sha256sum failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_else(|| panic!("sha256sum produced no hash"))
        .to_owned()
}

fn write_catalog(path: &Path, smod_url: &str, sha256: &str) {
    let catalog = json!({
        "schema_version": 1,
        "plugins": [{
            "id": "sunrise-perms",
            "name": "Sunrise Perms",
            "category": "protection",
            "description": "Permissions plugin",
            "version": "0.1.0",
            "smod_url": smod_url,
            "sha256": sha256,
        }]
    });
    let text = serde_json::to_string_pretty(&catalog).expect("catalog JSON");
    fs::write(path, &text)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", path.display()));
}

#[test]
fn install_list_reads_local_catalog() {
    let temp = TempDir::new("list");
    let smod = temp.path().join("sunrise-perms.smod");
    fs::write(&smod, b"placeholder").expect("write smod");
    let catalog = temp.path().join("catalog.json");
    let placeholder_sha = "0".repeat(64);
    write_catalog(
        &catalog,
        &format!("file://{}", smod.display()),
        &placeholder_sha,
    );
    let catalog_str = catalog.to_string_lossy().into_owned();

    let output = run_cli(&["install", "--list", "--catalog", &catalog_str, "--json"]);
    assert!(
        output.status.success(),
        "list failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = stdout_json(&output);
    let plugins = report["plugins"].as_array().expect("plugins array");
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["id"], "sunrise-perms");
    assert_eq!(report["catalog"], catalog_str);
}

#[test]
fn install_short_alias_from_local_catalog_verifies_sha_and_smod() {
    let temp = TempDir::new("install");
    let root = scaffold_fixture(&temp);
    let source_smod = temp.path().join("sunrise-perms.smod");
    write_valid_smod(&root, &source_smod);
    let sha = sha256_file(&source_smod);
    let catalog = temp.path().join("catalog.json");
    write_catalog(&catalog, &format!("file://{}", source_smod.display()), &sha);
    let catalog_str = catalog.to_string_lossy().into_owned();
    let out_dir = temp.path().join("mods");
    let out_str = out_dir.to_string_lossy().into_owned();

    let output = run_cli(&[
        "install",
        "perms",
        "--catalog",
        &catalog_str,
        "--out",
        &out_str,
        "--json",
    ]);
    assert!(
        output.status.success(),
        "install failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = stdout_json(&output);
    assert_eq!(report["ok"], Value::Bool(true));
    assert_eq!(report["id"], "sunrise-perms");
    assert_eq!(report["sha256"], sha);
    assert_eq!(report["verified"], Value::Bool(true));

    let installed = out_dir.join("sunrise-perms.smod");
    assert_eq!(report["path"], installed.to_string_lossy().as_ref());
    assert_eq!(
        fs::read(&installed).expect("installed smod"),
        fs::read(&source_smod).expect("source smod")
    );
    let installed_str = installed.to_string_lossy().into_owned();
    let verify = run_cli(&["verify", &installed_str]);
    let verify_report = stdout_json(&verify);
    assert!(verify.status.success(), "verify failed: {verify_report}");
    assert_eq!(verify_report["ok"], Value::Bool(true));
}

#[test]
fn install_tampered_sha_fails_and_leaves_no_smod() {
    let temp = TempDir::new("tampered");
    let root = scaffold_fixture(&temp);
    let source_smod = temp.path().join("sunrise-perms.smod");
    write_valid_smod(&root, &source_smod);
    let catalog = temp.path().join("catalog.json");
    let wrong_sha = "f".repeat(64);
    write_catalog(
        &catalog,
        &format!("file://{}", source_smod.display()),
        &wrong_sha,
    );
    let catalog_str = catalog.to_string_lossy().into_owned();
    let out_dir = temp.path().join("mods");
    let out_str = out_dir.to_string_lossy().into_owned();

    let output = run_cli(&[
        "install",
        "sunrise-perms",
        "--catalog",
        &catalog_str,
        "--out",
        &out_str,
    ]);
    assert!(
        !output.status.success(),
        "tampered install unexpectedly succeeded"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("SHA-256 mismatch"),
        "expected SHA-256 mismatch in stderr, got {stderr:?}"
    );
    let leftovers: Vec<String> = fs::read_dir(&out_dir)
        .expect("out dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".smod"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "corrupt .smod left in --out: {leftovers:?}"
    );
    assert!(
        !out_dir.join("sunrise-perms.smod").exists(),
        "tampered archive must not be installed"
    );
}
