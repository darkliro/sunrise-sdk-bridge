use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use flate2::read::GzDecoder;
use serde::Serialize;
use serde_yaml::Value as Yaml;

use super::catalog::{
    CATALOG, CatalogMatch, data_dir_aliases, major_version, match_plugin, plugin_slug_from_smod,
};
use super::ledger::{FileDigest, offline_uuid, sha256_file, sha256_hex};
use super::server_build_manifest;

pub const REPORT_SCHEMA: &str = "migrate.report/v1";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            key: None,
            location: None,
        }
    }

    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PortGuidance {
    pub jar_id: String,
    pub jar_file: String,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PluginMetadata {
    pub name: Option<String>,
    pub version: Option<String>,
    pub main: Option<String>,
    pub api_version: Option<String>,
    pub depend: Vec<String>,
    pub softdepend: Vec<String>,
    pub metadata_source: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SchemaDetection {
    pub importer: String,
    pub sunrise_plugin: String,
    pub detected: bool,
    pub status: String,
    pub signature: Option<String>,
    pub storage: Option<String>,
    pub data_dir: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ScannedPlugin {
    pub file: String,
    pub kind: String,
    pub file_sha256: String,
    pub size: u64,
    pub metadata: PluginMetadata,
    pub classification: String,
    pub sunrise_plugin: Option<String>,
    pub sunrise_version: Option<String>,
    pub suite: Option<String>,
    pub coverage: Option<String>,
    pub importer: Option<String>,
    pub data_dir: Option<String>,
    pub schema_detection: Option<SchemaDetection>,
    pub blockers: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub port_guidance: Option<PortGuidance>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DataDirSummary {
    pub name: String,
    pub path: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub candidate_files: Vec<String>,
    pub last_modified_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct CoverageSummary {
    pub total_source_plugins: usize,
    pub mapped: usize,
    pub mapped_certified: usize,
    pub mapped_config_only: usize,
    pub mapped_no_data: usize,
    pub unmapped: usize,
    pub ambiguous: usize,
    pub certified_importers_detected: usize,
    pub unmapped_jars: usize,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ProxyInfo {
    pub velocity_enabled: bool,
    pub bungeecord_enabled: bool,
    pub velocity_modern_forwarding: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ServerInfo {
    pub online_mode: bool,
    pub proxy: ProxyInfo,
    pub geyser: bool,
    pub floodgate: bool,
    pub identity_modes: Vec<String>,
    pub port: Option<u16>,
    pub level_name: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct IdentityGuard {
    pub status: String,
    pub offline_mode: bool,
    pub checked_identities: usize,
    pub mismatches: Vec<IdentityMismatch>,
    pub collisions: Vec<IdentityCollision>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdentityMismatch {
    pub name: String,
    pub stored_uuid: String,
    pub derived_uuid: String,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdentityCollision {
    pub kind: String,
    pub key: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct MinecraftInfo {
    pub version: Option<String>,
    pub data_version: Option<u32>,
    pub worlds: Vec<String>,
    pub configured_level_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub schema: String,
    pub generator: String,
    pub source_path: String,
    pub source_fingerprint: String,
    pub source_file_count: usize,
    pub source_unchanged: bool,
    pub top_level_files: Vec<String>,
    pub config_files: Vec<String>,
    pub server_properties: BTreeMap<String, String>,
    pub minecraft: MinecraftInfo,
    pub server: ServerInfo,
    pub identity_guard: IdentityGuard,
    pub plugin_jars_total: usize,
    pub plugins: Vec<ScannedPlugin>,
    pub data_dirs: Vec<DataDirSummary>,
    pub certified_detections: Vec<SchemaDetection>,
    pub coverage: CoverageSummary,
    pub blockers: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub acknowledgements: Vec<String>,
    pub suggested_sunrise_server_toml: String,
    pub suggested_server_toml: String,
}

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub accept_unmapped_plugins: bool,
    pub acknowledged: Vec<String>,
}

const CONFIG_FILE_NAMES: &[&str] = &[
    "server.properties",
    "bukkit.yml",
    "spigot.yml",
    "paper-global.yml",
    "paper-world-defaults.yml",
    "purpur.yml",
    "config/paper-global.yml",
    "config/paper-world-defaults.yml",
    "version_history.json",
    "usercache.json",
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
];

const IMPORTERS: &[(&str, &str)] = &[
    ("luckperms", "sunrise-perms"),
    ("essentialsx", "sunrise-essentials"),
    ("worldguard", "sunrise-worldguard"),
    ("griefprevention", "sunrise-claims"),
    ("litebans", "sunrise-moderation"),
    ("coreprotect", "sunrise-coreprotect"),
];

pub fn scan_source(source: &Path, options: &ScanOptions) -> Result<ScanReport, (u8, String)> {
    let metadata = fs::metadata(source).map_err(|err| {
        (
            3,
            format!("failed to access source {}: {err}", source.display()),
        )
    })?;
    if !metadata.is_dir() {
        return Err((3, format!("source {} is not a directory", source.display())));
    }
    let source_files = collect_files(source).map_err(|err| (3, err))?;
    let source_fingerprint = fingerprint_files(source, &source_files).map_err(|err| (3, err))?;
    let file_digests = digest_files(source, &source_files).map_err(|err| (3, err))?;

    let properties = read_server_properties(&source.join("server.properties"));
    let server_properties: BTreeMap<String, String> = properties.clone();
    let online_mode = properties
        .get("online-mode")
        .map(|value| !value.eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let level_name = properties
        .get("level-name")
        .cloned()
        .unwrap_or_else(|| "world".to_owned());

    let mut warnings = Vec::new();
    let mut blockers = Vec::new();

    let _bukkit = read_yaml_optional(&source.join("bukkit.yml"), &mut warnings);
    let spigot = read_yaml_optional(&source.join("spigot.yml"), &mut warnings);
    let paper_global = read_yaml_optional(&source.join("config/paper-global.yml"), &mut warnings)
        .or_else(|| read_yaml_optional(&source.join("paper-global.yml"), &mut warnings));
    let _paper_world = read_yaml_optional(
        &source.join("config/paper-world-defaults.yml"),
        &mut warnings,
    )
    .or_else(|| read_yaml_optional(&source.join("paper-world-defaults.yml"), &mut warnings));
    let _purpur = read_yaml_optional(&source.join("purpur.yml"), &mut warnings);

    let proxy = detect_proxy(&spigot, &paper_global);

    let plugin_dir = source.join("plugins");
    let mut plugin_files = Vec::new();
    let mut data_dir_paths = Vec::new();
    if plugin_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&plugin_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if is_dir {
                data_dir_paths.push((file_name, path));
            } else if !is_dir {
                let lower = file_name.to_ascii_lowercase();
                if lower.ends_with(".jar") || lower.ends_with(".smod") {
                    plugin_files.push((file_name, path));
                }
            }
        }
    }
    plugin_files.sort_by(|a, b| a.0.cmp(&b.0));
    data_dir_paths.sort_by(|a, b| a.0.cmp(&b.0));

    let data_dirs = summarize_data_dirs(&data_dir_paths);
    let (geyser, floodgate) = detect_geyser_floodgate(source, &data_dir_paths, &plugin_files);

    let certified_detections = detect_certified_data(source, &data_dirs, &mut warnings);

    let mut plugins = Vec::new();
    for (file_name, path) in &plugin_files {
        let mut plugin = scan_plugin_file(file_name, path, &mut warnings);
        assign_mapping_and_data(
            &mut plugin,
            &data_dirs,
            &certified_detections,
            &mut warnings,
        );
        plugins.push(plugin);
    }

    apply_plugin_policy(
        &mut plugins,
        &certified_detections,
        options,
        &mut blockers,
        &mut warnings,
    );

    let identity_guard = build_identity_guard(source, online_mode, &mut blockers, &mut warnings);

    let mut identity_modes = vec![if online_mode {
        "java-online".to_owned()
    } else {
        "java-offline".to_owned()
    }];
    if proxy.velocity_enabled || proxy.bungeecord_enabled {
        identity_modes.push("proxy".to_owned());
    }
    if geyser {
        identity_modes.push("geyser".to_owned());
    }
    if floodgate {
        identity_modes.push("floodgate".to_owned());
    }

    let worlds = discover_worlds(source, &level_name);
    let data_version = worlds
        .iter()
        .find_map(|world| read_level_dat_version(&source.join(world).join("level.dat")))
        .or_else(|| read_level_dat_version(&source.join(&level_name).join("level.dat")));
    let mc_version = read_version_history(source);
    let minecraft = MinecraftInfo {
        version: mc_version,
        data_version,
        worlds: worlds.clone(),
        configured_level_name: level_name.clone(),
    };

    let server = ServerInfo {
        online_mode,
        proxy,
        geyser,
        floodgate,
        identity_modes,
        port: properties
            .get("server-port")
            .and_then(|value| value.parse::<u16>().ok()),
        level_name: level_name.clone(),
    };

    let top_level_files = list_top_level_files(source);
    let config_files = CONFIG_FILE_NAMES
        .iter()
        .filter(|name| source.join(name).is_file())
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();

    let coverage = build_coverage(&plugins, &certified_detections);

    let acknowledgements = options.acknowledged.clone();
    apply_acknowledgements(&mut blockers, &mut warnings, &acknowledgements);

    let mapped_ids = suggested_plugin_ids(&plugins, &certified_detections);
    let suggested_sunrise_server_toml = server_build_manifest(&mapped_ids);
    let suggested_server_toml = render_server_toml(&properties);

    let after_files = collect_files(source).map_err(|err| (3, err))?;
    let after_fingerprint = fingerprint_files(source, &after_files).map_err(|err| (3, err))?;
    let source_unchanged = after_fingerprint == source_fingerprint && after_files == source_files;
    if !source_unchanged {
        blockers.push(Diagnostic::new(
            "E_SOURCE_MODIFIED",
            "source tree changed while it was being scanned",
        ));
    }
    let _ = file_digests;

    Ok(ScanReport {
        schema: REPORT_SCHEMA.to_owned(),
        generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
        source_path: source.to_string_lossy().into_owned(),
        source_fingerprint: format!("sha256:{source_fingerprint}"),
        source_file_count: source_files.len(),
        source_unchanged,
        top_level_files,
        config_files,
        server_properties,
        minecraft,
        server,
        identity_guard,
        plugin_jars_total: plugin_files.len(),
        plugins,
        data_dirs,
        certified_detections,
        coverage,
        blockers,
        warnings,
        acknowledgements,
        suggested_sunrise_server_toml,
        suggested_server_toml,
    })
}

pub fn collect_files(root: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    walk_files(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| format!("failed to stat {}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|err| format!("strip prefix: {err}"))?;
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

pub fn fingerprint_files(root: &Path, files: &[String]) -> Result<String, String> {
    let mut hasher_input = Vec::new();
    for rel in files {
        let path = root.join(rel);
        let (hash, _) = sha256_file(&path)
            .map_err(|err| format!("failed to hash {}: {err}", path.display()))?;
        hasher_input.extend_from_slice(rel.as_bytes());
        hasher_input.push(0);
        hasher_input.extend_from_slice(hash.as_bytes());
        hasher_input.push(b'\n');
    }
    Ok(sha256_hex(&hasher_input))
}

pub fn digest_files(root: &Path, files: &[String]) -> Result<Vec<FileDigest>, String> {
    let mut out = Vec::new();
    for rel in files {
        let path = root.join(rel);
        let (hash, size) = sha256_file(&path)
            .map_err(|err| format!("failed to hash {}: {err}", path.display()))?;
        out.push(FileDigest {
            path: rel.clone(),
            sha256: format!("sha256:{hash}"),
            size,
        });
    }
    Ok(out)
}

fn read_server_properties(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            out.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    out
}

fn read_yaml_optional(path: &Path, warnings: &mut Vec<Diagnostic>) -> Option<Yaml> {
    if !path.is_file() {
        return None;
    }
    match fs::read(path) {
        Ok(bytes) => match serde_yaml::from_slice::<Yaml>(&bytes) {
            Ok(value) => Some(value),
            Err(err) => {
                warnings.push(
                    Diagnostic::new(
                        "W_CONFIG_PARSE",
                        format!("failed to parse {}: {err}", path.display()),
                    )
                    .with_location(path.to_string_lossy()),
                );
                None
            }
        },
        Err(err) => {
            warnings.push(
                Diagnostic::new(
                    "W_CONFIG_READ",
                    format!("failed to read {}: {err}", path.display()),
                )
                .with_location(path.to_string_lossy()),
            );
            None
        }
    }
}

fn yaml_lookup<'a>(value: &'a Yaml, path: &[&str]) -> Option<&'a Yaml> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

fn yaml_bool(value: Option<&Yaml>) -> bool {
    match value {
        Some(Yaml::Bool(flag)) => *flag,
        Some(Yaml::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn detect_proxy(spigot: &Option<Yaml>, paper_global: &Option<Yaml>) -> ProxyInfo {
    let mut info = ProxyInfo::default();
    if let Some(spigot) = spigot {
        if yaml_bool(yaml_lookup(spigot, &["settings", "bungeecord"])) {
            info.bungeecord_enabled = true;
        }
        if yaml_bool(yaml_lookup(
            spigot,
            &["settings", "velocity-support", "enabled"],
        )) {
            info.velocity_enabled = true;
        }
        if yaml_bool(yaml_lookup(
            spigot,
            &["settings", "velocity-support", "online-mode"],
        )) {
            info.velocity_modern_forwarding = true;
        }
    }
    if let Some(paper) = paper_global {
        if yaml_bool(yaml_lookup(paper, &["proxies", "velocity", "enabled"])) {
            info.velocity_enabled = true;
        }
        if yaml_bool(yaml_lookup(paper, &["proxies", "velocity", "online-mode"])) {
            info.velocity_modern_forwarding = true;
        }
        if yaml_bool(yaml_lookup(
            paper,
            &["proxies", "bungee-cord", "online-mode"],
        )) || yaml_bool(yaml_lookup(paper, &["proxies", "bungee-cord", "enabled"]))
        {
            info.bungeecord_enabled = true;
        }
    }
    info
}

fn detect_geyser_floodgate(
    source: &Path,
    data_dirs: &[(String, PathBuf)],
    plugin_files: &[(String, PathBuf)],
) -> (bool, bool) {
    let mut geyser = false;
    let mut floodgate = false;
    let plugin_dir = source.join("plugins");
    for (name, _) in data_dirs {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("geyser") {
            geyser = true;
        }
        if lower.contains("floodgate") {
            floodgate = true;
        }
    }
    for (name, _) in plugin_files {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("geyser") {
            geyser = true;
        }
        if lower.contains("floodgate") {
            floodgate = true;
        }
    }
    if plugin_dir.join("floodgate").is_dir() {
        floodgate = true;
    }
    (geyser, floodgate)
}

fn summarize_data_dirs(dirs: &[(String, PathBuf)]) -> Vec<DataDirSummary> {
    let mut out = Vec::new();
    for (name, path) in dirs {
        let files = collect_files(path).unwrap_or_default();
        let mut total_bytes = 0u64;
        let mut latest = 0u64;
        let mut candidate_files = Vec::new();
        for rel in &files {
            let full = path.join(rel);
            if let Ok(meta) = fs::metadata(&full) {
                total_bytes += meta.len();
                if let Ok(modified) = meta.modified()
                    && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
                {
                    latest = latest.max(dur.as_secs());
                }
            }
            let lower = rel.to_ascii_lowercase();
            if candidate_files.len() < 200
                && (lower.ends_with(".yml")
                    || lower.ends_with(".yaml")
                    || lower.ends_with(".json")
                    || lower.ends_with(".db")
                    || lower.ends_with(".sqlite")
                    || lower.ends_with(".sqlite3")
                    || lower.ends_with(".properties")
                    || lower.ends_with(".conf"))
            {
                candidate_files.push(rel.clone());
            }
        }
        candidate_files.sort();
        out.push(DataDirSummary {
            name: name.clone(),
            path: path.to_string_lossy().into_owned(),
            file_count: files.len(),
            total_bytes,
            candidate_files,
            last_modified_unix: if latest == 0 { None } else { Some(latest) },
        });
    }
    out
}

fn data_dir_for(index: usize, data_dirs: &[DataDirSummary]) -> Option<DataDirSummary> {
    let aliases = data_dir_aliases(index);
    for alias in aliases {
        if let Some(dir) = data_dirs
            .iter()
            .find(|dir| dir.name.eq_ignore_ascii_case(alias))
        {
            return Some(dir.clone());
        }
    }
    None
}

fn has_sqlite_header(path: &Path) -> bool {
    let mut header = [0u8; 16];
    match File::open(path).and_then(|mut file| file.read_exact(&mut header)) {
        Ok(()) => &header == b"SQLite format 3\0",
        Err(_) => false,
    }
}

fn detect_certified_data(
    source: &Path,
    data_dirs: &[DataDirSummary],
    warnings: &mut Vec<Diagnostic>,
) -> Vec<SchemaDetection> {
    let plugins_dir = source.join("plugins");
    let mut detections = Vec::new();
    for (importer, sunrise_plugin) in IMPORTERS {
        let index = CATALOG
            .iter()
            .position(|entry| entry.sunrise_plugin == *sunrise_plugin)
            .unwrap_or(0);
        let data_dir = data_dir_for(index, data_dirs);
        let mut detection = SchemaDetection {
            importer: (*importer).to_owned(),
            sunrise_plugin: (*sunrise_plugin).to_owned(),
            detected: false,
            status: "not-detected".to_owned(),
            signature: None,
            storage: None,
            data_dir: data_dir.as_ref().map(|dir| dir.name.clone()),
            files: Vec::new(),
        };
        match *importer {
            "luckperms" => {
                let base = plugins_dir.join("LuckPerms");
                let config = base.join("config.yml");
                let cfg = read_yaml_optional(&config, warnings);
                let method = cfg
                    .as_ref()
                    .and_then(|cfg| yaml_lookup(cfg, &["storage-method"]))
                    .and_then(|value| value.as_str())
                    .map(str::to_owned);
                detection.storage = method.clone();
                if base.join("yaml-storage").is_dir() {
                    detection.detected = true;
                    detection.signature = Some("luckperms-yaml-storage".to_owned());
                    detection.files.push("LuckPerms/yaml-storage".to_owned());
                }
                if base.join("json-storage").is_dir() {
                    detection.detected = true;
                    detection.signature = Some("luckperms-json-storage".to_owned());
                    detection.files.push("LuckPerms/json-storage".to_owned());
                }
                let sqlite = base.join("luckperms-sqlite.db");
                if sqlite.is_file() && has_sqlite_header(&sqlite) {
                    detection.detected = true;
                    detection.signature = Some("sqlite:luckperms".to_owned());
                    detection.storage = Some("sqlite".to_owned());
                    detection
                        .files
                        .push("LuckPerms/luckperms-sqlite.db".to_owned());
                }
                if let Some(method) = method
                    && (method.contains("mysql") || method.contains("mariadb"))
                {
                    detection.detected = true;
                    detection.signature = Some(format!("sql:{method}"));
                    detection.files.push("LuckPerms/config.yml".to_owned());
                }
                if detection.detected && detection.signature.is_none() {
                    detection.signature = Some("luckperms-config".to_owned());
                }
                if detection.files.is_empty() && config.is_file() {
                    detection.files.push("LuckPerms/config.yml".to_owned());
                    detection.detected = true;
                    detection.signature = Some("luckperms-config".to_owned());
                }
            }
            "essentialsx" => {
                let base = plugins_dir.join("Essentials");
                if base.join("userdata").is_dir() {
                    detection.detected = true;
                    detection.signature = Some("essentialsx-userdata".to_owned());
                    detection.files.push("Essentials/userdata".to_owned());
                }
                if base.join("warps").is_dir() {
                    detection.files.push("Essentials/warps".to_owned());
                }
                if base.join("kits.yml").is_file() {
                    detection.files.push("Essentials/kits.yml".to_owned());
                }
                if base.join("config.yml").is_file() {
                    detection.files.push("Essentials/config.yml".to_owned());
                    if !detection.detected {
                        detection.detected = true;
                        detection.signature = Some("essentialsx-config".to_owned());
                    }
                }
            }
            "worldguard" => {
                let base = plugins_dir.join("WorldGuard");
                let worlds_dir = base.join("worlds");
                let mut found_region_file = false;
                if let Ok(entries) = fs::read_dir(&worlds_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path().join("regions.yml");
                        if path.is_file() {
                            found_region_file = true;
                            let rel = path
                                .strip_prefix(&plugins_dir)
                                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                                .unwrap_or_else(|_| path.to_string_lossy().into_owned());
                            detection.files.push(rel);
                        }
                    }
                }
                if found_region_file {
                    detection.detected = true;
                    detection.signature = Some("worldguard-regions-yml".to_owned());
                } else if base.join("regions.yml").is_file() {
                    detection.detected = true;
                    detection.signature = Some("worldguard-legacy-regions-yml".to_owned());
                    detection.files.push("WorldGuard/regions.yml".to_owned());
                }
                if base.join("config.yml").is_file() {
                    detection.files.push("WorldGuard/config.yml".to_owned());
                }
                detection.files.sort();
            }
            "griefprevention" => {
                let base = plugins_dir.join("GriefPreventionData");
                if base.join("ClaimData").is_dir() {
                    detection.detected = true;
                    detection.signature = Some("griefprevention-claimdata".to_owned());
                    detection
                        .files
                        .push("GriefPreventionData/ClaimData".to_owned());
                }
                for name in ["database.db", "claims.db", "griefprevention.db"] {
                    let path = base.join(name);
                    if path.is_file() && has_sqlite_header(&path) {
                        detection.detected = true;
                        detection.signature = Some("sqlite:griefprevention".to_owned());
                        detection.storage = Some("sqlite".to_owned());
                        detection.files.push(format!("GriefPreventionData/{name}"));
                        break;
                    }
                }
                if base.join("config.yml").is_file() {
                    detection
                        .files
                        .push("GriefPreventionData/config.yml".to_owned());
                }
                if detection.files.is_empty() {
                    let legacy = plugins_dir.join("GriefPrevention");
                    if legacy.join("ClaimData").is_dir() {
                        detection.detected = true;
                        detection.signature = Some("griefprevention-claimdata".to_owned());
                        detection.files.push("GriefPrevention/ClaimData".to_owned());
                    }
                }
            }
            "coreprotect" => {
                let base = plugins_dir.join("CoreProtect");
                let db = base.join("database.db");
                if db.is_file() && has_sqlite_header(&db) {
                    detection.detected = true;
                    detection.signature = Some("sqlite:coreprotect".to_owned());
                    detection.storage = Some("sqlite".to_owned());
                    detection.files.push("CoreProtect/database.db".to_owned());
                }
                let config = base.join("config.yml");
                let cfg = read_yaml_optional(&config, warnings);
                let use_mysql = cfg
                    .as_ref()
                    .and_then(|cfg| yaml_lookup(cfg, &["use-mysql"]))
                    .map(|value| yaml_bool(Some(value)))
                    .unwrap_or(false);
                if use_mysql {
                    detection.detected = true;
                    detection.signature = Some("sql:coreprotect-mysql".to_owned());
                    detection.storage = Some("mysql".to_owned());
                    detection.files.push("CoreProtect/config.yml".to_owned());
                } else if config.is_file() {
                    detection.files.push("CoreProtect/config.yml".to_owned());
                }
            }
            "litebans" => {
                let base = plugins_dir.join("LiteBans");
                let config = base.join("config.yml");
                let db = base.join("litebans.db");
                if db.is_file() {
                    detection.detected = true;
                    detection.signature = Some("sqlite:litebans".to_owned());
                    detection.storage = Some("sqlite".to_owned());
                    detection.files.push("LiteBans/litebans.db".to_owned());
                }
                if config.is_file() {
                    detection.detected = true;
                    if !db.is_file() {
                        detection.signature = Some("litebans-config".to_owned());
                        detection.storage = Some("mysql-or-external".to_owned());
                    }
                    detection.files.push("LiteBans/config.yml".to_owned());
                }
                if let Ok(entries) = fs::read_dir(&base) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                        if name.ends_with(".mv.db") || name.ends_with(".h2.db") {
                            detection.detected = true;
                            detection.files.push(format!("LiteBans/{name}"));
                            if !db.is_file() {
                                detection.storage = Some("h2-local".to_owned());
                            }
                        }
                    }
                }
                detection.files.sort();
            }
            _ => {}
        }
        if detection.detected {
            detection.status = "detected".to_owned();
        }
        detections.push(detection);
    }
    detections
}

fn scan_plugin_file(file_name: &str, path: &Path, warnings: &mut Vec<Diagnostic>) -> ScannedPlugin {
    let (hash, size) = sha256_file(path).unwrap_or((String::new(), 0));
    let kind = if file_name.to_ascii_lowercase().ends_with(".smod") {
        "smod"
    } else {
        "jar"
    };
    let metadata = if kind == "jar" {
        read_jar_metadata(path, warnings)
    } else {
        read_smod_metadata(path)
    };
    ScannedPlugin {
        file: format!("plugins/{}", file_name),
        kind: kind.to_owned(),
        file_sha256: format!("sha256:{hash}"),
        size,
        metadata,
        classification: "unmapped".to_owned(),
        sunrise_plugin: None,
        sunrise_version: None,
        suite: None,
        coverage: None,
        importer: None,
        data_dir: None,
        schema_detection: None,
        blockers: Vec::new(),
        warnings: Vec::new(),
        port_guidance: None,
    }
}

fn read_smod_metadata(path: &Path) -> PluginMetadata {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let mut metadata = PluginMetadata {
        metadata_source: "smod-filename".to_owned(),
        ..PluginMetadata::default()
    };
    let lower = file_name.to_ascii_lowercase();
    if let Some(index) = plugin_slug_from_smod(&lower) {
        metadata.name = Some(CATALOG[index].sunrise_plugin.to_owned());
    }
    if let Ok(file) = File::open(path)
        && let Ok(mut archive) = zip::ZipArchive::new(file)
        && let Ok(entry) = archive.by_name("sunrise-mod.toml")
    {
        let mut text = String::new();
        if entry.take(512 * 1024).read_to_string(&mut text).is_ok()
            && let Ok(value) = text.parse::<toml::Value>()
        {
            metadata.name = value
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .or(metadata.name);
            metadata.version = value
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            metadata.metadata_source = "smod-manifest".to_owned();
        }
    }
    metadata
}

fn read_jar_metadata(path: &Path, warnings: &mut Vec<Diagnostic>) -> PluginMetadata {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) => {
            warnings.push(Diagnostic::new(
                "W_PLUGIN_UNREADABLE",
                format!("failed to open {}: {err}", path.display()),
            ));
            return PluginMetadata::default();
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(err) => {
            warnings.push(Diagnostic::new(
                "W_PLUGIN_UNREADABLE",
                format!("failed to read zip metadata for {}: {err}", path.display()),
            ));
            return PluginMetadata::default();
        }
    };
    for candidate in ["plugin.yml", "paper-plugin.yml"] {
        if let Ok(mut entry) = archive.by_name(candidate) {
            let mut bytes = Vec::new();
            if entry
                .by_ref()
                .take(1024 * 1024)
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            match serde_yaml::from_slice::<Yaml>(&bytes) {
                Ok(value) => return metadata_from_yaml(&value, candidate),
                Err(err) => warnings.push(Diagnostic::new(
                    "W_PLUGIN_METADATA",
                    format!("failed to parse {candidate} in {}: {err}", path.display()),
                )),
            }
        }
    }
    if let Ok(mut entry) = archive.by_name("velocity-plugin.json") {
        let mut bytes = Vec::new();
        if entry
            .by_ref()
            .take(1024 * 1024)
            .read_to_end(&mut bytes)
            .is_ok()
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        {
            return metadata_from_velocity_json(&value);
        }
    }
    PluginMetadata {
        metadata_source: "none".to_owned(),
        ..PluginMetadata::default()
    }
}

fn scalar_to_string(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) => Some(text.clone()),
        Yaml::Number(number) => Some(number.to_string()),
        Yaml::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn yaml_string_list(value: Option<&Yaml>) -> Vec<String> {
    match value {
        Some(Yaml::Sequence(items)) => items.iter().filter_map(scalar_to_string).collect(),
        Some(Yaml::String(text)) => vec![text.clone()],
        _ => Vec::new(),
    }
}

fn metadata_from_yaml(value: &Yaml, source: &str) -> PluginMetadata {
    PluginMetadata {
        name: value.get("name").and_then(scalar_to_string),
        version: value.get("version").and_then(scalar_to_string),
        main: value
            .get("main")
            .or_else(|| value.get("main-class"))
            .and_then(scalar_to_string),
        api_version: value.get("api-version").and_then(scalar_to_string),
        depend: yaml_string_list(value.get("depend")),
        softdepend: yaml_string_list(value.get("softdepend")),
        metadata_source: source.to_owned(),
    }
}

fn metadata_from_velocity_json(value: &serde_json::Value) -> PluginMetadata {
    let string_list = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    PluginMetadata {
        name: value
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .or_else(|| value.get("id").and_then(|v| v.as_str()).map(str::to_owned)),
        version: value
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        main: value
            .get("main")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        api_version: None,
        depend: string_list("dependencies"),
        softdepend: Vec::new(),
        metadata_source: "velocity-plugin.json".to_owned(),
    }
}

fn assign_mapping_and_data(
    plugin: &mut ScannedPlugin,
    data_dirs: &[DataDirSummary],
    detections: &[SchemaDetection],
    _warnings: &mut Vec<Diagnostic>,
) {
    if plugin.kind == "smod"
        && let Some(name) = plugin.metadata.name.as_deref()
        && let Some(index) = CATALOG
            .iter()
            .position(|entry| entry.sunrise_plugin == name)
    {
        let entry = &CATALOG[index];
        plugin.classification = "mapped-no-data".to_owned();
        plugin.sunrise_plugin = Some(entry.sunrise_plugin.to_owned());
        plugin.sunrise_version = plugin.metadata.version.clone();
        plugin.suite = Some(entry.suite.to_owned());
        plugin.coverage = Some(entry.coverage.to_owned());
        plugin.importer = entry.importer.map(str::to_owned);
        plugin.warnings.push(Diagnostic::new(
            "W_NATIVE_PLUGIN_PRESENT",
            format!(
                "native .smod for {} is already present in source plugins/",
                entry.sunrise_plugin
            ),
        ));
        return;
    }
    let Some(name) = plugin.metadata.name.as_deref() else {
        plugin.classification = "unmapped".to_owned();
        return;
    };
    let Some(mapping) = match_plugin(name) else {
        plugin.classification = "unmapped".to_owned();
        return;
    };
    let entry = &CATALOG[mapping.index];
    plugin.sunrise_plugin = Some(entry.sunrise_plugin.to_owned());
    plugin.sunrise_version = Some("0.1.0".to_owned());
    plugin.suite = Some(entry.suite.to_owned());
    plugin.coverage = Some(entry.coverage.to_owned());
    plugin.importer = mapping.certified_importer.map(str::to_owned);
    plugin.data_dir = data_dir_for(mapping.index, data_dirs).map(|dir| dir.name);
    plugin.schema_detection = detections
        .iter()
        .find(|detection| detection.importer == mapping.certified_importer.unwrap_or_default())
        .cloned();
    plugin.classification = classify(&mapping, plugin.schema_detection.as_ref());
}

fn classify(mapping: &CatalogMatch, detection: Option<&SchemaDetection>) -> String {
    if mapping.certified_importer.is_some() {
        if detection.map(|d| d.detected).unwrap_or(false) {
            "mapped-certified".to_owned()
        } else {
            "mapped-no-data".to_owned()
        }
    } else {
        let _ = mapping.classification;
        "mapped-config-only".to_owned()
    }
}

fn apply_plugin_policy(
    plugins: &mut [ScannedPlugin],
    detections: &[SchemaDetection],
    options: &ScanOptions,
    blockers: &mut Vec<Diagnostic>,
    warnings: &mut Vec<Diagnostic>,
) {
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, plugin) in plugins.iter().enumerate() {
        if let Some(name) = plugin.metadata.name.as_ref() {
            by_name
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(idx);
        }
    }
    for indices in by_name.values() {
        if indices.len() > 1 {
            let names: Vec<String> = indices
                .iter()
                .map(|idx| plugins[*idx].file.clone())
                .collect();
            for idx in indices {
                plugins[*idx].classification = "ambiguous".to_owned();
                let diag = Diagnostic::new(
                    "E_AMBIGUOUS_PLUGIN_IDENTITY",
                    format!(
                        "multiple jars claim the same plugin identity: {}",
                        names.join(", ")
                    ),
                )
                .with_key(format!("ambiguous:{}", plugins[*idx].file))
                .with_location(plugins[*idx].file.clone());
                plugins[*idx].blockers.push(diag.clone());
                blockers.push(diag);
            }
        }
    }
    for plugin in plugins.iter_mut() {
        if plugin.classification == "ambiguous" {
            continue;
        }
        if let Some(name) = plugin.metadata.name.as_deref()
            && let Some(mapping) = match_plugin(name)
            && let (Some(expected), Some(version)) =
                (mapping.expected_major, plugin.metadata.version.as_deref())
            && let Some(major) = major_version(version)
            && !expected.contains(&major)
        {
            plugin.classification = "ambiguous".to_owned();
            let diag = Diagnostic::new(
                                "E_AMBIGUOUS_PLUGIN_VERSION",
                                format!(
                                    "plugin {name} version {version} has unsupported major {major}; expected one of {expected:?}"
                                ),
                            )
                            .with_key(format!("ambiguous:{}", plugin.file))
                            .with_location(plugin.file.clone());
            plugin.blockers.push(diag.clone());
            blockers.push(diag);
            continue;
        }
        if plugin.classification == "unmapped" {
            let jar_id = slugify(
                Path::new(&plugin.file)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("plugin"),
            );
            let guidance = port_guidance(&jar_id, &plugin.file);
            let diag = Diagnostic::new(
                "E_UNMAPPED_PLUGIN",
                format!(
                    "{} is not mapped to a Sunrise catalog plugin; port it with port-slice",
                    plugin.file
                ),
            )
            .with_key(format!("unmapped:{}", plugin.file))
            .with_location(plugin.file.clone());
            if options.accept_unmapped_plugins {
                let warning = Diagnostic {
                    code: "W_UNMAPPED_PLUGIN".to_owned(),
                    message: diag.message.clone(),
                    key: diag.key.clone(),
                    location: diag.location.clone(),
                };
                plugin.warnings.push(warning.clone());
                warnings.push(warning);
            } else {
                plugin.blockers.push(diag.clone());
                blockers.push(diag);
            }
            plugin.port_guidance = Some(guidance);
        } else if plugin.classification == "mapped-config-only" {
            let message = format!(
                "{} maps to {} but its configuration/data requires manual re-authoring; no certified auto-import",
                plugin.file,
                plugin
                    .sunrise_plugin
                    .as_deref()
                    .unwrap_or("a catalog plugin")
            );
            let warning = Diagnostic::new("W_CONFIG_REAUTHOR", message)
                .with_key(format!("config:{}", plugin.file))
                .with_location(plugin.file.clone());
            plugin.warnings.push(warning.clone());
            warnings.push(warning);
        }
    }
    for detection in detections {
        if detection.detected
            && detection.status == "detected"
            && let Some(plugin) = plugins.iter().find(|plugin| {
                plugin.importer.as_deref() == Some(detection.importer.as_str())
                    && plugin.classification != "ambiguous"
            })
            && plugin.classification != "mapped-certified"
        {
            let warning = Diagnostic::new(
                "W_IMPORTER_DATA_DETECTED",
                format!(
                    "certified data signature {} detected for {}",
                    detection.signature.as_deref().unwrap_or("unknown"),
                    detection.importer
                ),
            )
            .with_location(
                detection
                    .data_dir
                    .clone()
                    .unwrap_or_else(|| "plugins".to_owned()),
            );
            warnings.push(warning);
        }
    }
}

fn slugify(value: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "plugin".to_owned()
    } else {
        out
    }
}

fn port_guidance(jar_id: &str, jar_file: &str) -> PortGuidance {
    let source = format!("plugins/{}", jar_file.trim_start_matches("plugins/"));
    let source_dir = source.trim_end_matches(".jar");
    PortGuidance {
        jar_id: jar_id.to_owned(),
        jar_file: jar_file.to_owned(),
        commands: vec![
            format!(
                "sunrise-plugin audit-java {source_dir} --markdown --out migration/ports/{jar_id}-audit.md"
            ),
            format!(
                "sunrise-plugin port-slice {source_dir} --out-dir migration/ports/{jar_id}-slices --markdown"
            ),
            format!(
                "sunrise-plugin scaffold {jar_id}-native --from-audit migration/ports/{jar_id}-audit.json"
            ),
            format!("sunrise-plugin sim {jar_id}-native --host bridge-strict"),
            format!("sunrise-plugin bench {jar_id}-native --slo-p99-ms 45 --slo-max-ms 50"),
            format!("sunrise-plugin verify {jar_id}-native"),
        ],
    }
}

fn build_identity_guard(
    source: &Path,
    online_mode: bool,
    blockers: &mut Vec<Diagnostic>,
    warnings: &mut Vec<Diagnostic>,
) -> IdentityGuard {
    let mut records: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut add = |name: &str, uuid: &str, source_name: &str| {
        let uuid = uuid.trim().to_ascii_lowercase();
        if !is_uuid_shape(&uuid) || name.trim().is_empty() {
            return;
        }
        if let Some(existing) = records.iter_mut().find(|(n, u, _)| n == name && *u == uuid) {
            if !existing.2.iter().any(|item| item == source_name) {
                existing.2.push(source_name.to_owned());
            }
        } else {
            records.push((name.to_owned(), uuid, vec![source_name.to_owned()]));
        }
    };
    for (file, list_key) in [
        ("usercache.json", false),
        ("ops.json", true),
        ("whitelist.json", true),
        ("banned-players.json", true),
    ] {
        let path = source.join(file);
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(items) = serde_json::from_str::<serde_json::Value>(&raw) else {
            warnings.push(
                Diagnostic::new(
                    "W_IDENTITY_FILE_PARSE",
                    format!("failed to parse identity file {file}"),
                )
                .with_location(file),
            );
            continue;
        };
        let Some(array) = items.as_array() else {
            let _ = list_key;
            continue;
        };
        for item in array {
            let name = item.get("name").and_then(|v| v.as_str());
            let uuid = item.get("uuid").and_then(|v| v.as_str());
            if let (Some(name), Some(uuid)) = (name, uuid) {
                add(name, uuid, file);
            }
        }
    }

    let mut guard = IdentityGuard {
        status: if online_mode {
            "not_applicable".to_owned()
        } else {
            "ok".to_owned()
        },
        offline_mode: !online_mode,
        checked_identities: records.len(),
        mismatches: Vec::new(),
        collisions: Vec::new(),
        notes: Vec::new(),
    };

    if !online_mode {
        for (name, uuid, sources) in &records {
            let derived = offline_uuid(name);
            if *uuid != derived {
                guard.mismatches.push(IdentityMismatch {
                    name: name.clone(),
                    stored_uuid: uuid.clone(),
                    derived_uuid: derived.clone(),
                    sources: sources.clone(),
                });
                let diag = Diagnostic::new(
                    "offline_uuid_guard",
                    format!(
                        "offline-mode UUID mismatch for '{name}': stored {uuid} differs from deterministic offline UUID {derived}; preserving stored UUID would collide or mismatch on import"
                    ),
                )
                .with_key(format!("offline_uuid_guard:mismatch:{name}:{uuid}"))
                .with_location(sources.join(","));
                blockers.push(diag);
            }
        }
        let mut by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut by_uuid: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (name, uuid, _) in &records {
            by_name
                .entry(name.clone())
                .or_default()
                .insert(uuid.clone());
            by_uuid
                .entry(uuid.clone())
                .or_default()
                .insert(name.clone());
        }
        for (name, uuids) in by_name {
            if uuids.len() > 1 {
                guard.collisions.push(IdentityCollision {
                    kind: "name-to-multiple-uuids".to_owned(),
                    key: name.clone(),
                    values: uuids.iter().cloned().collect(),
                });
                let diag = Diagnostic::new(
                    "offline_uuid_guard",
                    format!(
                        "offline-mode name collision: '{name}' maps to multiple UUIDs {}",
                        uuids.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .with_key(format!("offline_uuid_guard:collision:name:{name}"));
                blockers.push(diag);
            }
        }
        for (uuid, names) in by_uuid {
            if names.len() > 1 {
                guard.collisions.push(IdentityCollision {
                    kind: "uuid-to-multiple-names".to_owned(),
                    key: uuid.clone(),
                    values: names.iter().cloned().collect(),
                });
                let diag = Diagnostic::new(
                    "offline_uuid_guard",
                    format!(
                        "offline-mode UUID collision: {uuid} is shared by names {}",
                        names.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .with_key(format!("offline_uuid_guard:collision:uuid:{uuid}"));
                blockers.push(diag);
            }
        }
        if !guard.mismatches.is_empty() || !guard.collisions.is_empty() {
            guard.status = "blocked".to_owned();
        } else {
            let warning = Diagnostic::new(
                "offline_uuid_guard",
                format!(
                    "offline-mode: verified {} stored identities against deterministic Java offline UUID derivation",
                    records.len()
                ),
            );
            warnings.push(warning);
        }
    } else {
        for (name, uuid, sources) in &records {
            if *uuid == offline_uuid(name) {
                guard.notes.push(format!(
                    "online-mode identity '{name}' ({uuid}) has an offline-derived UUID from {}; UUID will be preserved verbatim",
                    sources.join(",")
                ));
            }
        }
        if !guard.notes.is_empty() {
            guard.status = "warning".to_owned();
            for note in &guard.notes {
                warnings.push(Diagnostic::new("offline_uuid_guard", note.clone()));
            }
        }
    }
    guard
}

fn is_uuid_shape(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }
    for (idx, byte) in value.bytes().enumerate() {
        match idx {
            8 | 13 | 18 | 23 => {
                if byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

fn discover_worlds(source: &Path, level_name: &str) -> Vec<String> {
    let mut worlds = BTreeSet::new();
    if source.join(level_name).is_dir() {
        worlds.insert(level_name.to_owned());
    }
    if let Ok(entries) = fs::read_dir(source) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "plugins" || name == "logs" || name == "cache" || name == "config" {
                continue;
            }
            let has_level = path.join("level.dat").is_file()
                || path.join("region").is_dir()
                || path.join("DIM-1").is_dir()
                || path.join("DIM1").is_dir()
                || name == format!("{level_name}_nether")
                || name == format!("{level_name}_the_end");
            if has_level {
                worlds.insert(name);
            }
        }
    }
    worlds.into_iter().collect()
}

fn read_level_dat_version(path: &Path) -> Option<u32> {
    let bytes = fs::read(path).ok()?;
    let raw = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(Cursor::new(bytes));
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).ok()?;
        out
    } else {
        bytes
    };
    parse_nbt_data_version(&raw)
}

struct NbtReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> NbtReader<'a> {
    fn read_u8(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn read_exact(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_i16(&mut self) -> Option<i16> {
        let bytes = self.read_exact(2)?;
        Some(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_u16(&mut self) -> Option<u16> {
        let bytes = self.read_exact(2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_i32(&mut self) -> Option<i32> {
        let bytes = self.read_exact(4)?;
        Some(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_string(&mut self) -> Option<String> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_exact(len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn parse_nbt_data_version(data: &[u8]) -> Option<u32> {
    let mut reader = NbtReader { data, pos: 0 };
    let tag = reader.read_u8()?;
    if tag != 10 {
        return None;
    }
    let _name = reader.read_string()?;
    let mut found = None;
    parse_nbt_compound(&mut reader, &mut found).ok()?;
    found
}

fn parse_nbt_compound(reader: &mut NbtReader<'_>, found: &mut Option<u32>) -> Result<(), ()> {
    loop {
        let tag = reader.read_u8().ok_or(())?;
        if tag == 0 {
            return Ok(());
        }
        let name = reader.read_string().ok_or(())?;
        if tag == 3 && name == "DataVersion" {
            let value = reader.read_i32().ok_or(())?;
            if value >= 0 {
                *found = Some(value as u32);
            }
        } else {
            parse_nbt_payload(reader, tag, found)?;
        }
    }
}

fn parse_nbt_payload(
    reader: &mut NbtReader<'_>,
    tag: u8,
    found: &mut Option<u32>,
) -> Result<(), ()> {
    match tag {
        1 => {
            reader.read_u8().ok_or(())?;
        }
        2 => {
            reader.read_i16().ok_or(())?;
        }
        3 => {
            reader.read_i32().ok_or(())?;
        }
        4 => {
            reader.read_exact(8).ok_or(())?;
        }
        5 => {
            reader.read_exact(4).ok_or(())?;
        }
        6 => {
            reader.read_exact(8).ok_or(())?;
        }
        7 => {
            let len = reader.read_i32().ok_or(())?;
            if len < 0 {
                return Err(());
            }
            reader.read_exact(len as usize).ok_or(())?;
        }
        8 => {
            reader.read_string().ok_or(())?;
        }
        9 => {
            let elem_tag = reader.read_u8().ok_or(())?;
            let len = reader.read_i32().ok_or(())?;
            if len < 0 {
                return Err(());
            }
            for _ in 0..len {
                parse_nbt_payload(reader, elem_tag, found)?;
            }
        }
        10 => {
            parse_nbt_compound(reader, found)?;
        }
        11 => {
            let len = reader.read_i32().ok_or(())?;
            if len < 0 {
                return Err(());
            }
            reader.read_exact(len as usize * 4).ok_or(())?;
        }
        12 => {
            let len = reader.read_i32().ok_or(())?;
            if len < 0 {
                return Err(());
            }
            reader.read_exact(len as usize * 8).ok_or(())?;
        }
        _ => return Err(()),
    }
    Ok(())
}

fn read_version_history(source: &Path) -> Option<String> {
    let path = source.join("version_history.json");
    let raw = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value
        .get("currentVersion")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

fn list_top_level_files(source: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(source) {
        for entry in entries.flatten() {
            if entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                out.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

fn build_coverage(plugins: &[ScannedPlugin], detections: &[SchemaDetection]) -> CoverageSummary {
    let mapped: usize = plugins
        .iter()
        .filter(|plugin| plugin.classification.starts_with("mapped"))
        .count();
    let mapped_certified = plugins
        .iter()
        .filter(|plugin| plugin.classification == "mapped-certified")
        .count();
    let mapped_config_only = plugins
        .iter()
        .filter(|plugin| plugin.classification == "mapped-config-only")
        .count();
    let mapped_no_data = plugins
        .iter()
        .filter(|plugin| plugin.classification == "mapped-no-data")
        .count();
    let unmapped = plugins
        .iter()
        .filter(|plugin| plugin.classification == "unmapped")
        .count();
    let ambiguous = plugins
        .iter()
        .filter(|plugin| plugin.classification == "ambiguous")
        .count();
    let certified_importers_detected = detections.iter().filter(|d| d.detected).count();
    let summary = format!(
        "{mapped_certified} mapped with certified coverage, {mapped_config_only} mapped with config re-author needed, {mapped_no_data} mapped with no data detected, {ambiguous} ambiguous, {unmapped} unmapped"
    );
    CoverageSummary {
        total_source_plugins: plugins.len(),
        mapped,
        mapped_certified,
        mapped_config_only,
        mapped_no_data,
        unmapped,
        ambiguous,
        certified_importers_detected,
        unmapped_jars: unmapped,
        summary,
    }
}

fn apply_acknowledgements(
    blockers: &mut Vec<Diagnostic>,
    warnings: &mut Vec<Diagnostic>,
    acknowledgements: &[String],
) {
    if acknowledgements.is_empty() {
        return;
    }
    let mut kept = Vec::new();
    for blocker in blockers.drain(..) {
        let matched = acknowledgements
            .iter()
            .any(|ack| blocker.key.as_deref() == Some(ack.as_str()) || blocker.code == *ack);
        if matched {
            warnings.push(Diagnostic {
                code: blocker.code.clone(),
                message: format!("acknowledged: {}", blocker.message),
                key: blocker.key.clone(),
                location: blocker.location.clone(),
            });
        } else {
            kept.push(blocker);
        }
    }
    *blockers = kept;
}

fn suggested_plugin_ids(plugins: &[ScannedPlugin], detections: &[SchemaDetection]) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for plugin in plugins {
        if plugin.classification.starts_with("mapped")
            && let Some(slug) = plugin.sunrise_plugin.as_ref()
            && CATALOG.iter().any(|entry| entry.sunrise_plugin == slug)
        {
            ids.insert(slug.clone());
        }
    }
    for detection in detections {
        if detection.detected {
            ids.insert(detection.sunrise_plugin.clone());
        }
    }
    let mut ordered = Vec::new();
    for entry in CATALOG {
        if ids.contains(entry.sunrise_plugin) {
            ordered.push(entry.sunrise_plugin.to_owned());
        }
    }
    ordered
}

fn render_server_toml(properties: &BTreeMap<String, String>) -> String {
    let get = |key: &str| properties.get(key).cloned();
    let parse_bool = |value: Option<String>, default: bool| {
        value
            .map(|v| !v.eq_ignore_ascii_case("false"))
            .unwrap_or(default)
    };
    let parse_i64 = |value: Option<String>, default: i64| {
        value.and_then(|v| v.parse::<i64>().ok()).unwrap_or(default)
    };
    let mut out = String::new();
    out.push_str("# Suggested runtime configuration generated from server.properties by sunrise-plugin migrate.\n\n");
    out.push_str("[server]\n");
    out.push_str(&format!(
        "motd = {}\n",
        toml_quote(&get("motd").unwrap_or_else(|| "A Minecraft Server".to_owned()))
    ));
    out.push_str(&format!(
        "port = {}\n",
        get("server-port")
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(25565)
    ));
    out.push_str(&format!(
        "bind = {}\n",
        toml_quote(&get("server-ip").unwrap_or_default())
    ));
    out.push_str(&format!(
        "max_players = {}\n",
        parse_i64(get("max-players"), 20)
    ));
    out.push_str(&format!(
        "online_mode = {}\n",
        parse_bool(get("online-mode"), true)
    ));
    out.push_str(&format!(
        "whitelist = {}\n",
        parse_bool(get("white-list").or_else(|| get("whitelist")), false)
    ));
    out.push_str(&format!(
        "enforce_whitelist = {}\n",
        parse_bool(get("enforce-whitelist"), false)
    ));
    out.push_str(&format!(
        "view_distance = {}\n",
        parse_i64(get("view-distance"), 10)
    ));
    out.push_str(&format!(
        "simulation_distance = {}\n",
        parse_i64(get("simulation-distance"), 10)
    ));
    out.push_str("\n[world]\n");
    out.push_str(&format!(
        "name = {}\n",
        toml_quote(&get("level-name").unwrap_or_else(|| "world".to_owned()))
    ));
    out.push_str(&format!(
        "seed = {}\n",
        toml_quote(&get("level-seed").unwrap_or_default())
    ));
    out.push_str(&format!(
        "game_mode = {}\n",
        toml_quote(&get("gamemode").unwrap_or_else(|| "survival".to_owned()))
    ));
    out.push_str(&format!(
        "difficulty = {}\n",
        toml_quote(&get("difficulty").unwrap_or_else(|| "easy".to_owned()))
    ));
    out.push_str(&format!(
        "hardcore = {}\n",
        parse_bool(get("hardcore"), false)
    ));
    out.push_str("\n[properties]\n");
    let typed = [
        "motd",
        "server-port",
        "server-ip",
        "max-players",
        "online-mode",
        "white-list",
        "whitelist",
        "enforce-whitelist",
        "view-distance",
        "simulation-distance",
        "level-name",
        "level-seed",
        "gamemode",
        "difficulty",
        "hardcore",
    ];
    let defaults: BTreeMap<&str, &str> = BTreeMap::from([
        ("allow-flight", "false"),
        ("allow-nether", "true"),
        ("enable-command-block", "false"),
        ("enable-status", "true"),
        ("enforce-secure-profile", "true"),
        ("force-gamemode", "false"),
        ("generate-structures", "true"),
        ("max-world-size", "29999984"),
        ("pvp", "true"),
        ("spawn-animals", "true"),
        ("spawn-monsters", "true"),
        ("spawn-npcs", "true"),
    ]);
    for (key, value) in properties {
        if typed.contains(&key.as_str()) {
            continue;
        }
        if defaults
            .get(key.as_str())
            .is_some_and(|default| *default == value)
        {
            continue;
        }
        if is_toml_bare_key(key) {
            out.push_str(&format!("{key} = {}\n", toml_quote(value)));
        }
    }
    out
}

fn is_toml_bare_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn toml_quote(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
