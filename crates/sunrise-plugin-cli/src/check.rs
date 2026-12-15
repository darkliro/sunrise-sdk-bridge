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
pub struct CheckReport {
    pub path: String,
    pub ok: bool,
    pub checks: Vec<CheckItem>,
    pub cargo_test: Option<CommandReport>,
    pub cargo_clippy: Option<CommandReport>,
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

    let checks = vec![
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
    ];

    let mut cargo_test = None;
    let mut cargo_clippy = None;
    if run_cargo {
        cargo_test = Some(run_command(&root, "cargo test", &["test"])?);
        cargo_clippy = Some(run_command(
            &root,
            "cargo clippy --all-targets -- -D warnings",
            &["clippy", "--all-targets", "--", "-D", "warnings"],
        )?);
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
    })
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

fn run_command(root: &Path, label: &str, args: &[&str]) -> Result<CommandReport, String> {
    let output = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|err| format!("failed to run {label}: {err}"))?;
    Ok(CommandReport {
        command: label.to_owned(),
        success: output.status.success(),
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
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
        fs::write(temp.path().join("src/lib.rs"), source).unwrap_or_default();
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
        assert_eq!(names, vec!["api_version", "on_disable", "no_unsafe"]);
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
        assert_eq!(failed, vec!["api_version", "on_disable", "no_unsafe"]);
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
        fs::write(temp.path().join("src/main.rs"), source).unwrap_or_default();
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
}
