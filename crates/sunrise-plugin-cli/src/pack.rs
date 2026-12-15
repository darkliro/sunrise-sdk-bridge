//! Builds a plugin library and packages it as a `.smod` zip archive in pure Rust.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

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
pub struct PackResult {
    pub output: String,
    pub plugin_dir: String,
    pub manifest: ManifestInfo,
    pub artifact: String,
    pub files: Vec<String>,
}

pub fn pack_plugin(plugin_dir: &Path, out_path: &Path) -> Result<PackResult, String> {
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let manifest = read_manifest(plugin_dir)?;
    run_cargo_build_lib(plugin_dir)?;
    let profile_dir = profile_dir(plugin_dir);
    let artifact = find_cdylib(plugin_dir, &profile_dir)?;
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
    let entries = parse_toml_entries(content);
    let id = required_top_level(&entries, "id")?;
    let version = required_top_level(&entries, "version")?;
    let side = required_top_level(&entries, "side")?;
    if side != "server" {
        return Err(format!(
            "sunrise-mod.toml: side must be \"server\" for SDK plugins (found \"{side}\")"
        ));
    }
    Ok(ManifestInfo { id, version, side })
}

fn required_top_level(
    entries: &BTreeMap<(String, String), String>,
    key: &str,
) -> Result<String, String> {
    let value = entries
        .get(&(String::new(), key.to_owned()))
        .ok_or_else(|| format!("sunrise-mod.toml: missing required field `{key}`"))?;
    let value = value.trim();
    if value.is_empty() {
        return Err(format!(
            "sunrise-mod.toml: required field `{key}` must not be empty"
        ));
    }
    Ok(value.to_owned())
}

fn parse_toml_entries(content: &str) -> BTreeMap<(String, String), String> {
    let mut entries = BTreeMap::new();
    let mut section = String::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        entries.insert((section.clone(), key.to_owned()), parse_scalar(value));
    }
    entries
}

fn parse_scalar(raw: &str) -> String {
    let raw = strip_inline_comment(raw).trim();
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => break,
                },
                '"' => break,
                other => out.push(other),
            }
        }
        out
    } else if let Some(rest) = raw.strip_prefix('\'') {
        rest.split('\'').next().unwrap_or("").to_owned()
    } else {
        strip_inline_comment(raw).trim().to_owned()
    }
}

fn strip_inline_comment(raw: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in raw.char_indices() {
        if let Some(active) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '#' {
            return &raw[..index];
        }
    }
    raw
}

fn profile_dir(plugin_dir: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path.join("debug")
            } else {
                plugin_dir.join(path).join("debug")
            }
        }
        None => plugin_dir.join("target").join("debug"),
    }
}

fn run_cargo_build_lib(plugin_dir: &Path) -> Result<(), String> {
    let output = Command::new("cargo")
        .args(["build", "--lib"])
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
    Ok(())
}

fn read_package_name(plugin_dir: &Path) -> Option<String> {
    let content = fs::read_to_string(plugin_dir.join("Cargo.toml")).ok()?;
    let entries = parse_toml_entries(&content);
    entries
        .get(&("package".to_owned(), "name".to_owned()))
        .cloned()
}

fn find_cdylib(plugin_dir: &Path, profile_dir: &Path) -> Result<PathBuf, String> {
    let read_dir = fs::read_dir(profile_dir).map_err(|err| {
        format!(
            "failed to read target profile directory {}: {err}",
            profile_dir.display()
        )
    })?;
    let mut candidates = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|err| {
            format!(
                "failed to read target profile directory {}: {err}",
                profile_dir.display()
            )
        })?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let is_cdylib = (name.starts_with("lib")
            && (name.ends_with(".so") || name.ends_with(".dylib")))
            || name.ends_with(".dll");
        if is_cdylib {
            candidates.push(path);
        }
    }
    candidates.sort();

    if let Some(package_name) = read_package_name(plugin_dir) {
        let underscored = package_name.replace('-', "_");
        let expected = [
            format!("lib{underscored}.so"),
            format!("lib{underscored}.dylib"),
            format!("{underscored}.dll"),
        ];
        for expected_name in expected {
            if let Some(found) = candidates.iter().find(|path| {
                path.file_name().and_then(|name| name.to_str()) == Some(expected_name.as_str())
            }) {
                return Ok(found.clone());
            }
        }
    }

    candidates.into_iter().next().ok_or_else(|| {
        format!(
            "no compiled cdylib found in {}; run `cargo build --lib` in {}",
            profile_dir.display(),
            plugin_dir.display()
        )
    })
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
    let tmp_path = temp_output_path(out_path);
    let write_result = write_zip_archive(&tmp_path, &entries);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, out_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to move archive to {}: {err}",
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
    collect_dir_files(&src_dir, &src_dir, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn collect_dir_files(
    base_dir: &Path,
    dir: &Path,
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
            collect_dir_files(base_dir, &path, out)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(base_dir)
                .map_err(|err| format!("failed to relativize {}: {err}", path.display()))?;
            let relative = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((format!("src/{relative}"), path));
        }
    }
    Ok(())
}

fn temp_output_path(out_path: &Path) -> PathBuf {
    let mut name: OsString = out_path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

fn write_zip_archive(path: &Path, entries: &[(String, Vec<u8>)]) -> Result<(), String> {
    let file =
        File::create(path).map_err(|err| format!("failed to create {}: {err}", path.display()))?;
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
    fn archive_contains_manifest_lock_sources_and_cdylib() {
        let temp = TempDir::new("archive");
        let plugin = temp.path().join("demo-plugin");
        fs::create_dir_all(plugin.join("src/nested")).unwrap_or_default();
        let manifest_text =
            "id = \"demo_plugin\"\nname = \"Demo\"\nversion = \"0.1.0\"\nside = \"server\"\n";
        fs::write(plugin.join("sunrise-mod.toml"), manifest_text).unwrap_or_default();
        fs::write(
            plugin.join("Cargo.toml"),
            "[package]\nname = \"demo-plugin\"\nversion = \"0.1.0\"\n",
        )
        .unwrap_or_default();
        fs::write(plugin.join("Cargo.lock"), "version = 4\n").unwrap_or_default();
        fs::write(plugin.join("src/lib.rs"), "pub const X: u8 = 1;\n").unwrap_or_default();
        fs::write(plugin.join("src/nested/mod.rs"), "pub const Y: u8 = 2;\n").unwrap_or_default();
        let artifact = plugin.join("libdemo_plugin.so");
        fs::write(&artifact, b"fake-cdylib-bytes").unwrap_or_default();

        let manifest = read_manifest(&plugin).unwrap_or_else(|err| panic!("{err}"));
        let out = temp.path().join("dist/demo.smod");
        let result = pack_with_artifact(&plugin, &out, manifest, &artifact)
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(result.artifact, "libdemo_plugin.so");
        assert!(out.is_file());
        assert!(!temp_output_path(&out).exists());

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
                "libdemo_plugin.so",
                "src/lib.rs",
                "src/nested/mod.rs",
                "sunrise-mod.toml",
            ]
        );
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
    fn find_cdylib_prefers_the_package_artifact() {
        let temp = TempDir::new("cdylib");
        let plugin = temp.path().join("demo-plugin");
        let profile = plugin.join("target/debug");
        fs::create_dir_all(&profile).unwrap_or_default();
        fs::write(
            plugin.join("Cargo.toml"),
            "[package]\nname = \"demo-plugin\"\nversion = \"0.1.0\"\n",
        )
        .unwrap_or_default();
        fs::write(profile.join("libother.so"), b"other").unwrap_or_default();
        fs::write(profile.join("libdemo_plugin.so"), b"demo").unwrap_or_default();
        let found = find_cdylib(&plugin, &profile).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(
            found.file_name().and_then(|name| name.to_str()),
            Some("libdemo_plugin.so")
        );

        let empty = TempDir::new("cdylib-empty");
        let error = find_cdylib(&empty.path().join("missing"), empty.path())
            .err()
            .unwrap_or_default();
        assert!(error.contains("no compiled cdylib found"));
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
}
