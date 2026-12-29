#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-server-build-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap_or_else(|err| panic!("create temp dir: {err}"));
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

fn manifest() -> String {
    format!(
        "schema = 1\n\
\n\
[server]\n\
version = \"v0.9.0\"\n\
channel = \"pinned\"\n\
commit = \"{COMMIT}\"\n\
minecraft = \"26.3\"\n\
target = \"x86_64-unknown-linux-gnu\"\n\
profile = \"server\"\n\
game_files = \"owner-supplied\"\n\
\n\
[bridge]\n\
version = \"0.9.0\"\n\
sdk = \"8.2.0\"\n\
source = \"release\"\n\
commit = \"\"\n\
sha256 = \"{SHA_A}\"\n\
enabled = true\n\
\n\
[[plugins]]\n\
id = \"sunrise-perms\"\n\
version = \"0.2.0\"\n\
source = \"catalog\"\n\
sha256 = \"{SHA_A}\"\n\
commit = \"\"\n\
enabled = true\n\
\n\
[[plugins]]\n\
id = \"sunrise-essentials\"\n\
version = \"0.2.0\"\n\
source = \"catalog\"\n\
sha256 = \"{SHA_A}\"\n\
commit = \"\"\n\
enabled = false\n\
\n\
[panel]\n\
include = true\n\
version = \"0.1.0\"\n\
profile = \"web+pwa\"\n\
bind = \"127.0.0.1:8130\"\n\
tls = \"tailscale\"\n\
allow_public = false\n\
\n\
[security]\n\
require_signatures = true\n\
require_sha256 = true\n\
allow_wasm = false\n\
provenance = \"github-oidc\"\n\
sbom = true\n\
signers = [\"ed25519:abc123\"]\n\
offline = false\n"
    )
}

fn write_manifest(dir: &Path, content: &str) -> PathBuf {
    let path = dir.join("sunrise-server.toml");
    fs::write(&path, content).unwrap_or_else(|err| panic!("write manifest: {err}"));
    path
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

fn run_plan(manifest_path: &Path) -> (Output, Value) {
    let path = manifest_path.to_string_lossy().into_owned();
    let output = run_cli(&["server-build", &path, "--plan"]);
    let json = stdout_json(&output);
    (output, json)
}

fn error_codes(json: &Value) -> Vec<String> {
    json["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .filter_map(|error| error["code"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn plan_is_valid_and_deterministic() {
    let temp = TempDir::new("plan");
    let manifest_path = write_manifest(temp.path(), &manifest());
    let (output, first) = run_plan(&manifest_path);
    assert!(
        output.status.success(),
        "plan failed: {first}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(first["ok"], Value::Bool(true));
    assert_eq!(first["schema"], 1);
    assert_eq!(first["manifest_sha256"].as_str().map(str::len), Some(64));
    assert_eq!(
        first["selected_plugins"],
        serde_json::json!(["sunrise-perms"])
    );
    assert_eq!(
        first["disabled_plugins"],
        serde_json::json!(["sunrise-essentials"])
    );
    let ids: Vec<&str> = first["plugins"]
        .as_array()
        .expect("plugins array")
        .iter()
        .filter_map(|plugin| plugin["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["sunrise-essentials", "sunrise-perms"]);
    assert_eq!(first["lock"]["status"], "missing");
    assert!(first["checksums"]["plugins"]["sunrise-perms"].is_string());

    let second_output = run_cli(&["server-build", &manifest_path.to_string_lossy(), "--plan"]);
    assert!(second_output.status.success());
    assert_eq!(stdout_json(&second_output), first);
}

#[test]
fn unknown_fields_and_bad_values_fail_closed() {
    let temp = TempDir::new("invalid");
    let unknown = manifest() + "unknown_top = 1\n";
    let path = write_manifest(temp.path(), &unknown);
    let (output, json) = run_plan(&path);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json["ok"], Value::Bool(false));
    assert!(error_codes(&json).contains(&"E_MANIFEST_SCHEMA".to_owned()));

    let bad_sha = manifest().replacen(SHA_A, "not-a-sha", 1);
    let path = write_manifest(temp.path(), &bad_sha);
    let (output, json) = run_plan(&path);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_SHA256_MISMATCH".to_owned()));

    let missing_plugin_sha = manifest().replace(
        &format!("sha256 = \"{SHA_A}\"\ncommit = \"\"\nenabled = true"),
        "sha256 = \"\"\ncommit = \"\"\nenabled = true",
    );
    let path = write_manifest(temp.path(), &missing_plugin_sha);
    let (output, json) = run_plan(&path);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_SHA256_MISMATCH".to_owned()));

    let duplicate = format!(
        "{}\n[[plugins]]\nid = \"sunrise-perms\"\nversion = \"0.2.0\"\nsource = \"catalog\"\nsha256 = \"{SHA_A}\"\n",
        manifest()
    );
    let path = write_manifest(temp.path(), &duplicate);
    let (output, json) = run_plan(&path);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_PLUGIN_DUPLICATE".to_owned()));

    let local = manifest().replace(
        "id = \"sunrise-essentials\"\nversion = \"0.2.0\"\nsource = \"catalog\"",
        "id = \"sunrise-essentials\"\nversion = \"0.2.0\"\nsource = \"local\"",
    );
    let path = write_manifest(temp.path(), &local);
    let output = run_cli(&[
        "server-build",
        &path.to_string_lossy(),
        "--plan",
        "--release",
    ]);
    let json = stdout_json(&output);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_PLUGIN_LOCAL_IN_RELEASE".to_owned()));
}

#[test]
fn wasm_is_rejected_with_dedicated_exit_code() {
    let temp = TempDir::new("wasm");
    let wasm = manifest().replace("allow_wasm = false", "allow_wasm = true");
    let path = write_manifest(temp.path(), &wasm);
    let (output, json) = run_plan(&path);
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(json["ok"], Value::Bool(false));
    assert!(error_codes(&json).contains(&"E_WASM_FORBIDDEN".to_owned()));

    let unknown_wasm = manifest() + "\n[wasm]\nenabled = true\n";
    let path = write_manifest(temp.path(), &unknown_wasm);
    let output = run_cli(&["server-build", &path.to_string_lossy(), "--validate-only"]);
    assert!(!output.status.success());
}

#[test]
fn emit_project_is_deterministic_and_verifies_manifest_hash() {
    let temp = TempDir::new("emit");
    let manifest_path = write_manifest(temp.path(), &manifest());
    let manifest_arg = manifest_path.to_string_lossy().into_owned();
    let project_a = temp.path().join("project-a");
    let project_b = temp.path().join("project-b");
    let project_a_arg = project_a.to_string_lossy().into_owned();
    let project_b_arg = project_b.to_string_lossy().into_owned();

    let output_a = run_cli(&[
        "server-build",
        &manifest_arg,
        "--emit-project",
        &project_a_arg,
        "--no-compile",
    ]);
    assert!(
        output_a.status.success(),
        "emit failed: {}",
        String::from_utf8_lossy(&output_a.stderr)
    );
    let json_a = stdout_json(&output_a);
    assert_eq!(json_a["emitted"]["compiled"], Value::Bool(false));
    let output_b = run_cli(&[
        "server-build",
        &manifest_arg,
        "--emit-project",
        &project_b_arg,
        "--no-compile",
    ]);
    assert!(output_b.status.success());

    for rel in [
        "Cargo.toml",
        "src/main.rs",
        "manifest.sha256",
        "server.toml",
        "sunrise-mods.txt",
    ] {
        let bytes_a = fs::read(project_a.join(rel)).expect("file a");
        let bytes_b = fs::read(project_b.join(rel)).expect("file b");
        assert_eq!(bytes_a, bytes_b, "emitted {rel} differs between runs");
    }
    let main_rs = fs::read_to_string(project_a.join("src/main.rs")).expect("main.rs");
    assert!(main_rs.contains("sunrise-perms"));
    assert!(!main_rs.contains("sunrise-essentials"));
    let server_toml = fs::read_to_string(project_a.join("server.toml")).expect("server.toml");
    for section in ["[server]", "[world]", "[properties]", "[engine]"] {
        assert!(
            server_toml.contains(section),
            "missing {section}: {server_toml}"
        );
    }
    assert!(project_a.join("sunrise-mods").is_dir());
    let mods = fs::read_to_string(project_a.join("sunrise-mods.txt")).expect("mods txt");
    assert!(mods.contains("mod.sunrise-perms:true"));
    assert!(!mods.contains("sunrise-essentials"));
    let files = json_a["emitted"]["files"]
        .as_array()
        .expect("emitted files");
    assert!(files.iter().any(|file| file == "server.toml"));
    assert!(files.iter().any(|file| file == "sunrise-mods/"));
    let manifest_sha = fs::read_to_string(project_a.join("manifest.sha256")).expect("sha");
    let digest = manifest_sha.split_whitespace().next().expect("digest");
    assert_eq!(Some(digest), json_a["manifest_sha256"].as_str());
    assert!(manifest_sha.ends_with("  sunrise-server.toml\n"));
}

#[test]
fn lock_and_artifact_digest_checks_fail_closed() {
    let temp = TempDir::new("lock");
    let manifest_path = write_manifest(temp.path(), &manifest());
    let manifest_arg = manifest_path.to_string_lossy().into_owned();
    let lock_path = temp.path().join("sunrise-server.lock");
    fs::write(&lock_path, "manifest_sha256 = \"deadbeef\"\n").unwrap();
    let (output, json) = run_plan(&manifest_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_LOCK_STALE".to_owned()));

    let relock_output = run_cli(&["server-build", &manifest_arg, "--plan", "--relock"]);
    assert!(relock_output.status.success());
    let plan = stdout_json(&relock_output);
    let digest = plan["manifest_sha256"].as_str().expect("digest");
    fs::write(&lock_path, format!("manifest_sha256 = \"{digest}\"\n")).unwrap();
    let (output, json) = run_plan(&manifest_path);
    assert!(output.status.success(), "valid lock failed: {json}");
    assert_eq!(json["lock"]["status"], "valid");

    let artifacts = temp.path().join("artifacts");
    fs::create_dir_all(&artifacts).unwrap();
    fs::write(artifacts.join("sunrise-perms-0.2.0.smod"), b"").unwrap();
    let artifacts_arg = artifacts.to_string_lossy().into_owned();
    let output = run_cli(&[
        "server-build",
        &manifest_arg,
        "--plan",
        "--relock",
        "--artifacts",
        &artifacts_arg,
    ]);
    let json = stdout_json(&output);
    assert_eq!(output.status.code(), Some(2));
    assert!(error_codes(&json).contains(&"E_SHA256_MISMATCH".to_owned()));

    fs::write(artifacts.join("sunrise-sdk-bridge-0.9.0.tar.gz"), b"").unwrap();
    let correct_manifest = manifest().replacen(SHA_A, SHA_EMPTY, 1);
    let correct_manifest = correct_manifest.replacen(SHA_A, SHA_EMPTY, 1);
    write_manifest(temp.path(), &correct_manifest);
    let output = run_cli(&[
        "server-build",
        &manifest_arg,
        "--plan",
        "--relock",
        "--artifacts",
        &artifacts_arg,
    ]);
    let json = stdout_json(&output);
    assert!(output.status.success(), "verified artifacts failed: {json}");
}

#[test]
fn panel_public_emits_warning() {
    let temp = TempDir::new("panel-public");
    let text = manifest().replace("allow_public = false", "allow_public = true");
    let path = write_manifest(temp.path(), &text);
    let (output, json) = run_plan(&path);
    assert!(output.status.success());
    let warnings = json["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|warning| warning["code"] == "W_PANEL_PUBLIC")
    );
}
