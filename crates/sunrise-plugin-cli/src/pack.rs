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

pub fn validate_manifest_str(content: &str) -> Result<(), String> {
    parse_manifest(content)?;
    Ok(())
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
