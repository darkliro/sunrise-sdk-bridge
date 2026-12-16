//! Unified verify gate: checks, cargo tests/clippy, optional sim scenario, and pack.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::check::{self, CheckReport};
use crate::pack::{self, PackResult};
use crate::sim::{self, SimResult};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub path: String,
    pub ok: bool,
    pub check: CheckReport,
    pub scenario: Option<SimResult>,
    pub pack: Option<PackResult>,
    pub errors: Vec<String>,
}

pub fn run_verify(plugin_dir: &Path) -> Result<VerifyReport, String> {
    let check = check::check_plugin(plugin_dir, true)?;
    let mut errors = collect_check_errors(&check);
    let mut ok = check.ok;
    let mut scenario = None;
    if ok {
        let scenario_path = plugin_dir.join("sim.toml");
        if scenario_path.is_file() {
            match sim::run_sim_scenario(plugin_dir, &scenario_path) {
                Ok(result) => {
                    if !result.errors.is_empty() {
                        ok = false;
                        errors.extend(
                            result
                                .errors
                                .iter()
                                .map(|err| format!("sim scenario: {err}")),
                        );
                    }
                    scenario = Some(result);
                }
                Err(err) => {
                    ok = false;
                    errors.push(format!("sim scenario failed: {err}"));
                }
            }
        }
    }

    let mut pack_result = None;
    if ok {
        let temp = TempSmod::new()?;
        match pack::pack_plugin(plugin_dir, temp.path()) {
            Ok(result) => {
                if let Err(err) = verify_archive(temp.path()) {
                    ok = false;
                    errors.push(format!("packed .smod verification failed: {err}"));
                }
                pack_result = Some(result);
            }
            Err(err) => {
                ok = false;
                errors.push(format!("pack failed: {err}"));
            }
        }
    }

    Ok(VerifyReport {
        path: plugin_dir.display().to_string(),
        ok,
        check,
        scenario,
        pack: pack_result,
        errors,
    })
}

fn collect_check_errors(report: &CheckReport) -> Vec<String> {
    let mut errors = Vec::new();
    for item in report.checks.iter().filter(|item| !item.passed) {
        errors.push(format!("{}: {}", item.name, item.detail));
    }
    if let Some(test) = report.cargo_test.as_ref().filter(|report| !report.success) {
        errors.push(format!(
            "cargo test failed with exit code {:?}",
            test.exit_code
        ));
    }
    if let Some(clippy) = report
        .cargo_clippy
        .as_ref()
        .filter(|report| !report.success)
    {
        errors.push(format!(
            "cargo clippy failed with exit code {:?}",
            clippy.exit_code
        ));
    }
    errors
}

fn verify_archive(path: &Path) -> Result<(), String> {
    let metadata =
        fs::metadata(path).map_err(|err| format!("unable to stat {}: {err}", path.display()))?;
    if metadata.len() == 0 {
        return Err(format!("{} is empty", path.display()));
    }
    let file =
        File::open(path).map_err(|err| format!("unable to open {}: {err}", path.display()))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("{} is not a valid zip archive: {err}", path.display()))?;
    if archive.is_empty() {
        return Err(format!("{} contains no files", path.display()));
    }
    Ok(())
}

struct TempSmod {
    path: PathBuf,
}

impl TempSmod {
    fn new() -> Result<Self, String> {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-verify-{}-{unique}-{nanos}.smod",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSmod {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{CheckItem, CommandReport};

    fn sample_check_report(ok: bool) -> CheckReport {
        CheckReport {
            path: "demo".to_owned(),
            ok,
            checks: vec![
                CheckItem {
                    name: "api_version".to_owned(),
                    passed: ok,
                    detail: if ok {
                        "found ApiVersion::new(8, 0)"
                    } else {
                        "missing ApiVersion::new(8, 0)"
                    }
                    .to_owned(),
                },
                CheckItem {
                    name: "no_unsafe".to_owned(),
                    passed: true,
                    detail: "no unsafe keyword found".to_owned(),
                },
            ],
            cargo_test: Some(CommandReport {
                command: "cargo test".to_owned(),
                success: ok,
                exit_code: Some(if ok { 0 } else { 101 }),
                stdout: String::new(),
                stderr: String::new(),
            }),
            cargo_clippy: Some(CommandReport {
                command: "cargo clippy".to_owned(),
                success: true,
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn collect_check_errors_reports_failed_items_and_cargo_test() {
        let report = sample_check_report(false);
        let errors = collect_check_errors(&report);
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("api_version"), "errors: {errors:?}");
        assert!(
            errors[0].contains("missing ApiVersion"),
            "errors: {errors:?}"
        );
        assert!(
            errors[1].contains("cargo test failed"),
            "errors: {errors:?}"
        );
        assert!(collect_check_errors(&sample_check_report(true)).is_empty());
    }

    #[test]
    fn temp_smod_paths_are_unique_and_removed_on_drop() {
        let first = TempSmod::new().unwrap_or_else(|err| panic!("{err}"));
        let second = TempSmod::new().unwrap_or_else(|err| panic!("{err}"));
        assert_ne!(first.path(), second.path());
        let path = first.path().to_path_buf();
        fs::write(&path, b"temporary smod").unwrap_or_default();
        assert!(path.exists());
        drop(first);
        assert!(!path.exists());
        assert!(!second.path().exists());
    }

    #[test]
    fn run_verify_rejects_missing_plugin_directory_before_running_cargo() {
        let missing = std::env::temp_dir().join(format!(
            "sunrise-plugin-verify-missing-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&missing);
        let err = run_verify(&missing).err().unwrap_or_default();
        assert!(err.contains("no src directory found"), "error: {err}");
    }

    #[test]
    fn verify_report_serializes_ok_flag() {
        let report = VerifyReport {
            path: "demo".to_owned(),
            ok: false,
            check: sample_check_report(false),
            scenario: None,
            pack: None,
            errors: vec!["api_version: missing ApiVersion::new(8, 0)".to_owned()],
        };
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"ok\":false"));
        assert!(json.contains("\"errors\""));
    }
}
