//! Static and optional cargo validation for scaffolded Sunrise plugins.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

pub use crate::contracts::StructuredDiagnostic;
use crate::contracts::{LauncherCheck, LauncherReport, ServiceGraphCheck, ServiceGraphReport};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckItem {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReport {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    pub path: String,
    pub ok: bool,
    pub checks: Vec<CheckItem>,
    pub cargo_test: Option<CommandReport>,
    pub cargo_clippy: Option<CommandReport>,
    pub service_graph: ServiceGraphReport,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

pub fn check_plugin(path: &Path, run_cargo: bool) -> Result<CheckReport, String> {
    let root = resolve_root(path)?;
    let (mut checks, mut diagnostics) =
        launcher_report_checks(crate::launcher::validate_project(&root));
    let service_graph = match crate::service_graph::check_service_graph(&root) {
        Ok(report) => report,
        Err(error) => ServiceGraphReport {
            path: root.display().to_string(),
            ok: false,
            plugins: Vec::new(),
            checks: vec![ServiceGraphCheck {
                name: "manifest_discovery".to_owned(),
                passed: false,
                detail: error.clone(),
            }],
            load_order: None,
            diagnostics: vec![StructuredDiagnostic {
                level: "error".to_owned(),
                code: Some("E_GRAPH_MANIFEST_MISSING".to_owned()),
                file: Some("sunrise-mod.toml".to_owned()),
                line: None,
                column: None,
                message: error.clone(),
                hint: Some("Add sunrise-mod.toml at the plugin root.".to_owned()),
            }],
        },
    };
    let graph_detail = if service_graph.ok {
        "declared depends and service contracts form an acyclic compatible graph".to_owned()
    } else {
        service_graph
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| format!("{}: {}", check.name, check.detail))
            .collect::<Vec<_>>()
            .join("; ")
    };
    checks.push(CheckItem {
        name: "service_graph".to_owned(),
        passed: service_graph.ok,
        detail: graph_detail,
    });
    diagnostics.extend(service_graph.diagnostics.clone());

    let mut cargo_test = None;
    let mut cargo_clippy = None;
    if run_cargo {
        let test_report = run_command(&root, "cargo test", &["test", "--message-format=json"])?;
        diagnostics.extend(parse_compiler_diagnostics(&test_report.stdout));
        cargo_test = Some(test_report);
        let clippy_report = run_command(
            &root,
            "cargo clippy --all-targets -- -D warnings",
            &[
                "clippy",
                "--all-targets",
                "--message-format=json",
                "--",
                "-D",
                "warnings",
            ],
        )?;
        diagnostics.extend(parse_compiler_diagnostics(&clippy_report.stdout));
        cargo_clippy = Some(clippy_report);
    }

    let ok = checks.iter().all(|item| item.passed)
        && cargo_test.as_ref().is_none_or(|report| report.success)
        && cargo_clippy.as_ref().is_none_or(|report| report.success);

    Ok(CheckReport {
        path: root.display().to_string(),
        ok,
        checks,
        cargo_test,
        cargo_clippy,
        service_graph,
        diagnostics,
    })
}

fn launcher_check_item(check: LauncherCheck) -> CheckItem {
    CheckItem {
        name: check.name,
        passed: check.passed,
        detail: check.detail,
    }
}

fn launcher_report_checks(report: LauncherReport) -> (Vec<CheckItem>, Vec<StructuredDiagnostic>) {
    let checks = report
        .checks
        .into_iter()
        .map(launcher_check_item)
        .collect::<Vec<_>>();
    (checks, report.diagnostics)
}

fn resolve_root(path: &Path) -> Result<PathBuf, String> {
    if path.join("src").is_dir() {
        return Ok(path.to_path_buf());
    }
    if path.is_dir() && path.file_name().and_then(|name| name.to_str()) == Some("src") {
        let root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        return Ok(root);
    }
    Err(format!(
        "no src directory found for plugin path {}",
        path.display()
    ))
}

pub(crate) fn parse_compiler_diagnostics(stdout: &str) -> Vec<StructuredDiagnostic> {
    stdout
        .lines()
        .filter_map(|line| parse_compiler_diagnostic(line.trim()))
        .collect()
}

fn parse_compiler_diagnostic(line: &str) -> Option<StructuredDiagnostic> {
    if !line.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("reason").and_then(serde_json::Value::as_str) != Some("compiler-message") {
        return None;
    }
    let message = value.get("message")?;
    let level = message
        .get("level")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("error")
        .to_owned();
    let code = message
        .get("code")
        .and_then(|code| code.get("code"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let text = message
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let spans = message.get("spans").and_then(serde_json::Value::as_array);
    let primary = spans.and_then(|spans| {
        spans
            .iter()
            .find(|span| span.get("is_primary").and_then(serde_json::Value::as_bool) == Some(true))
            .or_else(|| spans.first())
    });
    let file = primary
        .and_then(|span| span.get("file_name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let line = primary
        .and_then(|span| span.get("line_start"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|number| u32::try_from(number).ok());
    let column = primary
        .and_then(|span| span.get("column_start"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|number| u32::try_from(number).ok());
    let hint = diagnostic_hint(code.as_deref(), &text);
    Some(StructuredDiagnostic {
        level,
        code,
        file,
        line,
        column,
        message: text,
        hint,
    })
}

fn diagnostic_hint(code: Option<&str>, message: &str) -> Option<String> {
    if code == Some("E0502") {
        return Some(
            "split the borrow into two steps: copy or compute from the shared borrow first so it ends before mutating through &mut self"
                .to_owned(),
        );
    }
    if message.contains("ApiVersion")
        && (message.contains("new") || code == Some("E0599") || code == Some("E0433"))
    {
        return Some(
            "declare ApiVersion::new(8, 0) in PluginMeta (SDK 8.x requires API version 8.0)"
                .to_owned(),
        );
    }
    None
}

const MAX_COMMAND_OUTPUT_BYTES: usize = 32 * 1024;

pub fn truncate_output(output: &str, max_bytes: usize) -> String {
    if output.len() <= max_bytes {
        return output.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !output.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [truncated {} bytes]",
        &output[..end],
        output.len() - end
    )
}

fn run_command(root: &Path, label: &str, args: &[&str]) -> Result<CommandReport, String> {
    let output = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to run {label}: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(CommandReport {
        command: label.to_owned(),
        success: output.status.success(),
        exit_code: output.status.code(),
        stdout: truncate_output(&stdout, MAX_COMMAND_OUTPUT_BYTES),
        stderr: truncate_output(&stderr, MAX_COMMAND_OUTPUT_BYTES),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-plugin-check-{label}-{}-{unique}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("src")).unwrap_or_default();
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

    const VALID_CARGO_TOML: &str = r#"[package]
name = "demo"
version = "0.1.0"
rust-version = "1.88"

[lib]
crate-type = ["cdylib"]

[dependencies]
sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.2.0" }
"#;

    const VALID_CARGO_LOCK: &str = r#"version = 4

[[package]]
name = "sunrise-plugin-sdk"
version = "8.2.0"
"#;

    const VALID_LICENSE: &str = "MIT License\n\nCopyright (c) 2026 Sunrise Plugin Authors\n\nPermission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the \"Software\"), to deal in the Software without restriction.\n";

    const VALID_README: &str = "# Demo\n\nThis plugin is a clean-room implementation and contains zero upstream Java code.\n";

    const VALID_MANIFEST: &str = "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n\n[native]\ngame = \"26.3\"\nsunrise = \"72f9a5b6c515ff687ef9df646bb2b897d59b4f8c\"\n";

    const VALID_BASE_SOURCE: &str = "#![forbid(unsafe_code)]\nfn on_disable() {}\n";

    fn write_valid_fixture(temp: &TempDir, source: &str) {
        fs::write(temp.path().join("Cargo.toml"), VALID_CARGO_TOML).unwrap_or_default();
        fs::write(temp.path().join("Cargo.lock"), VALID_CARGO_LOCK).unwrap_or_default();
        fs::write(temp.path().join("LICENSE"), VALID_LICENSE).unwrap_or_default();
        fs::write(temp.path().join("README.md"), VALID_README).unwrap_or_default();
        fs::write(temp.path().join("sunrise-mod.toml"), VALID_MANIFEST).unwrap_or_default();
        fs::write(temp.path().join("src/lib.rs"), source).unwrap_or_default();
    }

    fn check_item<'a>(report: &'a CheckReport, name: &str) -> &'a CheckItem {
        report
            .checks
            .iter()
            .find(|item| item.name == name)
            .unwrap_or_else(|| panic!("missing check {name}"))
    }

    fn assert_check_fails(
        label: &str,
        check_name: &str,
        mutate: impl FnOnce(&Path),
    ) -> CheckReport {
        let temp = TempDir::new(label);
        write_valid_fixture(&temp, VALID_BASE_SOURCE);
        mutate(temp.path());
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok, "report should fail: {report:?}");
        assert!(
            !check_item(&report, check_name).passed,
            "check {check_name} should fail: {}",
            check_item(&report, check_name).detail
        );
        report
    }

    #[test]
    fn valid_plugin_passes_static_checks_without_running_cargo() {
        let temp = TempDir::new("valid");
        write_valid_fixture(&temp, VALID_BASE_SOURCE);
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok, "report: {report:?}");
        assert!(report.cargo_test.is_none());
        assert!(report.cargo_clippy.is_none());
        assert!(report.checks.iter().all(|item| item.passed));
        let names: Vec<&str> = report
            .checks
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "manifest_schema",
                "native_section",
                "sdk_pin",
                "cargo_lock",
                "license",
                "readme_clean_room",
                "rust_version",
                "cdylib_crate_type",
                "rust_analysis",
                "service_graph"
            ]
        );
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"ok\":true"));
    }

    #[test]
    fn unsafe_in_comments_and_strings_is_ignored() {
        let temp = TempDir::new("noise");
        let source = r#"#![forbid(unsafe_code)]
// unsafe is not allowed here
const _NOTE: &str = "unsafe";
fn on_disable() {}
"#;
        write_valid_fixture(&temp, source);
        let report = check_plugin(temp.path().join("src").as_path(), false)
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok, "report: {report:?}");
    }

    #[test]
    fn unsafe_code_fails_and_reports_file_line_diagnostics() {
        let temp = TempDir::new("unsafe");
        let source = r#"#![forbid(unsafe_code)]
fn on_enable() {
    unsafe { core::hint::unreachable_unchecked() }
}
"#;
        write_valid_fixture(&temp, source);
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        assert!(!check_item(&report, "rust_analysis").passed);
        let diagnostic = report
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == Some("E_UNSAFE_CODE"))
            .unwrap_or_else(|| panic!("missing E_UNSAFE_CODE: {:?}", report.diagnostics));
        assert_eq!(diagnostic.file.as_deref(), Some("src/lib.rs"));
        assert_eq!(diagnostic.line, Some(3));
    }

    #[test]
    fn empty_license_fails() {
        let report = assert_check_fails("empty-license", "license", |root| {
            fs::write(root.join("LICENSE"), " \n").unwrap_or_default();
        });
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_LICENSE_INVALID")),
            "diagnostics: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn missing_clean_room_readme_fails() {
        let temp = TempDir::new("missing-readme");
        write_valid_fixture(&temp, VALID_BASE_SOURCE);
        fs::remove_file(temp.path().join("README.md")).unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        assert!(!check_item(&report, "readme_clean_room").passed);

        let temp = TempDir::new("non-clean-readme");
        write_valid_fixture(&temp, VALID_BASE_SOURCE);
        fs::write(temp.path().join("README.md"), "# Demo\n\nA plugin.\n").unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        assert!(!check_item(&report, "readme_clean_room").passed);
    }

    #[test]
    fn path_dependency_fails_with_exact_diagnostic_location() {
        let report = assert_check_fails("path-dep", "sdk_pin", |root| {
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { path = \"../sdk\", version = \"8.2.0\" }\n",
            )
            .unwrap_or_default();
        });
        let diagnostic = report
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_DEPENDENCY_PATH"))
            .unwrap_or_else(|| panic!("missing path diagnostic: {:?}", report.diagnostics));
        assert_eq!(diagnostic.file.as_deref(), Some("Cargo.toml"));
        assert!(diagnostic.line.is_some(), "line: {:?}", diagnostic.line);
    }

    #[test]
    fn wrong_native_section_fails() {
        let report = assert_check_fails("wrong-native", "native_section", |root| {
            fs::write(
                root.join("sunrise-mod.toml"),
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n\n[native]\ngame = \"26.3\"\nsunrise = \"not-a-full-revision\"\n",
            )
            .unwrap_or_default();
        });
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_NATIVE_SUNRISE")),
            "diagnostics: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn lifecycle_unwrap_and_std_fs_fail() {
        let report = assert_check_fails("lifecycle", "rust_analysis", |root| {
            fs::write(
                root.join("src/lib.rs"),
                "#![forbid(unsafe_code)]\nfn on_enable() {\n    let _ = Some(1).unwrap();\n    let _ = std::fs::read_to_string(\"state.txt\");\n}\n",
            )
            .unwrap_or_default();
        });
        let codes: Vec<&str> = report
            .diagnostics
            .iter()
            .filter_map(|diagnostic| diagnostic.code.as_deref())
            .collect();
        assert!(codes.contains(&"E_LIFECYCLE_UNWRAP"), "codes: {codes:?}");
        assert!(codes.contains(&"E_BLOCKING_FS"), "codes: {codes:?}");
        for diagnostic in report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_deref() == Some("E_LIFECYCLE_UNWRAP"))
        {
            assert_eq!(diagnostic.file.as_deref(), Some("src/lib.rs"));
            assert_eq!(diagnostic.line, Some(3));
        }
    }

    #[test]
    fn missing_src_directory_is_an_error() {
        let temp = TempDir::new("missing");
        let path = temp.path().join("does-not-exist");
        let error = check_plugin(&path, false).err().unwrap_or_default();
        assert!(error.contains("no src directory found"));
    }

    #[test]
    fn cdylib_crate_type_check_flags_missing_or_invalid_cargo_toml() {
        let temp = TempDir::new("cdylib-missing");
        write_valid_fixture(&temp, VALID_BASE_SOURCE);
        fs::remove_file(temp.path().join("Cargo.toml")).unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(!report.ok);

        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"rlib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }\n",
        )
        .unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(item.detail.contains("cdylib"), "detail: {}", item.detail);
        assert!(!report.ok);

        fs::write(temp.path().join("Cargo.toml"), "not = [valid toml\n").unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(!report.ok);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_CARGO_TOML")),
            "diagnostics: {:?}",
            report.diagnostics
        );
    }

    #[test]
    fn manifest_check_validates_existing_sunrise_mod_toml() {
        let temp = TempDir::new("manifest-validation");
        write_valid_fixture(&temp, VALID_BASE_SOURCE);

        fs::remove_file(temp.path().join("sunrise-mod.toml")).unwrap_or_default();
        let absent = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!check_item(&absent, "manifest_schema").passed);
        assert!(!check_item(&absent, "native_section").passed);
        assert!(!absent.ok);

        fs::write(temp.path().join("sunrise-mod.toml"), VALID_MANIFEST).unwrap_or_default();
        let valid = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(check_item(&valid, "manifest_schema").passed);
        assert!(check_item(&valid, "native_section").passed);
        assert!(valid.ok);

        fs::write(
            temp.path().join("sunrise-mod.toml"),
            "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"client\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n\n[native]\ngame = \"26.3\"\nsunrise = \"72f9a5b6c515ff687ef9df646bb2b897d59b4f8c\"\n",
        )
        .unwrap_or_default();
        let invalid = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&invalid, "manifest_schema");
        assert!(!item.passed);
        assert!(!invalid.ok);
        assert!(
            item.detail.contains("side must be \"server\""),
            "detail: {}",
            item.detail
        );
    }

    #[test]
    fn compiler_message_json_is_parsed_with_actionable_hints() {
        let stdout = concat!(
            "{\"reason\":\"build-finished\",\"success\":false}\n",
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"code\":{\"code\":\"E0502\"},\"message\":\"cannot borrow `self` as mutable because it is also borrowed as immutable\",\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":42,\"is_primary\":true}]}}\n",
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"code\":{\"code\":\"E0599\"},\"message\":\"no function or associated item named `new` found for struct `ApiVersion`\",\"spans\":[{\"file_name\":\"src/meta.rs\",\"line_start\":7,\"is_primary\":true}]}}\n"
        );
        let diagnostics = parse_compiler_diagnostics(stdout);
        assert_eq!(diagnostics.len(), 2);

        let borrow = &diagnostics[0];
        assert_eq!(borrow.level, "error");
        assert_eq!(borrow.code.as_deref(), Some("E0502"));
        assert_eq!(borrow.file.as_deref(), Some("src/lib.rs"));
        assert_eq!(borrow.line, Some(42));
        assert!(borrow.message.contains("cannot borrow `self`"));
        assert!(
            borrow
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("two steps")),
            "hint: {:?}",
            borrow.hint
        );

        let api_version = &diagnostics[1];
        assert_eq!(api_version.code.as_deref(), Some("E0599"));
        assert!(
            api_version
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("ApiVersion::new(8, 0)")),
            "hint: {:?}",
            api_version.hint
        );

        let report = CheckReport {
            path: "demo".to_owned(),
            ok: false,
            checks: Vec::new(),
            cargo_test: None,
            cargo_clippy: None,
            service_graph: ServiceGraphReport {
                path: "demo".to_owned(),
                ok: true,
                plugins: Vec::new(),
                checks: Vec::new(),
                load_order: None,
                diagnostics: Vec::new(),
            },
            diagnostics,
        };
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"diagnostics\""));
        assert!(json.contains("\"E0502\""));
    }
}
