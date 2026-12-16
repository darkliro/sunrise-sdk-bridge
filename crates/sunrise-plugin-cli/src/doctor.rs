//! Environment and plugin readiness diagnostics for Sunrise SDK plugins.

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

const MIN_RUSTC: (u32, u32) = (1, 88);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorItem {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<DoctorItem>,
}

pub fn run_doctor(plugin_dir: Option<&Path>) -> DoctorReport {
    let mut checks = vec![check_rustc(), check_cargo()];
    if let Some(dir) = plugin_dir {
        checks.extend(check_plugin_dir(dir));
    }
    DoctorReport {
        ok: checks.iter().all(|check| check.passed),
        checks,
    }
}

fn check_rustc() -> DoctorItem {
    match Command::new("rustc").arg("--version").output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let version = stdout.trim();
            match is_supported_rustc(version) {
                Some(true) => DoctorItem {
                    name: "rustc".to_owned(),
                    passed: true,
                    detail: version.to_owned(),
                },
                Some(false) => DoctorItem {
                    name: "rustc".to_owned(),
                    passed: false,
                    detail: format!(
                        "{version} is below the minimum supported rustc {}.{}",
                        MIN_RUSTC.0, MIN_RUSTC.1
                    ),
                },
                None => DoctorItem {
                    name: "rustc".to_owned(),
                    passed: false,
                    detail: format!("unable to parse rustc version from '{version}'"),
                },
            }
        }
        Ok(output) => DoctorItem {
            name: "rustc".to_owned(),
            passed: false,
            detail: format!(
                "rustc --version failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        },
        Err(err) => DoctorItem {
            name: "rustc".to_owned(),
            passed: false,
            detail: format!("failed to run rustc --version: {err}"),
        },
    }
}

fn check_cargo() -> DoctorItem {
    match Command::new("cargo").arg("--version").output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let version = stdout.trim();
            if version.is_empty() {
                DoctorItem {
                    name: "cargo".to_owned(),
                    passed: false,
                    detail: "cargo --version returned an empty version".to_owned(),
                }
            } else {
                DoctorItem {
                    name: "cargo".to_owned(),
                    passed: true,
                    detail: version.to_owned(),
                }
            }
        }
        Ok(output) => DoctorItem {
            name: "cargo".to_owned(),
            passed: false,
            detail: format!(
                "cargo --version failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        },
        Err(err) => DoctorItem {
            name: "cargo".to_owned(),
            passed: false,
            detail: format!("failed to run cargo --version: {err}"),
        },
    }
}

fn parse_rustc_version(version: &str) -> Option<(u32, u32)> {
    let rest = version.strip_prefix("rustc ")?;
    let token = rest.split_whitespace().next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn is_supported_rustc(version: &str) -> Option<bool> {
    parse_rustc_version(version).map(|parsed| parsed >= MIN_RUSTC)
}

fn check_plugin_dir(dir: &Path) -> Vec<DoctorItem> {
    crate::launcher::validate_project(dir)
        .checks
        .into_iter()
        .map(|check| DoctorItem {
            name: check.name,
            passed: check.passed,
            detail: check.detail,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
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
                "sunrise-plugin-doctor-{label}-{}-{unique}",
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
sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }
"#;

    const VALID_CARGO_LOCK: &str = r#"version = 4

[[package]]
name = "sunrise-plugin-sdk"
version = "8.1.2"
"#;

    const VALID_LICENSE: &str = "MIT License\n\nCopyright (c) 2026 Sunrise Plugin Authors\n\nPermission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the \"Software\"), to deal in the Software without restriction.\n";

    const VALID_README: &str = "# Demo\n\nThis plugin is a clean-room implementation and contains zero upstream Java code.\n";

    const VALID_MANIFEST: &str = "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n\n[native]\ngame = \"26.3\"\nsunrise = \"72f9a5b6c515ff687ef9df646bb2b897d59b4f8c\"\n";

    const VALID_SOURCE: &str = "#![forbid(unsafe_code)]\nfn on_disable() {}\n";

    fn write_valid_fixture(temp: &TempDir) {
        fs::write(temp.path().join("Cargo.toml"), VALID_CARGO_TOML).unwrap_or_default();
        fs::write(temp.path().join("Cargo.lock"), VALID_CARGO_LOCK).unwrap_or_default();
        fs::write(temp.path().join("LICENSE"), VALID_LICENSE).unwrap_or_default();
        fs::write(temp.path().join("README.md"), VALID_README).unwrap_or_default();
        fs::write(temp.path().join("sunrise-mod.toml"), VALID_MANIFEST).unwrap_or_default();
        fs::write(temp.path().join("src/lib.rs"), VALID_SOURCE).unwrap_or_default();
    }

    fn assert_plugin_check_fails(label: &str, check_name: &str, mutate: impl FnOnce(&Path)) {
        let temp = TempDir::new(label);
        write_valid_fixture(&temp);
        mutate(temp.path());
        let report = run_doctor(Some(temp.path()));
        assert!(!report.ok, "{label}: report should fail: {report:?}");
        let item = report
            .checks
            .iter()
            .find(|check| check.name == check_name)
            .unwrap_or_else(|| panic!("missing check {check_name}: {report:?}"));
        assert!(
            !item.passed,
            "{label}: {} should fail: {}",
            item.name, item.detail
        );
    }

    #[test]
    fn rustc_version_parser_enforces_minimum_1_88() {
        assert_eq!(
            parse_rustc_version("rustc 1.88.0 (abc 2025-06-01)"),
            Some((1, 88))
        );
        assert_eq!(
            parse_rustc_version("rustc 1.88.0-nightly (abc)"),
            Some((1, 88))
        );
        assert_eq!(parse_rustc_version("not-rustc 1.88.0"), None);
        assert_eq!(is_supported_rustc("rustc 1.87.0"), Some(false));
        assert_eq!(is_supported_rustc("rustc 1.88.0"), Some(true));
        assert_eq!(is_supported_rustc("rustc 1.89.0"), Some(true));
    }

    #[test]
    fn doctor_without_plugin_dir_reports_toolchain_checks() {
        let report = run_doctor(None);
        let names: Vec<&str> = report
            .checks
            .iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(names, vec!["rustc", "cargo"]);
        let json = serde_json::to_string(&report).unwrap_or_default();
        assert!(json.contains("\"ok\":"));
        assert!(json.contains("\"checks\":"));
    }

    #[test]
    fn doctor_plugin_checks_pass_for_valid_project() {
        let temp = TempDir::new("valid");
        write_valid_fixture(&temp);
        let report = run_doctor(Some(temp.path()));
        let plugin_names: Vec<&str> = report
            .checks
            .iter()
            .filter(|check| check.name != "rustc" && check.name != "cargo")
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(
            plugin_names,
            vec![
                "manifest_schema",
                "native_section",
                "sdk_pin",
                "cargo_lock",
                "license",
                "readme_clean_room",
                "rust_version",
                "cdylib_crate_type",
                "rust_analysis"
            ]
        );
        for check in report
            .checks
            .iter()
            .filter(|check| check.name != "rustc" && check.name != "cargo")
        {
            assert!(
                check.passed,
                "check {} failed: {}",
                check.name, check.detail
            );
        }
    }

    #[test]
    fn doctor_plugin_checks_fail_for_zero_false_green_cases() {
        assert_plugin_check_fails("empty-license", "license", |root| {
            fs::write(root.join("LICENSE"), " \n").unwrap_or_default();
        });
        assert_plugin_check_fails("missing-readme", "readme_clean_room", |root| {
            fs::remove_file(root.join("README.md")).unwrap_or_default();
        });
        assert_plugin_check_fails("path-dep", "sdk_pin", |root| {
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { path = \"../sdk\", version = \"8.1.2\" }\n",
            )
            .unwrap_or_default();
        });
        assert_plugin_check_fails("wrong-native", "native_section", |root| {
            fs::write(
                root.join("sunrise-mod.toml"),
                "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n\n[native]\ngame = \"26.3\"\nsunrise = \"not-a-full-revision\"\n",
            )
            .unwrap_or_default();
        });
        assert_plugin_check_fails("lifecycle", "rust_analysis", |root| {
            fs::write(
                root.join("src/lib.rs"),
                "#![forbid(unsafe_code)]\nfn on_enable() {\n    let _ = Some(1).unwrap();\n    let _ = std::fs::read_to_string(\"state.txt\");\n}\n",
            )
            .unwrap_or_default();
        });
        assert_plugin_check_fails("rlib", "cdylib_crate_type", |root| {
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[lib]\ncrate-type = [\"rlib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }\n",
            )
            .unwrap_or_default();
        });
    }
}
