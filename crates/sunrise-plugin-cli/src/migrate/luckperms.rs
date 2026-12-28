use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mysql::prelude::Queryable;
use mysql::{Conn, OptsBuilder, Row as MyRow};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value as Json;
use serde_yaml::Value as Yaml;

use super::importer::{
    CertifiedImporter, ImportFailure, ImporterAnalysis, ImporterContext, ImporterStageReport,
    PlannedFile,
};
use super::ledger::{FileDigest, sha256_file};
use super::scan::Diagnostic;

pub const IMPORTER_ID: &str = "luckperms";
pub const TARGET_PATH: &str = "plugins/sunrise-perms/permissions.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "luckperms";
const MIN_EXPIRY_MS: i64 = 946_684_800_000;
const MAX_EXPIRY_MS: i64 = 4_102_444_800_000;
const DEFAULT_SQLITE_FILE: &str = "luckperms-sqlite.db";

const GROUP_KEYS: &[&str] = &["name", "weight", "display-name", "permissions", "parents"];
const USER_KEYS: &[&str] = &[
    "uuid",
    "username",
    "name",
    "primary-group",
    "parents",
    "permissions",
];
const TRACK_KEYS: &[&str] = &["name", "groups"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum NodeValue {
    Bool(bool),
    Text(String),
}

impl NodeValue {
    fn as_bool(&self, source_key: &str) -> Result<bool, ImportFailure> {
        match self {
            NodeValue::Bool(value) => Ok(*value),
            NodeValue::Text(_) => Err(ImportFailure::new(
                "E_INVALID_NODE",
                format!("node '{source_key}' requires a boolean value"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LpNode {
    permission: String,
    value: NodeValue,
    contexts: BTreeMap<String, String>,
    expiry: Option<i64>,
    source_key: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedGroup {
    name: String,
    weight: i64,
    weight_explicit: bool,
    display_name: Option<String>,
    nodes: Vec<LpNode>,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUser {
    uuid: String,
    username: String,
    primary_group: Option<String>,
    nodes: Vec<LpNode>,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackEntry {
    position: i64,
    group: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTrack {
    name: String,
    entries: Vec<TrackEntry>,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExplicitInheritance {
    group_name: String,
    parent_group: String,
    contexts: BTreeMap<String, String>,
    expiry: Option<i64>,
    source_key: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupIr {
    name: String,
    weight: i64,
    display_name: Option<String>,
    primary_prefix: Option<String>,
    primary_suffix: Option<String>,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UserIr {
    uuid: String,
    username: String,
    primary_group: Option<String>,
    prefix: Option<String>,
    suffix: Option<String>,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NodeIr {
    owner_type: String,
    owner_id: String,
    permission: String,
    effect: String,
    context_json: String,
    expires_at_ms: Option<i64>,
    source_key: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EdgeIr {
    group_name: String,
    parent_group: String,
    effect: String,
    context_json: String,
    expires_at_ms: Option<i64>,
    source_key: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MetaIr {
    owner_type: String,
    owner_id: String,
    key: String,
    value: String,
    priority: Option<i64>,
    context_json: String,
    expires_at_ms: Option<i64>,
    source_key: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackIr {
    name: String,
    entries: Vec<TrackEntry>,
    source_row_id: String,
}

#[derive(Debug, Clone)]
struct LpIr {
    format: String,
    schema_signature: String,
    groups: BTreeMap<String, GroupIr>,
    users: BTreeMap<String, UserIr>,
    nodes: Vec<NodeIr>,
    edges: Vec<EdgeIr>,
    meta: Vec<MetaIr>,
    tracks: BTreeMap<String, TrackIr>,
    warnings: Vec<Diagnostic>,
    expired_nodes: u64,
}

impl LpIr {
    fn counts(&self) -> BTreeMap<String, u64> {
        let mut counts = BTreeMap::new();
        counts.insert("groups".to_owned(), self.groups.len() as u64);
        counts.insert("users".to_owned(), self.users.len() as u64);
        counts.insert("nodes".to_owned(), self.nodes.len() as u64);
        counts.insert("inheritance".to_owned(), self.edges.len() as u64);
        counts.insert("tracks".to_owned(), self.tracks.len() as u64);
        counts.insert(
            "track_groups".to_owned(),
            self.tracks.values().map(|t| t.entries.len() as u64).sum(),
        );
        counts.insert("meta".to_owned(), self.meta.len() as u64);
        counts.insert("expired_nodes".to_owned(), self.expired_nodes);
        counts
    }

    fn schema_name(&self) -> String {
        format!("luckperms:{}:{}", self.format, self.schema_signature)
    }
}

type LoadedTree = (Vec<ParsedGroup>, Vec<ParsedUser>, Vec<ParsedTrack>);
type MetaKey = (String, String, String, Option<i64>, String, Option<i64>);

#[derive(Default)]
struct SqlData {
    groups: Vec<ParsedGroup>,
    users: Vec<ParsedUser>,
    group_nodes: BTreeMap<String, Vec<LpNode>>,
    user_nodes: BTreeMap<String, Vec<LpNode>>,
    inheritance: Vec<ExplicitInheritance>,
    tracks: Vec<ParsedTrack>,
}

pub struct LuckPermsImporter;

impl CertifiedImporter for LuckPermsImporter {
    fn id(&self) -> &str {
        IMPORTER_ID
    }

    fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure> {
        let ir = load_ir(ctx)?;
        Ok(ImporterAnalysis {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(ir.schema_name()),
            status: "planned".to_owned(),
            counts: ir.counts(),
            blockers: Vec::new(),
            warnings: ir.warnings.clone(),
            target_files: vec![PlannedFile {
                path: TARGET_PATH.to_owned(),
                estimated_bytes: 4096
                    + 512
                        * (ir.groups.len()
                            + ir.users.len()
                            + ir.nodes.len()
                            + ir.edges.len()
                            + ir.meta.len()) as u64,
                schema_version: Some(TARGET_SCHEMA_VERSION.to_owned()),
            }],
            unsupported_flags: Vec::new(),
        })
    }

    fn stage(&self, ctx: &ImporterContext<'_>) -> Result<ImporterStageReport, ImportFailure> {
        let ir = load_ir(ctx)?;
        write_target_sqlite(&ir, ctx)?;
        let target = ctx.stage_root.join(TARGET_PATH);
        let (hash, size) = sha256_file(&target)
            .map_err(|err| ImportFailure::new("E_IO", format!("hash target sqlite: {err}")))?;
        Ok(ImporterStageReport {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(ir.schema_name()),
            status: "imported".to_owned(),
            counts: ir.counts(),
            outputs: vec![FileDigest {
                path: TARGET_PATH.to_owned(),
                sha256: format!("sha256:{hash}"),
                size,
            }],
            acknowledgements: Vec::new(),
            unsupported_flags: Vec::new(),
        })
    }
}

fn plugin_dir(source_root: &Path) -> PathBuf {
    source_root.join("plugins").join("LuckPerms")
}

fn config_path(source_root: &Path) -> PathBuf {
    plugin_dir(source_root).join("config.yml")
}

fn read_yaml_file(path: &Path) -> Result<Yaml, ImportFailure> {
    let text = fs::read_to_string(path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
    serde_yaml::from_str(&text).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("malformed YAML in {}: {err}", path.display()),
        )
    })
}

fn load_config(source_root: &Path) -> Result<Option<Yaml>, ImportFailure> {
    let path = config_path(source_root);
    if !path.is_file() {
        return Ok(None);
    }
    let value = read_yaml_file(&path)?;
    if !matches!(value, Yaml::Mapping(_)) && !matches!(value, Yaml::Null) {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} must contain a YAML mapping", path.display()),
        ));
    }
    Ok(Some(value))
}

fn config_lookup<'a>(config: &'a Option<Yaml>, key: &str) -> Option<&'a Yaml> {
    config
        .as_ref()
        .and_then(Yaml::as_mapping)
        .and_then(|map| map.get(Yaml::String(key.to_owned())))
}

fn config_string(config: &Option<Yaml>, key: &str) -> Option<String> {
    config_lookup(config, key)
        .and_then(Yaml::as_str)
        .map(str::to_owned)
}

fn load_ir(ctx: &ImporterContext<'_>) -> Result<LpIr, ImportFailure> {
    let root = plugin_dir(ctx.source_root);
    let config = load_config(ctx.source_root)?;
    let method = config_string(&config, "storage-method").map(|m| m.to_ascii_lowercase());
    let yaml_present = root.join("yaml-storage").is_dir();
    let json_present = root.join("json-storage").is_dir();
    let sqlite_path = resolve_sqlite_path(&root, &config);
    let sqlite_present = sqlite_path.is_file();
    let method = match method {
        Some(method) => method,
        None => {
            let mut present = Vec::new();
            if yaml_present {
                present.push("yaml");
            }
            if json_present {
                present.push("json");
            }
            if sqlite_present {
                present.push("sqlite");
            }
            match present.as_slice() {
                [only] => (*only).to_owned(),
                [] => {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "no certified LuckPerms storage detected under {} (supported: yaml, json, sqlite, mysql, mariadb)",
                            root.display()
                        ),
                    ));
                }
                _ => {
                    return Err(ImportFailure::new(
                        "E_STORAGE_AMBIGUOUS",
                        format!(
                            "multiple LuckPerms storage layouts present under {} without a storage-method selector: {}",
                            root.display(),
                            present.join(", ")
                        ),
                    ));
                }
            }
        }
    };
    let present_count =
        usize::from(yaml_present) + usize::from(json_present) + usize::from(sqlite_present);
    match method.as_str() {
        "yaml" => {
            if !yaml_present {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "storage-method yaml selected but {} is missing",
                        root.join("yaml-storage").display()
                    ),
                ));
            }
            if json_present || sqlite_present {
                return Err(ImportFailure::new(
                    "E_STORAGE_AMBIGUOUS",
                    "storage-method yaml conflicts with additional json/sqlite storage present",
                ));
            }
            let (groups, users, tracks) = load_tree_storage(&root, "yaml-storage", false)?;
            compile_ir(
                "yaml",
                "yaml-storage-v1".to_owned(),
                groups,
                users,
                tracks,
                Vec::new(),
            )
        }
        "json" => {
            if !json_present {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "storage-method json selected but {} is missing",
                        root.join("json-storage").display()
                    ),
                ));
            }
            if yaml_present || sqlite_present {
                return Err(ImportFailure::new(
                    "E_STORAGE_AMBIGUOUS",
                    "storage-method json conflicts with additional yaml/sqlite storage present",
                ));
            }
            let (groups, users, tracks) = load_tree_storage(&root, "json-storage", true)?;
            compile_ir(
                "json",
                "json-storage-v1".to_owned(),
                groups,
                users,
                tracks,
                Vec::new(),
            )
        }
        "sqlite" => {
            if present_count > 1 && (yaml_present || json_present) {
                return Err(ImportFailure::new(
                    "E_STORAGE_AMBIGUOUS",
                    "storage-method sqlite conflicts with additional yaml/json storage present",
                ));
            }
            if !sqlite_present {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "storage-method sqlite selected but {} is missing",
                        sqlite_path.display()
                    ),
                ));
            }
            let (data, signature) = load_sqlite_storage(&sqlite_path, &root, &config)?;
            compile_from_sql("sqlite", signature, data)
        }
        "mysql" | "mariadb" => {
            let (data, signature) = load_mysql_storage(&root, &config, ctx.db_url_env)?;
            compile_from_sql("mysql", signature, data)
        }
        other => Err(ImportFailure::new(
            "E_STORAGE_UNSUPPORTED",
            format!(
                "unsupported LuckPerms storage-method '{other}' (supported certified methods: yaml, json, sqlite, mysql, mariadb)"
            ),
        )),
    }
}

fn resolve_sqlite_path(root: &Path, config: &Option<Yaml>) -> PathBuf {
    let configured = config_string(config, "sqlite-file");
    let Some(configured) = configured else {
        return root.join(DEFAULT_SQLITE_FILE);
    };
    let candidate = root.join(&configured);
    if candidate.is_file() {
        return candidate;
    }
    if !configured.contains('.') {
        let with_db = root.join(format!("{configured}.db"));
        if with_db.is_file() {
            return with_db;
        }
    }
    candidate
}

fn load_tree_storage(root: &Path, dir_name: &str, json: bool) -> Result<LoadedTree, ImportFailure> {
    let base = root.join(dir_name);
    let mut groups = Vec::new();
    for (file_name, path) in list_storage_files(&base.join("groups"), json)? {
        let value = read_doc(&path, json)?;
        groups.push(parse_group_doc(
            &value,
            &path,
            &file_name,
            &format!("{dir_name}/groups/{file_name}"),
            json,
        )?);
    }
    let mut users = Vec::new();
    for (file_name, path) in list_storage_files(&base.join("users"), json)? {
        let value = read_doc(&path, json)?;
        users.push(parse_user_doc(
            &value,
            &path,
            &file_name,
            &format!("{dir_name}/users/{file_name}"),
            json,
        )?);
    }
    let mut tracks = Vec::new();
    for (file_name, path) in list_storage_files(&base.join("tracks"), json)? {
        let value = read_doc(&path, json)?;
        tracks.push(parse_track_doc(
            &value,
            &path,
            &file_name,
            &format!("{dir_name}/tracks/{file_name}"),
        )?);
    }
    Ok((groups, users, tracks))
}

fn list_storage_files(dir: &Path, json: bool) -> Result<Vec<(String, PathBuf)>, ImportFailure> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", dir.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", dir.display())))?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| ImportFailure::new("E_IO", format!("stat {}: {err}", path.display())))?;
        if !meta.is_file() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "unexpected non-file entry in LuckPerms storage: {}",
                    path.display()
                ),
            ));
        }
        let valid_ext = if json {
            file_name.ends_with(".json")
        } else {
            file_name.ends_with(".yml") || file_name.ends_with(".yaml")
        };
        if !valid_ext {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("unexpected LuckPerms storage file: {}", path.display()),
            ));
        }
        files.push((file_name, path));
    }
    Ok(files)
}

fn read_doc(path: &Path, json: bool) -> Result<Yaml, ImportFailure> {
    let text = fs::read_to_string(path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
    if json {
        let value: Json = serde_json::from_str(&text).map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("malformed JSON in {}: {err}", path.display()),
            )
        })?;
        serde_yaml::to_value(value).map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("convert JSON in {}: {err}", path.display()),
            )
        })
    } else {
        serde_yaml::from_str(&text).map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("malformed YAML in {}: {err}", path.display()),
            )
        })
    }
}

fn yaml_mapping<'a>(
    value: &'a Yaml,
    path: &Path,
    allow: &[&str],
) -> Result<&'a serde_yaml::Mapping, ImportFailure> {
    let mapping = value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} must contain a mapping", path.display()),
        )
    })?;
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains a non-string top-level key", path.display()),
            ));
        };
        if !allow.contains(&key) {
            return Err(ImportFailure::new(
                "E_UNKNOWN_KEY",
                format!("{} contains unknown key '{key}'", path.display()),
            ));
        }
    }
    Ok(mapping)
}

fn map_get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Yaml> {
    map.get(Yaml::String(key.to_owned()))
}

fn required_string(
    map: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
) -> Result<String, ImportFailure> {
    let value = map_get(map, key).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} is missing required key '{key}'", path.display()),
        )
    })?;
    let text = value.as_str().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key '{key}' must be a string", path.display()),
        )
    })?;
    if text.is_empty() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key '{key}' must not be empty", path.display()),
        ));
    }
    Ok(text.to_owned())
}

fn optional_string(
    map: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
) -> Result<Option<String>, ImportFailure> {
    match map_get(map, key) {
        None | Some(Yaml::Null) => Ok(None),
        Some(value) => value.as_str().map(|s| Some(s.to_owned())).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} key '{key}' must be a string", path.display()),
            )
        }),
    }
}

fn parse_expiry(value: &Yaml, source_key: &str) -> Result<Option<i64>, ImportFailure> {
    match value {
        Yaml::Null => Ok(None),
        Yaml::Number(number) => {
            let raw = number.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_TIMESTAMP_INVALID",
                    format!("expiry for '{source_key}' must be an integer epoch millisecond"),
                )
            })?;
            validate_expiry(raw, source_key)
        }
        _ => Err(ImportFailure::new(
            "E_TIMESTAMP_INVALID",
            format!("expiry for '{source_key}' must be an integer epoch millisecond"),
        )),
    }
}

fn validate_expiry(raw: i64, source_key: &str) -> Result<Option<i64>, ImportFailure> {
    if raw == 0 {
        return Ok(None);
    }
    if !(MIN_EXPIRY_MS..=MAX_EXPIRY_MS).contains(&raw) {
        return Err(ImportFailure::new(
            "E_TIMESTAMP_INVALID",
            format!(
                "expiry {raw} for '{source_key}' is outside sane bounds ({MIN_EXPIRY_MS}..={MAX_EXPIRY_MS})"
            ),
        ));
    }
    Ok(Some(raw))
}

fn parse_contexts(
    value: &Yaml,
    source_key: &str,
) -> Result<BTreeMap<String, String>, ImportFailure> {
    let mapping = value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_CONTEXT_INVALID",
            format!("contexts for '{source_key}' must be a mapping of strings"),
        )
    })?;
    let mut contexts = BTreeMap::new();
    for (key, value) in mapping {
        let key = key.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_CONTEXT_INVALID",
                format!("context key for '{source_key}' must be a string"),
            )
        })?;
        let value = value.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_CONTEXT_INVALID",
                format!("context value for '{source_key}' key '{key}' must be a string"),
            )
        })?;
        contexts.insert(key.to_owned(), value.to_owned());
    }
    Ok(contexts)
}

fn parse_contexts_json(
    raw: Option<&str>,
    source_key: &str,
) -> Result<BTreeMap<String, String>, ImportFailure> {
    let Some(raw) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(BTreeMap::new());
    };
    let value: Json = serde_json::from_str(raw).map_err(|err| {
        ImportFailure::new(
            "E_CONTEXT_INVALID",
            format!("invalid contexts JSON for '{source_key}': {err}"),
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        ImportFailure::new(
            "E_CONTEXT_INVALID",
            format!("contexts JSON for '{source_key}' must be an object"),
        )
    })?;
    let mut contexts = BTreeMap::new();
    for (key, value) in object {
        let value = value.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_CONTEXT_INVALID",
                format!("contexts JSON value for '{source_key}' key '{key}' must be a string"),
            )
        })?;
        contexts.insert(key.clone(), value.to_owned());
    }
    Ok(contexts)
}

fn merge_context(
    contexts: &mut BTreeMap<String, String>,
    key: &str,
    value: String,
    source_key: &str,
) -> Result<(), ImportFailure> {
    if let Some(existing) = contexts.get(key)
        && existing != &value
    {
        return Err(ImportFailure::new(
            "E_CONTEXT_CONFLICT",
            format!(
                "conflicting values for context '{key}' on '{source_key}': '{existing}' vs '{value}'"
            ),
        ));
    }
    contexts.insert(key.to_owned(), value);
    Ok(())
}

fn contexts_json(contexts: &BTreeMap<String, String>) -> String {
    serde_json::to_string(contexts).expect("string map serializes")
}

fn parse_node_string(
    expression: &str,
    source_row_id: &str,
    source_key: &str,
) -> Result<LpNode, ImportFailure> {
    let trimmed = expression.trim_start();
    if trimmed.trim().is_empty() {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("empty permission node in '{source_row_id}'"),
        ));
    }
    let (permission, value) = if let Some(rest) = trimmed.strip_suffix(": false") {
        (rest.trim_end(), false)
    } else if let Some(rest) = trimmed.strip_suffix(": true") {
        (rest.trim_end(), true)
    } else {
        (trimmed, true)
    };
    if permission.is_empty() {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("permission node without permission in '{source_row_id}'"),
        ));
    }
    Ok(LpNode {
        permission: permission.to_owned(),
        value: NodeValue::Bool(value),
        contexts: BTreeMap::new(),
        expiry: None,
        source_key: source_key.to_owned(),
        source_row_id: source_row_id.to_owned(),
    })
}

fn parse_node_yaml(
    item: &Yaml,
    path: &Path,
    source_row_id: &str,
    source_key: &str,
) -> Result<LpNode, ImportFailure> {
    match item {
        Yaml::String(expression) => parse_node_string(expression, source_row_id, source_key),
        Yaml::Mapping(mapping) => {
            if mapping.len() != 1 {
                return Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!(
                        "{} node '{source_key}' must contain exactly one permission key",
                        path.display()
                    ),
                ));
            }
            let (key, value) = mapping.iter().next().expect("mapping len is one");
            let permission = key.as_str().ok_or_else(|| {
                ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("{} node permission key must be a string", path.display()),
                )
            })?;
            let (node_value, contexts, expiry) = match value {
                Yaml::Bool(flag) => (NodeValue::Bool(*flag), BTreeMap::new(), None),
                Yaml::String(text) => (NodeValue::Text(text.clone()), BTreeMap::new(), None),
                Yaml::Mapping(inner) => {
                    let mut allowed = vec!["value", "contexts", "expiry"];
                    if permission.starts_with("prefix.")
                        || permission.starts_with("suffix.")
                        || permission.starts_with("meta.")
                    {
                        allowed.push("server");
                        allowed.push("world");
                    }
                    for key in inner.keys() {
                        let key = key.as_str().ok_or_else(|| {
                            ImportFailure::new(
                                "E_UNKNOWN_KEY",
                                format!(
                                    "{} node '{source_key}' has a non-string key",
                                    path.display()
                                ),
                            )
                        })?;
                        if !allowed.contains(&key) {
                            return Err(ImportFailure::new(
                                "E_UNKNOWN_KEY",
                                format!(
                                    "{} node '{source_key}' has unknown key '{key}'",
                                    path.display()
                                ),
                            ));
                        }
                    }
                    let raw_value =
                        inner.get(Yaml::String("value".to_owned())).ok_or_else(|| {
                            ImportFailure::new(
                                "E_INVALID_NODE",
                                format!(
                                    "{} node '{source_key}' is missing required 'value'",
                                    path.display()
                                ),
                            )
                        })?;
                    let node_value = match raw_value {
                        Yaml::Bool(flag) => NodeValue::Bool(*flag),
                        Yaml::String(text) => match text.as_str() {
                            "true" => NodeValue::Bool(true),
                            "false" => NodeValue::Bool(false),
                            other => NodeValue::Text(other.to_owned()),
                        },
                        Yaml::Null => {
                            return Err(ImportFailure::new(
                                "E_INVALID_NODE",
                                format!("{} node '{source_key}' has null value", path.display()),
                            ));
                        }
                        _ => {
                            return Err(ImportFailure::new(
                                "E_INVALID_NODE",
                                format!(
                                    "{} node '{source_key}' value must be a boolean or string",
                                    path.display()
                                ),
                            ));
                        }
                    };
                    let contexts = match inner.get(Yaml::String("contexts".to_owned())) {
                        Some(value) => parse_contexts(value, source_key)?,
                        None => BTreeMap::new(),
                    };
                    let expiry = match inner.get(Yaml::String("expiry".to_owned())) {
                        Some(value) => parse_expiry(value, source_key)?,
                        None => None,
                    };
                    (node_value, contexts, expiry)
                }
                Yaml::Null => {
                    return Err(ImportFailure::new(
                        "E_INVALID_NODE",
                        format!("{} node '{source_key}' is missing a value", path.display()),
                    ));
                }
                _ => {
                    return Err(ImportFailure::new(
                        "E_INVALID_NODE",
                        format!(
                            "{} node '{source_key}' has unsupported value",
                            path.display()
                        ),
                    ));
                }
            };
            Ok(LpNode {
                permission: permission.to_owned(),
                value: node_value,
                contexts,
                expiry,
                source_key: source_key.to_owned(),
                source_row_id: source_row_id.to_owned(),
            })
        }
        _ => Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!(
                "{} node '{source_key}' must be a string or mapping",
                path.display()
            ),
        )),
    }
}

fn parse_permissions(
    map: &serde_yaml::Mapping,
    path: &Path,
    source_row_id: &str,
    owner_key: &str,
) -> Result<Vec<LpNode>, ImportFailure> {
    let Some(value) = map_get(map, "permissions") else {
        return Ok(Vec::new());
    };
    if matches!(value, Yaml::Null) {
        return Ok(Vec::new());
    }
    let sequence = value.as_sequence().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key 'permissions' must be a sequence", path.display()),
        )
    })?;
    let mut nodes = Vec::with_capacity(sequence.len());
    for (index, item) in sequence.iter().enumerate() {
        let source_key = format!("{owner_key}:perm:{index}");
        nodes.push(parse_node_yaml(item, path, source_row_id, &source_key)?);
    }
    Ok(nodes)
}

fn parse_parents(
    map: &serde_yaml::Mapping,
    path: &Path,
    source_row_id: &str,
    owner_key: &str,
) -> Result<Vec<LpNode>, ImportFailure> {
    let Some(value) = map_get(map, "parents") else {
        return Ok(Vec::new());
    };
    if matches!(value, Yaml::Null) {
        return Ok(Vec::new());
    }
    let sequence = value.as_sequence().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key 'parents' must be a sequence", path.display()),
        )
    })?;
    let mut nodes = Vec::with_capacity(sequence.len());
    for (index, item) in sequence.iter().enumerate() {
        let parent = item.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} key 'parents[{index}]' must be a string", path.display()),
            )
        })?;
        if parent.is_empty() {
            return Err(ImportFailure::new(
                "E_INVALID_NODE",
                format!("{} contains an empty parent group", path.display()),
            ));
        }
        nodes.push(LpNode {
            permission: format!("group.{parent}"),
            value: NodeValue::Bool(true),
            contexts: BTreeMap::new(),
            expiry: None,
            source_key: format!("{owner_key}:parent:{index}"),
            source_row_id: source_row_id.to_owned(),
        });
    }
    Ok(nodes)
}

fn parse_group_doc(
    value: &Yaml,
    path: &Path,
    file_name: &str,
    source_row_id: &str,
    _json: bool,
) -> Result<ParsedGroup, ImportFailure> {
    let map = yaml_mapping(value, path, GROUP_KEYS)?;
    let name = required_string(map, "name", path)?;
    let stem = file_stem(file_name);
    if stem != name {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} declares group '{name}' but filename identifies '{stem}'",
                path.display()
            ),
        ));
    }
    let (weight, weight_explicit) = match map_get(map, "weight") {
        None | Some(Yaml::Null) => (0, false),
        Some(Yaml::Number(number)) => {
            let weight = number.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_INVALID_WEIGHT",
                    format!(
                        "{} group '{name}' weight must be an integer",
                        path.display()
                    ),
                )
            })?;
            (weight, true)
        }
        Some(_) => {
            return Err(ImportFailure::new(
                "E_INVALID_WEIGHT",
                format!(
                    "{} group '{name}' weight must be an integer",
                    path.display()
                ),
            ));
        }
    };
    let display_name = optional_string(map, "display-name", path)?;
    let mut nodes = parse_permissions(map, path, source_row_id, &format!("group:{name}"))?;
    nodes.extend(parse_parents(
        map,
        path,
        source_row_id,
        &format!("group:{name}"),
    )?);
    Ok(ParsedGroup {
        name,
        weight,
        weight_explicit,
        display_name,
        nodes,
        source_row_id: source_row_id.to_owned(),
    })
}

fn parse_user_doc(
    value: &Yaml,
    path: &Path,
    file_name: &str,
    source_row_id: &str,
    _json: bool,
) -> Result<ParsedUser, ImportFailure> {
    let map = yaml_mapping(value, path, USER_KEYS)?;
    let stem = file_stem(file_name);
    let declared_uuid = optional_string(map, "uuid", path)?;
    let uuid = match declared_uuid {
        Some(uuid) => {
            validate_uuid(&uuid, source_row_id)?;
            if is_uuid_like(&stem) && !stem.eq_ignore_ascii_case(&uuid) {
                return Err(ImportFailure::new(
                    "E_UUID_MISMATCH",
                    format!(
                        "{} declares uuid '{uuid}' but filename identifies '{stem}'",
                        path.display()
                    ),
                ));
            }
            uuid
        }
        None => {
            validate_uuid(&stem, source_row_id)?;
            stem
        }
    };
    let name = optional_string(map, "name", path)?;
    let username = optional_string(map, "username", path)?;
    let username = match (name, username) {
        (Some(name), Some(username)) if name != username => {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!(
                    "{} declares conflicting name '{name}' and username '{username}'",
                    path.display()
                ),
            ));
        }
        (Some(name), _) => name,
        (None, Some(username)) => username,
        (None, None) => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} is missing required key 'name'", path.display()),
            ));
        }
    };
    if username.is_empty() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} username must not be empty", path.display()),
        ));
    }
    let primary_group = optional_string(map, "primary-group", path)?;
    let mut nodes = parse_permissions(map, path, source_row_id, &format!("user:{uuid}"))?;
    nodes.extend(parse_parents(
        map,
        path,
        source_row_id,
        &format!("user:{uuid}"),
    )?);
    Ok(ParsedUser {
        uuid,
        username,
        primary_group,
        nodes,
        source_row_id: source_row_id.to_owned(),
    })
}

fn parse_track_doc(
    value: &Yaml,
    path: &Path,
    file_name: &str,
    source_row_id: &str,
) -> Result<ParsedTrack, ImportFailure> {
    let map = yaml_mapping(value, path, TRACK_KEYS)?;
    let name = required_string(map, "name", path)?;
    let stem = file_stem(file_name);
    if stem != name {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} declares track '{name}' but filename identifies '{stem}'",
                path.display()
            ),
        ));
    }
    let groups = map_get(map, "groups").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} is missing required key 'groups'", path.display()),
        )
    })?;
    let sequence = groups.as_sequence().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key 'groups' must be a sequence", path.display()),
        )
    })?;
    let mut entries = Vec::with_capacity(sequence.len());
    for (index, item) in sequence.iter().enumerate() {
        let group = item.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} track '{name}' group[{index}] must be a string",
                    path.display()
                ),
            )
        })?;
        entries.push(TrackEntry {
            position: index as i64,
            group: group.to_owned(),
            source_row_id: source_row_id.to_owned(),
        });
    }
    Ok(ParsedTrack {
        name,
        entries,
        source_row_id: source_row_id.to_owned(),
    })
}

fn file_stem(file_name: &str) -> String {
    for ext in [".json", ".yml", ".yaml"] {
        if let Some(stem) = file_name.strip_suffix(ext) {
            return stem.to_owned();
        }
    }
    file_name.to_owned()
}

fn is_uuid_like(text: &str) -> bool {
    validate_uuid(text, "filename").is_ok()
}

fn validate_uuid(uuid: &str, source_row_id: &str) -> Result<(), ImportFailure> {
    let bytes = uuid.as_bytes();
    let valid_len = bytes.len() == 36;
    let valid_dashes = valid_len
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-';
    let valid_hex = valid_len
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit());
    if !(valid_dashes && valid_hex) {
        return Err(ImportFailure::new(
            "E_INVALID_UUID",
            format!("invalid UUID '{uuid}' in '{source_row_id}'"),
        ));
    }
    if uuid == "00000000-0000-0000-0000-000000000000" {
        return Err(ImportFailure::new(
            "E_INVALID_UUID",
            format!("nil UUID is not allowed in '{source_row_id}'"),
        ));
    }
    Ok(())
}

fn sqlite_columns(conn: &Connection, table: &str) -> Result<Vec<String>, ImportFailure> {
    let mut stmt = conn
        .prepare(&format!(
            "PRAGMA table_info(\"{}\")",
            table.replace('"', "\"\"")
        ))
        .map_err(|err| {
            ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("inspect {table}: {err}"))
        })?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|err| {
            ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("inspect {table}: {err}"))
        })?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row.map_err(|err| {
            ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("inspect {table}: {err}"))
        })?);
    }
    Ok(columns)
}

fn sqlite_tables(conn: &Connection) -> Result<BTreeMap<String, Vec<String>>, ImportFailure> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|err| ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("inspect sqlite schema: {err}")))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inspect sqlite schema: {err}"),
            )
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inspect sqlite schema: {err}"),
            )
        })?;
    let mut tables = BTreeMap::new();
    for name in names {
        let columns = sqlite_columns(conn, &name)?;
        tables.insert(name, columns);
    }
    Ok(tables)
}

fn sqlite_path_uri(path: &Path) -> String {
    let mut encoded = String::new();
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                encoded.push(byte as char);
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    format!("file:{encoded}?immutable=1")
}

fn load_sqlite_storage(
    path: &Path,
    root: &Path,
    config: &Option<Yaml>,
) -> Result<(SqlData, String), ImportFailure> {
    let uri = sqlite_path_uri(path);
    let conn = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("open sqlite source {} read-only: {err}", path.display()),
        )
    })?;
    let tables = sqlite_tables(&conn)?;
    let prefix = config_string(config, "table-prefix").unwrap_or_else(|| "luckperms_".to_owned());
    if prefix.is_empty() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            "LuckPerms table-prefix must not be empty",
        ));
    }
    let plan = validate_table_signature(&tables, &prefix, true)?;
    let signature = format!("sqlite:{}", plan.signature);
    let data = read_sqlite_data(&conn, &plan, path, root)?;
    Ok((data, signature))
}

struct SqlPlan {
    prefix: String,
    players: String,
    groups: String,
    user_permissions: String,
    group_permissions: String,
    group_inheritance: String,
    tracks: Option<String>,
    track_groups: Option<String>,
    signature: String,
}

fn validate_table_signature(
    tables: &BTreeMap<String, Vec<String>>,
    prefix: &str,
    sqlite: bool,
) -> Result<SqlPlan, ImportFailure> {
    let name = |suffix: &str| format!("{prefix}{suffix}");
    let players = name("players");
    let groups = name("groups");
    let user_permissions = name("user_permissions");
    let group_permissions = name("group_permissions");
    let group_inheritance = name("group_inheritance");
    let tracks = name("tracks");
    let track_groups = name("track_groups");

    let known: BTreeSet<String> = [
        players.clone(),
        groups.clone(),
        user_permissions.clone(),
        group_permissions.clone(),
        group_inheritance.clone(),
        tracks.clone(),
        track_groups.clone(),
        name("messenger"),
    ]
    .into_iter()
    .collect();
    for table in tables.keys() {
        if !known.contains(table) {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "unknown LuckPerms table '{table}' (supported {} schema family)",
                    if sqlite { "SQLite" } else { "MySQL" }
                ),
            ));
        }
    }
    for required in [
        &players,
        &groups,
        &user_permissions,
        &group_permissions,
        &group_inheritance,
    ] {
        if !tables.contains_key(required) {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("missing required LuckPerms table '{required}'"),
            ));
        }
    }
    check_columns(tables, &players, &["uuid", "username"], &["primary_group"])?;
    check_columns(
        tables,
        &groups,
        &["name"],
        &["weight", "display_name", "display-name", "prefix", "suffix"],
    )?;
    check_columns(
        tables,
        &user_permissions,
        &["uuid", "permission", "value"],
        &["id", "server", "world", "expiry", "contexts"],
    )?;
    check_columns(
        tables,
        &group_permissions,
        &["name", "permission", "value"],
        &["id", "server", "world", "expiry", "contexts"],
    )?;
    check_columns(
        tables,
        &group_inheritance,
        &["group_name", "parent_group"],
        &["id", "server", "world", "expiry", "contexts"],
    )?;
    let mut track_plan = None;
    if let Some(columns) = tables.get(&tracks) {
        let has_entries = columns.iter().any(|c| c == "position" || c == "group_name");
        if has_entries {
            check_columns(tables, &tracks, &["name", "position", "group_name"], &[])?;
            track_plan = Some(tracks.clone());
        } else {
            check_columns(tables, &tracks, &["name"], &[])?;
        }
    }
    let mut track_groups_plan = None;
    if let Some(columns) = tables.get(&track_groups) {
        let id_col = if columns.iter().any(|c| c == "track_name") {
            "track_name"
        } else {
            "name"
        };
        check_columns(
            tables,
            &track_groups,
            &[id_col, "position", "group_name"],
            &[],
        )?;
        track_groups_plan = Some(track_groups.clone());
    }
    if let Some(columns) = tables.get(&name("messenger"))
        && columns.is_empty()
    {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} has no columns", name("messenger")),
        ));
    }
    let mut signature_parts = Vec::new();
    for (table, columns) in tables {
        if table == &name("messenger") {
            signature_parts.push(format!("{table}:<metadata>"));
            continue;
        }
        let mut sorted = columns.clone();
        sorted.sort();
        signature_parts.push(format!("{table}:{}", sorted.join(",")));
    }
    Ok(SqlPlan {
        prefix: prefix.to_owned(),
        players,
        groups,
        user_permissions,
        group_permissions,
        group_inheritance,
        tracks: track_plan,
        track_groups: track_groups_plan,
        signature: signature_parts.join(";"),
    })
}

fn check_columns(
    tables: &BTreeMap<String, Vec<String>>,
    table: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<(), ImportFailure> {
    let columns = tables.get(table).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("missing required LuckPerms table '{table}'"),
        )
    })?;
    for column in columns {
        if !required.contains(&column.as_str()) && !optional.contains(&column.as_str()) {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("unknown column '{column}' in LuckPerms table '{table}'"),
            ));
        }
    }
    for column in required {
        if !columns.iter().any(|existing| existing == column) {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("missing required column '{column}' in LuckPerms table '{table}'"),
            ));
        }
    }
    Ok(())
}

fn sqlite_select_rows(
    conn: &Connection,
    table: &str,
    columns: &[String],
    id_expr: &str,
) -> Result<Vec<BTreeMap<String, rusqlite::types::Value>>, ImportFailure> {
    let column_list = columns
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let order_cols = columns
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT {id_expr}, {column_list} FROM \"{}\" ORDER BY {id_expr}, {order_cols}",
        table.replace('"', "\"\"")
    );
    let mut stmt = conn.prepare(&sql).map_err(|err| {
        ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("query {table}: {err}"))
    })?;
    let column_count = columns.len() + 1;
    let mut rows = Vec::new();
    let mapped = stmt
        .query_map([], |row| {
            let mut map = BTreeMap::new();
            for (index, column) in columns.iter().enumerate() {
                let value: rusqlite::types::Value = row.get(index + 1)?;
                map.insert(column.clone(), value);
            }
            let id: rusqlite::types::Value = row.get(0)?;
            map.insert("__source_id__".to_owned(), id);
            Ok(map)
        })
        .map_err(|err| {
            ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("query {table}: {err}"))
        })?;
    let _ = column_count;
    for row in mapped {
        rows.push(row.map_err(|err| {
            ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("read {table}: {err}"))
        })?);
    }
    Ok(rows)
}

fn sqlite_value_string(value: Option<&rusqlite::types::Value>) -> Option<String> {
    match value {
        Some(rusqlite::types::Value::Text(text)) => Some(text.clone()),
        Some(rusqlite::types::Value::Integer(number)) => Some(number.to_string()),
        _ => None,
    }
}

fn sqlite_value_i64(
    value: Option<&rusqlite::types::Value>,
    field: &str,
    source: &str,
) -> Result<Option<i64>, ImportFailure> {
    match value {
        None | Some(rusqlite::types::Value::Null) => Ok(None),
        Some(rusqlite::types::Value::Integer(number)) => Ok(Some(*number)),
        Some(rusqlite::types::Value::Real(number)) if number.fract() == 0.0 => {
            Ok(Some(*number as i64))
        }
        _ => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{field} in {source} must be an integer"),
        )),
    }
}

fn sqlite_value_bool(
    value: Option<&rusqlite::types::Value>,
    source: &str,
) -> Result<bool, ImportFailure> {
    let Some(value) = value else {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("missing value for permission row in {source}"),
        ));
    };
    match value {
        rusqlite::types::Value::Integer(0) => Ok(false),
        rusqlite::types::Value::Integer(1) => Ok(true),
        rusqlite::types::Value::Integer(other) => Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("permission value {other} in {source} must be 0 or 1"),
        )),
        rusqlite::types::Value::Text(text) => {
            if text.eq_ignore_ascii_case("false") || text.trim() == "0" {
                Ok(false)
            } else if text.eq_ignore_ascii_case("true") || text.trim() == "1" {
                Ok(true)
            } else {
                Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("permission value '{text}' in {source} must be a boolean"),
                ))
            }
        }
        _ => Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("permission value in {source} must be a boolean"),
        )),
    }
}

fn sqlite_value_nullable_string(value: Option<&rusqlite::types::Value>) -> Option<String> {
    match value {
        Some(rusqlite::types::Value::Text(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn read_sqlite_data(
    conn: &Connection,
    plan: &SqlPlan,
    source_path: &Path,
    root: &Path,
) -> Result<SqlData, ImportFailure> {
    let tables = sqlite_tables(conn)?;
    let mut data = SqlData::default();
    let source_label = source_path
        .strip_prefix(root)
        .ok()
        .map(|p| format!("LuckPerms/{}", p.to_string_lossy()))
        .unwrap_or_else(|| source_path.display().to_string());

    let group_columns = tables.get(&plan.groups).cloned().unwrap_or_default();
    for row in sqlite_select_rows(conn, &plan.groups, &group_columns, "rowid")? {
        let source_id =
            sqlite_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{source_label}#{}:{}", plan.groups, source_id);
        let name = sqlite_value_string(row.get("name")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("group row in {} has null/empty name", plan.groups),
            )
        })?;
        if name.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("group row in {} has empty name", plan.groups),
            ));
        }
        let (weight, weight_explicit) =
            match sqlite_value_i64(row.get("weight"), "weight", &source_row_id)? {
                Some(weight) => (weight, true),
                None => (0, false),
            };
        let display_name = sqlite_value_nullable_string(row.get("display_name"))
            .or_else(|| sqlite_value_nullable_string(row.get("display-name")));
        data.groups.push(ParsedGroup {
            name,
            weight,
            weight_explicit,
            display_name,
            nodes: Vec::new(),
            source_row_id,
        });
    }

    let player_columns = tables.get(&plan.players).cloned().unwrap_or_default();
    for row in sqlite_select_rows(conn, &plan.players, &player_columns, "rowid")? {
        let source_id =
            sqlite_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{source_label}#{}:{}", plan.players, source_id);
        let uuid = sqlite_value_string(row.get("uuid")).ok_or_else(|| {
            ImportFailure::new(
                "E_INVALID_UUID",
                format!("player row in {} has null uuid", plan.players),
            )
        })?;
        validate_uuid(&uuid, &source_row_id)?;
        let username = sqlite_value_string(row.get("username")).unwrap_or_default();
        if username.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("player '{uuid}' in {} has empty username", plan.players),
            ));
        }
        let primary_group = sqlite_value_nullable_string(row.get("primary_group"));
        data.users.push(ParsedUser {
            uuid,
            username,
            primary_group,
            nodes: Vec::new(),
            source_row_id,
        });
    }

    for (table, owner_column, owner_type) in [
        (&plan.group_permissions, "name", "group"),
        (&plan.user_permissions, "uuid", "user"),
    ] {
        let columns = tables.get(table).cloned().unwrap_or_default();
        let id_expr = if columns.iter().any(|c| c == "id") {
            "\"id\""
        } else {
            "rowid"
        };
        for row in sqlite_select_rows(conn, table, &columns, id_expr)? {
            let source_id =
                sqlite_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
            let source_row_id = format!("{source_label}#{table}:{source_id}");
            let owner = sqlite_value_string(row.get(owner_column)).ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{table} row {source_id} has null owner '{owner_column}'"),
                )
            })?;
            let permission = sqlite_value_string(row.get("permission")).ok_or_else(|| {
                ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("{table} row {source_id} has null permission"),
                )
            })?;
            if permission.is_empty() {
                return Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("{table} row {source_id} has empty permission"),
                ));
            }
            let value = sqlite_value_bool(row.get("value"), &source_row_id)?;
            let mut contexts = parse_contexts_json(
                sqlite_value_string(row.get("contexts")).as_deref(),
                &source_row_id,
            )?;
            if let Some(server) = sqlite_value_nullable_string(row.get("server")) {
                merge_context(&mut contexts, "server", server, &source_row_id)?;
            }
            if let Some(world) = sqlite_value_nullable_string(row.get("world")) {
                merge_context(&mut contexts, "world", world, &source_row_id)?;
            }
            let expiry = match row.get("expiry") {
                Some(rusqlite::types::Value::Null) | None => None,
                Some(value) => {
                    let raw = sqlite_value_i64(Some(value), "expiry", &source_row_id)?.unwrap_or(0);
                    validate_expiry(raw, &source_row_id)?
                }
            };
            let source_key = format!("{table}:{source_id}");
            let node = LpNode {
                permission,
                value: NodeValue::Bool(value),
                contexts,
                expiry,
                source_key,
                source_row_id,
            };
            let map = if owner_type == "group" {
                &mut data.group_nodes
            } else {
                &mut data.user_nodes
            };
            map.entry(owner).or_default().push(node);
        }
    }

    let inheritance_columns = tables
        .get(&plan.group_inheritance)
        .cloned()
        .unwrap_or_default();
    let inheritance_id = if inheritance_columns.iter().any(|c| c == "id") {
        "\"id\""
    } else {
        "rowid"
    };
    for row in sqlite_select_rows(
        conn,
        &plan.group_inheritance,
        &inheritance_columns,
        inheritance_id,
    )? {
        let source_id =
            sqlite_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{source_label}#{}:{}", plan.group_inheritance, source_id);
        let group_name = sqlite_value_string(row.get("group_name")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inheritance row {source_id} has null group_name"),
            )
        })?;
        let parent_group = sqlite_value_string(row.get("parent_group")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inheritance row {source_id} has null parent_group"),
            )
        })?;
        let mut contexts = parse_contexts_json(
            sqlite_value_string(row.get("contexts")).as_deref(),
            &source_row_id,
        )?;
        if let Some(server) = sqlite_value_nullable_string(row.get("server")) {
            merge_context(&mut contexts, "server", server, &source_row_id)?;
        }
        if let Some(world) = sqlite_value_nullable_string(row.get("world")) {
            merge_context(&mut contexts, "world", world, &source_row_id)?;
        }
        let expiry = match row.get("expiry") {
            Some(rusqlite::types::Value::Null) | None => None,
            Some(value) => {
                let raw = sqlite_value_i64(Some(value), "expiry", &source_row_id)?.unwrap_or(0);
                validate_expiry(raw, &source_row_id)?
            }
        };
        data.inheritance.push(ExplicitInheritance {
            group_name,
            parent_group,
            contexts,
            expiry,
            source_key: format!("{}:{source_id}", plan.group_inheritance),
            source_row_id,
        });
    }

    let mut track_rows: Vec<(String, i64, String, String)> = Vec::new();
    if let Some(track_table) = plan.track_groups.as_ref().or(plan.tracks.as_ref()) {
        let columns = tables.get(track_table).cloned().unwrap_or_default();
        let name_column = if columns.iter().any(|c| c == "track_name") {
            "track_name"
        } else {
            "name"
        };
        let has_position =
            columns.iter().any(|c| c == "position") && columns.iter().any(|c| c == "group_name");
        if has_position {
            for row in sqlite_select_rows(conn, track_table, &columns, "rowid")? {
                let source_id =
                    sqlite_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
                let source_row_id = format!("{source_label}#{track_table}:{source_id}");
                let name = sqlite_value_string(row.get(name_column)).ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{track_table} row {source_id} has null track name"),
                    )
                })?;
                let position = sqlite_value_i64(row.get("position"), "position", &source_row_id)?
                    .ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{track_table} row {source_id} has null position"),
                    )
                })?;
                let group = sqlite_value_string(row.get("group_name")).ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{track_table} row {source_id} has null group_name"),
                    )
                })?;
                track_rows.push((name, position, group, source_row_id));
            }
        }
    }
    let mut tracks: BTreeMap<String, Vec<(i64, String, String)>> = BTreeMap::new();
    for (name, position, group, source_row_id) in track_rows {
        tracks
            .entry(name)
            .or_default()
            .push((position, group, source_row_id));
    }
    for (name, mut entries) in tracks {
        entries.sort_by_key(|(position, _, _)| *position);
        let source_row_id = entries
            .first()
            .map(|(_, _, id)| id.clone())
            .unwrap_or_else(|| format!("{source_label}#tracks:{name}"));
        data.tracks.push(ParsedTrack {
            name,
            entries: entries
                .into_iter()
                .map(|(position, group, source_row_id)| TrackEntry {
                    position,
                    group,
                    source_row_id,
                })
                .collect(),
            source_row_id,
        });
    }
    let _ = &plan.prefix;
    Ok(data)
}

fn load_mysql_storage(
    root: &Path,
    config: &Option<Yaml>,
    db_url_env: Option<&str>,
) -> Result<(SqlData, String), ImportFailure> {
    let settings = mysql_settings(config, db_url_env)?;
    let opts = OptsBuilder::new()
        .ip_or_hostname(Some(settings.host.clone()))
        .tcp_port(settings.port)
        .user(Some(settings.username.clone()))
        .pass(Some(settings.password.clone()))
        .db_name(Some(settings.database.clone()));
    let mut conn = Conn::new(opts).map_err(|err| {
        ImportFailure::new(
            "E_SOURCE_UNREACHABLE",
            format!(
                "connect read-only to MySQL at {}:{} database '{}' as '{}': {}",
                settings.host, settings.port, settings.database, settings.username, err
            ),
        )
    })?;
    conn.query_drop("SET SESSION TRANSACTION READ ONLY")
        .map_err(|err| {
            ImportFailure::new(
                "E_SOURCE_UNREACHABLE",
                format!("set MySQL read-only mode: {err}"),
            )
        })?;
    conn.query_drop("START TRANSACTION READ ONLY")
        .map_err(|err| {
            ImportFailure::new(
                "E_SOURCE_UNREACHABLE",
                format!("start MySQL read-only transaction: {err}"),
            )
        })?;
    let schema_rows: Vec<MyRow> = conn
        .exec(
            "SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() ORDER BY TABLE_NAME, ORDINAL_POSITION",
            (),
        )
        .map_err(|err| ImportFailure::new("E_SCHEMA_UNSUPPORTED", format!("inspect MySQL schema: {err}")))?;
    let mut tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in schema_rows {
        let table: String = row.get(0).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                "MySQL information_schema returned null table",
            )
        })?;
        let column: String = row.get(1).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                "MySQL information_schema returned null column",
            )
        })?;
        if !table.starts_with(&settings.prefix) {
            continue;
        }
        tables.entry(table).or_default().push(column);
    }
    let plan = validate_table_signature(&tables, &settings.prefix, false)?;
    let signature = format!("mysql:{}", plan.signature);
    let data = read_mysql_data(&mut conn, &plan, root, &settings.database)?;
    let _ = conn.query_drop("COMMIT");
    Ok((data, signature))
}

#[derive(Debug)]
struct MysqlSettings {
    host: String,
    port: u16,
    database: String,
    username: String,
    password: String,
    prefix: String,
}

fn mysql_settings(
    config: &Option<Yaml>,
    db_url_env: Option<&str>,
) -> Result<MysqlSettings, ImportFailure> {
    let default = MysqlSettings {
        host: "127.0.0.1".to_owned(),
        port: 3306,
        database: String::new(),
        username: String::new(),
        password: String::new(),
        prefix: "luckperms_".to_owned(),
    };
    if let Some(env_name) = db_url_env {
        let raw = env::var(env_name).map_err(|_| {
            ImportFailure::new(
                "E_CONFIG_INVALID",
                format!("environment variable '{env_name}' for --db-url-env is not set"),
            )
        })?;
        return parse_mysql_url(&raw, default);
    }
    let nested = config
        .as_ref()
        .and_then(Yaml::as_mapping)
        .and_then(|map| map_get(map, "storage-method-settings"))
        .and_then(Yaml::as_mapping)
        .and_then(|map| map_get(map, "mysql"))
        .and_then(Yaml::as_mapping);
    let mut settings = default;
    let lookup = |key: &str| -> Option<&Yaml> {
        config_lookup(config, key).or_else(|| nested.and_then(|map| map_get(map, key)))
    };
    if let Some(address) = lookup("address").and_then(Yaml::as_str) {
        if let Some((host, port)) = address.rsplit_once(':') {
            settings.host = host.to_owned();
            settings.port = port.parse::<u16>().map_err(|_| {
                ImportFailure::new(
                    "E_CONFIG_INVALID",
                    format!("invalid MySQL port in address '{address}'"),
                )
            })?;
        } else {
            settings.host = address.to_owned();
        }
    }
    if let Some(host) = lookup("host").and_then(Yaml::as_str) {
        settings.host = host.to_owned();
    }
    if let Some(port) = lookup("port") {
        let port = port.as_u64().ok_or_else(|| {
            ImportFailure::new("E_CONFIG_INVALID", "MySQL port must be an integer")
        })?;
        settings.port = u16::try_from(port).map_err(|_| {
            ImportFailure::new(
                "E_CONFIG_INVALID",
                format!("MySQL port {port} is out of range"),
            )
        })?;
    }
    if let Some(database) = lookup("database").and_then(Yaml::as_str) {
        settings.database = database.to_owned();
    }
    if let Some(username) = lookup("username").and_then(Yaml::as_str) {
        settings.username = username.to_owned();
    }
    if let Some(password) = lookup("password").and_then(Yaml::as_str) {
        settings.password = password.to_owned();
    }
    if let Some(prefix) = lookup("table-prefix").and_then(Yaml::as_str) {
        settings.prefix = prefix.to_owned();
    }
    if settings.database.is_empty() {
        return Err(ImportFailure::new(
            "E_CONFIG_INVALID",
            "MySQL LuckPerms config is missing database",
        ));
    }
    if settings.prefix.is_empty() {
        return Err(ImportFailure::new(
            "E_CONFIG_INVALID",
            "MySQL LuckPerms table-prefix must not be empty",
        ));
    }
    Ok(settings)
}

fn parse_mysql_url(raw: &str, mut settings: MysqlSettings) -> Result<MysqlSettings, ImportFailure> {
    let rest = raw
        .strip_prefix("mysql://")
        .or_else(|| raw.strip_prefix("mariadb://"))
        .ok_or_else(|| {
            ImportFailure::new(
                "E_CONFIG_INVALID",
                "MySQL URL must start with mysql:// or mariadb://",
            )
        })?;
    let (authority, database) = rest.rsplit_once('/').ok_or_else(|| {
        ImportFailure::new("E_CONFIG_INVALID", "MySQL URL must include /database")
    })?;
    let (credentials, host_port) = authority.rsplit_once('@').ok_or_else(|| {
        ImportFailure::new("E_CONFIG_INVALID", "MySQL URL must include user@host")
    })?;
    let (username, password) = credentials.split_once(':').unwrap_or((credentials, ""));
    settings.username = username.to_owned();
    settings.password = password.to_owned();
    if let Some((host, port)) = host_port.rsplit_once(':') {
        settings.host = host.to_owned();
        settings.port = port
            .parse::<u16>()
            .map_err(|_| ImportFailure::new("E_CONFIG_INVALID", "MySQL URL port is invalid"))?;
    } else {
        settings.host = host_port.to_owned();
    }
    settings.database = database.to_owned();
    if settings.database.is_empty() {
        return Err(ImportFailure::new(
            "E_CONFIG_INVALID",
            "MySQL URL must include a database name",
        ));
    }
    Ok(settings)
}

fn mysql_columns_sql(table: &str) -> String {
    format!(
        "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = '{}' ORDER BY ORDINAL_POSITION",
        table.replace('\'', "''")
    )
}

fn mysql_select(
    conn: &mut Conn,
    table: &str,
    columns: &[String],
    id_column: Option<&str>,
) -> Result<Vec<BTreeMap<String, mysql::Value>>, ImportFailure> {
    let quoted = columns
        .iter()
        .map(|c| format!("`{}`", c.replace('`', "``")))
        .collect::<Vec<_>>()
        .join(", ");
    let id_expr = match id_column {
        Some(column) => format!("`{}`", column.replace('`', "``")),
        None => {
            "ROW_NUMBER() OVER (ORDER BY ".to_owned()
                + &columns
                    .iter()
                    .map(|c| format!("`{}`", c.replace('`', "``")))
                    .collect::<Vec<_>>()
                    .join(", ")
                + ")"
        }
    };
    let order_expr = match id_column {
        Some(column) => format!("`{}`", column.replace('`', "``")),
        None => columns
            .iter()
            .map(|c| format!("`{}`", c.replace('`', "``")))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let sql = format!(
        "SELECT {id_expr} AS __source_id__, {quoted} FROM `{}` ORDER BY {order_expr}",
        table.replace('`', "``")
    );
    let rows: Vec<MyRow> = conn.query(sql).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("query MySQL table {table}: {err}"),
        )
    })?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut map = BTreeMap::new();
        let id_value: Option<mysql::Value> = row.get(0);
        if let Some(id_value) = id_value {
            map.insert("__source_id__".to_owned(), id_value);
        }
        for (index, column) in columns.iter().enumerate() {
            let value: Option<mysql::Value> = row.get(index + 1);
            if let Some(value) = value {
                map.insert(column.clone(), value);
            }
        }
        out.push(map);
    }
    Ok(out)
}

fn mysql_value_string(value: Option<&mysql::Value>) -> Option<String> {
    match value {
        Some(mysql::Value::Bytes(bytes)) => String::from_utf8(bytes.clone()).ok(),
        Some(mysql::Value::Int(number)) => Some(number.to_string()),
        Some(mysql::Value::UInt(number)) => Some(number.to_string()),
        _ => None,
    }
}

fn mysql_value_i64(
    value: Option<&mysql::Value>,
    field: &str,
    source: &str,
) -> Result<Option<i64>, ImportFailure> {
    match value {
        None | Some(mysql::Value::NULL) => Ok(None),
        Some(mysql::Value::Int(number)) => Ok(Some(*number)),
        Some(mysql::Value::UInt(number)) => i64::try_from(*number).map(Some).map_err(|_| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{field} in {source} overflows i64"),
            )
        }),
        Some(mysql::Value::Bytes(bytes)) => {
            let text = String::from_utf8(bytes.clone()).map_err(|_| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{field} in {source} is not UTF-8"),
                )
            })?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed.parse::<i64>().map(Some).map_err(|_| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{field} in {source} must be an integer"),
                )
            })
        }
        _ => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{field} in {source} must be an integer"),
        )),
    }
}

fn mysql_value_bool(value: Option<&mysql::Value>, source: &str) -> Result<bool, ImportFailure> {
    let Some(value) = value else {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("missing value for permission row in {source}"),
        ));
    };
    match value {
        mysql::Value::Int(0) => Ok(false),
        mysql::Value::Int(1) => Ok(true),
        mysql::Value::UInt(0) => Ok(false),
        mysql::Value::UInt(1) => Ok(true),
        mysql::Value::Bytes(bytes) => {
            let text = String::from_utf8(bytes.clone()).map_err(|_| {
                ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("invalid value encoding in {source}"),
                )
            })?;
            match text.trim().to_ascii_lowercase().as_str() {
                "0" | "false" => Ok(false),
                "1" | "true" => Ok(true),
                _ => Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("permission value '{text}' in {source} must be boolean"),
                )),
            }
        }
        _ => Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("permission value in {source} must be boolean"),
        )),
    }
}

fn read_mysql_data(
    conn: &mut Conn,
    plan: &SqlPlan,
    root: &Path,
    database: &str,
) -> Result<SqlData, ImportFailure> {
    let mut data = SqlData::default();
    let label = format!("mysql://{database}");

    let group_columns = mysql_table_columns(conn, &plan.groups)?;
    let group_rows = mysql_select(conn, &plan.groups, &group_columns, Some("name"))?;
    for row in group_rows {
        let source_id =
            mysql_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{label}#{}:{source_id}", plan.groups);
        let name = mysql_value_string(row.get("name")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("group row in {} has null name", plan.groups),
            )
        })?;
        if name.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("group row in {} has empty name", plan.groups),
            ));
        }
        let (weight, weight_explicit) =
            match mysql_value_i64(row.get("weight"), "weight", &source_row_id)? {
                Some(weight) => (weight, true),
                None => (0, false),
            };
        let display_name = mysql_value_string(row.get("display_name"))
            .filter(|s| !s.is_empty())
            .or_else(|| mysql_value_string(row.get("display-name")).filter(|s| !s.is_empty()));
        data.groups.push(ParsedGroup {
            name,
            weight,
            weight_explicit,
            display_name,
            nodes: Vec::new(),
            source_row_id,
        });
    }

    let player_columns = mysql_table_columns(conn, &plan.players)?;
    let player_rows = mysql_select(conn, &plan.players, &player_columns, Some("uuid"))?;
    for row in player_rows {
        let source_id =
            mysql_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{label}#{}:{source_id}", plan.players);
        let uuid = mysql_value_string(row.get("uuid")).ok_or_else(|| {
            ImportFailure::new(
                "E_INVALID_UUID",
                format!("player row in {} has null uuid", plan.players),
            )
        })?;
        validate_uuid(&uuid, &source_row_id)?;
        let username = mysql_value_string(row.get("username")).unwrap_or_default();
        if username.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("player '{uuid}' in {} has empty username", plan.players),
            ));
        }
        let primary_group = mysql_value_string(row.get("primary_group")).filter(|s| !s.is_empty());
        data.users.push(ParsedUser {
            uuid,
            username,
            primary_group,
            nodes: Vec::new(),
            source_row_id,
        });
    }

    for (table, owner_column, owner_type) in [
        (&plan.group_permissions, "name", "group"),
        (&plan.user_permissions, "uuid", "user"),
    ] {
        let columns = mysql_table_columns(conn, table)?;
        let id_column = if columns.iter().any(|c| c == "id") {
            Some("id")
        } else {
            None
        };
        let rows = mysql_select(conn, table, &columns, id_column)?;
        for row in rows {
            let source_id =
                mysql_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
            let source_row_id = format!("{label}#{table}:{source_id}");
            let owner = mysql_value_string(row.get(owner_column)).ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{table} row {source_id} has null owner '{owner_column}'"),
                )
            })?;
            let permission = mysql_value_string(row.get("permission")).ok_or_else(|| {
                ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("{table} row {source_id} has null permission"),
                )
            })?;
            if permission.is_empty() {
                return Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("{table} row {source_id} has empty permission"),
                ));
            }
            let value = mysql_value_bool(row.get("value"), &source_row_id)?;
            let mut contexts = parse_contexts_json(
                mysql_value_string(row.get("contexts")).as_deref(),
                &source_row_id,
            )?;
            if let Some(server) = mysql_value_string(row.get("server")).filter(|s| !s.is_empty()) {
                merge_context(&mut contexts, "server", server, &source_row_id)?;
            }
            if let Some(world) = mysql_value_string(row.get("world")).filter(|s| !s.is_empty()) {
                merge_context(&mut contexts, "world", world, &source_row_id)?;
            }
            let expiry = match row.get("expiry") {
                Some(mysql::Value::NULL) | None => None,
                Some(value) => {
                    let raw = mysql_value_i64(Some(value), "expiry", &source_row_id)?.unwrap_or(0);
                    validate_expiry(raw, &source_row_id)?
                }
            };
            let node = LpNode {
                permission,
                value: NodeValue::Bool(value),
                contexts,
                expiry,
                source_key: format!("{table}:{source_id}"),
                source_row_id,
            };
            let map = if owner_type == "group" {
                &mut data.group_nodes
            } else {
                &mut data.user_nodes
            };
            map.entry(owner).or_default().push(node);
        }
    }

    let inheritance_columns = mysql_table_columns(conn, &plan.group_inheritance)?;
    let inheritance_id = if inheritance_columns.iter().any(|c| c == "id") {
        Some("id")
    } else {
        None
    };
    let inheritance_rows = mysql_select(
        conn,
        &plan.group_inheritance,
        &inheritance_columns,
        inheritance_id,
    )?;
    for row in inheritance_rows {
        let source_id =
            mysql_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
        let source_row_id = format!("{label}#{}:{source_id}", plan.group_inheritance);
        let group_name = mysql_value_string(row.get("group_name")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inheritance row {source_id} has null group_name"),
            )
        })?;
        let parent_group = mysql_value_string(row.get("parent_group")).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("inheritance row {source_id} has null parent_group"),
            )
        })?;
        let mut contexts = parse_contexts_json(
            mysql_value_string(row.get("contexts")).as_deref(),
            &source_row_id,
        )?;
        if let Some(server) = mysql_value_string(row.get("server")).filter(|s| !s.is_empty()) {
            merge_context(&mut contexts, "server", server, &source_row_id)?;
        }
        if let Some(world) = mysql_value_string(row.get("world")).filter(|s| !s.is_empty()) {
            merge_context(&mut contexts, "world", world, &source_row_id)?;
        }
        let expiry = match row.get("expiry") {
            Some(mysql::Value::NULL) | None => None,
            Some(value) => {
                let raw = mysql_value_i64(Some(value), "expiry", &source_row_id)?.unwrap_or(0);
                validate_expiry(raw, &source_row_id)?
            }
        };
        data.inheritance.push(ExplicitInheritance {
            group_name,
            parent_group,
            contexts,
            expiry,
            source_key: format!("{}:{source_id}", plan.group_inheritance),
            source_row_id,
        });
    }

    let track_table = plan.track_groups.as_ref().or(plan.tracks.as_ref());
    if let Some(track_table) = track_table {
        let columns = mysql_table_columns(conn, track_table)?;
        let has_position =
            columns.iter().any(|c| c == "position") && columns.iter().any(|c| c == "group_name");
        if has_position {
            let name_column = if columns.iter().any(|c| c == "track_name") {
                "track_name"
            } else {
                "name"
            };
            let rows = mysql_select(conn, track_table, &columns, None)?;
            let mut tracks: BTreeMap<String, Vec<(i64, String, String)>> = BTreeMap::new();
            for row in rows {
                let source_id =
                    mysql_value_string(row.get("__source_id__")).unwrap_or_else(|| "0".to_owned());
                let source_row_id = format!("{label}#{track_table}:{source_id}");
                let name = mysql_value_string(row.get(name_column)).ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{track_table} row {source_id} has null track name"),
                    )
                })?;
                let position = mysql_value_i64(row.get("position"), "position", &source_row_id)?
                    .ok_or_else(|| {
                        ImportFailure::new(
                            "E_SCHEMA_UNSUPPORTED",
                            format!("{track_table} row {source_id} has null position"),
                        )
                    })?;
                let group = mysql_value_string(row.get("group_name")).ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{track_table} row {source_id} has null group_name"),
                    )
                })?;
                tracks
                    .entry(name)
                    .or_default()
                    .push((position, group, source_row_id));
            }
            for (name, mut entries) in tracks {
                entries.sort_by_key(|(position, _, _)| *position);
                let source_row_id = entries
                    .first()
                    .map(|(_, _, id)| id.clone())
                    .unwrap_or_else(|| format!("{label}#tracks:{name}"));
                data.tracks.push(ParsedTrack {
                    name,
                    entries: entries
                        .into_iter()
                        .map(|(position, group, source_row_id)| TrackEntry {
                            position,
                            group,
                            source_row_id,
                        })
                        .collect(),
                    source_row_id,
                });
            }
        }
    }
    let _ = root;
    Ok(data)
}

fn mysql_table_columns(conn: &mut Conn, table: &str) -> Result<Vec<String>, ImportFailure> {
    let rows: Vec<MyRow> = conn.query(mysql_columns_sql(table)).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("inspect MySQL table {table}: {err}"),
        )
    })?;
    let mut columns = Vec::new();
    for row in rows {
        let column: String = row.get(0).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("MySQL table {table} returned null column"),
            )
        })?;
        columns.push(column);
    }
    Ok(columns)
}

fn compile_from_sql(
    format: &str,
    signature: String,
    mut data: SqlData,
) -> Result<LpIr, ImportFailure> {
    for user in &mut data.users {
        if let Some(nodes) = data.user_nodes.remove(&user.uuid) {
            user.nodes = nodes;
        }
    }
    for group in &mut data.groups {
        if let Some(nodes) = data.group_nodes.remove(&group.name) {
            group.nodes = nodes;
        }
    }
    if let Some(orphan) = data.user_nodes.keys().next() {
        return Err(ImportFailure::new(
            "E_DANGLING_USER",
            format!("permission rows reference unknown user '{orphan}'"),
        ));
    }
    if let Some(orphan) = data.group_nodes.keys().next() {
        return Err(ImportFailure::new(
            "E_DANGLING_GROUP",
            format!("permission rows reference unknown group '{orphan}'"),
        ));
    }
    compile_ir(
        format,
        signature,
        data.groups,
        data.users,
        data.tracks,
        data.inheritance,
    )
}

fn merge_group(
    groups: &mut BTreeMap<String, ParsedGroup>,
    group: ParsedGroup,
) -> Result<(), ImportFailure> {
    if let Some(existing) = groups.get(&group.name) {
        let same = existing.weight == group.weight
            && existing.weight_explicit == group.weight_explicit
            && existing.display_name == group.display_name
            && existing.nodes == group.nodes;
        if !same {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!("duplicate group '{}' with conflicting values", group.name),
            ));
        }
        return Ok(());
    }
    groups.insert(group.name.clone(), group);
    Ok(())
}

fn merge_user(
    users: &mut BTreeMap<String, ParsedUser>,
    user: ParsedUser,
) -> Result<(), ImportFailure> {
    let key = user.uuid.to_ascii_lowercase();
    if let Some(existing_key) = users
        .keys()
        .find(|existing| existing.to_ascii_lowercase() == key)
        .cloned()
    {
        let existing = &users[&existing_key];
        let same = existing.uuid == user.uuid
            && existing.username == user.username
            && existing.primary_group == user.primary_group
            && existing.nodes == user.nodes;
        if !same {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!("duplicate user '{}' with conflicting values", user.uuid),
            ));
        }
        return Ok(());
    }
    users.insert(user.uuid.clone(), user);
    Ok(())
}

fn merge_track(
    tracks: &mut BTreeMap<String, ParsedTrack>,
    track: ParsedTrack,
) -> Result<(), ImportFailure> {
    if let Some(existing) = tracks.get(&track.name) {
        if existing.entries != track.entries {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!("duplicate track '{}' with conflicting values", track.name),
            ));
        }
        return Ok(());
    }
    tracks.insert(track.name.clone(), track);
    Ok(())
}

fn compile_ir(
    format: &str,
    schema_signature: String,
    raw_groups: Vec<ParsedGroup>,
    raw_users: Vec<ParsedUser>,
    raw_tracks: Vec<ParsedTrack>,
    explicit_inheritance: Vec<ExplicitInheritance>,
) -> Result<LpIr, ImportFailure> {
    let mut groups_raw = BTreeMap::new();
    for group in raw_groups {
        merge_group(&mut groups_raw, group)?;
    }
    let mut users_raw = BTreeMap::new();
    for user in raw_users {
        merge_user(&mut users_raw, user)?;
    }
    let mut tracks_raw = BTreeMap::new();
    for track in raw_tracks {
        merge_track(&mut tracks_raw, track)?;
    }

    let mut groups: BTreeMap<String, GroupIr> = groups_raw
        .iter()
        .map(|(name, group)| {
            (
                name.clone(),
                GroupIr {
                    name: name.clone(),
                    weight: group.weight,
                    display_name: group.display_name.clone(),
                    primary_prefix: None,
                    primary_suffix: None,
                    source_row_id: group.source_row_id.clone(),
                },
            )
        })
        .collect();
    let mut users: BTreeMap<String, UserIr> = users_raw
        .values()
        .map(|user| {
            (
                user.uuid.clone(),
                UserIr {
                    uuid: user.uuid.clone(),
                    username: user.username.clone(),
                    primary_group: user.primary_group.clone(),
                    prefix: None,
                    suffix: None,
                    source_row_id: user.source_row_id.clone(),
                },
            )
        })
        .collect();

    let mut nodes: BTreeMap<(String, String, String, String, Option<i64>), NodeIr> =
        BTreeMap::new();
    let mut edges: BTreeMap<(String, String, String, Option<i64>), EdgeIr> = BTreeMap::new();
    let mut meta: BTreeMap<MetaKey, MetaIr> = BTreeMap::new();
    let mut context_keys: BTreeSet<String> = BTreeSet::new();
    let mut weight_explicit_groups: BTreeMap<String, bool> = groups_raw
        .iter()
        .map(|(name, group)| (name.clone(), group.weight_explicit))
        .collect();

    let mut collect_owner_nodes = |owner_type: &str,
                                   owner_id: &str,
                                   owner_nodes: &[LpNode]|
     -> Result<(), ImportFailure> {
        for node in owner_nodes {
            for key in node.contexts.keys() {
                context_keys.insert(key.clone());
            }
            let context_json = contexts_json(&node.contexts);
            if let Some(priority_text) = node.permission.strip_prefix("prefix.") {
                let (priority, embedded) =
                    parse_prefix_suffix(priority_text, node, "prefix", &node.source_key)?;
                push_meta(
                    &mut meta,
                    owner_type,
                    owner_id,
                    "prefix",
                    embedded,
                    Some(priority),
                    &context_json,
                    node.expiry,
                    &node.source_key,
                    &node.source_row_id,
                )?;
                continue;
            }
            if let Some(priority_text) = node.permission.strip_prefix("suffix.") {
                let (priority, embedded) =
                    parse_prefix_suffix(priority_text, node, "suffix", &node.source_key)?;
                push_meta(
                    &mut meta,
                    owner_type,
                    owner_id,
                    "suffix",
                    embedded,
                    Some(priority),
                    &context_json,
                    node.expiry,
                    &node.source_key,
                    &node.source_row_id,
                )?;
                continue;
            }
            if let Some(meta_text) = node.permission.strip_prefix("meta.") {
                let (key, embedded) = parse_meta_node(meta_text, node, &node.source_key)?;
                push_meta(
                    &mut meta,
                    owner_type,
                    owner_id,
                    &key,
                    embedded,
                    None,
                    &context_json,
                    node.expiry,
                    &node.source_key,
                    &node.source_row_id,
                )?;
                continue;
            }
            if owner_type == "group" {
                if let Some(weight_text) = node.permission.strip_prefix("weight.") {
                    let weight = weight_text.parse::<i64>().map_err(|_| {
                        ImportFailure::new(
                            "E_INVALID_WEIGHT",
                            format!(
                                "invalid group weight node '{}' in '{}'",
                                node.permission, node.source_key
                            ),
                        )
                    })?;
                    let value = node.value.as_bool(&node.source_key)?;
                    if !value {
                        return Err(ImportFailure::new(
                            "E_INVALID_WEIGHT",
                            format!("group weight node '{}' cannot be negated", node.source_key),
                        ));
                    }
                    let group = groups.get_mut(owner_id).expect("group exists");
                    let explicit = weight_explicit_groups
                        .get(owner_id)
                        .copied()
                        .unwrap_or(false);
                    if explicit && group.weight != weight {
                        return Err(ImportFailure::new(
                            "E_CONFLICTING_WEIGHT",
                            format!(
                                "group '{owner_id}' declares weight {} and weight node {weight}",
                                group.weight
                            ),
                        ));
                    }
                    group.weight = weight;
                    weight_explicit_groups.insert(owner_id.to_owned(), true);
                    continue;
                }
                if let Some(parent) = node.permission.strip_prefix("group.") {
                    if parent.is_empty() {
                        return Err(ImportFailure::new(
                            "E_INVALID_NODE",
                            format!("empty group inheritance target in '{}'", node.source_key),
                        ));
                    }
                    let allow = node.value.as_bool(&node.source_key)?;
                    push_edge(
                        &mut edges,
                        owner_id,
                        parent,
                        if allow { "allow" } else { "deny" },
                        &context_json,
                        node.expiry,
                        &node.source_key,
                        &node.source_row_id,
                    )?;
                    continue;
                }
            }
            let allow = node.value.as_bool(&node.source_key)?;
            if owner_type == "user"
                && let Some(parent) = node.permission.strip_prefix("group.")
            {
                if parent.is_empty() {
                    return Err(ImportFailure::new(
                        "E_INVALID_NODE",
                        format!("empty group reference in '{}'", node.source_key),
                    ));
                }
                if !groups.contains_key(parent) && !parent.contains('*') {
                    return Err(ImportFailure::new(
                        "E_DANGLING_GROUP",
                        format!(
                            "user '{owner_id}' references unknown group '{parent}' in '{}'",
                            node.source_key
                        ),
                    ));
                }
            }
            let key = (
                owner_type.to_owned(),
                owner_id.to_owned(),
                node.permission.clone(),
                context_json.clone(),
                node.expiry,
            );
            let effect = if allow { "allow" } else { "deny" }.to_owned();
            if let Some(existing) = nodes.get(&key) {
                if existing.effect != effect {
                    return Err(ImportFailure::new(
                        "E_NODE_CONFLICT",
                        format!(
                            "conflicting permission values for '{}' on {owner_type} '{owner_id}'",
                            node.permission
                        ),
                    ));
                }
            } else {
                nodes.insert(
                    key,
                    NodeIr {
                        owner_type: owner_type.to_owned(),
                        owner_id: owner_id.to_owned(),
                        permission: node.permission.clone(),
                        effect,
                        context_json: context_json.clone(),
                        expires_at_ms: node.expiry,
                        source_key: node.source_key.clone(),
                        source_row_id: node.source_row_id.clone(),
                    },
                );
            }
        }
        Ok(())
    };

    for group in groups_raw.values() {
        collect_owner_nodes("group", &group.name, &group.nodes)?;
    }
    for user in users_raw.values() {
        collect_owner_nodes("user", &user.uuid, &user.nodes)?;
    }
    for explicit in explicit_inheritance {
        for key in explicit.contexts.keys() {
            context_keys.insert(key.clone());
        }
        let context_json = contexts_json(&explicit.contexts);
        push_edge(
            &mut edges,
            &explicit.group_name,
            &explicit.parent_group,
            "allow",
            &context_json,
            explicit.expiry,
            &explicit.source_key,
            &explicit.source_row_id,
        )?;
    }

    for group_name in groups.keys() {
        for edge in edges.values().filter(|edge| &edge.group_name == group_name) {
            if !groups.contains_key(&edge.parent_group) {
                return Err(ImportFailure::new(
                    "E_DANGLING_GROUP",
                    format!(
                        "group '{group_name}' inherits unknown group '{}'",
                        edge.parent_group
                    ),
                ));
            }
        }
    }
    for user in users.values() {
        if let Some(primary) = &user.primary_group
            && !groups.contains_key(primary)
        {
            return Err(ImportFailure::new(
                "E_DANGLING_GROUP",
                format!("user '{}' has unknown primary group '{primary}'", user.uuid),
            ));
        }
    }
    detect_cycles(&groups, &edges)?;

    let mut track_ir = BTreeMap::new();
    for (name, track) in tracks_raw {
        let mut positions = BTreeSet::new();
        let mut entries = track.entries.clone();
        entries.sort_by_key(|entry| entry.position);
        for entry in &entries {
            if !positions.insert(entry.position) {
                return Err(ImportFailure::new(
                    "E_TRACK_DUPLICATE_POSITION",
                    format!(
                        "track '{name}' contains duplicate position {} in '{}'",
                        entry.position, entry.source_row_id
                    ),
                ));
            }
            if entry.group.is_empty() {
                return Err(ImportFailure::new(
                    "E_INVALID_NODE",
                    format!("track '{name}' contains an empty group name"),
                ));
            }
            if !groups.contains_key(&entry.group) {
                return Err(ImportFailure::new(
                    "E_DANGLING_GROUP",
                    format!("track '{name}' references unknown group '{}'", entry.group),
                ));
            }
        }
        track_ir.insert(
            name.clone(),
            TrackIr {
                name,
                entries,
                source_row_id: track.source_row_id,
            },
        );
    }

    assign_primary_meta(&mut groups, &mut users, &meta)?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let mut expired_nodes = 0u64;
    for node in nodes.values() {
        if let Some(expiry) = node.expires_at_ms
            && expiry < now_ms
        {
            expired_nodes += 1;
        }
    }
    let mut warnings = Vec::new();
    for key in context_keys {
        if key != "world" {
            warnings.push(
                Diagnostic::new(
                    "W_CONTEXT_UNSUPPORTED",
                    format!(
                        "LuckPerms context key '{key}' is preserved verbatim in context_json; sunrise-perms v1 only evaluates the 'world' context, so permissions scoped by '{key}' may not behave identically"
                    ),
                )
                .with_key(format!("luckperms.context:{key}")),
            );
        }
    }

    let mut node_vec: Vec<NodeIr> = nodes.into_values().collect();
    node_vec.sort_by(|a, b| {
        (
            &a.owner_type,
            &a.owner_id,
            &a.permission,
            &a.context_json,
            a.expires_at_ms,
        )
            .cmp(&(
                &b.owner_type,
                &b.owner_id,
                &b.permission,
                &b.context_json,
                b.expires_at_ms,
            ))
    });
    let mut edge_vec: Vec<EdgeIr> = edges.into_values().collect();
    edge_vec.sort_by(|a, b| {
        (
            &a.group_name,
            &a.parent_group,
            &a.context_json,
            a.expires_at_ms,
        )
            .cmp(&(
                &b.group_name,
                &b.parent_group,
                &b.context_json,
                b.expires_at_ms,
            ))
    });
    let mut meta_vec: Vec<MetaIr> = meta.into_values().collect();
    meta_vec.sort_by(|a, b| {
        (
            &a.owner_type,
            &a.owner_id,
            &a.key,
            a.priority,
            &a.context_json,
            a.expires_at_ms,
        )
            .cmp(&(
                &b.owner_type,
                &b.owner_id,
                &b.key,
                b.priority,
                &b.context_json,
                b.expires_at_ms,
            ))
    });

    Ok(LpIr {
        format: format.to_owned(),
        schema_signature,
        groups,
        users,
        nodes: node_vec,
        edges: edge_vec,
        meta: meta_vec,
        tracks: track_ir,
        warnings,
        expired_nodes,
    })
}

fn parse_prefix_suffix(
    rest: &str,
    node: &LpNode,
    kind: &str,
    source_key: &str,
) -> Result<(i64, String), ImportFailure> {
    let (priority_text, embedded) = match rest.split_once('.') {
        Some((priority, value)) => (priority, Some(value.to_owned())),
        None => (rest, None),
    };
    let priority = priority_text.parse::<i64>().map_err(|_| {
        ImportFailure::new(
            "E_INVALID_NODE",
            format!("invalid {kind} priority '{priority_text}' in '{source_key}'"),
        )
    })?;
    let value = match (embedded, &node.value) {
        (Some(value), _) if !value.is_empty() => value,
        (_, NodeValue::Text(text)) => text.clone(),
        _ => {
            return Err(ImportFailure::new(
                "E_INVALID_NODE",
                format!("{kind} node '{source_key}' has no value"),
            ));
        }
    };
    if node.value.as_bool(source_key).is_err() && !matches!(node.value, NodeValue::Text(_)) {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("{kind} node '{source_key}' has invalid value"),
        ));
    }
    Ok((priority, value))
}

fn parse_meta_node(
    rest: &str,
    node: &LpNode,
    source_key: &str,
) -> Result<(String, String), ImportFailure> {
    let (key, embedded) = match rest.split_once('.') {
        Some((key, value)) => (key, Some(value.to_owned())),
        None => (rest, None),
    };
    if key.is_empty() {
        return Err(ImportFailure::new(
            "E_INVALID_NODE",
            format!("meta node '{source_key}' has no key"),
        ));
    }
    let value = match (embedded, &node.value) {
        (Some(value), _) if !value.is_empty() => value,
        (_, NodeValue::Text(text)) => text.clone(),
        _ => {
            return Err(ImportFailure::new(
                "E_INVALID_NODE",
                format!("meta node '{source_key}' has no value"),
            ));
        }
    };
    Ok((format!("meta.{key}"), value))
}

#[allow(clippy::too_many_arguments)]
fn push_meta(
    meta: &mut BTreeMap<MetaKey, MetaIr>,
    owner_type: &str,
    owner_id: &str,
    key: &str,
    value: String,
    priority: Option<i64>,
    context_json: &str,
    expires_at_ms: Option<i64>,
    source_key: &str,
    source_row_id: &str,
) -> Result<(), ImportFailure> {
    let map_key = (
        owner_type.to_owned(),
        owner_id.to_owned(),
        key.to_owned(),
        priority,
        context_json.to_owned(),
        expires_at_ms,
    );
    if let Some(existing) = meta.get(&map_key) {
        if existing.value != value {
            let code = if key == "prefix" || key == "suffix" {
                "E_PREFIX_AMBIGUOUS"
            } else {
                "E_META_CONFLICT"
            };
            return Err(ImportFailure::new(
                code,
                format!(
                    "conflicting {} metadata values on {owner_type} '{owner_id}' (priority {priority:?}): '{}' vs '{value}'",
                    key, existing.value
                ),
            ));
        }
        return Ok(());
    }
    meta.insert(
        map_key,
        MetaIr {
            owner_type: owner_type.to_owned(),
            owner_id: owner_id.to_owned(),
            key: key.to_owned(),
            value,
            priority,
            context_json: context_json.to_owned(),
            expires_at_ms,
            source_key: source_key.to_owned(),
            source_row_id: source_row_id.to_owned(),
        },
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_edge(
    edges: &mut BTreeMap<(String, String, String, Option<i64>), EdgeIr>,
    group_name: &str,
    parent_group: &str,
    effect: &str,
    context_json: &str,
    expires_at_ms: Option<i64>,
    source_key: &str,
    source_row_id: &str,
) -> Result<(), ImportFailure> {
    let key = (
        group_name.to_owned(),
        parent_group.to_owned(),
        context_json.to_owned(),
        expires_at_ms,
    );
    if let Some(existing) = edges.get(&key) {
        if existing.effect != effect {
            return Err(ImportFailure::new(
                "E_CONFLICTING_INHERITANCE",
                format!(
                    "conflicting inheritance for group '{group_name}' -> '{parent_group}' ({effect} vs {})",
                    existing.effect
                ),
            ));
        }
        return Ok(());
    }
    edges.insert(
        key,
        EdgeIr {
            group_name: group_name.to_owned(),
            parent_group: parent_group.to_owned(),
            effect: effect.to_owned(),
            context_json: context_json.to_owned(),
            expires_at_ms,
            source_key: source_key.to_owned(),
            source_row_id: source_row_id.to_owned(),
        },
    );
    Ok(())
}

fn detect_cycles(
    groups: &BTreeMap<String, GroupIr>,
    edges: &BTreeMap<(String, String, String, Option<i64>), EdgeIr>,
) -> Result<(), ImportFailure> {
    let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges.values() {
        adjacency
            .entry(edge.group_name.as_str())
            .or_default()
            .push(edge.parent_group.as_str());
    }
    for list in adjacency.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    fn visit<'a>(
        node: &'a str,
        adjacency: &'a BTreeMap<&'a str, Vec<&'a str>>,
        state: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<&'a str>,
    ) -> Result<(), ImportFailure> {
        state.insert(node, 1);
        stack.push(node);
        if let Some(parents) = adjacency.get(node) {
            for parent in parents {
                match state.get(parent).copied().unwrap_or(0) {
                    1 => {
                        let start = stack.iter().position(|item| item == parent).unwrap_or(0);
                        let mut cycle = stack[start..].to_vec();
                        cycle.push(parent);
                        return Err(ImportFailure::new(
                            "E_INHERITANCE_CYCLE",
                            format!("group inheritance cycle detected: {}", cycle.join(" -> ")),
                        ));
                    }
                    0 => visit(parent, adjacency, state, stack)?,
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(node, 2);
        Ok(())
    }
    for group in groups.keys() {
        if state.get(group.as_str()).copied().unwrap_or(0) == 0 {
            let mut stack = Vec::new();
            visit(group, &adjacency, &mut state, &mut stack)?;
        }
    }
    Ok(())
}

fn assign_primary_meta(
    groups: &mut BTreeMap<String, GroupIr>,
    users: &mut BTreeMap<String, UserIr>,
    meta: &BTreeMap<MetaKey, MetaIr>,
) -> Result<(), ImportFailure> {
    let mut entries: BTreeMap<(String, String, String), Vec<&MetaIr>> = BTreeMap::new();
    for entry in meta.values() {
        if entry.key == "prefix" || entry.key == "suffix" {
            entries
                .entry((
                    entry.owner_type.clone(),
                    entry.owner_id.clone(),
                    entry.key.clone(),
                ))
                .or_default()
                .push(entry);
        }
    }
    for ((owner_type, owner_id, key), mut list) in entries {
        list.sort_by_key(|entry| (entry.priority, entry.expires_at_ms));
        let Some(first) = list.first() else {
            continue;
        };
        let min_priority = first.priority;
        let at_min: Vec<_> = list
            .iter()
            .filter(|entry| entry.priority == min_priority)
            .collect();
        let selected = if at_min.len() == 1 {
            first
        } else {
            return Err(ImportFailure::new(
                "E_PREFIX_AMBIGUOUS",
                format!(
                    "{key} for {owner_type} '{owner_id}' has {} entries at priority {min_priority:?}; cannot choose a primary {key}",
                    at_min.len()
                ),
            ));
        };
        match (owner_type.as_str(), key.as_str()) {
            ("group", "prefix") => {
                groups
                    .get_mut(&owner_id)
                    .expect("group exists")
                    .primary_prefix = Some(selected.value.clone());
            }
            ("group", "suffix") => {
                groups
                    .get_mut(&owner_id)
                    .expect("group exists")
                    .primary_suffix = Some(selected.value.clone());
            }
            ("user", "prefix") => {
                users.get_mut(&owner_id).expect("user exists").prefix =
                    Some(selected.value.clone());
            }
            ("user", "suffix") => {
                users.get_mut(&owner_id).expect("user exists").suffix =
                    Some(selected.value.clone());
            }
            _ => {}
        }
    }
    Ok(())
}

fn write_target_sqlite(ir: &LpIr, ctx: &ImporterContext<'_>) -> Result<(), ImportFailure> {
    let target = ctx.stage_root.join(TARGET_PATH);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            ImportFailure::new("E_IO", format!("create {}: {err}", parent.display()))
        })?;
    }
    if target.exists() {
        fs::remove_file(&target).map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("remove existing {}: {err}", target.display()),
            )
        })?;
    }
    let mut conn = Connection::open(&target)
        .map_err(|err| ImportFailure::new("E_IO", format!("create {}: {err}", target.display())))?;
    conn.execute_batch(
        "PRAGMA page_size = 4096;
         PRAGMA journal_mode = DELETE;
         PRAGMA synchronous = FULL;
         CREATE TABLE meta (
           key TEXT NOT NULL,
           value TEXT NOT NULL,
           owner_type TEXT NOT NULL,
           owner_id TEXT NOT NULL,
           priority INTEGER,
           context_json TEXT NOT NULL,
           expires_at_ms INTEGER,
           source_key TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (key, owner_type, owner_id, value, context_json, source_key)
         );
         CREATE TABLE groups (
           name TEXT PRIMARY KEY,
           weight INTEGER NOT NULL,
           display_name TEXT,
           primary_prefix TEXT,
           primary_suffix TEXT,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE users (
           uuid TEXT PRIMARY KEY,
           username TEXT NOT NULL,
           primary_group TEXT,
           prefix TEXT,
           suffix TEXT,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE nodes (
           owner_type TEXT NOT NULL CHECK (owner_type IN ('user', 'group')),
           owner_id TEXT NOT NULL,
           permission TEXT NOT NULL,
           effect TEXT NOT NULL CHECK (effect IN ('allow', 'deny')),
           context_json TEXT NOT NULL,
           expires_at_ms INTEGER,
           source_key TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (owner_type, owner_id, permission, context_json, source_key)
         );
         CREATE TABLE inheritance (
           group_name TEXT NOT NULL,
           parent_group TEXT NOT NULL,
           effect TEXT NOT NULL CHECK (effect IN ('allow', 'deny')),
           context_json TEXT NOT NULL,
           expires_at_ms INTEGER,
           source_key TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (group_name, parent_group, context_json, source_key)
         );
         CREATE TABLE tracks (
           name TEXT NOT NULL,
           position INTEGER NOT NULL,
           group_name TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (name, position)
         );",
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("initialize target schema: {err}")))?;

    let run_id = ctx.run_id;
    let tx = conn
        .transaction()
        .map_err(|err| ImportFailure::new("E_IO", format!("begin target transaction: {err}")))?;
    tx.execute(
        "INSERT INTO meta (key, value, owner_type, owner_id, priority, context_json, expires_at_ms, source_key, source_system, source_row_id, import_run_id)
         VALUES ('schema_version', ?1, 'system', '', NULL, '{}', NULL, 'schema:version', ?2, '', ?3)",
        rusqlite::params![TARGET_SCHEMA_VERSION, SOURCE_SYSTEM, run_id],
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("write schema version: {err}")))?;

    for group in ir.groups.values() {
        tx.execute(
            "INSERT INTO groups (name, weight, display_name, primary_prefix, primary_suffix, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                group.name,
                group.weight,
                group.display_name,
                group.primary_prefix,
                group.primary_suffix,
                SOURCE_SYSTEM,
                group.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write group '{}': {err}", group.name)))?;
    }
    for user in ir.users.values() {
        tx.execute(
            "INSERT INTO users (uuid, username, primary_group, prefix, suffix, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                user.uuid,
                user.username,
                user.primary_group,
                user.prefix,
                user.suffix,
                SOURCE_SYSTEM,
                user.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write user '{}': {err}", user.uuid)))?;
    }
    for node in &ir.nodes {
        tx.execute(
            "INSERT INTO nodes (owner_type, owner_id, permission, effect, context_json, expires_at_ms, source_key, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                node.owner_type,
                node.owner_id,
                node.permission,
                node.effect,
                node.context_json,
                node.expires_at_ms,
                node.source_key,
                SOURCE_SYSTEM,
                node.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write node '{}': {err}", node.permission)))?;
    }
    for edge in &ir.edges {
        tx.execute(
            "INSERT INTO inheritance (group_name, parent_group, effect, context_json, expires_at_ms, source_key, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                edge.group_name,
                edge.parent_group,
                edge.effect,
                edge.context_json,
                edge.expires_at_ms,
                edge.source_key,
                SOURCE_SYSTEM,
                edge.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write inheritance edge: {err}")))?;
    }
    for entry in &ir.meta {
        tx.execute(
            "INSERT INTO meta (key, value, owner_type, owner_id, priority, context_json, expires_at_ms, source_key, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            rusqlite::params![
                entry.key,
                entry.value,
                entry.owner_type,
                entry.owner_id,
                entry.priority,
                entry.context_json,
                entry.expires_at_ms,
                entry.source_key,
                SOURCE_SYSTEM,
                entry.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write metadata '{}': {err}", entry.key)))?;
    }
    for track in ir.tracks.values() {
        for entry in &track.entries {
            tx.execute(
                "INSERT INTO tracks (name, position, group_name, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    track.name,
                    entry.position,
                    entry.group,
                    SOURCE_SYSTEM,
                    entry.source_row_id,
                    run_id
                ],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write track '{}': {err}", track.name)))?;
        }
    }
    tx.commit()
        .map_err(|err| ImportFailure::new("E_IO", format!("commit target sqlite: {err}")))?;
    conn.execute_batch("PRAGMA synchronous = FULL;")
        .map_err(|err| ImportFailure::new("E_IO", format!("finalize target pragma: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_string_nodes_and_negation() {
        let node = parse_node_string("essentials.home: false", "row", "key").unwrap();
        assert_eq!(node.permission, "essentials.home");
        assert_eq!(node.value, NodeValue::Bool(false));
        let node = parse_node_string("essentials.home", "row", "key").unwrap();
        assert_eq!(node.value, NodeValue::Bool(true));
    }

    #[test]
    fn validates_uuid_shape_and_rejects_nil() {
        assert!(validate_uuid("00000000-0000-0000-0000-000000000001", "row").is_ok());
        assert!(validate_uuid("00000000-0000-0000-0000-000000000000", "row").is_err());
        assert!(validate_uuid("not-a-uuid", "row").is_err());
    }

    #[test]
    fn expires_zero_becomes_none_and_out_of_bounds_fails() {
        assert_eq!(validate_expiry(0, "row").unwrap(), None);
        assert_eq!(
            validate_expiry(1_700_000_000_000, "row").unwrap(),
            Some(1_700_000_000_000)
        );
        let err = validate_expiry(1, "row").unwrap_err();
        assert_eq!(err.code, "E_TIMESTAMP_INVALID");
    }

    #[test]
    fn rejects_unknown_top_level_group_key() {
        let doc: Yaml = serde_yaml::from_str("name: admin\nextra: true\n").unwrap();
        let err = parse_group_doc(
            &doc,
            Path::new("groups/admin.yml"),
            "admin.yml",
            "yaml-storage/groups/admin.yml",
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, "E_UNKNOWN_KEY");
    }

    #[test]
    fn detects_inheritance_cycles() {
        let groups = vec![
            ParsedGroup {
                name: "a".to_owned(),
                weight: 0,
                weight_explicit: false,
                display_name: None,
                nodes: vec![parse_node_string("group.b", "row", "a:0").unwrap()],
                source_row_id: "a".to_owned(),
            },
            ParsedGroup {
                name: "b".to_owned(),
                weight: 0,
                weight_explicit: false,
                display_name: None,
                nodes: vec![parse_node_string("group.a", "row", "b:0").unwrap()],
                source_row_id: "b".to_owned(),
            },
        ];
        let err = compile_ir(
            "yaml",
            "test".to_owned(),
            groups,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
        .unwrap_err();
        assert_eq!(err.code, "E_INHERITANCE_CYCLE");
    }

    #[test]
    fn mysql_url_parser_does_not_leak_password_in_errors() {
        let settings = parse_mysql_url(
            "mysql://lp:secret@db.example:3307/luckperms",
            MysqlSettings {
                host: String::new(),
                port: 3306,
                database: String::new(),
                username: String::new(),
                password: String::new(),
                prefix: "luckperms_".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(settings.host, "db.example");
        assert_eq!(settings.port, 3307);
        assert_eq!(settings.database, "luckperms");
        assert_eq!(settings.username, "lp");
        assert_eq!(settings.password, "secret");
        let err = parse_mysql_url(
            "postgres://lp:secret@db/luckperms",
            MysqlSettings {
                host: String::new(),
                port: 3306,
                database: String::new(),
                username: String::new(),
                password: String::new(),
                prefix: "luckperms_".to_owned(),
            },
        )
        .unwrap_err();
        assert!(!err.message.contains("secret"));
    }
}
