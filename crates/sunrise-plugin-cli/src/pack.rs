//! Builds a plugin library and packages it as a `.smod` zip archive in pure Rust.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestInfo {
    pub id: String,
    pub version: String,
    pub side: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherCheck {
    pub name: String,
    pub passed: bool,
    pub warning: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackResult {
    pub output: String,
    pub plugin_dir: String,
    pub manifest: ManifestInfo,
    pub artifact: String,
    pub files: Vec<String>,
}

pub fn pack_plugin(plugin_dir: &Path, out_path: &Path) -> Result<PackResult, String> {
    pack_plugin_with_options(plugin_dir, out_path, false, false)
}

pub fn pack_plugin_with_options(
    plugin_dir: &Path,
    out_path: &Path,
    release: bool,
    locked: bool,
) -> Result<PackResult, String> {
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let manifest = read_manifest(plugin_dir)?;
    if locked && !plugin_dir.join("Cargo.lock").is_file() {
        return Err(format!(
            "missing Cargo.lock at {}; `--locked` requires an existing lockfile before building",
            plugin_dir.join("Cargo.lock").display()
        ));
    }
    let launcher_errors = launcher_readiness_errors(&validate_launcher_readiness(plugin_dir));
    if !launcher_errors.is_empty() {
        return Err(format!(
            "launcher readiness validation failed:\n{}",
            launcher_errors.join("\n")
        ));
    }
    let artifact = run_cargo_build_lib(plugin_dir, release, locked)?;
    pack_with_artifact(plugin_dir, out_path, manifest, &artifact)
}

pub fn read_manifest(plugin_dir: &Path) -> Result<ManifestInfo, String> {
    let path = plugin_dir.join("sunrise-mod.toml");
    let content = fs::read_to_string(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!("missing sunrise-mod.toml at {}", path.display())
        } else {
            format!("failed to read {}: {err}", path.display())
        }
    })?;
    parse_manifest(&content)
}

pub fn parse_manifest(content: &str) -> Result<ManifestInfo, String> {
    let parsed = toml::from_str::<toml::Value>(content)
        .map_err(|err| format!("sunrise-mod.toml: invalid TOML: {err}"))?;
    let table = parsed
        .as_table()
        .ok_or_else(|| "sunrise-mod.toml: root must be a TOML table".to_owned())?;
    let id = required_string(table, "id")?;
    let version = required_string(table, "version")?;
    let side = required_string(table, "side")?;
    if side != "server" {
        return Err(format!(
            "sunrise-mod.toml: side must be \"server\" for SDK plugins (found \"{side}\")"
        ));
    }
    Ok(ManifestInfo { id, version, side })
}

fn required_string(table: &toml::Table, key: &str) -> Result<String, String> {
    let value = table
        .get(key)
        .ok_or_else(|| format!("sunrise-mod.toml: missing required field `{key}`"))?;
    let toml::Value::String(value) = value else {
        return Err(format!(
            "sunrise-mod.toml: required field `{key}` must be a string (found {})",
            value.type_str()
        ));
    };
    if value.trim().is_empty() {
        return Err(format!(
            "sunrise-mod.toml: required field `{key}` must not be empty"
        ));
    }
    Ok(value.clone())
}

fn run_cargo_build_lib(plugin_dir: &Path, release: bool, locked: bool) -> Result<PathBuf, String> {
    let mut args = vec![
        "build".to_owned(),
        "--lib".to_owned(),
        "--message-format=json-render-diagnostics".to_owned(),
    ];
    if release {
        args.push("--release".to_owned());
    }
    if locked {
        args.push("--locked".to_owned());
    }
    let output = Command::new("cargo")
        .args(&args)
        .current_dir(plugin_dir)
        .output()
        .map_err(|err| format!("failed to run cargo build --lib: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo build --lib failed in {}:\n{}{}",
            plugin_dir.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    find_cdylib_in_messages(&stdout, plugin_dir)
}

fn cdylib_extension() -> &'static str {
    if cfg!(target_os = "windows") {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    }
}

fn find_cdylib_in_messages(stdout: &str, plugin_dir: &Path) -> Result<PathBuf, String> {
    let manifest_path = plugin_dir.join("Cargo.toml");
    let expected_manifest = fs::canonicalize(&manifest_path)
        .map_err(|err| format!("failed to resolve {}: {err}", manifest_path.display()))?;
    let extension = cdylib_extension();
    let mut matches = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message.get("reason").and_then(|value| value.as_str()) != Some("compiler-artifact") {
            continue;
        }
        let matches_manifest = message
            .get("manifest_path")
            .and_then(|value| value.as_str())
            .and_then(|path| fs::canonicalize(path).ok())
            .is_some_and(|path| path == expected_manifest);
        if !matches_manifest {
            continue;
        }
        let is_cdylib = message
            .get("target")
            .and_then(|target| target.get("crate_types"))
            .and_then(|types| types.as_array())
            .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("cdylib")));
        if !is_cdylib {
            continue;
        }
        let Some(filenames) = message.get("filenames").and_then(|files| files.as_array()) else {
            continue;
        };
        for filename in filenames.iter().filter_map(|file| file.as_str()) {
            if Path::new(filename)
                .extension()
                .and_then(|value| value.to_str())
                == Some(extension)
            {
                matches.push(PathBuf::from(filename));
            }
        }
    }
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(format!(
            "cargo build --lib emitted no cdylib artifact for {}; ensure [lib] crate-type = [\"cdylib\"]",
            plugin_dir.display()
        )),
        count => Err(format!(
            "cargo build --lib emitted {count} cdylib artifacts for {}: {}",
            plugin_dir.display(),
            matches
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn pack_with_artifact(
    plugin_dir: &Path,
    out_path: &Path,
    manifest: ManifestInfo,
    artifact: &Path,
) -> Result<PackResult, String> {
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let manifest_path = plugin_dir.join("sunrise-mod.toml");
    if !manifest_path.is_file() {
        return Err(format!(
            "missing sunrise-mod.toml at {}",
            manifest_path.display()
        ));
    }
    let cargo_toml = plugin_dir.join("Cargo.toml");
    if !cargo_toml.is_file() {
        return Err(format!("missing Cargo.toml at {}", cargo_toml.display()));
    }
    let cargo_lock = plugin_dir.join("Cargo.lock");
    if !cargo_lock.is_file() {
        return Err(format!(
            "missing Cargo.lock at {}; run `cargo build --lib` first",
            cargo_lock.display()
        ));
    }
    if !artifact.is_file() {
        return Err(format!(
            "compiled cdylib artifact {} does not exist",
            artifact.display()
        ));
    }
    let launcher_errors = launcher_readiness_errors(&validate_launcher_readiness(plugin_dir));
    if !launcher_errors.is_empty() {
        return Err(format!(
            "launcher readiness validation failed:\n{}",
            launcher_errors.join("\n")
        ));
    }
    let artifact_name = artifact
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid artifact file name {}", artifact.display()))?
        .to_owned();
    let src_files = collect_src_files(plugin_dir)?;
    if !src_files.iter().any(|(name, _)| name == "src/lib.rs") {
        return Err(format!(
            "missing required source file {}",
            plugin_dir.join("src/lib.rs").display()
        ));
    }

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let base_files = [
        ("sunrise-mod.toml", &manifest_path),
        ("Cargo.toml", &cargo_toml),
        ("Cargo.lock", &cargo_lock),
    ];
    for (name, path) in base_files {
        let data =
            fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        entries.push((name.to_owned(), data));
    }
    for (name, path) in &src_files {
        let data =
            fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        entries.push((name.clone(), data));
    }
    for license in license_files(plugin_dir) {
        let name = license
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| format!("invalid license file name {}", license.display()))?
            .to_owned();
        let data = fs::read(&license)
            .map_err(|err| format!("failed to read {}: {err}", license.display()))?;
        entries.push((name, data));
    }
    let readme = plugin_dir.join("README.md");
    if readme.is_file() {
        let data = fs::read(&readme)
            .map_err(|err| format!("failed to read {}: {err}", readme.display()))?;
        entries.push(("README.md".to_owned(), data));
    }
    let resources_dir = plugin_dir.join("resources");
    if resources_dir.is_dir() {
        let mut resources = Vec::new();
        collect_dir_files(&resources_dir, &resources_dir, "resources", &mut resources)?;
        for (name, path) in resources {
            let data = fs::read(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            entries.push((name, data));
        }
    }
    let artifact_data = fs::read(artifact)
        .map_err(|err| format!("failed to read {}: {err}", artifact.display()))?;
    entries.push((artifact_name.clone(), artifact_data));

    if let Some(parent) = out_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let (tmp_path, tmp_file) = create_temp_output(out_path)?;
    if let Err(err) = write_zip_archive(tmp_file, &tmp_path, &entries) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = replace_output(&tmp_path, out_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let files: Vec<String> = entries.iter().map(|(name, _)| name.clone()).collect();
    Ok(PackResult {
        output: out_path.display().to_string(),
        plugin_dir: plugin_dir.display().to_string(),
        manifest,
        artifact: artifact_name,
        files,
    })
}

fn collect_src_files(plugin_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let src_dir = plugin_dir.join("src");
    if !src_dir.is_dir() {
        return Err(format!("missing src directory at {}", src_dir.display()));
    }
    let mut files = Vec::new();
    collect_dir_files(&src_dir, &src_dir, "src", &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn collect_dir_files(
    base_dir: &Path,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|err| format!("failed to read {}: {err}", dir.display()))?
    {
        let entry = entry.map_err(|err| format!("failed to read {}: {err}", dir.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if metadata.is_dir() {
            collect_dir_files(base_dir, &path, prefix, out)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(base_dir)
                .map_err(|err| format!("failed to relativize {}: {err}", path.display()))?;
            let relative = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((format!("{prefix}/{relative}"), path));
        }
    }
    Ok(())
}

const LICENSE_FILE_NAMES: [&str; 4] = ["LICENSE", "LICENSE.md", "LICENSE-MIT", "LICENSE-APACHE"];

fn license_files(plugin_dir: &Path) -> Vec<PathBuf> {
    LICENSE_FILE_NAMES
        .iter()
        .map(|name| plugin_dir.join(name))
        .filter(|path| path.is_file())
        .collect()
}

pub fn inspect_smod_archive(path: &Path) -> Result<Vec<String>, String> {
    if !path.is_file() {
        return Err(format!("archive {} does not exist", path.display()));
    }
    let metadata =
        fs::metadata(path).map_err(|err| format!("unable to stat {}: {err}", path.display()))?;
    if metadata.len() == 0 {
        return Err(format!("{} is empty", path.display()));
    }
    let file =
        File::open(path).map_err(|err| format!("unable to open {}: {err}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("{} is not a valid zip archive: {err}", path.display()))?;
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| format!("failed to read entry {index} in {}: {err}", path.display()))?;
        names.push(entry.name().to_owned());
    }
    if names.is_empty() {
        return Err(format!("{} contains no files", path.display()));
    }
    let mut missing = Vec::new();
    for required in ["sunrise-mod.toml", "Cargo.toml", "src/lib.rs"] {
        if !names.iter().any(|name| name == required) {
            missing.push(required);
        }
    }
    if !names
        .iter()
        .any(|name| LICENSE_FILE_NAMES.contains(&name.as_str()))
    {
        missing.push("LICENSE");
    }
    if !missing.is_empty() {
        return Err(format!(
            "{} is missing required archive entries: {}",
            path.display(),
            missing.join(", ")
        ));
    }
    names.sort();
    Ok(names)
}

pub fn validate_launcher_readiness(dir: &Path) -> Vec<LauncherCheck> {
    let cargo_content = fs::read_to_string(dir.join("Cargo.toml")).ok();
    let cargo_parsed = cargo_content
        .as_deref()
        .and_then(|content| toml::from_str::<toml::Value>(content).ok());

    let manifest_path = dir.join("sunrise-mod.toml");
    let manifest_content = fs::read_to_string(&manifest_path).ok();
    let manifest_result = match manifest_content.as_deref() {
        Some(content) => parse_manifest(content),
        None => Err(format!(
            "missing sunrise-mod.toml at {}",
            manifest_path.display()
        )),
    };

    let manifest_check = match &manifest_result {
        Ok(_) => LauncherCheck {
            name: "manifest".to_owned(),
            passed: true,
            warning: false,
            detail: format!("validated {}", manifest_path.display()),
        },
        Err(err) => LauncherCheck {
            name: "manifest".to_owned(),
            passed: false,
            warning: false,
            detail: format!("sunrise-mod.toml validation failed: {err}"),
        },
    };

    let native_check = check_native_section(manifest_content.as_deref());
    let sdk_check = check_sdk_dependency(cargo_parsed.as_ref());
    let license_check = check_license(dir);
    let lock_check = check_cargo_lock_file(dir);
    let forbid_check = check_forbid_unsafe(dir);
    let rust_version_check = check_rust_version(cargo_parsed.as_ref());
    let (sleep_findings, fs_findings, unwrap_findings) = scan_lifecycle_patterns(dir);
    let tick_passed = sleep_findings.is_empty() && fs_findings.is_empty();
    let tick_detail = if tick_passed {
        "no blocking sleep/fs calls found in tick/lifecycle code".to_owned()
    } else {
        let mut findings = sleep_findings;
        findings.extend(fs_findings);
        format!("blocking tick-thread findings: {}", findings.join("; "))
    };
    let tick_check = LauncherCheck {
        name: "blocking_tick_calls".to_owned(),
        passed: tick_passed,
        warning: true,
        detail: tick_detail,
    };
    let unwrap_passed = unwrap_findings.is_empty();
    let unwrap_detail = if unwrap_passed {
        "no unwrap/expect calls found in lifecycle code".to_owned()
    } else {
        format!(
            "unwrap/expect findings in lifecycle code: {}",
            unwrap_findings.join("; ")
        )
    };
    let unwrap_check = LauncherCheck {
        name: "lifecycle_unwrap_expect".to_owned(),
        passed: unwrap_passed,
        warning: true,
        detail: unwrap_detail,
    };

    vec![
        manifest_check,
        native_check,
        sdk_check,
        license_check,
        lock_check,
        forbid_check,
        rust_version_check,
        tick_check,
        unwrap_check,
    ]
}

pub fn launcher_readiness_errors(checks: &[LauncherCheck]) -> Vec<String> {
    checks
        .iter()
        .filter(|check| !check.passed && !check.warning)
        .map(|check| format!("{}: {}", check.name, check.detail))
        .collect()
}

fn check_native_section(manifest_content: Option<&str>) -> LauncherCheck {
    let Some(content) = manifest_content else {
        return LauncherCheck {
            name: "native_section".to_owned(),
            passed: false,
            warning: false,
            detail: "missing sunrise-mod.toml; cannot verify [native] section".to_owned(),
        };
    };
    let parsed = toml::from_str::<toml::Value>(content);
    let valid = parsed
        .ok()
        .and_then(|value| {
            value
                .as_table()
                .and_then(|root| root.get("native").cloned())
        })
        .and_then(|native| native.as_table().cloned())
        .is_some_and(|native| {
            !native.is_empty()
                && ["entry", "crate"].iter().all(|key| match native.get(*key) {
                    Some(toml::Value::String(value)) => !value.trim().is_empty(),
                    Some(_) => false,
                    None => true,
                })
        });
    LauncherCheck {
        name: "native_section".to_owned(),
        passed: valid,
        warning: false,
        detail: if valid {
            "sunrise-mod.toml declares a valid [native] section".to_owned()
        } else {
            "sunrise-mod.toml must declare a non-empty [native] section (entry/crate or native table)"
                .to_owned()
        },
    }
}

fn check_sdk_dependency(parsed: Option<&toml::Value>) -> LauncherCheck {
    let Some(parsed) = parsed else {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail: "Cargo.toml is unavailable; cannot verify sunrise-plugin-sdk pin".to_owned(),
        };
    };
    let dependency = parsed
        .as_table()
        .and_then(|table| table.get("dependencies"))
        .and_then(toml::Value::as_table)
        .and_then(|deps| deps.get("sunrise-plugin-sdk"));
    let Some(dependency) = dependency else {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail: "missing [dependencies] sunrise-plugin-sdk (expected git = ... and tag = \"v8.1.2\")"
                .to_owned(),
        };
    };
    let toml::Value::Table(table) = dependency else {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail: format!(
                "sunrise-plugin-sdk must use git + tag = \"v8.1.2\", found unsupported type {}",
                dependency.type_str()
            ),
        };
    };
    if table.contains_key("path") {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail: "sunrise-plugin-sdk must not use `path =`; use git = ... and tag = \"v8.1.2\" (SDK 8.x)".to_owned(),
        };
    }
    let git = table
        .get("git")
        .and_then(toml::Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let tag = table.get("tag").and_then(toml::Value::as_str);
    if git.is_none() {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail:
                "sunrise-plugin-sdk must specify `git = ...` and exact `tag = \"v8.1.2\"` (SDK 8.x)"
                    .to_owned(),
        };
    }
    if tag != Some("v8.1.2") {
        return LauncherCheck {
            name: "sdk_pin".to_owned(),
            passed: false,
            warning: false,
            detail: format!(
                "sunrise-plugin-sdk must require exact `tag = \"v8.1.2\"` (SDK 8.x), found {tag:?}"
            ),
        };
    }
    LauncherCheck {
        name: "sdk_pin".to_owned(),
        passed: true,
        warning: false,
        detail: "sunrise-plugin-sdk pinned via git tag v8.1.2".to_owned(),
    }
}

fn check_license(dir: &Path) -> LauncherCheck {
    let found = license_files(dir);
    let passed = !found.is_empty();
    LauncherCheck {
        name: "license".to_owned(),
        passed,
        warning: false,
        detail: if passed {
            format!(
                "found license file {}",
                found
                    .first()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default()
            )
        } else {
            format!(
                "missing LICENSE file at {} (expected LICENSE, LICENSE.md, LICENSE-MIT, or LICENSE-APACHE)",
                dir.display()
            )
        },
    }
}

fn check_cargo_lock_file(dir: &Path) -> LauncherCheck {
    let path = dir.join("Cargo.lock");
    let passed = path.is_file();
    LauncherCheck {
        name: "cargo_lock".to_owned(),
        passed,
        warning: false,
        detail: if passed {
            format!("found {}", path.display())
        } else {
            format!(
                "missing {}; run `cargo generate-lockfile` before packing",
                path.display()
            )
        },
    }
}

fn check_forbid_unsafe(dir: &Path) -> LauncherCheck {
    let lib_path = dir.join("src/lib.rs");
    let source = fs::read_to_string(&lib_path).ok();
    let passed = source.as_deref().is_some_and(|source| {
        let compact: String = strip_rust_noise(source)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        compact.contains("#![forbid(unsafe_code)]")
    });
    LauncherCheck {
        name: "forbid_unsafe_code".to_owned(),
        passed,
        warning: false,
        detail: if passed {
            "src/lib.rs declares #![forbid(unsafe_code)]".to_owned()
        } else {
            format!(
                "src/lib.rs at {} must declare #![forbid(unsafe_code)]",
                lib_path.display()
            )
        },
    }
}

fn check_rust_version(parsed: Option<&toml::Value>) -> LauncherCheck {
    let version = parsed
        .and_then(toml::Value::as_table)
        .and_then(|table| table.get("package"))
        .and_then(toml::Value::as_table)
        .and_then(|package| package.get("rust-version"))
        .and_then(toml::Value::as_str);
    let Some(version) = version else {
        return LauncherCheck {
            name: "rust_version".to_owned(),
            passed: false,
            warning: false,
            detail: "Cargo.toml [package] must declare rust-version = \"1.88\" or newer".to_owned(),
        };
    };
    let supported = parse_major_minor(version).is_some_and(|parsed| parsed >= (1, 88));
    LauncherCheck {
        name: "rust_version".to_owned(),
        passed: supported,
        warning: false,
        detail: if supported {
            format!("rust-version {version}")
        } else {
            format!("rust-version \"{version}\" must be >= 1.88")
        },
    }
}

fn parse_major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn strip_rust_noise(source: &str) -> String {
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
                    if bytes[index] == b'\n' {
                        out.push(b'\n');
                    }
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
                    b'\\' => {
                        if index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                            out.push(b'\n');
                        }
                        index = (index + 2).min(bytes.len());
                    }
                    b'"' => {
                        index += 1;
                        break;
                    }
                    b'\n' => {
                        out.push(b'\n');
                        index += 1;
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

struct FnSpan {
    name: String,
    start_line: usize,
    end_line: usize,
}

fn find_fn_spans(stripped: &str) -> Vec<FnSpan> {
    let bytes = stripped.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    while index + 3 < bytes.len() {
        if !stripped[index..].starts_with("fn ") {
            index += 1;
            continue;
        }
        let before_ok =
            index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
        if !before_ok {
            index += 3;
            continue;
        }
        let name_start = index + 3;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        let name = &stripped[name_start..name_end];
        if name.is_empty() {
            index += 3;
            continue;
        }
        let Some(open_rel) = stripped[name_end..].find('{') else {
            index = name_end;
            continue;
        };
        let open = name_end + open_rel;
        let mut depth = 0usize;
        let mut end = None;
        for (offset, ch) in stripped[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(open + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = end else {
            index = open + 1;
            continue;
        };
        let start_line = stripped[..index]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        let end_line = stripped[..close]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        spans.push(FnSpan {
            name: name.to_owned(),
            start_line,
            end_line,
        });
        index = close + 1;
    }
    spans
}

fn is_lifecycle_fn(name: &str) -> bool {
    name.starts_with("on_")
        || name.contains("tick")
        || matches!(
            name,
            "server_stopping" | "player_logged_in" | "register_commands" | "enable" | "disable"
        )
}

fn scan_lifecycle_patterns(dir: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let src_dir = dir.join("src");
    if src_dir.is_dir() {
        collect_rs_files_for_scan(&src_dir, &src_dir, &mut files);
    }
    let mut sleep_findings = Vec::new();
    let mut fs_findings = Vec::new();
    let mut unwrap_findings = Vec::new();
    for (relative, path) in files {
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        let stripped = strip_rust_noise(&source);
        let spans = find_fn_spans(&stripped);
        for (line_index, line) in stripped.lines().enumerate() {
            let line_no = line_index + 1;
            if line.contains("std::thread::sleep") || line.contains("thread::sleep") {
                sleep_findings.push(format!(
                    "{relative}:{line_no}: blocking std::thread::sleep call"
                ));
            }
            let enclosing = spans
                .iter()
                .find(|span| span.start_line <= line_no && line_no <= span.end_line);
            let Some(span) = enclosing else {
                continue;
            };
            if span.name.contains("tick") && (line.contains("fs::") || line.contains("File::")) {
                fs_findings.push(format!(
                    "{relative}:{line_no}: blocking filesystem call in {}",
                    span.name
                ));
            }
            if is_lifecycle_fn(&span.name)
                && (line.contains(".unwrap()") || line.contains(".expect("))
            {
                unwrap_findings.push(format!(
                    "{relative}:{line_no}: unwrap/expect in lifecycle fn {}",
                    span.name
                ));
            }
        }
    }
    (sleep_findings, fs_findings, unwrap_findings)
}

fn collect_rs_files_for_scan(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            collect_rs_files_for_scan(base, &path, out);
        } else if metadata.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            let relative = path
                .strip_prefix(base)
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.display().to_string());
            out.push((relative, path));
        }
    }
}

static TEMP_OUTPUT_COUNTER: AtomicU64 = AtomicU64::new(0);

fn create_temp_output(out_path: &Path) -> Result<(PathBuf, File), String> {
    let parent = out_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = out_path
        .file_name()
        .ok_or_else(|| format!("invalid output path {}", out_path.display()))?
        .to_string_lossy();
    loop {
        let counter = TEMP_OUTPUT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            counter
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!("failed to create {}: {err}", candidate.display()));
            }
        }
    }
}

fn replace_output(tmp_path: &Path, out_path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if out_path.exists() {
        fs::remove_file(out_path)
            .map_err(|err| format!("failed to remove existing {}: {err}", out_path.display()))?;
    }
    fs::rename(tmp_path, out_path)
        .map_err(|err| format!("failed to move archive to {}: {err}", out_path.display()))
}

fn write_zip_archive(file: File, path: &Path, entries: &[(String, Vec<u8>)]) -> Result<(), String> {
    let mut zip = ZipWriter::new(file);
    for (name, data) in entries {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(name.as_str(), options)
            .map_err(|err| format!("failed to start archive entry {name}: {err}"))?;
        zip.write_all(data)
            .map_err(|err| format!("failed to write archive entry {name}: {err}"))?;
    }
    zip.finish()
        .map_err(|err| format!("failed to finish archive {}: {err}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read;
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
                "sunrise-plugin-pack-{label}-{}-{unique}",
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

    #[test]
    fn parse_manifest_requires_id_version_and_server_side() {
        let manifest = parse_manifest(
            "id = \"demo_plugin\" # comment\nversion = \"0.1.0\"\nside = \"server\"\n[native]\ngame = \"26.3\"\n",
        )
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(manifest.id, "demo_plugin");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.side, "server");

        let missing_id = parse_manifest("version = \"0.1.0\"\nside = \"server\"\n")
            .err()
            .unwrap_or_default();
        assert!(missing_id.contains("missing required field `id`"));

        let missing_version = parse_manifest("id = \"demo\"\nside = \"server\"\n")
            .err()
            .unwrap_or_default();
        assert!(missing_version.contains("missing required field `version`"));

        let wrong_side = parse_manifest("id = \"demo\"\nversion = \"0.1.0\"\nside = \"client\"\n")
            .err()
            .unwrap_or_default();
        assert!(wrong_side.contains("side must be \"server\""));
    }

    #[test]
    fn parse_manifest_rejects_malformed_toml_and_wrong_types() {
        let manifest = parse_manifest(
            "id = \"demo_plugin\"\nversion = \"0.1.0\"\nside = \"server\"\n[native] # trailing comment\nfoo = \"bar\" # inline\n",
        )
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(manifest.id, "demo_plugin");

        let malformed = parse_manifest(
            "id = \"demo_plugin\"\nversion = \"0.1.0\"\nside = \"server\"\nbroken = [\n",
        )
        .err()
        .unwrap_or_default();
        assert!(
            malformed.contains("invalid TOML"),
            "unexpected: {malformed}"
        );

        let wrong_type = parse_manifest("id = 42\nversion = \"0.1.0\"\nside = \"server\"\n")
            .err()
            .unwrap_or_default();
        assert!(
            wrong_type.contains("must be a string"),
            "unexpected: {wrong_type}"
        );

        let empty = parse_manifest("id = \"\"\nversion = \"0.1.0\"\nside = \"server\"\n")
            .err()
            .unwrap_or_default();
        assert!(empty.contains("must not be empty"));
    }

    #[test]
    fn archive_contains_manifest_lock_sources_and_cdylib() {
        let temp = TempDir::new("archive");
        let plugin = temp.path().join("demo-plugin");
        fs::create_dir_all(plugin.join("src/nested")).unwrap_or_default();
        let manifest_text = "id = \"demo_plugin\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\n[native]\ngame = \"26.3\"\n";
        fs::write(plugin.join("sunrise-mod.toml"), manifest_text).unwrap_or_default();
        fs::write(
            plugin.join("Cargo.toml"),
            "[package]\nname = \"demo-plugin\"\nversion = \"0.1.0\"\nrust-version = \"1.88\"\n\n[dependencies]\nsunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }\n",
        )
        .unwrap_or_default();
        fs::write(plugin.join("Cargo.lock"), "version = 4\n").unwrap_or_default();
        fs::write(plugin.join("LICENSE"), "MIT\n").unwrap_or_default();
        fs::write(
            plugin.join("src/lib.rs"),
            "#![forbid(unsafe_code)]\npub const X: u8 = 1;\n",
        )
        .unwrap_or_default();
        fs::write(plugin.join("src/nested/mod.rs"), "pub const Y: u8 = 2;\n").unwrap_or_default();
        let artifact = plugin.join("libdemo_plugin.so");
        fs::write(&artifact, b"fake-cdylib-bytes").unwrap_or_default();

        let manifest = read_manifest(&plugin).unwrap_or_else(|err| panic!("{err}"));
        let out = temp.path().join("dist/demo.smod");
        let result = pack_with_artifact(&plugin, &out, manifest, &artifact)
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result.artifact, "libdemo_plugin.so");
        assert!(out.is_file());
        let dist_entries: Vec<_> = fs::read_dir(out.parent().unwrap_or(temp.path()))
            .unwrap_or_else(|err| panic!("{err}"))
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(dist_entries, vec!["demo.smod"]);

        let file = File::open(&out).unwrap_or_else(|err| panic!("{err}"));
        let mut archive = zip::ZipArchive::new(file).unwrap_or_else(|err| panic!("{err}"));
        let mut names = Vec::new();
        for index in 0..archive.len() {
            if let Ok(entry) = archive.by_index(index) {
                names.push(entry.name().to_owned());
            }
        }
        names.sort();
        assert_eq!(
            names,
            vec![
                "Cargo.lock",
                "Cargo.toml",
                "LICENSE",
                "libdemo_plugin.so",
                "src/lib.rs",
                "src/nested/mod.rs",
                "sunrise-mod.toml",
            ]
        );
        let inspected = inspect_smod_archive(&out).unwrap_or_else(|err| panic!("{err}"));
        assert!(inspected.contains(&"LICENSE".to_owned()));
        let mut archived_manifest = String::new();
        archive
            .by_name("sunrise-mod.toml")
            .unwrap_or_else(|err| panic!("{err}"))
            .read_to_string(&mut archived_manifest)
            .unwrap_or_default();
        assert_eq!(archived_manifest, manifest_text);
        let mut archived_artifact = Vec::new();
        archive
            .by_name("libdemo_plugin.so")
            .unwrap_or_else(|err| panic!("{err}"))
            .read_to_end(&mut archived_artifact)
            .unwrap_or_default();
        assert_eq!(archived_artifact, b"fake-cdylib-bytes");
    }

    #[test]
    fn find_cdylib_in_messages_selects_cdylib_artifact_and_fails_closed() {
        let temp = TempDir::new("cdylib-select");
        let root = temp.path().join("plugin");
        fs::create_dir_all(&root).unwrap_or_default();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap_or_default();
        let manifest_path = root.join("Cargo.toml");
        let warning = r#"{"reason":"compiler-message","message":{"message":"warn"}}"#;
        let rlib = serde_json::json!({
            "reason": "compiler-artifact",
            "manifest_path": manifest_path,
            "target": {"crate_types": ["rlib"]},
            "filenames": ["/tmp/libdemo.rlib"],
        })
        .to_string();
        let cdylib = serde_json::json!({
            "reason": "compiler-artifact",
            "manifest_path": manifest_path,
            "target": {"crate_types": ["cdylib", "rlib"]},
            "filenames": ["/tmp/libdemo.rlib", "/tmp/libdemo.so", "/tmp/libdemo.d"],
        })
        .to_string();
        let stdout = format!("{warning}\n{rlib}\n{cdylib}\n");
        let found = find_cdylib_in_messages(&stdout, &root).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(found, PathBuf::from("/tmp/libdemo.so"));

        assert!(find_cdylib_in_messages(&rlib, &root).is_err());
        assert!(find_cdylib_in_messages("not json", &root).is_err());
    }

    #[test]
    fn find_cdylib_in_messages_filters_rlib_from_filenames() {
        let temp = TempDir::new("cdylib-filter");
        fs::write(
            temp.path().join("Cargo.toml"),
            "[package]\nname = \"foo\"\n",
        )
        .unwrap_or_default();
        let artifact = serde_json::json!({
            "reason": "compiler-artifact",
            "manifest_path": temp.path().join("Cargo.toml"),
            "target": {"crate_types": ["cdylib"]},
            "filenames": ["/tmp/libfoo.rlib", "/tmp/libfoo.so"],
        })
        .to_string();
        let found =
            find_cdylib_in_messages(&artifact, temp.path()).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(found, PathBuf::from("/tmp/libfoo.so"));
    }

    #[test]
    fn create_temp_output_uses_unique_files_in_destination_directory() {
        let temp = TempDir::new("temp-output");
        let out = temp.path().join("plugin.smod");
        let (first_path, first_file) =
            create_temp_output(&out).unwrap_or_else(|err| panic!("{err}"));
        let (second_path, second_file) =
            create_temp_output(&out).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(first_path.parent(), out.parent());
        assert_eq!(second_path.parent(), out.parent());
        assert_ne!(first_path, second_path);
        assert!(first_path.is_file());
        assert!(second_path.is_file());
        drop(first_file);
        drop(second_file);
    }

    #[test]
    fn pack_rejects_missing_manifest_and_lock() {
        let temp = TempDir::new("missing");
        let error = read_manifest(temp.path()).err().unwrap_or_default();
        assert!(error.contains("missing sunrise-mod.toml"));

        let plugin = temp.path().join("plugin");
        fs::create_dir_all(plugin.join("src")).unwrap_or_default();
        fs::write(
            plugin.join("sunrise-mod.toml"),
            "id = \"p\"\nversion = \"0.1.0\"\nside = \"server\"\n",
        )
        .unwrap_or_default();
        fs::write(plugin.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap_or_default();
        fs::write(plugin.join("src/lib.rs"), "").unwrap_or_default();
        let artifact = temp.path().join("libp.so");
        fs::write(&artifact, b"x").unwrap_or_default();
        let manifest = read_manifest(&plugin).unwrap_or_else(|err| panic!("{err}"));
        let error = pack_with_artifact(&plugin, &temp.path().join("p.smod"), manifest, &artifact)
            .err()
            .unwrap_or_default();
        assert!(error.contains("missing Cargo.lock"));
    }

    #[test]
    fn pack_with_locked_checks_lockfile_before_cargo_build() {
        let temp = TempDir::new("locked-missing");
        let plugin = temp.path().join("plugin");
        fs::create_dir_all(&plugin).unwrap_or_default();
        fs::write(
            plugin.join("sunrise-mod.toml"),
            "id = \"p\"\nversion = \"0.1.0\"\nside = \"server\"\n",
        )
        .unwrap_or_default();
        fs::write(plugin.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap_or_default();
        let error = pack_plugin_with_options(&plugin, &temp.path().join("p.smod"), false, true)
            .err()
            .unwrap_or_default();
        assert!(error.contains("missing Cargo.lock"), "unexpected: {error}");
        assert!(error.contains("--locked"), "unexpected: {error}");
    }
}
