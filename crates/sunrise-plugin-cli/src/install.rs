//! Catalog-driven plugin installer with SHA-256 and .smod verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DEFAULT_CATALOG: &str =
    "https://raw.githubusercontent.com/darkliro/sunrise-plugins/main/catalog.json";
pub const DEFAULT_OUT: &str = "mods";

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogPlugin {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    pub smod_url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub ok: bool,
    pub id: String,
    pub name: String,
    pub version: String,
    pub path: String,
    pub sha256: String,
    pub verified: bool,
}

pub fn run_cli(args: &[String]) -> Result<ExitCode, String> {
    let mut list = false;
    let mut json_output = false;
    let mut catalog: Option<String> = None;
    let mut out: Option<String> = None;
    let mut plugin: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "-h" || arg == "--help" {
            crate::print_usage();
            return Ok(ExitCode::SUCCESS);
        } else if arg == "--list" {
            list = true;
            index += 1;
        } else if arg == "--json" {
            json_output = true;
            index += 1;
        } else if arg == "--catalog" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--catalog requires a path or URL".to_owned());
            };
            catalog = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--catalog=") {
            catalog = Some(value.to_owned());
            index += 1;
        } else if arg == "--out" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err("--out requires a directory".to_owned());
            };
            out = Some(value.clone());
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--out=") {
            out = Some(value.to_owned());
            index += 1;
        } else if arg.starts_with('-') {
            return Err(format!("unknown option '{arg}'"));
        } else if plugin.is_none() {
            plugin = Some(arg.clone());
            index += 1;
        } else {
            return Err(format!("unexpected argument '{arg}'"));
        }
    }
    let catalog_source = catalog.unwrap_or_else(|| DEFAULT_CATALOG.to_owned());
    let (catalog_text, catalog_dir) = fetch_catalog(&catalog_source)?;
    let plugins = parse_catalog(&catalog_text)?;
    if list {
        if plugin.is_some() {
            return Err("--list does not accept a plugin id".to_owned());
        }
        if out.is_some() {
            return Err("--list cannot be combined with --out".to_owned());
        }
        if json_output {
            print_json(&json!({
                "catalog": catalog_source,
                "plugins": plugins,
            }))?;
        } else {
            for entry in &plugins {
                println!(
                    "{} {} {}\t{}",
                    entry.id, entry.version, entry.name, entry.description
                );
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    let Some(query) = plugin else {
        return Err("install requires <plugin-id> or --list".to_owned());
    };
    let entry = find_plugin(&plugins, &query).ok_or_else(|| {
        format!(
            "plugin '{query}' not found in catalog {catalog_source}; run `sunrise-plugin install --list`"
        )
    })?;
    let out_dir = out.unwrap_or_else(|| DEFAULT_OUT.to_owned());
    let report = install_plugin(entry, &out_dir, catalog_dir.as_deref())?;
    if json_output {
        print_json(&report)?;
    } else {
        println!(
            "Installed {} {} -> {} (sha256 {})",
            report.id, report.version, report.path, report.sha256
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn is_http(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("http://")
}

fn local_path(source: &str) -> Result<PathBuf, String> {
    if let Some(rest) = source.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        Ok(PathBuf::from(rest))
    } else {
        Ok(PathBuf::from(source))
    }
}

fn fetch_catalog(source: &str) -> Result<(String, Option<PathBuf>), String> {
    if is_http(source) {
        let output = Command::new("curl")
            .args(["-fsSL", "--retry", "2", "--max-time", "60", source])
            .output()
            .map_err(|err| format!("failed to run curl for {source}: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "failed to fetch catalog {source}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let text = String::from_utf8(output.stdout)
            .map_err(|err| format!("catalog {source} is not UTF-8: {err}"))?;
        Ok((text, None))
    } else {
        let path = local_path(source)?;
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read catalog {}: {err}", path.display()))?;
        let dir = path.parent().map(Path::to_path_buf);
        Ok((text, dir))
    }
}

fn parse_catalog(text: &str) -> Result<Vec<CatalogPlugin>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|err| format!("invalid catalog JSON: {err}"))?;
    let raw_plugins: &[Value] = match &value {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("plugins")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| "catalog JSON must contain a `plugins` array".to_owned())?,
        _ => return Err("catalog JSON must be an object with `plugins` or an array".to_owned()),
    };
    let mut plugins = Vec::with_capacity(raw_plugins.len());
    for (index, raw) in raw_plugins.iter().enumerate() {
        let entry: CatalogPlugin = serde_json::from_value(raw.clone())
            .map_err(|err| format!("invalid catalog plugin at index {index}: {err}"))?;
        plugins.push(entry);
    }
    Ok(plugins)
}

fn normalized_id(id: &str) -> &str {
    id.strip_prefix("sunrise-").unwrap_or(id)
}

fn find_plugin<'a>(plugins: &'a [CatalogPlugin], query: &str) -> Option<&'a CatalogPlugin> {
    let query = query.trim();
    plugins
        .iter()
        .find(|plugin| plugin.id == query)
        .or_else(|| {
            let wanted = normalized_id(query);
            plugins
                .iter()
                .find(|plugin| normalized_id(&plugin.id) == wanted)
        })
}

fn install_plugin(
    entry: &CatalogPlugin,
    out_dir: &str,
    catalog_dir: Option<&Path>,
) -> Result<InstallReport, String> {
    let out_path = Path::new(out_dir);
    fs::create_dir_all(out_path)
        .map_err(|err| format!("failed to create {}: {err}", out_path.display()))?;
    let filename = output_filename(entry)?;
    let dest_path = out_path.join(&filename);
    let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp_path = out_path.join(format!(
        ".{filename}.{}.{unique}.{nanos}.tmp",
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp_path);
    let mut cleanup = CleanupFile {
        path: tmp_path.clone(),
        armed: true,
    };
    fetch_smod(&entry.smod_url, catalog_dir, &tmp_path)?;
    let actual = sha256_file(&tmp_path)?;
    let expected = entry.sha256.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!(
            "catalog entry '{}' has an invalid sha256 '{}'",
            entry.id, entry.sha256
        ));
    }
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch for '{}': expected {expected}, got {actual}",
            entry.id
        ));
    }
    let report = crate::verify::verify_smod(&tmp_path)?;
    if !report.ok {
        let details = if report.errors.is_empty() {
            "verification failed".to_owned()
        } else {
            report.errors.join("; ")
        };
        return Err(format!(
            ".smod archive verification failed for '{}': {details}",
            entry.id
        ));
    }
    fs::rename(&tmp_path, &dest_path).map_err(|err| {
        format!(
            "failed to install {} to {}: {err}",
            entry.id,
            dest_path.display()
        )
    })?;
    cleanup.armed = false;
    Ok(InstallReport {
        ok: true,
        id: entry.id.clone(),
        name: entry.name.clone(),
        version: entry.version.clone(),
        path: dest_path.display().to_string(),
        sha256: actual,
        verified: true,
    })
}

fn output_filename(entry: &CatalogPlugin) -> Result<String, String> {
    let raw = entry.smod_url.trim();
    let without_suffix = raw.split(['?', '#']).next().unwrap_or(raw);
    let trimmed = without_suffix.trim_end_matches(['/', '\\']);
    let segment = if is_http(raw) || raw.starts_with("file://") {
        trimmed.rsplit(['/', '\\']).next().unwrap_or("")
    } else {
        Path::new(trimmed)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
    };
    let candidate = if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.contains('/')
        || segment.contains('\\')
    {
        let safe_id: String = entry
            .id
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        format!("{safe_id}.smod")
    } else {
        segment.to_owned()
    };
    if !candidate.ends_with(".smod") {
        return Err(format!(
            "catalog entry '{}' smod_url must point to a .smod file",
            entry.id
        ));
    }
    Ok(candidate)
}

fn fetch_smod(smod_url: &str, catalog_dir: Option<&Path>, dest: &Path) -> Result<(), String> {
    let raw = smod_url.trim();
    if is_http(raw) {
        let output = Command::new("curl")
            .args(["-fL", "--retry", "2", "--max-time", "300", "-o"])
            .arg(dest)
            .arg(raw)
            .output()
            .map_err(|err| format!("failed to run curl for {raw}: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "failed to download {raw}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        return Ok(());
    }
    let path = if raw.starts_with("file://") {
        local_path(raw)?
    } else {
        let candidate = PathBuf::from(raw);
        if candidate.is_absolute() {
            candidate
        } else if let Some(base) = catalog_dir {
            base.join(candidate)
        } else {
            candidate
        }
    };
    if !path.is_file() {
        return Err(format!("smod source {} does not exist", path.display()));
    }
    fs::copy(&path, dest).map_err(|err| {
        format!(
            "failed to copy {} to {}: {err}",
            path.display(),
            dest.display()
        )
    })?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|err| format!("failed to run sha256sum: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "sha256sum failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let hash = stdout
        .split_whitespace()
        .next()
        .ok_or_else(|| format!("sha256sum produced no hash for {}", path.display()))?;
    Ok(hash.to_ascii_lowercase())
}

struct CleanupFile {
    path: PathBuf,
    armed: bool,
}

impl Drop for CleanupFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize output: {err}"))?;
    println!("{text}");
    Ok(())
}
