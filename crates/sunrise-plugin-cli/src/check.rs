//! Static and optional cargo validation for scaffolded Sunrise plugins.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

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
pub struct StructuredDiagnostic {
    pub level: String,
    pub code: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub message: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    pub path: String,
    pub ok: bool,
    pub checks: Vec<CheckItem>,
    pub cargo_test: Option<CommandReport>,
    pub cargo_clippy: Option<CommandReport>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

pub fn check_plugin(path: &Path, run_cargo: bool) -> Result<CheckReport, String> {
    let (root, src_dir) = resolve_root_and_src(path)?;
    let (sources, file_count) = load_sources(&src_dir)?;
    let stripped: String = sources
        .iter()
        .map(|source| strip_comments_and_literals(source))
        .collect::<Vec<_>>()
        .join("\n");

    let compact: String = stripped.chars().filter(|ch| !ch.is_whitespace()).collect();
    let has_api_version = compact.contains("ApiVersion::new(8,0)");
    let normalized = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let has_on_disable = normalized.contains("fn on_disable");
    let has_unsafe = contains_keyword(&stripped, "unsafe");
    let has_fixed_rate = contains_keyword(&stripped, "run_at_fixed_rate");
    let on_disable_body = find_on_disable_body(&stripped);
    let cancels_fixed_rate = on_disable_body.is_some_and(|body| {
        body.split_whitespace()
            .collect::<String>()
            .contains("cancel(")
    });
    let repeating_passed = !has_fixed_rate || cancels_fixed_rate;
    let repeating_detail = if !has_fixed_rate {
        format!(
            "no run_at_fixed_rate repeating tasks found across {file_count} Rust source file(s)"
        )
    } else if cancels_fixed_rate {
        "found run_at_fixed_rate with cancel(...) in on_disable".to_owned()
    } else {
        "found run_at_fixed_rate in src/ but on_disable does not call cancel(...); Folia repeating tasks will leak after disable".to_owned()
    };

    let mut diagnostics = Vec::new();
    let mut checks = vec![
        CheckItem {
            name: "api_version".to_owned(),
            passed: has_api_version,
            detail: if has_api_version {
                format!("found ApiVersion::new(8, 0) across {file_count} Rust source file(s)")
            } else {
                "missing ApiVersion::new(8, 0); declare ApiVersion::new(8, 0) in PluginMeta"
                    .to_owned()
            },
        },
        CheckItem {
            name: "on_disable".to_owned(),
            passed: has_on_disable,
            detail: if has_on_disable {
                format!("found fn on_disable across {file_count} Rust source file(s)")
            } else {
                "missing fn on_disable; implement Plugin::on_disable to clean up owned state"
                    .to_owned()
            },
        },
        CheckItem {
            name: "no_unsafe".to_owned(),
            passed: !has_unsafe,
            detail: if has_unsafe {
                "found an unsafe keyword in src/; plugins must be safe Rust".to_owned()
            } else {
                format!("no unsafe keyword found across {file_count} Rust source file(s)")
            },
        },
        CheckItem {
            name: "repeating_task_cleanup".to_owned(),
            passed: repeating_passed,
            detail: repeating_detail,
        },
        check_cdylib_crate_type(&root),
    ];
    for launcher in crate::pack::validate_launcher_readiness(&root) {
        if launcher.warning && !launcher.passed {
            for finding in launcher.detail.split(": ").skip(1) {
                diagnostics.push(StructuredDiagnostic {
                    level: "warning".to_owned(),
                    code: Some(launcher.name.clone()),
                    file: None,
                    line: None,
                    message: finding.to_owned(),
                    hint: None,
                });
            }
        }
        checks.push(CheckItem {
            name: launcher.name,
            passed: launcher.passed || launcher.warning,
            detail: launcher.detail,
        });
    }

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
        diagnostics,
    })
}

fn find_on_disable_body(stripped: &str) -> Option<&str> {
    let start = stripped.find("fn on_disable")?;
    let rest = &stripped[start..];
    let open = rest.find('{')?;
    let mut depth = 0usize;
    for (offset, ch) in rest[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&rest[open..open + offset + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

fn check_cdylib_crate_type(root: &Path) -> CheckItem {
    let cargo_path = root.join("Cargo.toml");
    let content = match fs::read_to_string(&cargo_path) {
        Ok(content) => content,
        Err(err) => {
            return CheckItem {
                name: "cdylib_crate_type".to_owned(),
                passed: false,
                detail: format!(
                    "unable to read {}: {err}; [lib] crate-type = [\"cdylib\"] is required for pack_smod",
                    cargo_path.display()
                ),
            };
        }
    };
    let parsed: toml::Value = match toml::from_str(&content) {
        Ok(value) => value,
        Err(err) => {
            return CheckItem {
                name: "cdylib_crate_type".to_owned(),
                passed: false,
                detail: format!("Cargo.toml is not valid TOML: {err}"),
            };
        }
    };
    let has_cdylib = parsed
        .as_table()
        .and_then(|table| table.get("lib"))
        .and_then(toml::Value::as_table)
        .and_then(|lib| lib.get("crate-type"))
        .and_then(toml::Value::as_array)
        .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("cdylib")));
    CheckItem {
        name: "cdylib_crate_type".to_owned(),
        passed: has_cdylib,
        detail: if has_cdylib {
            "Cargo.toml [lib] crate-type includes \"cdylib\"".to_owned()
        } else {
            "Cargo.toml [lib] crate-type must include \"cdylib\" so pack_smod can locate the compiled library"
                .to_owned()
        },
    }
}

fn resolve_root_and_src(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    if path.join("src").is_dir() {
        return Ok((path.to_path_buf(), path.join("src")));
    }
    if path.is_dir() && path.file_name().and_then(|name| name.to_str()) == Some("src") {
        let root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        return Ok((root, path.to_path_buf()));
    }
    Err(format!(
        "no src directory found for plugin path {}",
        path.display()
    ))
}

fn load_sources(src_dir: &Path) -> Result<(Vec<String>, usize), String> {
    let mut files = Vec::new();
    collect_rs_files(src_dir, &mut files)?;
    if files.is_empty() {
        return Err(format!(
            "no Rust source files found under {}",
            src_dir.display()
        ));
    }
    let mut sources = Vec::with_capacity(files.len());
    for file in &files {
        let source = fs::read_to_string(file)
            .map_err(|err| format!("failed to read {}: {err}", file.display()))?;
        sources.push(source);
    }
    let count = files.len();
    Ok((sources, count))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|err| format!("failed to read {}: {err}", dir.display()))?
    {
        let entry = entry.map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        let metadata = fs::metadata(&path)
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if metadata.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn strip_comments_and_literals(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"//") {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index..].starts_with(b"/*") {
            index += 2;
            let mut depth = 1u32;
            while index < bytes.len() && depth > 0 {
                if bytes[index..].starts_with(b"/*") {
                    depth += 1;
                    index += 2;
                } else if bytes[index..].starts_with(b"*/") {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            out.push(b' ');
            continue;
        }
        if bytes[index] == b'"' {
            index += 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' => index = (index + 2).min(bytes.len()),
                    b'"' => {
                        index += 1;
                        break;
                    }
                    _ => index += 1,
                }
            }
            out.push(b' ');
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn contains_keyword(code: &str, keyword: &str) -> bool {
    code.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|token| token == keyword)
}

fn parse_compiler_diagnostics(stdout: &str) -> Vec<StructuredDiagnostic> {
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
    let hint = diagnostic_hint(code.as_deref(), &text);
    Some(StructuredDiagnostic {
        level,
        code,
        file,
        line,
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

    #[test]
    fn valid_plugin_passes_static_checks_without_running_cargo() {
        let temp = TempDir::new("valid");
        let source = r#"#![forbid(unsafe_code)]
use sunrise_plugin_sdk::prelude::*;
// No unsafe keyword here.
fn meta() -> PluginMeta {
    PluginMeta::new("valid", "0.1.0").with_api_version(ApiVersion::new(8, 0))
}
impl Plugin for ValidPlugin {
    fn meta(&self) -> &PluginMeta { &self.meta }
    fn on_disable(&mut self, _ctx: &mut PluginContext<'_>) -> SdkResult<()> { Ok(()) }
}
"#;
        write_valid_fixture(&temp, source);
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok);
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
                "api_version",
                "on_disable",
                "no_unsafe",
                "repeating_task_cleanup",
                "cdylib_crate_type",
                "manifest",
                "native_section",
                "sdk_pin",
                "license",
                "cargo_lock",
                "forbid_unsafe_code",
                "rust_version",
                "blocking_tick_calls",
                "lifecycle_unwrap_expect"
            ]
        );
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"ok\":true"));
    }

    #[test]
    fn missing_hooks_and_unsafe_code_fail_with_diagnostics() {
        let temp = TempDir::new("invalid");
        let source = r#"pub fn bad() {
    unsafe { core::hint::unreachable_unchecked() }
}
"#;
        fs::write(temp.path().join("src/lib.rs"), source).unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|item| !item.passed)
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(
            failed,
            vec![
                "api_version",
                "on_disable",
                "no_unsafe",
                "cdylib_crate_type",
                "manifest",
                "native_section",
                "sdk_pin",
                "license",
                "cargo_lock",
                "forbid_unsafe_code",
                "rust_version"
            ]
        );
    }

    #[test]
    fn unsafe_in_strings_or_comments_is_ignored_and_equivalent_spacing_is_accepted() {
        let temp = TempDir::new("noise");
        let source = r#"#![forbid(unsafe_code)]
// unsafe is not allowed here
const _NOTE: &str = "unsafe";
fn on_disable() {}
fn meta() -> ApiVersion { ApiVersion::new(8,0) }
"#;
        write_valid_fixture(&temp, source);
        let report = check_plugin(temp.path().join("src").as_path(), false)
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok, "report: {report:?}");
    }

    #[test]
    fn missing_src_directory_is_an_error() {
        let temp = TempDir::new("missing");
        let path = temp.path().join("does-not-exist");
        let error = check_plugin(&path, false).err().unwrap_or_default();
        assert!(error.contains("no src directory found"));
    }

    fn check_item<'a>(report: &'a CheckReport, name: &str) -> &'a CheckItem {
        report
            .checks
            .iter()
            .find(|item| item.name == name)
            .unwrap_or_else(|| panic!("missing check {name}"))
    }

    fn write_valid_fixture(temp: &TempDir, source: &str) {
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }\n",
        )
        .unwrap_or_default();
        fs::write(temp.path().join("Cargo.lock"), "version = 4\n").unwrap_or_default();
        fs::write(temp.path().join("LICENSE"), "MIT\n").unwrap_or_default();
        fs::write(
            temp.path().join("sunrise-mod.toml"),
            "id = \"demo\"\nversion = \"0.1.0\"\nside = \"server\"\n\n[native]\ngame = \"26.3\"\n",
        )
        .unwrap_or_default();
        fs::write(temp.path().join("src/lib.rs"), source).unwrap_or_default();
    }

    const VALID_BASE_SOURCE: &str = r#"#![forbid(unsafe_code)]
fn meta() -> PluginMeta {
    PluginMeta::new("demo", "0.1.0").with_api_version(ApiVersion::new(8, 0))
}
"#;

    #[test]
    fn repeating_task_without_cancel_fails_and_cancel_passes() {
        let temp = TempDir::new("fixed-rate-leak");
        let leaking = format!(
            "{VALID_BASE_SOURCE}fn on_disable(&mut self) {{ let _ = self.ticks; }}\nfn start(&mut self) {{ self.run_at_fixed_rate(1); }}\n"
        );
        write_valid_fixture(&temp, &leaking);
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        let item = check_item(&report, "repeating_task_cleanup");
        assert!(!item.passed);
        assert!(item.detail.contains("cancel"), "detail: {}", item.detail);

        let temp = TempDir::new("fixed-rate-clean");
        let clean = format!(
            "{VALID_BASE_SOURCE}fn on_disable(&mut self) {{ self.task.cancel(); }}\nfn start(&mut self) {{ self.run_at_fixed_rate(1); }}\n"
        );
        write_valid_fixture(&temp, &clean);
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok, "report: {report:?}");
        assert!(check_item(&report, "repeating_task_cleanup").passed);
    }

    #[test]
    fn cdylib_crate_type_check_flags_missing_or_invalid_cargo_toml() {
        let temp = TempDir::new("cdylib-missing");
        let source = format!("{VALID_BASE_SOURCE}fn on_disable(&mut self) {{}}\n");
        fs::write(temp.path().join("src/lib.rs"), &source).unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(item.detail.contains("cdylib"), "detail: {}", item.detail);

        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[lib]\ncrate-type = [\"rlib\"]\n",
        )
        .unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(item.detail.contains("cdylib"), "detail: {}", item.detail);

        fs::write(temp.path().join("Cargo.toml"), "not = [valid toml\n").unwrap_or_default();
        let report = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&report, "cdylib_crate_type");
        assert!(!item.passed);
        assert!(
            item.detail.contains("not valid TOML"),
            "detail: {}",
            item.detail
        );
    }

    #[test]
    fn manifest_check_validates_existing_sunrise_mod_toml() {
        let temp = TempDir::new("manifest-validation");
        let source = format!("{VALID_BASE_SOURCE}fn on_disable(&mut self) {{}}\n");
        write_valid_fixture(&temp, &source);

        fs::remove_file(temp.path().join("sunrise-mod.toml")).unwrap_or_default();
        let absent = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(!check_item(&absent, "manifest").passed);
        assert!(!absent.ok);

        fs::write(
            temp.path().join("sunrise-mod.toml"),
            "id = \"demo\"\nversion = \"0.1.0\"\nside = \"server\"\n\n[native]\ngame = \"26.3\"\n",
        )
        .unwrap_or_default();
        let valid = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        assert!(check_item(&valid, "manifest").passed);
        assert!(check_item(&valid, "native_section").passed);

        fs::write(
            temp.path().join("sunrise-mod.toml"),
            "id = \"demo\"\nversion = \"0.1.0\"\nside = \"client\"\n\n[native]\ngame = \"26.3\"\n",
        )
        .unwrap_or_default();
        let invalid = check_plugin(temp.path(), false).unwrap_or_else(|err| panic!("{err}"));
        let item = check_item(&invalid, "manifest");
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
            diagnostics,
        };
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"diagnostics\""));
        assert!(json.contains("\"E0502\""));
    }
}
