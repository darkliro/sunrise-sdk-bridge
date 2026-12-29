#![forbid(unsafe_code)]

//! Single source of truth for the Sunrise Launcher plugin contract.

use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::contracts::{
    ArchiveFile, LAUNCHER_API, LauncherCheck, LauncherReport, SDK_TAG, ServiceContractDecl,
    StructuredDiagnostic,
};
use crate::rust_analysis::analyze_sources;

const MANIFEST_FILE: &str = "sunrise-mod.toml";
const CARGO_TOML_FILE: &str = "Cargo.toml";
const CARGO_LOCK_FILE: &str = "Cargo.lock";
const LICENSE_FILE: &str = "LICENSE";
const README_FILE: &str = "README.md";
const LIB_FILE: &str = "src/lib.rs";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct LauncherManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub side: String,
    pub api: String,
    pub license: String,
    pub description: Option<String>,
    pub authors: Option<Vec<String>>,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub soft_depends: Vec<String>,
    #[serde(default)]
    pub provides: Vec<ServiceContractDecl>,
    #[serde(default)]
    pub requires: Vec<ServiceContractDecl>,
    pub native: NativeSection,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct NativeSection {
    pub game: String,
    pub sunrise: String,
    pub mixins: Option<String>,
    #[serde(default)]
    pub serves_content: bool,
    #[serde(default)]
    pub mixin: Vec<toml::Value>,
    #[serde(default)]
    pub module: Vec<toml::Value>,
    #[serde(default)]
    pub bridge: Vec<toml::Value>,
    #[serde(default)]
    pub state: Vec<toml::Value>,
    #[serde(default, rename = "loop")]
    pub r#loop: Vec<toml::Value>,
}

pub fn parse_launcher_manifest(text: &str) -> Result<LauncherManifest, Vec<StructuredDiagnostic>> {
    let manifest: LauncherManifest = match toml::from_str(text) {
        Ok(manifest) => manifest,
        Err(error) => {
            let line = error
                .span()
                .map(|span| line_of_offset(text, span.start))
                .unwrap_or(1);
            let message = error.message();
            let section = toml_section_at_line(text, line);
            let is_native = section == "native"
                || section.starts_with("native.")
                || message.contains("missing field `native`");
            let code = if is_native {
                "E_LAUNCHER_NATIVE_SCHEMA"
            } else {
                "E_LAUNCHER_MANIFEST_SCHEMA"
            };
            let hint = if is_native {
                "Declare [native] with game = \"26.3\", a 40-hex lowercase sunrise revision, and only launcher-supported native fields."
            } else {
                "Make sunrise-mod.toml match the launcher API 0.2 manifest schema with required fields and no unknown fields."
            };
            return Err(vec![make_diag(
                code,
                MANIFEST_FILE,
                line,
                format!("invalid sunrise-mod.toml launcher manifest: {message}"),
                hint,
            )]);
        }
    };

    let mut diagnostics = Vec::new();

    if !valid_manifest_id(&manifest.id) {
        let message = if is_reserved_windows_id(&manifest.id) {
            format!(
                "launcher manifest id {:?} is a reserved Windows device name",
                manifest.id
            )
        } else {
            format!(
                "launcher manifest id {:?} must match [a-z0-9_]{{1,64}}",
                manifest.id
            )
        };
        diagnostics.push(make_diag(
            "E_LAUNCHER_ID",
            MANIFEST_FILE,
            toml_key_line(text, None, "id"),
            message,
            "Use 1-64 lowercase ASCII letters, digits, or underscores; never con/prn/aux/nul/com1-9/lpt1-9.",
        ));
    }
    if manifest.name.trim().is_empty() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_NAME",
            MANIFEST_FILE,
            toml_key_line(text, None, "name"),
            "launcher manifest name must not be empty".to_owned(),
            "Set a non-empty display name = \"...\".",
        ));
    }
    if manifest.version.trim().is_empty() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_VERSION",
            MANIFEST_FILE,
            toml_key_line(text, None, "version"),
            "launcher manifest version must not be empty".to_owned(),
            "Set a non-empty semantic version = \"0.1.0\".",
        ));
    }
    if manifest.side != "server" {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SIDE",
            MANIFEST_FILE,
            toml_key_line(text, None, "side"),
            format!(
                "launcher manifest side must be \"server\" for SDK plugins (found {:?})",
                manifest.side
            ),
            "Set side = \"server\".",
        ));
    }
    if manifest.api != LAUNCHER_API {
        diagnostics.push(make_diag(
            "E_LAUNCHER_API",
            MANIFEST_FILE,
            toml_key_line(text, None, "api"),
            format!(
                "launcher manifest api must be {:?} (found {:?})",
                LAUNCHER_API, manifest.api
            ),
            "Set api = \"0.2\".",
        ));
    }
    if manifest.license.trim().is_empty() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_MANIFEST_LICENSE",
            MANIFEST_FILE,
            toml_key_line(text, None, "license"),
            "launcher manifest license must not be empty".to_owned(),
            "Set license = \"MIT\" or your SPDX license identifier.",
        ));
    }
    let caps_ok = manifest.capabilities.len() == 1
        && manifest.capabilities.first().map(String::as_str) == Some("registries");
    if !caps_ok {
        diagnostics.push(make_diag(
            "E_LAUNCHER_CAPABILITIES",
            MANIFEST_FILE,
            toml_key_line(text, None, "capabilities"),
            format!(
                "launcher manifest capabilities must equal [\"registries\"] (found {:?})",
                manifest.capabilities
            ),
            "Set capabilities = [\"registries\"]; SDK plugins declare only the registries capability.",
        ));
    }
    if manifest.native.game.trim().is_empty() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_NATIVE_GAME",
            MANIFEST_FILE,
            toml_key_line(text, Some("native"), "game"),
            "launcher [native] game pin must not be empty".to_owned(),
            "Set [native] game = \"26.3\".",
        ));
    }
    if !is_full_revision(&manifest.native.sunrise) {
        diagnostics.push(make_diag(
            "E_LAUNCHER_NATIVE_SUNRISE",
            MANIFEST_FILE,
            toml_key_line(text, Some("native"), "sunrise"),
            format!(
                "launcher [native] sunrise pin {:?} must be exactly 40 lowercase hex characters",
                manifest.native.sunrise
            ),
            "Pin [native] sunrise to the exact 40-character lowercase git revision.",
        ));
    }
    if let Some(mixins) = &manifest.native.mixins
        && !is_full_revision(mixins)
    {
        diagnostics.push(make_diag(
            "E_LAUNCHER_NATIVE_MIXINS",
            MANIFEST_FILE,
            toml_key_line(text, Some("native"), "mixins"),
            format!(
                "launcher [native] mixins pin {mixins:?} must be exactly 40 lowercase hex characters"
            ),
            "Pin [native] mixins to an exact 40-character lowercase git revision or omit it.",
        ));
    }

    if diagnostics.is_empty() {
        Ok(manifest)
    } else {
        Err(diagnostics)
    }
}

pub fn validate_project(root: &Path) -> LauncherReport {
    let manifest_content = fs::read_to_string(root.join(MANIFEST_FILE)).ok();
    let (manifest_schema, native_section) = manifest_checks(manifest_content.as_deref());
    let cargo_content = fs::read_to_string(root.join(CARGO_TOML_FILE)).ok();
    let (sdk_pin, rust_version, cdylib_crate_type) = cargo_checks(cargo_content.as_deref());
    let lock_content = fs::read_to_string(root.join(CARGO_LOCK_FILE)).ok();
    let cargo_lock = cargo_lock_check(lock_content.as_deref());
    let license_content = fs::read_to_string(root.join(LICENSE_FILE)).ok();
    let license = license_check(license_content.as_deref());
    let readme_content = fs::read_to_string(root.join(README_FILE)).ok();
    let readme_clean_room = readme_check(readme_content.as_deref());
    let (sources, read_diags) = collect_project_sources(root);
    let has_lib = sources.iter().any(|(path, _)| path == LIB_FILE);
    let rust_analysis = rust_analysis_check(sources, read_diags, has_lib);

    report_from_checks(vec![
        manifest_schema,
        native_section,
        sdk_pin,
        cargo_lock,
        license,
        readme_clean_room,
        rust_version,
        cdylib_crate_type,
        rust_analysis,
    ])
}

pub fn validate_archive(files: &[ArchiveFile]) -> LauncherReport {
    let archive_entries = archive_entries_check(files);

    let (manifest_schema, native_section) = match archive_text(files, MANIFEST_FILE) {
        Ok(content) => manifest_checks(content),
        Err(error) => (
            failed_check("manifest_schema", vec![error.as_ref().clone()]),
            failed_check("native_section", vec![*error]),
        ),
    };

    let (sdk_pin, rust_version, cdylib_crate_type) = match archive_text(files, CARGO_TOML_FILE) {
        Ok(content) => cargo_checks(content),
        Err(error) => (
            failed_check("sdk_pin", vec![error.as_ref().clone()]),
            failed_check("rust_version", vec![error.as_ref().clone()]),
            failed_check("cdylib_crate_type", vec![*error]),
        ),
    };

    let cargo_lock = match archive_text(files, CARGO_LOCK_FILE) {
        Ok(content) => cargo_lock_check(content),
        Err(error) => failed_check("cargo_lock", vec![*error]),
    };
    let license = match archive_text(files, LICENSE_FILE) {
        Ok(content) => license_check(content),
        Err(error) => failed_check("license", vec![*error]),
    };
    let readme_clean_room = match archive_text(files, README_FILE) {
        Ok(content) => readme_check(content),
        Err(error) => failed_check("readme_clean_room", vec![*error]),
    };
    let cdylib_artifact = archive_cdylib_check(files);

    let mut sources = Vec::new();
    let mut read_diags = Vec::new();
    for file in files {
        let name = normalize_entry(&file.name);
        if name.starts_with("src/") && name.ends_with(".rs") {
            match std::str::from_utf8(&file.bytes) {
                Ok(text) => sources.push((name.to_string(), text.to_string())),
                Err(error) => read_diags.push(make_diag(
                    "E_LAUNCHER_SOURCE_READ",
                    name,
                    1,
                    format!("{name} is not valid UTF-8: {error}"),
                    "Store Rust source files as UTF-8 text.",
                )),
            }
        }
    }
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    let has_lib = sources.iter().any(|(path, _)| path == LIB_FILE);
    let rust_analysis = rust_analysis_check(sources, read_diags, has_lib);

    report_from_checks(vec![
        archive_entries,
        manifest_schema,
        native_section,
        sdk_pin,
        cargo_lock,
        license,
        readme_clean_room,
        rust_version,
        cdylib_crate_type,
        cdylib_artifact,
        rust_analysis,
    ])
}

fn manifest_checks(content: Option<&str>) -> (LauncherCheck, LauncherCheck) {
    let Some(text) = content else {
        let missing = || {
            make_diag(
                "E_LAUNCHER_MANIFEST_MISSING",
                MANIFEST_FILE,
                1,
                "missing sunrise-mod.toml at the plugin root".to_owned(),
                "Add sunrise-mod.toml declaring the launcher API 0.2 contract.",
            )
        };
        return (
            failed_check("manifest_schema", vec![missing()]),
            failed_check("native_section", vec![missing()]),
        );
    };

    match parse_launcher_manifest(text) {
        Ok(_) => (
            passed_check(
                "manifest_schema",
                "sunrise-mod.toml matches the launcher API 0.2 schema",
            ),
            passed_check(
                "native_section",
                "sunrise-mod.toml declares a valid [native] section",
            ),
        ),
        Err(diagnostics) => {
            let parse_failed = diagnostics.iter().any(|diagnostic| {
                matches!(
                    diagnostic.code.as_deref(),
                    Some("E_LAUNCHER_MANIFEST_SCHEMA" | "E_LAUNCHER_NATIVE_SCHEMA")
                )
            });
            let schema_diags = if parse_failed {
                diagnostics.clone()
            } else {
                diagnostics
                    .iter()
                    .filter(|diagnostic| {
                        !diagnostic
                            .code
                            .as_deref()
                            .is_some_and(|code| code.starts_with("E_LAUNCHER_NATIVE"))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let native_diags = if parse_failed {
                diagnostics
            } else {
                diagnostics
                    .into_iter()
                    .filter(|diagnostic| {
                        diagnostic
                            .code
                            .as_deref()
                            .is_some_and(|code| code.starts_with("E_LAUNCHER_NATIVE"))
                    })
                    .collect::<Vec<_>>()
            };
            let schema = if schema_diags.is_empty() {
                passed_check(
                    "manifest_schema",
                    "sunrise-mod.toml matches the launcher API 0.2 schema",
                )
            } else {
                failed_check("manifest_schema", schema_diags)
            };
            let native = if native_diags.is_empty() {
                passed_check(
                    "native_section",
                    "sunrise-mod.toml declares a valid [native] section",
                )
            } else {
                failed_check("native_section", native_diags)
            };
            (schema, native)
        }
    }
}

fn cargo_checks(content: Option<&str>) -> (LauncherCheck, LauncherCheck, LauncherCheck) {
    let Some(text) = content else {
        let missing = || {
            make_diag(
                "E_LAUNCHER_CARGO_TOML_MISSING",
                CARGO_TOML_FILE,
                1,
                "missing Cargo.toml at the plugin root".to_owned(),
                "Add Cargo.toml with [package], [lib] crate-type = [\"cdylib\"], and the pinned sunrise-plugin-sdk dependency.",
            )
        };
        return (
            failed_check("sdk_pin", vec![missing()]),
            failed_check("rust_version", vec![missing()]),
            failed_check("cdylib_crate_type", vec![missing()]),
        );
    };

    let parsed: toml::Value = match toml::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            let line = error
                .span()
                .map(|span| line_of_offset(text, span.start))
                .unwrap_or(1);
            let diagnostic = make_diag(
                "E_LAUNCHER_CARGO_TOML",
                CARGO_TOML_FILE,
                line,
                format!("Cargo.toml is not valid TOML: {}", error.message()),
                "Fix the TOML syntax in Cargo.toml.",
            );
            return (
                failed_check("sdk_pin", vec![diagnostic.clone()]),
                failed_check("rust_version", vec![diagnostic.clone()]),
                failed_check("cdylib_crate_type", vec![diagnostic]),
            );
        }
    };

    let sdk_diags = sdk_pin_diagnostics(&parsed, text);
    let sdk_pin = if sdk_diags.is_empty() {
        passed_check(
            "sdk_pin",
            format!("sunrise-plugin-sdk pinned via git tag {SDK_TAG} with no path dependencies"),
        )
    } else {
        failed_check("sdk_pin", sdk_diags)
    };

    let rust_version_diags = rust_version_diagnostics(&parsed, text);
    let rust_version = if rust_version_diags.is_empty() {
        passed_check(
            "rust_version",
            "Cargo.toml [package] rust-version is >= 1.88",
        )
    } else {
        failed_check("rust_version", rust_version_diags)
    };

    let cdylib_diags = cdylib_crate_type_diagnostics(&parsed, text);
    let cdylib_crate_type = if cdylib_diags.is_empty() {
        passed_check(
            "cdylib_crate_type",
            "Cargo.toml [lib] crate-type includes \"cdylib\"",
        )
    } else {
        failed_check("cdylib_crate_type", cdylib_diags)
    };

    (sdk_pin, rust_version, cdylib_crate_type)
}

fn sdk_pin_diagnostics(root: &toml::Value, text: &str) -> Vec<StructuredDiagnostic> {
    let mut diagnostics = Vec::new();
    collect_forbidden_section_diagnostics(root, text, &mut diagnostics);
    collect_dependency_path_diagnostics(root, text, &mut diagnostics);

    let Some(table) = root.as_table() else {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_DEP_MISSING",
            CARGO_TOML_FILE,
            1,
            "Cargo.toml root must be a TOML table".to_owned(),
            "Declare [dependencies] sunrise-plugin-sdk with git = ... and tag = \"v8.2.0\".",
        ));
        return diagnostics;
    };
    let Some(dependencies) = table.get("dependencies").and_then(toml::Value::as_table) else {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_DEP_MISSING",
            CARGO_TOML_FILE,
            toml_section_line(text, "dependencies"),
            "Cargo.toml is missing [dependencies] sunrise-plugin-sdk".to_owned(),
            "Add sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }.",
        ));
        return diagnostics;
    };
    let Some(sdk) = dependencies.get("sunrise-plugin-sdk") else {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_DEP_MISSING",
            CARGO_TOML_FILE,
            toml_section_line(text, "dependencies"),
            "Cargo.toml [dependencies] is missing sunrise-plugin-sdk".to_owned(),
            "Add sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }.",
        ));
        return diagnostics;
    };
    let Some(sdk_table) = sdk.as_table() else {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_PIN",
            CARGO_TOML_FILE,
            dependency_key_line(text, "sunrise-plugin-sdk", None),
            "sunrise-plugin-sdk must use a git table with exact tag = \"v8.2.0\"".to_owned(),
            "Use sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.2.0\" }.",
        ));
        return diagnostics;
    };

    let git = sdk_table
        .get("git")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if git.is_none() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_PIN",
            CARGO_TOML_FILE,
            dependency_key_line(text, "sunrise-plugin-sdk", Some("git")),
            "sunrise-plugin-sdk must specify a non-empty `git =` URL".to_owned(),
            "Pin sunrise-plugin-sdk with git = \"https://github.com/darkliro/sunrise-plugin-sdk\" and exact tag = \"v8.2.0\".",
        ));
    }
    let tag = sdk_table.get("tag").and_then(toml::Value::as_str);
    if tag != Some(SDK_TAG) {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SDK_PIN",
            CARGO_TOML_FILE,
            dependency_key_line(text, "sunrise-plugin-sdk", Some("tag")),
            format!("sunrise-plugin-sdk must require exact tag = {SDK_TAG:?} (found {tag:?})"),
            &format!("Set tag = \"{SDK_TAG}\" on sunrise-plugin-sdk."),
        ));
    }
    diagnostics
}

fn collect_forbidden_section_diagnostics(
    root: &toml::Value,
    text: &str,
    diagnostics: &mut Vec<StructuredDiagnostic>,
) {
    let Some(tables) = root.as_table() else {
        return;
    };
    for section in ["patch", "replace", "workspace"] {
        if tables.contains_key(section) {
            diagnostics.push(make_diag(
                "E_LAUNCHER_FORBIDDEN_SECTION",
                CARGO_TOML_FILE,
                toml_section_line(text, section),
                format!("Cargo.toml must not declare a [{section}] section"),
                "Remove [patch], [replace] and [workspace] from a native mod crate; the build supplies its own workspace and patches.",
            ));
        }
    }
}

fn collect_dependency_path_diagnostics(
    root: &toml::Value,
    text: &str,
    diagnostics: &mut Vec<StructuredDiagnostic>,
) {
    let Some(tables) = root.as_table() else {
        return;
    };
    let mut dependency_tables: Vec<&toml::Table> = Vec::new();
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = tables.get(key).and_then(toml::Value::as_table) {
            dependency_tables.push(table);
        }
    }
    if let Some(targets) = tables.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            if let Some(target_table) = target.as_table() {
                for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    if let Some(table) = target_table.get(key).and_then(toml::Value::as_table) {
                        dependency_tables.push(table);
                    }
                }
            }
        }
    }
    if let Some(workspace) = tables.get("workspace").and_then(toml::Value::as_table)
        && let Some(table) = workspace
            .get("dependencies")
            .and_then(toml::Value::as_table)
    {
        dependency_tables.push(table);
    }

    let mut seen = Vec::new();
    for dependencies in dependency_tables {
        for (name, dependency) in dependencies {
            let Some(dependency_table) = dependency.as_table() else {
                continue;
            };
            if dependency_table.contains_key("path") && !seen.contains(&name.as_str()) {
                seen.push(name.as_str());
                diagnostics.push(make_diag(
                    "E_LAUNCHER_DEPENDENCY_PATH",
                    CARGO_TOML_FILE,
                    dependency_path_line(text, name),
                    format!(
                        "dependency `{name}` uses `path =`; path dependencies are forbidden for packed plugins"
                    ),
                    "Replace path dependencies with a crates.io `version =` or a `git =` dependency pinned to an exact tag.",
                ));
            }
        }
    }
}

fn rust_version_diagnostics(root: &toml::Value, text: &str) -> Vec<StructuredDiagnostic> {
    let version = root
        .as_table()
        .and_then(|table| table.get("package"))
        .and_then(toml::Value::as_table)
        .and_then(|package| package.get("rust-version"))
        .and_then(toml::Value::as_str);
    let Some(version) = version else {
        return vec![make_diag(
            "E_LAUNCHER_RUST_VERSION",
            CARGO_TOML_FILE,
            toml_key_line(text, Some("package"), "rust-version"),
            "Cargo.toml [package] must declare rust-version = \"1.88\" or newer".to_owned(),
            "Add rust-version = \"1.88\" under [package].",
        )];
    };
    if parse_major_minor(version).is_some_and(|parsed| parsed >= (1, 88)) {
        Vec::new()
    } else {
        vec![make_diag(
            "E_LAUNCHER_RUST_VERSION",
            CARGO_TOML_FILE,
            toml_key_line(text, Some("package"), "rust-version"),
            format!("Cargo.toml [package] rust-version {version:?} must be >= 1.88"),
            "Set rust-version = \"1.88\" or newer under [package].",
        )]
    }
}

fn cdylib_crate_type_diagnostics(root: &toml::Value, text: &str) -> Vec<StructuredDiagnostic> {
    let crate_type = root
        .as_table()
        .and_then(|table| table.get("lib"))
        .and_then(toml::Value::as_table)
        .and_then(|lib| lib.get("crate-type"));
    let has_cdylib = match crate_type {
        Some(toml::Value::Array(values)) => {
            values.iter().any(|value| value.as_str() == Some("cdylib"))
        }
        Some(toml::Value::String(value)) => value == "cdylib",
        _ => false,
    };
    if has_cdylib {
        Vec::new()
    } else {
        let line = if crate_type.is_some() {
            toml_key_line(text, Some("lib"), "crate-type")
        } else {
            toml_section_line(text, "lib")
        };
        vec![make_diag(
            "E_LAUNCHER_CDYLIB_CRATE_TYPE",
            CARGO_TOML_FILE,
            line,
            "Cargo.toml [lib] crate-type must include \"cdylib\"".to_owned(),
            "Add [lib] crate-type = [\"cdylib\", \"rlib\"] to Cargo.toml.",
        )]
    }
}

fn cargo_lock_check(content: Option<&str>) -> LauncherCheck {
    let Some(text) = content else {
        return failed_check(
            "cargo_lock",
            vec![make_diag(
                "E_LAUNCHER_CARGO_LOCK_MISSING",
                CARGO_LOCK_FILE,
                1,
                "missing Cargo.lock at the plugin root".to_owned(),
                "Generate Cargo.lock with `cargo generate-lockfile` and include it in the plugin.",
            )],
        );
    };
    let parsed: toml::Value = match toml::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            let line = error
                .span()
                .map(|span| line_of_offset(text, span.start))
                .unwrap_or(1);
            return failed_check(
                "cargo_lock",
                vec![make_diag(
                    "E_LAUNCHER_CARGO_LOCK",
                    CARGO_LOCK_FILE,
                    line,
                    format!("Cargo.lock is not valid TOML: {}", error.message()),
                    "Regenerate Cargo.lock instead of editing it by hand.",
                )],
            );
        }
    };
    let has_sdk = parsed
        .as_table()
        .and_then(|table| table.get("package"))
        .and_then(toml::Value::as_array)
        .is_some_and(|packages| {
            packages.iter().any(|package| {
                package
                    .as_table()
                    .and_then(|table| table.get("name"))
                    .and_then(toml::Value::as_str)
                    == Some("sunrise-plugin-sdk")
            })
        });
    if has_sdk {
        passed_check(
            "cargo_lock",
            "Cargo.lock is valid and pins sunrise-plugin-sdk",
        )
    } else {
        failed_check(
            "cargo_lock",
            vec![make_diag(
                "E_LAUNCHER_CARGO_LOCK_SDK_MISSING",
                CARGO_LOCK_FILE,
                1,
                "Cargo.lock does not contain a sunrise-plugin-sdk package".to_owned(),
                "Regenerate Cargo.lock with sunrise-plugin-sdk pinned to the SDK git tag.",
            )],
        )
    }
}

fn license_check(content: Option<&str>) -> LauncherCheck {
    let Some(text) = content else {
        return failed_check(
            "license",
            vec![make_diag(
                "E_LAUNCHER_LICENSE_MISSING",
                LICENSE_FILE,
                1,
                "missing LICENSE file at the plugin root".to_owned(),
                "Add a LICENSE file with the full non-empty license text.",
            )],
        );
    };
    let non_whitespace = text.chars().filter(|ch| !ch.is_whitespace()).count();
    let lower = text.to_lowercase();
    let placeholder = ["todo", "tbd", "placeholder"]
        .iter()
        .any(|marker| lower.contains(marker));
    if non_whitespace < 32 || placeholder {
        let (message, hint) = if placeholder {
            (
                "LICENSE contains placeholder text instead of a license".to_owned(),
                "Replace the placeholder with the full license text (for example the MIT license).",
            )
        } else {
            (
                format!(
                    "LICENSE is too short ({non_whitespace} non-whitespace characters; at least 32 required)"
                ),
                "Add the full license text to LICENSE at the plugin root.",
            )
        };
        return failed_check(
            "license",
            vec![make_diag(
                "E_LAUNCHER_LICENSE_INVALID",
                LICENSE_FILE,
                1,
                message,
                hint,
            )],
        );
    }
    passed_check(
        "license",
        format!("LICENSE contains {non_whitespace} non-whitespace characters"),
    )
}

fn readme_check(content: Option<&str>) -> LauncherCheck {
    let Some(text) = content else {
        return failed_check(
            "readme_clean_room",
            vec![make_diag(
                "E_LAUNCHER_README_MISSING",
                README_FILE,
                1,
                "missing README.md at the plugin root".to_owned(),
                "Add README.md stating the implementation is clean-room and contains zero upstream Java code.",
            )],
        );
    };
    let lower = text.to_lowercase();
    let has_clean_room = lower.contains("clean-room") || lower.contains("clean room");
    let has_zero_java = lower.contains("zero upstream java code");
    let mut diagnostics = Vec::new();
    if !has_clean_room {
        diagnostics.push(make_diag(
            "E_LAUNCHER_README_CLEAN_ROOM",
            README_FILE,
            1,
            "README.md must state that the plugin implementation is clean-room".to_owned(),
            "Add a statement that the plugin is a clean-room implementation (use \"clean-room\" or \"clean room\").",
        ));
    }
    if !has_zero_java {
        diagnostics.push(make_diag(
            "E_LAUNCHER_README_NO_JAVA",
            README_FILE,
            1,
            "README.md must state that it contains zero upstream Java code".to_owned(),
            "Add the phrase \"zero upstream Java code\" to README.md.",
        ));
    }
    if diagnostics.is_empty() {
        passed_check(
            "readme_clean_room",
            "README.md declares a clean-room implementation with zero upstream Java code",
        )
    } else {
        failed_check("readme_clean_room", diagnostics)
    }
}

fn rust_analysis_check(
    sources: Vec<(String, String)>,
    mut diagnostics: Vec<StructuredDiagnostic>,
    has_lib: bool,
) -> LauncherCheck {
    if !has_lib {
        diagnostics.push(make_diag(
            "E_LAUNCHER_SOURCE_MISSING",
            LIB_FILE,
            1,
            "missing src/lib.rs crate root".to_owned(),
            "Add src/lib.rs with #![forbid(unsafe_code)] and safe plugin code.",
        ));
    }
    let report = analyze_sources(&sources);
    diagnostics.extend(report.diagnostics.iter().cloned());
    let passed =
        has_lib && diagnostics.is_empty() && report.is_clean() && report.forbid_unsafe_in_lib;
    if passed {
        return passed_check(
            "rust_analysis",
            format!(
                "Rust AST analysis clean across {} source file(s)",
                report.files_analyzed
            ),
        );
    }
    if diagnostics.is_empty() {
        diagnostics.push(make_diag(
            "E_LAUNCHER_RUST_ANALYSIS",
            LIB_FILE,
            1,
            "Rust AST analysis failed the launcher safety policy".to_owned(),
            "Remove unsafe code, lifecycle unwrap/expect/panic, and blocking calls in lifecycle handlers.",
        ));
    }
    failed_check("rust_analysis", diagnostics)
}

fn archive_entries_check(files: &[ArchiveFile]) -> LauncherCheck {
    let required = [
        MANIFEST_FILE,
        CARGO_TOML_FILE,
        CARGO_LOCK_FILE,
        LIB_FILE,
        LICENSE_FILE,
        README_FILE,
    ];
    let mut diagnostics = Vec::new();
    for name in required {
        if find_entry(files, name).is_none() {
            diagnostics.push(make_diag(
                "E_LAUNCHER_ARCHIVE_ENTRY_MISSING",
                name,
                1,
                format!("archive is missing required entry `{name}`"),
                "Include all required plugin files at the archive root before packing.",
            ));
        }
    }
    if diagnostics.is_empty() {
        passed_check(
            "archive_entries",
            "archive contains all required plugin files",
        )
    } else {
        failed_check("archive_entries", diagnostics)
    }
}

fn archive_cdylib_check(files: &[ArchiveFile]) -> LauncherCheck {
    match find_root_cdylib(files) {
        Some(name) => passed_check(
            "cdylib_artifact",
            format!("archive contains root cdylib artifact {name}"),
        ),
        None => failed_check(
            "cdylib_artifact",
            vec![make_diag(
                "E_LAUNCHER_ARCHIVE_CDYLIB_MISSING",
                "lib*.so",
                1,
                "archive is missing a root cdylib artifact (lib*.so, *.dylib, or *.dll)".to_owned(),
                "Build the plugin cdylib and include the platform library file at the archive root.",
            )],
        ),
    }
}

fn find_root_cdylib(files: &[ArchiveFile]) -> Option<String> {
    files.iter().find_map(|file| {
        let name = normalize_entry(&file.name);
        let is_so = name.starts_with("lib") && name.ends_with(".so") && name.len() > 6;
        let is_dylib = name.ends_with(".dylib") && name.len() > 6;
        let is_dll = name.ends_with(".dll") && name.len() > 4;
        if !name.contains('/') && (is_so || is_dylib || is_dll) {
            Some(name.to_string())
        } else {
            None
        }
    })
}

fn archive_text<'a>(
    files: &'a [ArchiveFile],
    name: &str,
) -> Result<Option<&'a str>, Box<StructuredDiagnostic>> {
    let Some(entry) = find_entry(files, name) else {
        return Ok(None);
    };
    std::str::from_utf8(&entry.bytes)
        .map(Some)
        .map_err(|error| {
            Box::new(make_diag(
                "E_LAUNCHER_INVALID_UTF8",
                name,
                1,
                format!("{name} is not valid UTF-8: {error}"),
                "Store plugin text files as UTF-8.",
            ))
        })
}

fn find_entry<'a>(files: &'a [ArchiveFile], name: &str) -> Option<&'a ArchiveFile> {
    files
        .iter()
        .find(|file| normalize_entry(&file.name) == name)
}

fn normalize_entry(name: &str) -> &str {
    name.trim_start_matches("./")
}

fn collect_project_sources(root: &Path) -> (Vec<(String, String)>, Vec<StructuredDiagnostic>) {
    let mut sources = Vec::new();
    let mut diagnostics = Vec::new();
    collect_project_dir(&root.join("src"), "src", &mut sources, &mut diagnostics);
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    (sources, diagnostics)
}

fn collect_project_dir(
    dir: &Path,
    relative: &str,
    sources: &mut Vec<(String, String)>,
    diagnostics: &mut Vec<StructuredDiagnostic>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative_path = format!("{relative}/{name}");
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_project_dir(&entry.path(), &relative_path, sources, diagnostics);
        } else if file_type.is_file() && name.ends_with(".rs") {
            match fs::read_to_string(entry.path()) {
                Ok(content) => sources.push((relative_path, content)),
                Err(error) => diagnostics.push(make_diag(
                    "E_LAUNCHER_SOURCE_READ",
                    &relative_path,
                    1,
                    format!("failed to read {relative_path}: {error}"),
                    "Ensure all Rust source files under src/ are UTF-8 text.",
                )),
            }
        }
    }
}

fn report_from_checks(checks: Vec<LauncherCheck>) -> LauncherReport {
    let mut diagnostics = Vec::new();
    for check in &checks {
        for diagnostic in &check.diagnostics {
            if !diagnostics.contains(diagnostic) {
                diagnostics.push(diagnostic.clone());
            }
        }
    }
    LauncherReport {
        checks,
        diagnostics,
    }
}

fn passed_check(name: &str, detail: impl Into<String>) -> LauncherCheck {
    LauncherCheck {
        name: name.to_owned(),
        passed: true,
        detail: detail.into(),
        diagnostics: Vec::new(),
    }
}

fn failed_check(name: &str, diagnostics: Vec<StructuredDiagnostic>) -> LauncherCheck {
    let detail = diagnostics
        .first()
        .map(|diagnostic| diagnostic.message.clone())
        .unwrap_or_else(|| format!("{name} check failed"));
    LauncherCheck {
        name: name.to_owned(),
        passed: false,
        detail,
        diagnostics,
    }
}

fn make_diag(
    code: &str,
    file: &str,
    line: u32,
    message: String,
    hint: &str,
) -> StructuredDiagnostic {
    StructuredDiagnostic {
        level: "error".to_owned(),
        code: Some(code.to_owned()),
        file: Some(file.to_owned()),
        line: Some(line),
        column: None,
        message,
        hint: Some(hint.to_owned()),
    }
}

fn valid_manifest_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !is_reserved_windows_id(id)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn is_reserved_windows_id(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || (id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && matches!(id.as_bytes()[3], b'1'..=b'9'))
}

fn is_full_revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn line_of_offset(text: &str, offset: usize) -> u32 {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    u32::try_from(text[..offset].bytes().filter(|byte| *byte == b'\n').count() + 1)
        .unwrap_or(u32::MAX)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_double && escaped {
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            escaped = true;
            continue;
        }
        match ch {
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_single && !in_double => return &line[..index],
            _ => {}
        }
    }
    line
}

fn toml_line_has_key(line: &str, key: &str) -> bool {
    let compact = line
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>();
    let key_eq = format!("{key}=");
    compact.starts_with(&key_eq)
        || compact.contains(&format!("{{{key_eq}"))
        || compact.contains(&format!(",{key_eq}"))
}

fn toml_key_line(text: &str, section: Option<&str>, key: &str) -> u32 {
    let mut current = String::new();
    let mut saw_section = false;
    for (index, raw) in text.lines().enumerate() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_owned();
            saw_section = true;
            continue;
        }
        let section_matches = match section {
            None => !saw_section,
            Some(expected) => current == expected,
        };
        if section_matches && toml_line_has_key(line, key) {
            return index as u32 + 1;
        }
    }
    for (index, raw) in text.lines().enumerate() {
        let line = strip_toml_comment(raw).trim();
        if toml_line_has_key(line, key) {
            return index as u32 + 1;
        }
    }
    1
}

fn toml_section_line(text: &str, section: &str) -> u32 {
    text.lines()
        .position(|raw| {
            let line = strip_toml_comment(raw).trim();
            line.starts_with('[')
                && line.ends_with(']')
                && line.trim_start_matches('[').trim_end_matches(']').trim() == section
        })
        .map_or(1, |index| index as u32 + 1)
}

fn toml_section_at_line(text: &str, line_number: u32) -> String {
    let mut current = String::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index as u32 + 1;
        if line_no > line_number {
            break;
        }
        let line = strip_toml_comment(raw).trim();
        if line.starts_with('[') && line.ends_with(']') {
            current = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_owned();
        }
    }
    current
}

fn dependency_key_line(text: &str, dependency: &str, key: Option<&str>) -> u32 {
    let mut in_dependency_section = false;
    let mut fallback = 1;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index as u32 + 1;
        let line = strip_toml_comment(raw).trim();
        if line.starts_with('[') && line.ends_with(']') {
            let section = line.trim_start_matches('[').trim_end_matches(']').trim();
            in_dependency_section =
                section.contains("dependencies") && section.contains(dependency);
            if in_dependency_section {
                fallback = line_no;
            }
            continue;
        }
        if in_dependency_section {
            if key.is_none_or(|key| toml_line_has_key(line, key)) {
                return line_no;
            }
            continue;
        }
        if toml_line_has_key(line, dependency) {
            if key.is_none_or(|key| toml_line_has_key(line, key)) {
                return line_no;
            }
            if fallback == 1 {
                fallback = line_no;
            }
        }
    }
    fallback
}

fn dependency_path_line(text: &str, dependency: &str) -> u32 {
    let mut in_dependency_section = false;
    let mut fallback = 1;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index as u32 + 1;
        let line = strip_toml_comment(raw).trim();
        if line.starts_with('[') && line.ends_with(']') {
            let section = line.trim_start_matches('[').trim_end_matches(']').trim();
            in_dependency_section =
                section.contains("dependencies") && section.contains(dependency);
            continue;
        }
        if in_dependency_section && toml_line_has_key(line, "path") {
            return line_no;
        }
        if toml_line_has_key(line, dependency) && toml_line_has_key(line, "path") {
            return line_no;
        }
        if fallback == 1 && toml_line_has_key(line, "path") {
            fallback = line_no;
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn archive_file(name: &str, content: &str) -> ArchiveFile {
        ArchiveFile {
            name: name.to_owned(),
            bytes: content.as_bytes().to_vec(),
        }
    }

    fn valid_archive() -> Vec<ArchiveFile> {
        vec![
            archive_file("sunrise-mod.toml", VALID_MANIFEST),
            archive_file("Cargo.toml", VALID_CARGO),
            archive_file("Cargo.lock", VALID_LOCK),
            archive_file("LICENSE", VALID_LICENSE),
            archive_file("README.md", VALID_README),
            archive_file("src/lib.rs", VALID_LIB),
            archive_file("libdemo_plugin.so", "binary"),
        ]
    }

    fn replace(files: &mut Vec<ArchiveFile>, name: &str, content: &str) {
        if let Some(file) = files.iter_mut().find(|file| file.name == name) {
            file.bytes = content.as_bytes().to_vec();
        } else {
            files.push(archive_file(name, content));
        }
    }

    fn remove(files: &mut Vec<ArchiveFile>, name: &str) {
        files.retain(|file| file.name != name);
    }

    fn check<'a>(report: &'a LauncherReport, name: &str) -> &'a LauncherCheck {
        report
            .checks
            .iter()
            .find(|check| check.name == name)
            .unwrap_or_else(|| panic!("missing check {name}"))
    }

    fn assert_diagnostic_shape(diagnostics: &[StructuredDiagnostic]) {
        assert!(!diagnostics.is_empty());
        for diagnostic in diagnostics {
            assert_eq!(diagnostic.level, "error");
            assert!(
                diagnostic
                    .code
                    .as_deref()
                    .is_some_and(|code| !code.is_empty())
            );
            assert!(
                diagnostic
                    .file
                    .as_deref()
                    .is_some_and(|file| !file.is_empty())
            );
            assert!(diagnostic.line.is_some_and(|line| line >= 1));
            assert!(
                diagnostic
                    .hint
                    .as_deref()
                    .is_some_and(|hint| !hint.is_empty())
            );
        }
    }

    #[test]
    fn valid_manifest_parses_and_accepts_launcher_native_fields() {
        let manifest = parse_launcher_manifest(VALID_MANIFEST).expect("valid manifest");
        assert_eq!(manifest.id, "demo_plugin");
        assert_eq!(manifest.api, LAUNCHER_API);
        assert_eq!(manifest.side, "server");
        assert_eq!(manifest.capabilities, vec!["registries".to_string()]);
        assert_eq!(manifest.native.game, "26.3");

        let full = format!(
            "{VALID_MANIFEST}\nmixins = \"0123456789abcdef0123456789abcdef01234567\"\nserves_content = false\nmixin = []\nmodule = []\nbridge = []\nstate = []\nloop = []\n"
        );
        let parsed = parse_launcher_manifest(&full).expect("full manifest");
        assert_eq!(
            parsed.native.mixins.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
    }

    #[test]
    fn manifest_rejects_wrong_api_native_capabilities_and_ids() {
        let wrong_api = VALID_MANIFEST.replace("api = \"0.2\"", "api = \"0.1\"");
        let diagnostics = parse_launcher_manifest(&wrong_api).unwrap_err();
        assert_diagnostic_shape(&diagnostics);
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_LAUNCHER_API"));
        assert_eq!(diagnostics[0].line, Some(5));

        let wrong_side = VALID_MANIFEST.replace("side = \"server\"", "side = \"client\"");
        let diagnostics = parse_launcher_manifest(&wrong_side).unwrap_err();
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_LAUNCHER_SIDE"));

        let wrong_caps = VALID_MANIFEST.replace(
            "capabilities = [\"registries\"]",
            "capabilities = [\"registries\", \"commands\"]",
        );
        let diagnostics = parse_launcher_manifest(&wrong_caps).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_CAPABILITIES")
        );

        let reserved_id = VALID_MANIFEST.replace("id = \"demo_plugin\"", "id = \"con\"");
        let diagnostics = parse_launcher_manifest(&reserved_id).unwrap_err();
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_LAUNCHER_ID"));

        let bad_id = VALID_MANIFEST.replace("id = \"demo_plugin\"", "id = \"Bad-Id\"");
        let diagnostics = parse_launcher_manifest(&bad_id).unwrap_err();
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_LAUNCHER_ID"));

        let empty_name = VALID_MANIFEST.replace("name = \"Demo Plugin\"", "name = \"  \"");
        let diagnostics = parse_launcher_manifest(&empty_name).unwrap_err();
        assert_eq!(diagnostics[0].code.as_deref(), Some("E_LAUNCHER_NAME"));

        let empty_license = VALID_MANIFEST.replace("license = \"MIT\"", "license = \"\"");
        let diagnostics = parse_launcher_manifest(&empty_license).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_MANIFEST_LICENSE")
        );
    }

    #[test]
    fn manifest_rejects_bad_native_fields_and_unknown_fields() {
        let wrong_sunrise = VALID_MANIFEST.replace(
            "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c",
            "72F9A5B6C515FF687EF9DF646BB2B897D59B4F8C",
        );
        let diagnostics = parse_launcher_manifest(&wrong_sunrise).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_NATIVE_SUNRISE")
        );
        assert_eq!(diagnostics[0].line, Some(14));

        let short_sunrise =
            VALID_MANIFEST.replace("72f9a5b6c515ff687ef9df646bb2b897d59b4f8c", "72f9a5b6");
        let diagnostics = parse_launcher_manifest(&short_sunrise).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_NATIVE_SUNRISE")
        );

        let bad_mixins = format!("{VALID_MANIFEST}\nmixins = \"not-a-revision\"\n");
        let diagnostics = parse_launcher_manifest(&bad_mixins).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_NATIVE_MIXINS")
        );

        let empty_game = VALID_MANIFEST.replace("game = \"26.3\"", "game = \"\"");
        let diagnostics = parse_launcher_manifest(&empty_game).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_NATIVE_GAME")
        );

        let missing_native = "id = \"demo\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\napi = \"0.2\"\nlicense = \"MIT\"\ncapabilities = [\"registries\"]\n";
        let diagnostics = parse_launcher_manifest(missing_native).unwrap_err();
        assert_diagnostic_shape(&diagnostics);
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_NATIVE_SCHEMA")
        );

        let unknown = VALID_MANIFEST.replace("[native]", "extra = \"nope\"\n\n[native]");
        let diagnostics = parse_launcher_manifest(&unknown).unwrap_err();
        assert_eq!(
            diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_MANIFEST_SCHEMA")
        );
    }

    #[test]
    fn valid_archive_passes_all_checks() {
        let report = validate_archive(&valid_archive());
        assert!(report.ok(), "unexpected errors: {:?}", report.errors());
        assert!(report.checks.iter().all(|check| check.passed));
        assert!(report.diagnostics.is_empty());
        assert!(check(&report, "rust_analysis").passed);
    }

    #[test]
    fn archive_rejects_empty_and_placeholder_license() {
        let mut files = valid_archive();
        replace(&mut files, "LICENSE", "  \n\t");
        let report = validate_archive(&files);
        assert!(!report.ok());
        let license = check(&report, "license");
        assert!(!license.passed);
        assert_diagnostic_shape(&license.diagnostics);
        assert_eq!(license.diagnostics[0].file.as_deref(), Some("LICENSE"));

        let mut files = valid_archive();
        replace(
            &mut files,
            "LICENSE",
            "TODO: add license text before publishing this plugin",
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        assert!(!check(&report, "license").passed);
    }

    #[test]
    fn archive_rejects_missing_clean_room_readme() {
        let mut files = valid_archive();
        replace(&mut files, "README.md", "# Demo\n\nA Sunrise plugin.\n");
        let report = validate_archive(&files);
        assert!(!report.ok());
        let readme = check(&report, "readme_clean_room");
        assert!(!readme.passed);
        assert_diagnostic_shape(&readme.diagnostics);
        assert!(
            readme.diagnostics.iter().any(
                |diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_README_CLEAN_ROOM")
            )
        );

        let mut files = valid_archive();
        replace(
            &mut files,
            "README.md",
            "# Demo\n\nClean-Room implementation with ZERO UPSTREAM JAVA CODE.\n",
        );
        assert!(validate_archive(&files).ok());
    }

    #[test]
    fn archive_rejects_path_dependencies_and_wrong_sdk_tag() {
        let mut files = valid_archive();
        replace(
            &mut files,
            "Cargo.toml",
            &format!("{VALID_CARGO}helper = {{ path = \"../helper\" }}\n"),
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let sdk = check(&report, "sdk_pin");
        assert!(!sdk.passed);
        assert_diagnostic_shape(&sdk.diagnostics);
        let path_diag = sdk
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == Some("E_LAUNCHER_DEPENDENCY_PATH"))
            .expect("path diagnostic");
        assert_eq!(path_diag.file.as_deref(), Some("Cargo.toml"));
        assert_eq!(path_diag.line, Some(12));

        let mut files = valid_archive();
        replace(
            &mut files,
            "Cargo.toml",
            &VALID_CARGO.replace("tag = \"v8.2.0\"", "tag = \"v8.1.1\""),
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let sdk = check(&report, "sdk_pin");
        assert!(!sdk.passed);
        assert_eq!(
            sdk.diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_SDK_PIN")
        );
        assert_eq!(sdk.diagnostics[0].line, Some(11));
    }

    #[test]
    fn archive_rejects_missing_cargo_lock_and_cdylib_artifact() {
        let mut files = valid_archive();
        remove(&mut files, "Cargo.lock");
        remove(&mut files, "libdemo_plugin.so");
        let report = validate_archive(&files);
        assert!(!report.ok());
        assert!(!check(&report, "cargo_lock").passed);
        assert!(!check(&report, "cdylib_artifact").passed);
        assert!(!check(&report, "archive_entries").passed);
        assert_diagnostic_shape(&check(&report, "cargo_lock").diagnostics);
        assert_diagnostic_shape(&check(&report, "cdylib_artifact").diagnostics);
        assert_diagnostic_shape(&check(&report, "archive_entries").diagnostics);
    }

    #[test]
    fn archive_rejects_invalid_lock_and_missing_sdk_package() {
        let mut files = valid_archive();
        replace(&mut files, "Cargo.lock", "version = [");
        let report = validate_archive(&files);
        assert!(!report.ok());
        let lock = check(&report, "cargo_lock");
        assert!(!lock.passed);
        assert_diagnostic_shape(&lock.diagnostics);

        let mut files = valid_archive();
        replace(
            &mut files,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"other\"\nversion = \"0.1.0\"\n",
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        assert!(!check(&report, "cargo_lock").passed);
    }

    #[test]
    fn archive_rejects_patch_replace_and_workspace_sections() {
        for section in ["[workspace]", "[patch.crates-io]", "[replace]"] {
            let mut files = valid_archive();
            let cargo = format!("{VALID_CARGO}\n{section}\n");
            replace(&mut files, "Cargo.toml", &cargo);
            let report = validate_archive(&files);
            assert!(!report.ok(), "section {section} must be rejected");
            let sdk = check(&report, "sdk_pin");
            assert!(
                sdk.diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code.as_deref()
                        == Some("E_LAUNCHER_FORBIDDEN_SECTION")),
                "missing forbidden-section diagnostic for {section}: {:?}",
                sdk.diagnostics
            );
        }
    }

    #[test]
    fn archive_rejects_wrong_rust_version_and_missing_cdylib_crate_type() {
        let mut files = valid_archive();
        replace(
            &mut files,
            "Cargo.toml",
            &VALID_CARGO.replace("rust-version = \"1.88\"", "rust-version = \"1.87\""),
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        assert!(!check(&report, "rust_version").passed);

        let mut files = valid_archive();
        replace(
            &mut files,
            "Cargo.toml",
            &VALID_CARGO.replace(
                "crate-type = [\"cdylib\", \"rlib\"]",
                "crate-type = [\"rlib\"]",
            ),
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let cdylib = check(&report, "cdylib_crate_type");
        assert!(!cdylib.passed);
        assert_diagnostic_shape(&cdylib.diagnostics);
    }

    #[test]
    fn archive_rejects_unsafe_unwrap_and_blocking_ast() {
        let mut files = valid_archive();
        replace(
            &mut files,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn bad() {\n    unsafe {}\n}\n",
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let analysis = check(&report, "rust_analysis");
        assert!(!analysis.passed);
        assert!(
            analysis
                .diagnostics
                .iter()
                .any(
                    |diagnostic| diagnostic.code.as_deref() == Some("E_UNSAFE_CODE")
                        && diagnostic.file.as_deref() == Some("src/lib.rs")
                        && diagnostic.line == Some(4)
                )
        );

        let mut files = valid_archive();
        replace(
            &mut files,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn on_enable() {\n    let value = Some(1);\n    value.unwrap();\n}\n",
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let analysis = check(&report, "rust_analysis");
        assert!(!analysis.passed);
        assert!(
            analysis
                .diagnostics
                .iter()
                .any(
                    |diagnostic| diagnostic.code.as_deref() == Some("E_LIFECYCLE_UNWRAP")
                        && diagnostic.line == Some(5)
                )
        );

        let mut files = valid_archive();
        replace(
            &mut files,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn on_enable() {\n    let _ = std::fs::read(\"config\");\n}\n",
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let analysis = check(&report, "rust_analysis");
        assert!(!analysis.passed);
        assert!(
            analysis
                .diagnostics
                .iter()
                .any(
                    |diagnostic| diagnostic.code.as_deref() == Some("E_BLOCKING_FS")
                        && diagnostic.line == Some(4)
                )
        );
    }

    #[test]
    fn archive_rejects_missing_forbid_unsafe_and_missing_lib() {
        let mut files = valid_archive();
        replace(&mut files, "src/lib.rs", "pub fn on_enable() {}\n");
        let report = validate_archive(&files);
        assert!(!report.ok());
        let analysis = check(&report, "rust_analysis");
        assert!(!analysis.passed);
        assert_diagnostic_shape(&analysis.diagnostics);

        let mut files = valid_archive();
        remove(&mut files, "src/lib.rs");
        let report = validate_archive(&files);
        assert!(!report.ok());
        assert!(!check(&report, "rust_analysis").passed);
        assert!(!check(&report, "archive_entries").passed);
    }

    #[test]
    fn archive_rejects_bad_manifest_and_wrong_key_lines() {
        let mut files = valid_archive();
        replace(
            &mut files,
            "sunrise-mod.toml",
            &VALID_MANIFEST.replace("api = \"0.2\"", "api = \"0.3\""),
        );
        let report = validate_archive(&files);
        assert!(!report.ok());
        let schema = check(&report, "manifest_schema");
        assert!(!schema.passed);
        assert_eq!(
            schema.diagnostics[0].code.as_deref(),
            Some("E_LAUNCHER_API")
        );
        assert_eq!(schema.diagnostics[0].line, Some(5));
        assert!(check(&report, "native_section").passed);
    }

    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct TempProject {
        path: std::path::PathBuf,
    }

    impl TempProject {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("sunrise-launcher-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("src")).expect("create temp project");
            let project = Self { path };
            project.write("sunrise-mod.toml", VALID_MANIFEST);
            project.write("Cargo.toml", VALID_CARGO);
            project.write("Cargo.lock", VALID_LOCK);
            project.write("LICENSE", VALID_LICENSE);
            project.write("README.md", VALID_README);
            project.write("src/lib.rs", VALID_LIB);
            project
        }

        fn write(&self, name: &str, content: &str) {
            let path = self.path.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(path, content).expect("write temp file");
        }

        fn remove(&self, name: &str) {
            let _ = fs::remove_file(self.path.join(name));
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn validate_project_accepts_valid_tree_and_rejects_violations() {
        let project = TempProject::new();
        let report = validate_project(&project.path);
        assert!(report.ok(), "unexpected errors: {:?}", report.errors());

        project.write("LICENSE", "");
        project.remove("README.md");
        project.remove("Cargo.lock");
        let report = validate_project(&project.path);
        assert!(!report.ok());
        assert!(!check(&report, "license").passed);
        assert!(!check(&report, "readme_clean_room").passed);
        assert!(!check(&report, "cargo_lock").passed);
        assert_diagnostic_shape(&check(&report, "license").diagnostics);
        assert_diagnostic_shape(&check(&report, "readme_clean_room").diagnostics);
        assert_diagnostic_shape(&check(&report, "cargo_lock").diagnostics);
    }
}
