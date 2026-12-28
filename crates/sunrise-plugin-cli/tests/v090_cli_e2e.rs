#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
const SUNRISE_REV: &str = "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-v090-{label}-{}-{unique}",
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

fn manifest(id: &str, extra: &str) -> String {
    format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n{extra}\n[native]\ngame = \"26.3\"\nsunrise = \"{SUNRISE_REV}\"\n"
    )
}

fn write_plugin(root: &Path, id: &str, extra: &str) {
    fs::create_dir_all(root.join("src")).unwrap_or_else(|err| panic!("mkdir: {err}"));
    fs::write(root.join("sunrise-mod.toml"), manifest(id, extra))
        .unwrap_or_else(|err| panic!("write manifest: {err}"));
}

fn graph_check(path: &Path) -> (Output, Value) {
    let path_str = path.to_string_lossy().into_owned();
    let output = run_cli(&["check", "--graph", &path_str]);
    let json = stdout_json(&output);
    (output, json)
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

#[test]
fn service_graph_validates_depends_soft_depends_cycles_and_service_contracts() {
    let workspace = TempDir::new("service-graph");
    let base = workspace.path();

    write_plugin(
        &base.join("provider"),
        "service_provider",
        "[[provides]]\nname = \"economy\"\nversion = \"1.2\"\n",
    );
    write_plugin(
        &base.join("consumer"),
        "service_consumer",
        "depends = [\"service_provider\"]\nsoft_depends = [\"service_provider\"]\n[[requires]]\nname = \"economy\"\nversion = \"1.0\"\n",
    );
    let (output, json) = graph_check(base);
    assert!(
        output.status.success(),
        "graph should pass: {json}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(json["ok"], Value::Bool(true));
    assert_eq!(json["plugins"].as_array().map(Vec::len), Some(2));
    let order: Vec<&str> = json["load_order"]
        .as_array()
        .unwrap_or_else(|| panic!("missing load_order: {json}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let provider_pos = order
        .iter()
        .position(|id| *id == "service_provider")
        .unwrap();
    let consumer_pos = order
        .iter()
        .position(|id| *id == "service_consumer")
        .unwrap();
    assert!(provider_pos < consumer_pos, "order: {order:?}");

    let missing = TempDir::new("service-graph-missing");
    write_plugin(
        &missing.path().join("consumer"),
        "lonely",
        "depends = [\"ghost\"]\n",
    );
    let (output, json) = graph_check(missing.path());
    assert!(!output.status.success());
    assert_eq!(json["ok"], Value::Bool(false));
    assert!(diagnostic_codes(&json).contains(&"E_GRAPH_MISSING_DEPENDS".to_owned()));

    let hard_cycle = TempDir::new("service-graph-hard-cycle");
    write_plugin(
        &hard_cycle.path().join("a"),
        "alpha",
        "depends = [\"beta\"]\n",
    );
    write_plugin(
        &hard_cycle.path().join("b"),
        "beta",
        "depends = [\"alpha\"]\n",
    );
    let (output, json) = graph_check(hard_cycle.path());
    assert!(!output.status.success());
    assert!(diagnostic_codes(&json).contains(&"E_GRAPH_CYCLE".to_owned()));

    let soft_cycle = TempDir::new("service-graph-soft-cycle");
    write_plugin(
        &soft_cycle.path().join("a"),
        "alpha",
        "soft_depends = [\"beta\"]\n",
    );
    write_plugin(
        &soft_cycle.path().join("b"),
        "beta",
        "soft_depends = [\"alpha\"]\n",
    );
    let (output, json) = graph_check(soft_cycle.path());
    assert!(!output.status.success());
    let cycle_diags: Vec<&str> = json["diagnostics"]
        .as_array()
        .unwrap_or_else(|| panic!("diagnostics: {json}"))
        .iter()
        .filter(|diagnostic| diagnostic["code"] == "E_GRAPH_CYCLE")
        .filter_map(|diagnostic| diagnostic["message"].as_str())
        .collect::<Vec<_>>();
    assert!(!cycle_diags.is_empty(), "expected soft cycle: {json}");

    let mismatch = TempDir::new("service-graph-mismatch");
    write_plugin(
        &mismatch.path().join("provider"),
        "provider",
        "[[provides]]\nname = \"economy\"\nversion = \"1.0\"\n",
    );
    write_plugin(
        &mismatch.path().join("consumer"),
        "consumer",
        "depends = [\"provider\"]\n[[requires]]\nname = \"economy\"\nversion = \"2.0\"\n",
    );
    let (output, json) = graph_check(mismatch.path());
    assert!(!output.status.success());
    assert_eq!(json["ok"], Value::Bool(false));
    assert!(diagnostic_codes(&json).contains(&"E_GRAPH_SERVICE_VERSION".to_owned()));
}

#[test]
fn check_includes_service_graph_check_for_single_plugin() {
    let temp = TempDir::new("check-graph");
    let root = temp.path().join("plugin");
    write_plugin(&root, "demo", "");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }\n",
    )
    .unwrap_or_default();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"sunrise-plugin-sdk\"\nversion = \"8.2.0\"\n",
    )
    .unwrap_or_default();
    fs::write(
        root.join("LICENSE"),
        "MIT License\n\nCopyright (c) 2026 Sunrise Plugin Authors\n\nPermission is hereby granted to use this software.\n",
    )
    .unwrap_or_default();
    fs::write(
        root.join("README.md"),
        "# Demo\n\nThis plugin is a clean-room implementation with zero upstream Java code.\n",
    )
    .unwrap_or_default();
    fs::write(
        root.join("src/lib.rs"),
        "#![forbid(unsafe_code)]\nfn on_disable() {}\n",
    )
    .unwrap_or_default();
    let path = root.to_string_lossy().into_owned();
    let output = run_cli(&["check", &path]);
    let json = stdout_json(&output);
    assert!(output.status.success(), "check failed: {json}");
    let graph = json["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks: {json}"))
        .iter()
        .find(|item| item["name"] == "service_graph")
        .unwrap_or_else(|| panic!("missing service_graph check: {json}"));
    assert_eq!(graph["passed"], Value::Bool(true));
    assert_eq!(json["service_graph"]["ok"], Value::Bool(true));
}

fn dev_plugin_fixture(root: &Path) {
    write_plugin(root, "dev_probe", "");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"dev_probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"rlib\"]\n\n[workspace]\n",
    )
    .unwrap_or_default();
    fs::write(
        root.join("src/lib.rs"),
        "#![forbid(unsafe_code)]\n\npub fn on_enable() {}\n",
    )
    .unwrap_or_default();
}

#[test]
fn dev_once_runs_one_incremental_cycle_and_reports_failures() {
    let temp = TempDir::new("dev-once");
    let root = temp.path().join("plugin");
    dev_plugin_fixture(&root);
    let path = root.to_string_lossy().into_owned();
    let output = run_cli(&["dev", &path, "--once", "--debounce-ms", "10"]);
    let json = stdout_json(&output);
    assert!(
        output.status.success(),
        "dev --once failed: {json}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(json["once"], Value::Bool(true));
    assert_eq!(json["ok"], Value::Bool(true));
    let cycles = json["cycles"]
        .as_array()
        .unwrap_or_else(|| panic!("cycles: {json}"));
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0]["cycle"], 1);
    assert_eq!(cycles[0]["ok"], Value::Bool(true));
    assert_eq!(cycles[0]["cargo"]["success"], Value::Bool(true));
    assert_eq!(cycles[0]["graph_ok"], Value::Bool(true));
    assert!(cycles[0]["reload"].is_null());
    let changed: Vec<&str> = cycles[0]["changed_files"]
        .as_array()
        .unwrap_or_else(|| panic!("changed_files: {json}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(changed.contains(&"Cargo.toml"), "changed: {changed:?}");
    assert!(changed.contains(&"src/lib.rs"), "changed: {changed:?}");
    assert!(
        changed.contains(&"sunrise-mod.toml"),
        "changed: {changed:?}"
    );

    fs::write(
        root.join("src/lib.rs"),
        "#![forbid(unsafe_code)]\n\npub fn broken( { }\n",
    )
    .unwrap_or_default();
    let failed = run_cli(&["dev", &path, "--once"]);
    let failed_json = stdout_json(&failed);
    assert!(!failed.status.success());
    assert_eq!(failed_json["ok"], Value::Bool(false));
    assert_eq!(
        failed_json["cycles"][0]["cargo"]["success"],
        Value::Bool(false)
    );
    assert!(
        !failed_json["cycles"][0]["diagnostics"]
            .as_array()
            .unwrap_or_else(|| panic!("diagnostics: {failed_json}"))
            .is_empty()
    );
}

fn sdk_spec() -> String {
    let sibling = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../sunrise-plugin-sdk");
    if sibling.join("Cargo.toml").is_file() {
        format!("{{ path = \"{}\" }}", sibling.display())
    } else {
        "{ git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }".to_owned()
    }
}

fn conformance_plugin_fixture(root: &Path, usage: &str) {
    write_plugin(
        root,
        "conf_plugin",
        "[[provides]]\nname = \"conf-api\"\nversion = \"1.0\"\n",
    );
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"conf_plugin\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n[workspace]\n\n[dependencies]\nsunrise-plugin-sdk = {}\n",
            sdk_spec()
        ),
    )
    .unwrap_or_default();
    let source = format!(
        r#"#![forbid(unsafe_code)]

use std::sync::Arc;

use sunrise_plugin_sdk::command::CommandSpec;
use sunrise_plugin_sdk::prelude::*;

#[derive(Default)]
struct ConfService;

pub struct ConfPlugin {{
    meta: PluginMeta,
}}

impl Default for ConfPlugin {{
    fn default() -> Self {{
        Self {{
            meta: PluginMeta::new("conf-plugin", "1.2.3")
                .with_api_version(ApiVersion::new(8, 0)),
        }}
    }}
}}

impl Plugin for ConfPlugin {{
    fn meta(&self) -> &PluginMeta {{
        &self.meta
    }}

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {{
        ctx.register_service(Arc::new(ConfService))?;
        ctx.register_command(
            CommandSpec::new("conf")
                .alias("cf")
                .usage("{usage}"),
            Box::new(|_ctx, _server, _sink| CommandResult::Ok(Some("ok".to_owned()))),
        )
    }}
}}
"#
    );
    fs::write(root.join("src/lib.rs"), source).unwrap_or_default();
}

#[test]
fn sim_conformance_runs_lifecycle_commands_services_and_fault_containment() {
    let temp = TempDir::new("conformance");
    let root = temp.path().join("plugin");
    conformance_plugin_fixture(&root, "/conf <name:word>");
    let path = root.to_string_lossy().into_owned();
    let output = run_cli(&["sim", &path, "--conformance"]);
    let json = stdout_json(&output);
    assert!(
        output.status.success(),
        "conformance should pass: {json}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(json["ok"], Value::Bool(true));
    assert_eq!(json["plugin_name"], "conf-plugin");
    assert_eq!(json["plugin_version"], "1.2.3");
    assert_eq!(json["api_version"], "8.0");
    assert_eq!(json["summary"]["failed"], 0);
    let checks = json["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks: {json}"));
    for required in [
        "service_contracts.declarations",
        "lifecycle.register",
        "lifecycle.enable",
        "commands.name_kind_registration",
        "services.contract_registration",
        "lifecycle.reload",
        "fault_containment.observe_panic",
        "fault_containment.enable_panic",
        "lifecycle.disable",
        "cleanup.commands",
        "cleanup.services",
        "cleanup.listeners",
    ] {
        let check = checks
            .iter()
            .find(|check| check["id"] == required)
            .unwrap_or_else(|| panic!("missing conformance check {required}: {json}"));
        assert_eq!(check["passed"], Value::Bool(true), "{check:?}");
    }

    let human = run_cli(&["sim", &path, "--conformance", "--format", "human"]);
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human.status.success());
    assert!(human_stdout.contains("Conformance conf-plugin v1.2.3"));
    assert!(human_stdout.contains("[PASS]"));
    assert!(human_stdout.contains("checks passed"));

    conformance_plugin_fixture(&temp.path().join("bad"), "/conf <missingkind>");
    let bad_path = temp.path().join("bad").to_string_lossy().into_owned();
    let failed = run_cli(&["sim", &bad_path, "--conformance"]);
    let failed_json = stdout_json(&failed);
    assert!(!failed.status.success());
    assert_eq!(failed_json["ok"], Value::Bool(false));
    let command_check = failed_json["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks: {failed_json}"))
        .iter()
        .find(|check| check["id"] == "commands.name_kind_registration")
        .unwrap_or_else(|| panic!("missing command check: {failed_json}"));
    assert_eq!(command_check["passed"], Value::Bool(false));
    assert!(
        command_check["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("<name:kind>")
    );
}
