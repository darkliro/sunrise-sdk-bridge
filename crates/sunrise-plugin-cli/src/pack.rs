//! Builds a plugin library and packages it as a `.smod` zip archive in pure Rust.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::contracts::{
    ArchiveFile, LauncherCheck, LauncherReport, SmodArchiveReport, StructuredDiagnostic,
};

const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestInfo {
    pub id: String,
    pub version: String,
    pub side: String,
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
    validate_project_report(plugin_dir)?;
    let artifact = run_cargo_build_lib(plugin_dir, release, locked)?;
    pack_with_artifact(plugin_dir, out_path, manifest, &artifact)
}

fn validate_project_report(plugin_dir: &Path) -> Result<(), String> {
    let report: LauncherReport = crate::launcher::validate_project(plugin_dir);
    if report.ok() {
        Ok(())
    } else {
        Err(format!(
            "launcher readiness validation failed:\n{}",
            report.errors().join("\n")
        ))
    }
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
    let manifest = crate::launcher::parse_launcher_manifest(content).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(ManifestInfo {
        id: manifest.id,
        version: manifest.version,
        side: manifest.side,
    })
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
    validate_project_report(plugin_dir)?;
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
    let license_path = plugin_dir.join("LICENSE");
    let readme_path = plugin_dir.join("README.md");
    let base_files = [
        ("sunrise-mod.toml", &manifest_path),
        ("Cargo.toml", &cargo_toml),
        ("Cargo.lock", &cargo_lock),
        ("LICENSE", &license_path),
        ("README.md", &readme_path),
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
        if name == "LICENSE" {
            continue;
        }
        let data = fs::read(&license)
            .map_err(|err| format!("failed to read {}: {err}", license.display()))?;
        entries.push((name, data));
    }
    let sim_toml = plugin_dir.join("sim.toml");
    if sim_toml.is_file() {
        let data = fs::read(&sim_toml)
            .map_err(|err| format!("failed to read {}: {err}", sim_toml.display()))?;
        entries.push(("sim.toml".to_owned(), data));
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

    let report = match inspect_smod_archive(out_path) {
        Ok(report) => report,
        Err(err) => {
            let _ = fs::remove_file(out_path);
            return Err(format!(
                "packed .smod verification failed for {}: {err}",
                out_path.display()
            ));
        }
    };
    if !checks_passed(&report.checks) {
        let failures = report
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| format!("{}: {}", check.name, check.detail))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = fs::remove_file(out_path);
        return Err(format!(
            "packed .smod verification failed for {}:\n{failures}",
            out_path.display()
        ));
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

pub fn inspect_smod_archive(path: &Path) -> Result<SmodArchiveReport, String> {
    if !path.is_file() {
        return Err(format!("archive {} does not exist", path.display()));
    }
    let metadata =
        fs::metadata(path).map_err(|err| format!("unable to stat {}: {err}", path.display()))?;
    if metadata.len() == 0 {
        return Err(format!("{} is empty", path.display()));
    }
    reject_duplicate_entries(path)?;
    let file =
        File::open(path).map_err(|err| format!("unable to open {}: {err}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("{} is not a valid zip archive: {err}", path.display()))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "{} contains too many entries ({} > {MAX_ARCHIVE_ENTRIES})",
            path.display(),
            archive.len()
        ));
    }
    let mut files = Vec::with_capacity(archive.len());
    let mut entries = Vec::with_capacity(archive.len());
    let mut seen = HashSet::new();
    let mut total_bytes = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("failed to read entry {index} in {}: {err}", path.display()))?;
        let name = entry.name().to_owned();
        if entry.is_dir() {
            validate_archive_entry_name(path, name.trim_end_matches('/'))?;
            continue;
        }
        validate_archive_entry_name(path, &name)?;
        if !seen.insert(name.clone()) {
            return Err(format!(
                "{} contains duplicate archive entry `{name}`",
                path.display()
            ));
        }
        if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(format!(
                "{} entry `{name}` is too large ({} bytes > {MAX_ARCHIVE_ENTRY_BYTES})",
                path.display(),
                entry.size()
            ));
        }
        let mut bytes = Vec::new();
        let mut limited = (&mut entry).take(MAX_ARCHIVE_ENTRY_BYTES + 1);
        limited
            .read_to_end(&mut bytes)
            .map_err(|err| format!("failed to read entry `{name}` in {}: {err}", path.display()))?;
        if bytes.len() as u64 > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(format!(
                "{} entry `{name}` exceeds {MAX_ARCHIVE_ENTRY_BYTES} bytes",
                path.display()
            ));
        }
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        if total_bytes > MAX_ARCHIVE_TOTAL_BYTES {
            return Err(format!(
                "{} exceeds the total archive size limit of {MAX_ARCHIVE_TOTAL_BYTES} bytes",
                path.display()
            ));
        }
        entries.push(name.clone());
        files.push(ArchiveFile { name, bytes });
    }
    if files.is_empty() {
        return Err(format!("{} contains no files", path.display()));
    }
    entries.sort();
    let report = crate::launcher::validate_archive(&files);
    let diagnostics: Vec<StructuredDiagnostic> = report.diagnostics;
    Ok(SmodArchiveReport {
        path: path.display().to_string(),
        entries,
        checks: report.checks,
        diagnostics,
    })
}

fn reject_duplicate_entries(path: &Path) -> Result<(), String> {
    let mut file =
        File::open(path).map_err(|err| format!("unable to open {}: {err}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|err| format!("unable to stat {}: {err}", path.display()))?
        .len();
    let tail_len = len.min(65_557);
    file.seek(SeekFrom::Start(len - tail_len))
        .map_err(|err| format!("unable to seek {}: {err}", path.display()))?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail)
        .map_err(|err| format!("unable to read {}: {err}", path.display()))?;
    let Some(eocd_rel) = tail
        .windows(4)
        .rposition(|window| window == [0x50, 0x4b, 0x05, 0x06])
    else {
        return Ok(());
    };
    if eocd_rel + 22 > tail.len() {
        return Ok(());
    }
    let eocd = &tail[eocd_rel..];
    let entries = usize::from(u16::from_le_bytes([eocd[10], eocd[11]]));
    let central_size = u64::from(u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]));
    let central_offset = u64::from(u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]));
    if entries == usize::from(u16::MAX)
        || central_size == u64::from(u32::MAX)
        || central_offset == u64::from(u32::MAX)
        || central_offset.saturating_add(central_size) > len
    {
        return Ok(());
    }
    if entries > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "{} contains too many entries ({entries} > {MAX_ARCHIVE_ENTRIES})",
            path.display()
        ));
    }
    file.seek(SeekFrom::Start(central_offset))
        .map_err(|err| format!("unable to seek {}: {err}", path.display()))?;
    let mut central = vec![0u8; central_size as usize];
    file.read_exact(&mut central)
        .map_err(|err| format!("unable to read {}: {err}", path.display()))?;
    let mut pos = 0usize;
    let mut seen = HashSet::new();
    for _ in 0..entries {
        if pos + 46 > central.len() || central[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Ok(());
        }
        let name_len = usize::from(u16::from_le_bytes([central[pos + 28], central[pos + 29]]));
        let extra_len = usize::from(u16::from_le_bytes([central[pos + 30], central[pos + 31]]));
        let comment_len = usize::from(u16::from_le_bytes([central[pos + 32], central[pos + 33]]));
        let name_start = pos + 46;
        let name_end = name_start + name_len;
        let record_end = name_end + extra_len + comment_len;
        if record_end > central.len() {
            return Ok(());
        }
        let name = String::from_utf8_lossy(&central[name_start..name_end]).into_owned();
        if !seen.insert(name.clone()) {
            return Err(format!(
                "{} contains duplicate archive entry `{name}`",
                path.display()
            ));
        }
        pos = record_end;
    }
    Ok(())
}

fn checks_passed(checks: &[LauncherCheck]) -> bool {
    checks.iter().all(|check| check.passed)
}

fn validate_archive_entry_name(path: &Path, name: &str) -> Result<(), String> {
    let unsafe_path = || {
        format!(
            "{} contains unsafe archive entry path {name:?}",
            path.display()
        )
    };
    if name.is_empty() || name.contains('\0') || name.contains('\\') {
        return Err(unsafe_path());
    }
    let bytes = name.as_bytes();
    if bytes.first() == Some(&b'/')
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
    {
        return Err(unsafe_path());
    }
    if name
        .split('/')
        .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err(unsafe_path());
    }
    Ok(())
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
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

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

[workspace]

[dependencies]
sunrise-plugin-sdk = { git = "https://github.com/darkliro/sunrise-plugin-sdk", tag = "v8.1.2" }
"#;

    const VALID_LOCK: &str = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "sunrise-plugin-sdk"
version = "8.1.2"
source = "git+https://github.com/darkliro/sunrise-plugin-sdk?tag=v8.1.2#8b8ff298440acf096fef69845c4f9f19e2d97e90"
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

    fn write_plugin_project(plugin: &Path) {
        fs::create_dir_all(plugin.join("src")).unwrap_or_default();
        fs::write(plugin.join("sunrise-mod.toml"), VALID_MANIFEST).unwrap_or_default();
        fs::write(plugin.join("Cargo.toml"), VALID_CARGO).unwrap_or_default();
        fs::write(plugin.join("Cargo.lock"), VALID_LOCK).unwrap_or_default();
        fs::write(plugin.join("LICENSE"), VALID_LICENSE).unwrap_or_default();
        fs::write(plugin.join("README.md"), VALID_README).unwrap_or_default();
        fs::write(plugin.join("src/lib.rs"), VALID_LIB).unwrap_or_default();
    }

    fn archive_file(name: &str, content: &str) -> ArchiveFile {
        ArchiveFile {
            name: name.to_owned(),
            bytes: content.as_bytes().to_vec(),
        }
    }

    fn valid_archive_files() -> Vec<ArchiveFile> {
        vec![
            archive_file("sunrise-mod.toml", VALID_MANIFEST),
            archive_file("Cargo.toml", VALID_CARGO),
            archive_file("Cargo.lock", VALID_LOCK),
            archive_file("LICENSE", VALID_LICENSE),
            archive_file("README.md", VALID_README),
            archive_file("src/lib.rs", VALID_LIB),
            ArchiveFile {
                name: "libdemo_plugin.so".to_owned(),
                bytes: b"fake-cdylib-bytes".to_vec(),
            },
        ]
    }

    fn replace_file(files: &mut Vec<ArchiveFile>, name: &str, content: &str) {
        for file in files.iter_mut() {
            if file.name == name {
                file.bytes = content.as_bytes().to_vec();
                return;
            }
        }
        files.push(archive_file(name, content));
    }

    fn write_archive(path: &Path, files: &[ArchiveFile]) {
        let file = File::create(path).unwrap_or_else(|err| panic!("{err}"));
        let mut zip = ZipWriter::new(file);
        for entry in files {
            zip.start_file(entry.name.as_str(), SimpleFileOptions::default())
                .unwrap_or_else(|err| panic!("{err}"));
            zip.write_all(&entry.bytes)
                .unwrap_or_else(|err| panic!("{err}"));
        }
        zip.finish().unwrap_or_else(|err| panic!("{err}"));
    }

    fn inspect_files(temp: &TempDir, label: &str, files: &[ArchiveFile]) -> SmodArchiveReport {
        let path = temp.path().join(format!("{label}.smod"));
        write_archive(&path, files);
        inspect_smod_archive(&path).unwrap_or_else(|err| panic!("{err}"))
    }

    fn failed_check_names(report: &SmodArchiveReport) -> Vec<&str> {
        report
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.name.as_str())
            .collect()
    }

    #[test]
    fn parse_manifest_requires_valid_launcher_manifest() {
        let manifest = parse_manifest(VALID_MANIFEST).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(manifest.id, "demo_plugin");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.side, "server");

        let missing_id = parse_manifest(&VALID_MANIFEST.replace("id = \"demo_plugin\"\n", ""))
            .err()
            .unwrap_or_default();
        assert!(missing_id.contains("id"), "error: {missing_id}");

        let missing_version = parse_manifest(&VALID_MANIFEST.replace("version = \"0.1.0\"\n", ""))
            .err()
            .unwrap_or_default();
        assert!(
            missing_version.contains("version"),
            "error: {missing_version}"
        );

        let wrong_side =
            parse_manifest(&VALID_MANIFEST.replace("side = \"server\"", "side = \"client\""))
                .err()
                .unwrap_or_default();
        assert!(wrong_side.contains("side"), "error: {wrong_side}");
    }

    #[test]
    fn parse_manifest_rejects_malformed_toml_and_wrong_types() {
        let manifest = parse_manifest(&format!("{VALID_MANIFEST}\n# trailing comment\n"))
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(manifest.id, "demo_plugin");

        let malformed = parse_manifest("id = \"demo_plugin\"\nbroken = [\n")
            .err()
            .unwrap_or_default();
        assert!(
            malformed.contains("invalid sunrise-mod.toml"),
            "unexpected: {malformed}"
        );

        let wrong_type = parse_manifest(&VALID_MANIFEST.replace("id = \"demo_plugin\"", "id = 42"))
            .err()
            .unwrap_or_default();
        assert!(
            wrong_type.contains("id") || wrong_type.contains("invalid type"),
            "unexpected: {wrong_type}"
        );

        let empty = parse_manifest(&VALID_MANIFEST.replace("id = \"demo_plugin\"", "id = \"\""))
            .err()
            .unwrap_or_default();
        assert!(empty.contains("must match"), "unexpected: {empty}");
    }

    #[test]
    fn archive_contains_manifest_lock_sources_resources_and_cdylib() {
        let temp = TempDir::new("archive");
        let plugin = temp.path().join("demo-plugin");
        write_plugin_project(&plugin);
        fs::create_dir_all(plugin.join("src/nested")).unwrap_or_default();
        fs::write(plugin.join("src/nested/mod.rs"), "pub const Y: u8 = 2;\n").unwrap_or_default();
        fs::write(plugin.join("sim.toml"), "[scenario]\nname = \"demo\"\n").unwrap_or_default();
        fs::create_dir_all(plugin.join("resources")).unwrap_or_default();
        fs::write(plugin.join("resources/data.txt"), b"resource").unwrap_or_default();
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

        let inspected = inspect_smod_archive(&out).unwrap_or_else(|err| panic!("{err}"));
        assert!(inspected.checks.iter().all(|check| check.passed));
        assert!(inspected.diagnostics.is_empty());
        assert_eq!(inspected.path, out.display().to_string());
        assert_eq!(
            inspected.entries,
            vec![
                "Cargo.lock",
                "Cargo.toml",
                "LICENSE",
                "README.md",
                "libdemo_plugin.so",
                "resources/data.txt",
                "sim.toml",
                "src/lib.rs",
                "src/nested/mod.rs",
                "sunrise-mod.toml",
            ]
        );
        assert!(inspected.entries.contains(&"LICENSE".to_owned()));
        assert!(
            inspected
                .checks
                .iter()
                .any(|check| check.name == "rust_analysis")
        );

        let file = File::open(&out).unwrap_or_else(|err| panic!("{err}"));
        let mut archive = zip::ZipArchive::new(file).unwrap_or_else(|err| panic!("{err}"));
        let mut archived_manifest = String::new();
        archive
            .by_name("sunrise-mod.toml")
            .unwrap_or_else(|err| panic!("{err}"))
            .read_to_string(&mut archived_manifest)
            .unwrap_or_default();
        assert_eq!(archived_manifest, VALID_MANIFEST);
        let mut archived_artifact = Vec::new();
        archive
            .by_name("libdemo_plugin.so")
            .unwrap_or_else(|err| panic!("{err}"))
            .read_to_end(&mut archived_artifact)
            .unwrap_or_default();
        assert_eq!(archived_artifact, b"fake-cdylib-bytes");
    }

    #[test]
    fn inspect_archive_rejects_empty_license_and_missing_clean_room_readme() {
        let temp = TempDir::new("invalid-docs");
        let mut files = valid_archive_files();
        replace_file(&mut files, "LICENSE", "");
        let report = inspect_files(&temp, "empty-license", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"license"));
        assert!(report.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("E_LAUNCHER_LICENSE_INVALID")
        }));

        let mut files = valid_archive_files();
        replace_file(&mut files, "README.md", "# Demo Plugin\n");
        let report = inspect_files(&temp, "bad-readme", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"readme_clean_room"));
        assert!(report.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("E_LAUNCHER_README_CLEAN_ROOM")
        }));

        let mut files = valid_archive_files();
        files.retain(|file| file.name != "README.md");
        let report = inspect_files(&temp, "missing-readme", &files);
        assert!(failed_check_names(&report).contains(&"archive_entries"));
        assert!(failed_check_names(&report).contains(&"readme_clean_room"));
    }

    #[test]
    fn inspect_archive_rejects_wrong_manifest_and_path_dependency() {
        let temp = TempDir::new("invalid-manifest");
        let mut files = valid_archive_files();
        replace_file(
            &mut files,
            "sunrise-mod.toml",
            &VALID_MANIFEST.replace("api = \"0.2\"", "api = \"0.3\""),
        );
        let report = inspect_files(&temp, "wrong-api", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"manifest_schema"));
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.code.as_deref() == Some("E_LAUNCHER_API") })
        );

        let mut files = valid_archive_files();
        replace_file(
            &mut files,
            "Cargo.toml",
            &VALID_CARGO.replace(
                "{ git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }",
                "{ path = \"../sunrise-plugin-sdk\" }",
            ),
        );
        let report = inspect_files(&temp, "path-dep", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"sdk_pin"));
        assert!(report.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("E_LAUNCHER_DEPENDENCY_PATH")
        }));
    }

    #[test]
    fn inspect_archive_rejects_unsafe_and_unwrap_ast() {
        let temp = TempDir::new("invalid-ast");
        let mut files = valid_archive_files();
        replace_file(
            &mut files,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn bad() {\n    unsafe {}\n}\n",
        );
        let report = inspect_files(&temp, "unsafe", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"rust_analysis"));
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_UNSAFE_CODE"))
        );

        let mut files = valid_archive_files();
        replace_file(
            &mut files,
            "src/lib.rs",
            "#![forbid(unsafe_code)]\n\npub fn on_enable() {\n    let value = Some(1);\n    value.unwrap();\n}\n",
        );
        let report = inspect_files(&temp, "unwrap", &files);
        assert!(!report.checks.iter().all(|check| check.passed));
        assert!(failed_check_names(&report).contains(&"rust_analysis"));
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("E_LIFECYCLE_UNWRAP"))
        );
    }

    #[test]
    fn inspect_archive_rejects_unsafe_traversal_and_duplicate_entries() {
        let temp = TempDir::new("unsafe-paths");
        let traversal = temp.path().join("traversal.smod");
        let file = File::create(&traversal).unwrap_or_else(|err| panic!("{err}"));
        let mut zip = ZipWriter::new(file);
        zip.start_file("../escape.txt", SimpleFileOptions::default())
            .unwrap_or_else(|err| panic!("{err}"));
        zip.write_all(b"bad").unwrap_or_default();
        zip.start_file("sunrise-mod.toml", SimpleFileOptions::default())
            .unwrap_or_else(|err| panic!("{err}"));
        zip.write_all(VALID_MANIFEST.as_bytes()).unwrap_or_default();
        zip.finish().unwrap_or_else(|err| panic!("{err}"));
        let err = inspect_smod_archive(&traversal).err().unwrap_or_default();
        assert!(err.contains("unsafe archive entry path"), "error: {err}");

        let duplicate = temp.path().join("duplicate.smod");
        let mut files = valid_archive_files();
        files.push(archive_file("LICENSS", VALID_LICENSE));
        write_archive(&duplicate, &files);
        let bytes = fs::read(&duplicate).unwrap_or_default();
        let mut patched = bytes.clone();
        let mut replaced = false;
        for index in 0..=patched.len().saturating_sub(7) {
            if &patched[index..index + 7] == b"LICENSS" {
                patched[index..index + 7].copy_from_slice(b"LICENSE");
                replaced = true;
            }
        }
        assert!(replaced);
        fs::write(&duplicate, &patched).unwrap_or_default();
        let err = inspect_smod_archive(&duplicate).err().unwrap_or_default();
        assert!(err.contains("duplicate archive entry"), "error: {err}");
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
        write_plugin_project(&plugin);
        fs::remove_file(plugin.join("Cargo.lock")).unwrap_or_default();
        let artifact = plugin.join("libp.so");
        fs::write(&artifact, b"x").unwrap_or_default();
        let manifest = read_manifest(&plugin).unwrap_or_else(|err| panic!("{err}"));
        let error = pack_with_artifact(&plugin, &temp.path().join("p.smod"), manifest, &artifact)
            .err()
            .unwrap_or_default();
        assert!(error.contains("missing Cargo.lock"), "error: {error}");
        assert!(!temp.path().join("p.smod").exists());
    }

    #[test]
    fn pack_with_artifact_rejects_launcher_violations_before_writing() {
        let temp = TempDir::new("violations");
        let plugin = temp.path().join("plugin");
        write_plugin_project(&plugin);
        fs::write(plugin.join("LICENSE"), "").unwrap_or_default();
        let artifact = plugin.join("libdemo_plugin.so");
        fs::write(&artifact, b"x").unwrap_or_default();
        let manifest = read_manifest(&plugin).unwrap_or_else(|err| panic!("{err}"));
        let out = temp.path().join("out.smod");
        let error = pack_with_artifact(&plugin, &out, manifest, &artifact)
            .err()
            .unwrap_or_default();
        assert!(error.contains("launcher readiness validation failed"));
        assert!(error.contains("license"), "error: {error}");
        assert!(!out.exists());
    }

    #[test]
    fn pack_with_locked_checks_lockfile_before_cargo_build() {
        let temp = TempDir::new("locked-missing");
        let plugin = temp.path().join("plugin");
        write_plugin_project(&plugin);
        fs::remove_file(plugin.join("Cargo.lock")).unwrap_or_default();
        let error = pack_plugin_with_options(&plugin, &temp.path().join("p.smod"), false, true)
            .err()
            .unwrap_or_default();
        assert!(error.contains("missing Cargo.lock"), "unexpected: {error}");
        assert!(error.contains("--locked"), "unexpected: {error}");
    }
}
