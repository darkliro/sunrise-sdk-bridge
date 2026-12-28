//! Unified verify gate: checks, cargo tests/clippy, optional sim scenario, and pack.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::check::{self, CheckItem, CheckReport};
use crate::contracts::SmodArchiveReport;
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

pub fn verify_smod(path: &Path) -> Result<VerifyReport, String> {
    if !path.is_file() {
        return Err(format!("archive {} does not exist", path.display()));
    }
    verify_existing_smod(path)
}

pub fn run_verify(plugin_dir: &Path) -> Result<VerifyReport, String> {
    if plugin_dir.is_file() {
        return verify_existing_smod(plugin_dir);
    }
    let mut check = check::check_plugin(plugin_dir, true)?;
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
                pack_result = Some(result);
                match pack::inspect_smod_archive(temp.path()) {
                    Ok(report) => {
                        let archive_ok = report.checks.iter().all(|item| item.passed);
                        append_archive_report(&mut check, &report);
                        if !archive_ok {
                            ok = false;
                            for failed in report.checks.iter().filter(|item| !item.passed) {
                                errors.push(format!(
                                    "packed .smod verification failed: {}: {}",
                                    failed.name, failed.detail
                                ));
                            }
                        }
                    }
                    Err(err) => {
                        ok = false;
                        check.checks.push(CheckItem {
                            name: "smod_archive".to_owned(),
                            passed: false,
                            detail: err.clone(),
                        });
                        errors.push(format!("packed .smod verification failed: {err}"));
                    }
                }
            }
            Err(err) => {
                ok = false;
                errors.push(format!("pack failed: {err}"));
            }
        }
    }
    check.ok = ok;

    Ok(VerifyReport {
        path: plugin_dir.display().to_string(),
        ok,
        check,
        scenario,
        pack: pack_result,
        errors,
    })
}

fn archive_check_items(report: &SmodArchiveReport) -> Vec<CheckItem> {
    report
        .checks
        .iter()
        .map(|item| CheckItem {
            name: item.name.clone(),
            passed: item.passed,
            detail: item.detail.clone(),
        })
        .collect()
}

fn convert_diagnostics(
    diagnostics: &[crate::contracts::StructuredDiagnostic],
) -> Vec<check::StructuredDiagnostic> {
    diagnostics
        .iter()
        .map(|diagnostic| check::StructuredDiagnostic {
            level: diagnostic.level.clone(),
            code: diagnostic.code.clone(),
            file: diagnostic.file.clone(),
            line: diagnostic.line,
            column: diagnostic.column,
            message: diagnostic.message.clone(),
            hint: diagnostic.hint.clone(),
        })
        .collect()
}

fn append_archive_report(check: &mut CheckReport, report: &SmodArchiveReport) {
    check.checks.extend(archive_check_items(report));
    check
        .diagnostics
        .extend(convert_diagnostics(&report.diagnostics));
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

fn verify_existing_smod(path: &Path) -> Result<VerifyReport, String> {
    let mut errors = Vec::new();
    let (checks, diagnostics, ok) = match pack::inspect_smod_archive(path) {
        Ok(report) => {
            let ok = report.checks.iter().all(|item| item.passed);
            if !ok {
                for failed in report.checks.iter().filter(|item| !item.passed) {
                    errors.push(format!(
                        "smod archive verification failed: {}: {}",
                        failed.name, failed.detail
                    ));
                }
            }
            (
                archive_check_items(&report),
                convert_diagnostics(&report.diagnostics),
                ok,
            )
        }
        Err(err) => {
            errors.push(format!("smod archive verification failed: {err}"));
            (
                vec![CheckItem {
                    name: "smod_archive".to_owned(),
                    passed: false,
                    detail: err,
                }],
                Vec::new(),
                false,
            )
        }
    };
    let check = CheckReport {
        path: path.display().to_string(),
        ok,
        checks,
        cargo_test: None,
        cargo_clippy: None,
        service_graph: crate::contracts::ServiceGraphReport {
            path: path.display().to_string(),
            ok: true,
            plugins: Vec::new(),
            checks: Vec::new(),
            load_order: None,
            diagnostics: Vec::new(),
        },
        diagnostics,
    };
    Ok(VerifyReport {
        path: path.display().to_string(),
        ok,
        check,
        scenario: None,
        pack: None,
        errors,
    })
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
    use std::io::Write;

    use super::*;
    use crate::check::{CheckItem, CommandReport};

    const VALID_MANIFEST: &str = r#"id = "demo_plugin"
name = "Demo Plugin"
version = "0.1.0"
side = "server"
api = "0.2"
license = "MIT"
description = "Clean-room demo plugin"
authors = ["Sunrise"]

capabilities = ["registries"]

[native]
game = "26.3"
sunrise = "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c"
"#;

    const VALID_CARGO: &str = r#"[package]
name = "demo_plugin"
version = "0.1.0"
edition = "2024"
rust-version = "1.88"

[lib]
crate-type = ["cdylib", "rlib"]

[workspace]

[dependencies]
sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.2.0" }
"#;

    const VALID_LOCK: &str = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "sunrise-plugin-sdk"
version = "8.2.0"
source = "git+https://github.com/darkliro/sunrise-plugin-sdk?tag=v8.2.0#8b8ff298440acf096fef69845c4f9f19e2d97e90"
"#;

    const VALID_LICENSE: &str = r#"MIT License

Copyright (c) 2026 Sunrise SDK Bridge contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software.
"#;

    const VALID_README: &str = r#"# Demo Plugin

A clean-room Sunrise plugin with zero upstream Java code.
"#;

    const VALID_LIB: &str = r#"#![forbid(unsafe_code)]

pub fn on_enable() {}
"#;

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
            service_graph: crate::contracts::ServiceGraphReport {
                path: "demo".to_owned(),
                ok: true,
                plugins: Vec::new(),
                checks: Vec::new(),
                load_order: None,
                diagnostics: Vec::new(),
            },
            diagnostics: Vec::new(),
        }
    }

    fn valid_archive_entries() -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "sunrise-mod.toml".to_owned(),
                VALID_MANIFEST.as_bytes().to_vec(),
            ),
            ("Cargo.toml".to_owned(), VALID_CARGO.as_bytes().to_vec()),
            ("Cargo.lock".to_owned(), VALID_LOCK.as_bytes().to_vec()),
            ("LICENSE".to_owned(), VALID_LICENSE.as_bytes().to_vec()),
            ("README.md".to_owned(), VALID_README.as_bytes().to_vec()),
            ("src/lib.rs".to_owned(), VALID_LIB.as_bytes().to_vec()),
            (
                "libdemo_plugin.so".to_owned(),
                b"fake-cdylib-bytes".to_vec(),
            ),
        ]
    }

    fn write_archive(path: &Path, entries: &[(String, Vec<u8>)]) {
        let file = fs::File::create(path).unwrap_or_else(|err| panic!("{err}"));
        let mut zip = zip::ZipWriter::new(file);
        for (name, bytes) in entries {
            zip.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap_or_else(|err| panic!("{err}"));
            zip.write_all(bytes).unwrap_or_else(|err| panic!("{err}"));
        }
        zip.finish().unwrap_or_else(|err| panic!("{err}"));
    }

    fn temp_smod_path(label: &str) -> PathBuf {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "sunrise-plugin-verify-{label}-{}-{unique}.smod",
            std::process::id()
        ))
    }

    fn replace_entry(entries: &mut [(String, Vec<u8>)], name: &str, content: &str) {
        for (entry_name, bytes) in entries.iter_mut() {
            if entry_name == name {
                *bytes = content.as_bytes().to_vec();
                return;
            }
        }
        panic!("missing test entry {name}");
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
    fn run_verify_accepts_existing_smod_and_surfaces_all_archive_checks() {
        let valid_path = temp_smod_path("valid-existing");
        write_archive(&valid_path, &valid_archive_entries());
        let report = run_verify(&valid_path).unwrap_or_else(|err| panic!("{err}"));
        assert!(report.ok, "errors: {:?}", report.errors);
        assert!(report.check.ok);
        assert!(report.check.checks.len() > 1);
        for name in [
            "archive_entries",
            "manifest_schema",
            "license",
            "readme_clean_room",
            "cdylib_artifact",
            "rust_analysis",
        ] {
            assert!(
                report
                    .check
                    .checks
                    .iter()
                    .any(|check| check.name == name && check.passed),
                "missing passed check {name}: {:?}",
                report.check.checks
            );
        }
        assert!(report.check.diagnostics.is_empty());
        let _ = fs::remove_file(&valid_path);

        let invalid_path = temp_smod_path("invalid-existing");
        fs::write(&invalid_path, b"not a zip").unwrap_or_default();
        let report = run_verify(&invalid_path).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        assert!(!report.check.ok);
        assert!(!report.check.checks[0].passed);
        assert!(
            report
                .errors
                .iter()
                .any(|error| error.contains("smod archive verification failed"))
        );
        let _ = fs::remove_file(&invalid_path);
    }

    #[test]
    fn run_verify_rejects_invalid_existing_smod_contents() {
        let cases: [(&str, &str, &str, &str); 5] = [
            ("empty-license", "LICENSE", "", "license"),
            (
                "bad-readme",
                "README.md",
                "# Demo Plugin\n",
                "readme_clean_room",
            ),
            (
                "wrong-manifest",
                "sunrise-mod.toml",
                "api-not-used",
                "manifest_schema",
            ),
            ("path-dep", "Cargo.toml", "path-dep", "sdk_pin"),
            (
                "unsafe-ast",
                "src/lib.rs",
                "#![forbid(unsafe_code)]\n\npub fn bad() {\n    unsafe {}\n}\n",
                "rust_analysis",
            ),
        ];
        for (label, entry, replacement, expected_check) in cases {
            let mut entries = valid_archive_entries();
            let content = match label {
                "wrong-manifest" => VALID_MANIFEST.replace("api = \"0.2\"", "api = \"0.3\""),
                "path-dep" => VALID_CARGO.replace(
                    "{ git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }",
                    "{ path = \"../sunrise-plugin-sdk\" }",
                ),
                _ => replacement.to_owned(),
            };
            replace_entry(&mut entries, entry, &content);
            let path = temp_smod_path(label);
            write_archive(&path, &entries);
            let report = run_verify(&path).unwrap_or_else(|err| panic!("{err}"));
            assert!(!report.ok, "case {label} unexpectedly passed");
            assert!(!report.check.ok, "case {label} check unexpectedly passed");
            assert!(
                report
                    .check
                    .checks
                    .iter()
                    .any(|check| check.name == expected_check && !check.passed),
                "case {label} missing failed check {expected_check}: {:?}",
                report.check.checks
            );
            assert!(
                report
                    .errors
                    .iter()
                    .any(|error| error.contains("smod archive verification failed")),
                "case {label} errors: {:?}",
                report.errors
            );
            let _ = fs::remove_file(&path);
        }

        let mut entries = valid_archive_entries();
        replace_entry(
            &mut entries,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn on_enable() {\n    let value = Some(1);\n    value.unwrap();\n}\n",
        );
        let path = temp_smod_path("unwrap-ast");
        write_archive(&path, &entries);
        let report = run_verify(&path).unwrap_or_else(|err| panic!("{err}"));
        assert!(!report.ok);
        assert!(
            report
                .check
                .checks
                .iter()
                .any(|check| check.name == "rust_analysis" && !check.passed)
        );
        assert!(
            report
                .check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_LIFECYCLE_UNWRAP"))
        );
        let _ = fs::remove_file(&path);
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
