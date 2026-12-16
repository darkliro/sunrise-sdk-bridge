//! Environment and plugin readiness diagnostics for Sunrise SDK plugins.

use std::fs;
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
    let mut items = Vec::new();
    let cargo_path = dir.join("Cargo.toml");
    let parsed = match fs::read_to_string(&cargo_path) {
        Ok(content) => match toml::from_str::<toml::Value>(&content) {
            Ok(value) => {
                items.push(DoctorItem {
                    name: "cargo_toml".to_owned(),
                    passed: true,
                    detail: format!("parsed {}", cargo_path.display()),
                });
                Some(value)
            }
            Err(err) => {
                items.push(DoctorItem {
                    name: "cargo_toml".to_owned(),
                    passed: false,
                    detail: format!("{} is not valid TOML: {err}", cargo_path.display()),
                });
                None
            }
        },
        Err(err) => {
            items.push(DoctorItem {
                name: "cargo_toml".to_owned(),
                passed: false,
                detail: format!("unable to read {}: {err}", cargo_path.display()),
            });
            None
        }
    };

    items.push(check_cdylib_crate_type(parsed.as_ref()));
    for launcher in crate::pack::validate_launcher_readiness(dir) {
        items.push(DoctorItem {
            name: launcher.name,
            passed: launcher.passed || launcher.warning,
            detail: launcher.detail,
        });
    }
    items
}

fn check_cdylib_crate_type(parsed: Option<&toml::Value>) -> DoctorItem {
    let Some(parsed) = parsed else {
        return DoctorItem {
            name: "cdylib_crate_type".to_owned(),
            passed: false,
            detail: "Cargo.toml is unavailable; cannot verify [lib] crate-type".to_owned(),
        };
    };
    let has_cdylib = parsed
        .as_table()
        .and_then(|table| table.get("lib"))
        .and_then(toml::Value::as_table)
        .and_then(|lib| lib.get("crate-type"))
        .and_then(toml::Value::as_array)
        .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("cdylib")));
    DoctorItem {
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-plugin-doctor-{label}-{}-{unique}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap_or_default();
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

    const VALID_MANIFEST: &str =
        "id = \"demo\"\nversion = \"0.1.0\"\nside = \"server\"\n\n[native]\ngame = \"26.3\"\n";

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
        fs::write(temp.path().join("Cargo.toml"), VALID_CARGO_TOML).unwrap_or_default();
        fs::write(temp.path().join("Cargo.lock"), "version = 4\n").unwrap_or_default();
        fs::write(temp.path().join("LICENSE"), "MIT\n").unwrap_or_default();
        fs::create_dir_all(temp.path().join("src")).unwrap_or_default();
        fs::write(
            temp.path().join("src").join("lib.rs"),
            "#![forbid(unsafe_code)]\n",
        )
        .unwrap_or_default();
        fs::write(temp.path().join("sunrise-mod.toml"), VALID_MANIFEST).unwrap_or_default();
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
                "cargo_toml",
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
    fn doctor_plugin_checks_flag_missing_files_bad_cdylib_wrong_sdk_and_bad_manifest() {
        let temp = TempDir::new("invalid");
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[lib]\ncrate-type = [\"rlib\"]\n\n[dependencies]\nsunrise-plugin-sdk = { path = \"../sdk\", version = \"8.1.2\" }\n",
        )
        .unwrap_or_default();
        fs::write(
            temp.path().join("sunrise-mod.toml"),
            "id = \"demo\"\nversion = \"0.1.0\"\nside = \"client\"\n",
        )
        .unwrap_or_default();
        let report = run_doctor(Some(temp.path()));
        let failed: Vec<&str> = report
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.name.as_str())
            .collect();
        assert!(failed.contains(&"cargo_lock"), "failed: {failed:?}");
        assert!(failed.contains(&"cdylib_crate_type"), "failed: {failed:?}");
        assert!(failed.contains(&"sdk_pin"), "failed: {failed:?}");
        assert!(failed.contains(&"manifest"), "failed: {failed:?}");
        assert!(failed.contains(&"license"), "failed: {failed:?}");
        assert!(failed.contains(&"native_section"), "failed: {failed:?}");
        assert!(!report.ok);
        let sdk = report
            .checks
            .iter()
            .find(|check| check.name == "sdk_pin")
            .unwrap_or_else(|| panic!("missing sdk_pin"));
        assert!(sdk.detail.contains("path"), "detail: {}", sdk.detail);
        let manifest = report
            .checks
            .iter()
            .find(|check| check.name == "manifest")
            .unwrap_or_else(|| panic!("missing manifest"));
        assert!(
            manifest.detail.contains("side must be \"server\""),
            "detail: {}",
            manifest.detail
        );
    }
}
