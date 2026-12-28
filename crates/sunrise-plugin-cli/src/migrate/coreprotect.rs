use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params};
use serde_yaml::Value as Yaml;

use super::importer::{
    CertifiedImporter, ImportFailure, ImporterAnalysis, ImporterContext, ImporterStageReport,
    PlannedFile,
};
use super::ledger::{FileDigest, sha256_file, sha256_hex};
use super::scan::Diagnostic;

pub const IMPORTER_ID: &str = "coreprotect";
pub const TARGET_PATH: &str = "plugins/sunrise-coreprotect/coreprotect.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "coreprotect";
const BATCH_SIZE: i64 = 512;
type WorldMaps = (BTreeMap<i64, String>, BTreeMap<i64, String>);
const MAX_COORDINATE: i64 = 30_000_000;
const CERTIFIED_VERSIONS: &[i64] = &[21, 22, 23];

const REQUIRED_TABLES: &[(&str, &[&str])] = &[
    ("co_user", &["id", "uuid", "user"]),
    ("co_world", &["id", "world"]),
    ("co_material_map", &["id", "material"]),
    (
        "co_block",
        &[
            "row",
            "time",
            "user",
            "wid",
            "x",
            "y",
            "z",
            "type",
            "data",
            "meta",
            "blockdata",
            "action",
            "rolled_back",
        ],
    ),
    (
        "co_container",
        &[
            "row",
            "time",
            "user",
            "wid",
            "x",
            "y",
            "z",
            "type",
            "data",
            "amount",
            "metadata",
            "action",
            "rolled_back",
        ],
    ),
    (
        "co_chat",
        &["row", "time", "user", "wid", "x", "y", "z", "message"],
    ),
    (
        "co_command",
        &["row", "time", "user", "wid", "x", "y", "z", "message"],
    ),
    (
        "co_session",
        &[
            "row",
            "time",
            "user",
            "wid",
            "x",
            "y",
            "z",
            "action",
            "rolled_back",
        ],
    ),
];

const KNOWN_SKIPPED_TABLES: &[(&str, &str)] = &[
    ("co_art_map", "art map metadata"),
    ("co_blockdata_map", "blockdata map metadata"),
    ("co_entity_map", "entity map metadata"),
    ("co_skull", "legacy skull metadata"),
];

#[derive(Debug, Clone)]
struct Actor {
    actor: String,
    actor_kind: &'static str,
    uuid: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct SourceMeta {
    version: i64,
    signature: String,
    users: BTreeMap<i64, Actor>,
    worlds: BTreeMap<i64, String>,
    materials: BTreeMap<i64, String>,
    world_source_names: BTreeMap<i64, String>,
    warnings: Vec<Diagnostic>,
}

impl SourceMeta {
    fn actor(&self, user_id: i64) -> Actor {
        self.users.get(&user_id).cloned().unwrap_or(Actor {
            actor: format!("unknown:user:{user_id}"),
            actor_kind: "unknown",
            uuid: None,
            name: None,
        })
    }
}

#[derive(Debug, Default, Clone)]
struct Counts {
    users: u64,
    worlds: u64,
    materials: u64,
    blocks: u64,
    containers: u64,
    chat: u64,
    command: u64,
    sessions: u64,
    rolled_back: u64,
}

impl Counts {
    fn into_map(self) -> BTreeMap<String, u64> {
        BTreeMap::from([
            ("users".to_owned(), self.users),
            ("worlds".to_owned(), self.worlds),
            ("materials".to_owned(), self.materials),
            ("blocks".to_owned(), self.blocks),
            ("containers".to_owned(), self.containers),
            ("chat".to_owned(), self.chat),
            ("command".to_owned(), self.command),
            ("sessions".to_owned(), self.sessions),
            ("rolled_back".to_owned(), self.rolled_back),
        ])
    }
}

struct BlockRow {
    row_id: i64,
    created_at_ms: i64,
    actor: Actor,
    world: String,
    x: i64,
    y: i64,
    z: i64,
    action: &'static str,
    rolled_back: i64,
    block_state: String,
    raw_state: Vec<u8>,
    raw_state_sha256: String,
    block_entity_nbt: Option<Vec<u8>>,
}

struct ContainerRow {
    row_id: i64,
    created_at_ms: i64,
    actor: Actor,
    world: String,
    x: i64,
    y: i64,
    z: i64,
    action: &'static str,
    material: String,
    amount: i64,
    item_nbt: Option<Vec<u8>>,
    item_nbt_sha256: Option<String>,
    rolled_back: i64,
}

struct MessageRow {
    source_table: &'static str,
    kind: &'static str,
    row_id: i64,
    created_at_ms: i64,
    actor: Actor,
    world: String,
    x: i64,
    y: i64,
    z: i64,
    message: String,
}

struct SessionRow {
    row_id: i64,
    created_at_ms: i64,
    actor: Actor,
    world: String,
    x: i64,
    y: i64,
    z: i64,
    action: &'static str,
    rolled_back: i64,
}

pub struct CoreProtectImporter;

impl CertifiedImporter for CoreProtectImporter {
    fn id(&self) -> &str {
        IMPORTER_ID
    }

    fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure> {
        let source = open_source(ctx)?;
        let meta = inspect_source(&source, ctx)?;
        let cutoff = cutoff_seconds(ctx)?;
        let counts = scan_counts(&source, &meta, cutoff)?;
        let estimated = 16384
            + 256
                * (counts.users
                    + counts.worlds
                    + counts.materials
                    + counts.blocks
                    + counts.containers
                    + counts.chat
                    + counts.command
                    + counts.sessions);
        Ok(ImporterAnalysis {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(meta.signature.clone()),
            status: "planned".to_owned(),
            counts: counts.into_map(),
            blockers: Vec::new(),
            warnings: meta.warnings.clone(),
            target_files: vec![PlannedFile {
                path: TARGET_PATH.to_owned(),
                estimated_bytes: estimated,
                schema_version: Some(TARGET_SCHEMA_VERSION.to_owned()),
            }],
            unsupported_flags: Vec::new(),
        })
    }

    fn stage(&self, ctx: &ImporterContext<'_>) -> Result<ImporterStageReport, ImportFailure> {
        let source = open_source(ctx)?;
        let meta = inspect_source(&source, ctx)?;
        let cutoff = cutoff_seconds(ctx)?;
        let target = ctx.stage_root.join(TARGET_PATH);
        let result = write_target(&source, &meta, cutoff, ctx, &target);
        if let Err(failure) = result {
            let _ = fs::remove_file(&target);
            return Err(failure);
        }
        let counts = scan_counts(&source, &meta, cutoff)?;
        verify_parity(&target, &counts)?;
        let (hash, size) = sha256_file(&target)
            .map_err(|err| ImportFailure::new("E_IO", format!("hash target sqlite: {err}")))?;
        Ok(ImporterStageReport {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(meta.signature.clone()),
            status: "imported".to_owned(),
            counts: counts.into_map(),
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

fn locate_data_dir(source_root: &Path) -> PathBuf {
    source_root.join("plugins").join("CoreProtect")
}

fn open_source(ctx: &ImporterContext<'_>) -> Result<Connection, ImportFailure> {
    let base = locate_data_dir(ctx.source_root);
    let db_path = base.join("database.db");
    let config_path = base.join("config.yml");
    if config_uses_mysql(&config_path)? {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} selects MySQL/MariaDB storage; this certified CoreProtect importer accepts SQLite database.db only (export CoreProtect MySQL to a SQLite database.db first)",
                config_path.display()
            ),
        ));
    }
    if !db_path.is_file() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "no CoreProtect SQLite database found at {}",
                db_path.display()
            ),
        ));
    }
    let bytes = fs::read(&db_path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", db_path.display())))?;
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} does not have a valid SQLite header", db_path.display()),
        ));
    }
    Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| {
        ImportFailure::new(
            "E_IO",
            format!("open {} read-only: {err}", db_path.display()),
        )
    })
}

fn config_uses_mysql(config_path: &Path) -> Result<bool, ImportFailure> {
    if !config_path.is_file() {
        return Ok(false);
    }
    let raw = fs::read_to_string(config_path).map_err(|err| {
        ImportFailure::new("E_IO", format!("read {}: {err}", config_path.display()))
    })?;
    let doc: Yaml = serde_yaml::from_str(&raw).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("malformed {}: {err}", config_path.display()),
        )
    })?;
    let Some(map) = doc.as_mapping() else {
        return Ok(false);
    };
    for key in ["use-mysql", "use_mysql"] {
        if let Some(value) = map.get(Yaml::String(key.to_owned())) {
            return match value {
                Yaml::Bool(flag) => Ok(*flag),
                Yaml::String(text) => Ok(matches!(
                    text.trim().to_ascii_lowercase().as_str(),
                    "true" | "yes" | "on" | "1"
                )),
                Yaml::Number(number) => Ok(number.as_i64().unwrap_or(0) != 0),
                _ => Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} has non-boolean '{key}' value", config_path.display()),
                )),
            };
        }
    }
    Ok(false)
}

fn inspect_source(
    source: &Connection,
    ctx: &ImporterContext<'_>,
) -> Result<SourceMeta, ImportFailure> {
    let table_columns = inspect_schema(source)?;
    if !table_columns.contains_key("co_version") {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            "missing CoreProtect co_version table",
        ));
    }
    if table_columns["co_version"] != BTreeSet::from(["version".to_owned()]) {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "co_version column set {:?} does not match certified signature",
                table_columns["co_version"]
            ),
        ));
    }
    let version: i64 = source
        .query_row("SELECT version FROM co_version", [], |row| row.get(0))
        .map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("cannot read CoreProtect co_version: {err}"),
            )
        })?;
    if !CERTIFIED_VERSIONS.contains(&version) {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "CoreProtect schema version {version} is not certified (supported: {})",
                CERTIFIED_VERSIONS
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    for (table, expected) in REQUIRED_TABLES {
        let Some(columns) = table_columns.get(*table) else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("missing required CoreProtect table '{table}'"),
            ));
        };
        let expected: BTreeSet<String> = expected.iter().map(|c| (*c).to_owned()).collect();
        if columns != &expected {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "table '{table}' column set {:?} does not match certified signature {:?}",
                    columns, expected
                ),
            ));
        }
    }

    let mut warnings = Vec::new();
    let mut known_tables: BTreeSet<&str> = REQUIRED_TABLES.iter().map(|(t, _)| *t).collect();
    known_tables.insert("co_version");
    let mut all_tables: Vec<String> = table_columns.keys().cloned().collect();
    all_tables.sort();
    for table in all_tables {
        if !table.starts_with("co_") || known_tables.contains(table.as_str()) {
            continue;
        }
        let rows = table_row_count(source, &table)?;
        if let Some((_, role)) = KNOWN_SKIPPED_TABLES
            .iter()
            .find(|(name, _)| *name == table.as_str())
        {
            warnings.push(Diagnostic::new(
                "W_COREPROTECT_CERTIFIED_SKIPPED",
                format!("CoreProtect table '{table}' ({role}, {rows} row(s)) is certified-skipped"),
            ));
            continue;
        }
        if rows > 0 {
            return Err(ImportFailure::new(
                "E_UNKNOWN_TABLE",
                format!(
                    "CoreProtect table '{table}' is outside the certified schema and contains {rows} row(s)"
                ),
            ));
        }
    }

    let identities = load_identity_graph(ctx.source_root)?;
    let users = read_users(source, &identities)?;
    let (worlds, world_source_names) = read_worlds(source, ctx)?;
    let materials = read_materials(source)?;
    let signature = format!("coreprotect:{version}:sqlite");
    Ok(SourceMeta {
        version,
        signature,
        users,
        worlds,
        materials,
        world_source_names,
        warnings,
    })
}

fn inspect_schema(
    source: &Connection,
) -> Result<BTreeMap<String, BTreeSet<String>>, ImportFailure> {
    let mut stmt = source
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read sqlite_master: {err}"))
        })?;
    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read sqlite_master: {err}"))
        })?;
    let mut out = BTreeMap::new();
    for name in names {
        let mut info = source
            .prepare(&format!(
                "PRAGMA table_info(\"{}\")",
                name.replace('"', "\"\"")
            ))
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("inspect table '{name}': {err}"))
            })?;
        let columns: BTreeSet<String> = info
            .query_map([], |row| row.get::<_, String>(1))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("inspect table '{name}': {err}"))
            })?
            .into_iter()
            .collect();
        out.insert(name, columns);
    }
    Ok(out)
}

fn table_row_count(source: &Connection, table: &str) -> Result<u64, ImportFailure> {
    source
        .query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|count| count.max(0) as u64)
        .map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("count table '{table}': {err}"))
        })
}

fn load_identity_graph(
    source_root: &Path,
) -> Result<BTreeMap<String, BTreeSet<String>>, ImportFailure> {
    let mut by_name: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let path = source_root.join("usercache.json");
    if !path.is_file() {
        return Ok(by_name);
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("malformed {}: {err}", path.display()),
        )
    })?;
    let Some(entries) = value.as_array() else {
        return Ok(by_name);
    };
    for entry in entries {
        let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(uuid) = entry.get("uuid").and_then(|v| v.as_str()) else {
            continue;
        };
        let uuid = uuid.trim().to_ascii_lowercase();
        if !is_valid_uuid(&uuid) {
            continue;
        }
        by_name
            .entry(name.to_ascii_lowercase())
            .or_default()
            .insert(uuid);
    }
    Ok(by_name)
}

fn read_users(
    source: &Connection,
    identities: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeMap<i64, Actor>, ImportFailure> {
    let mut stmt = source
        .prepare("SELECT id, uuid, user FROM co_user ORDER BY id")
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_user: {err}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_user: {err}")))?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_user: {err}")))?
    {
        let id: i64 = row
            .get(0)
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("co_user id: {err}")))?;
        let uuid = read_optional_string(row, 1, "co_user.uuid")?;
        let name = read_optional_string(row, 2, "co_user.user")?;
        let actor = resolve_actor(id, uuid.as_deref(), name.as_deref(), identities)?;
        if out.insert(id, actor).is_some() {
            return Err(ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("duplicate co_user id {id}"),
            ));
        }
    }
    Ok(out)
}

fn resolve_actor(
    id: i64,
    uuid: Option<&str>,
    name: Option<&str>,
    identities: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Actor, ImportFailure> {
    let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    if let Some(actor_name) = name.as_deref()
        && actor_name.starts_with('#')
    {
        return Ok(Actor {
            actor: actor_name.to_owned(),
            actor_kind: "system",
            uuid: None,
            name: Some(actor_name.to_owned()),
        });
    }
    if let Some(raw_uuid) = uuid.map(str::trim).filter(|u| !u.is_empty()) {
        let normalized = raw_uuid.to_ascii_lowercase();
        if is_valid_uuid(&normalized) {
            return Ok(Actor {
                actor: normalized.clone(),
                actor_kind: "player",
                uuid: Some(normalized),
                name,
            });
        }
    }
    if let Some(actor_name) = name.as_deref()
        && let Some(uuids) = identities.get(&actor_name.to_ascii_lowercase())
        && uuids.len() == 1
    {
        let resolved = uuids.iter().next().expect("single uuid").clone();
        return Ok(Actor {
            actor: resolved.clone(),
            actor_kind: "player",
            uuid: Some(resolved),
            name,
        });
    }
    Ok(Actor {
        actor: format!("unknown:user:{id}"),
        actor_kind: "unknown",
        uuid: None,
        name,
    })
}

fn read_worlds(source: &Connection, ctx: &ImporterContext<'_>) -> Result<WorldMaps, ImportFailure> {
    let mut stmt = source
        .prepare("SELECT id, world FROM co_world ORDER BY id")
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_world: {err}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_world: {err}")))?;
    let known_worlds: BTreeSet<&str> = ctx
        .scan
        .minecraft
        .worlds
        .iter()
        .map(String::as_str)
        .collect();
    let mut out = BTreeMap::new();
    let mut source_names = BTreeMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_world: {err}")))?
    {
        let id: i64 = row
            .get(0)
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("co_world id: {err}")))?;
        let source_name = row.get::<_, String>(1).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("co_world.world: {err}"))
        })?;
        let mapped = map_world_name(&source_name, &known_worlds).ok_or_else(|| {
            ImportFailure::new(
                "E_WORLD_UNRESOLVED",
                format!(
                    "co_world id {id} name '{source_name}' does not match any migrated world [{}]",
                    ctx.scan.minecraft.worlds.join(", ")
                ),
            )
        })?;
        if out.insert(id, mapped.to_owned()).is_some() {
            return Err(ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("duplicate co_world id {id}"),
            ));
        }
        source_names.insert(id, source_name);
    }
    Ok((out, source_names))
}

fn map_world_name<'a>(source_name: &str, known: &BTreeSet<&'a str>) -> Option<&'a str> {
    let trimmed = source_name.trim();
    if let Some(found) = known.get(trimmed) {
        return Some(*found);
    }
    let stripped = trimmed.strip_prefix("minecraft:").unwrap_or(trimmed);
    let alias = match stripped {
        "overworld" => "world",
        "the_nether" => "world_nether",
        "the_end" => "world_the_end",
        other => other,
    };
    if let Some(found) = known.get(alias) {
        return Some(*found);
    }
    known
        .iter()
        .find(|world| world.eq_ignore_ascii_case(alias))
        .copied()
}

fn read_materials(source: &Connection) -> Result<BTreeMap<i64, String>, ImportFailure> {
    let mut stmt = source
        .prepare("SELECT id, material FROM co_material_map ORDER BY id")
        .map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_material_map: {err}"))
        })?;
    let mut rows = stmt.query([]).map_err(|err| {
        ImportFailure::new("E_CORRUPT_TABLE", format!("read co_material_map: {err}"))
    })?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows.next().map_err(|err| {
        ImportFailure::new("E_CORRUPT_TABLE", format!("read co_material_map: {err}"))
    })? {
        let id: i64 = row.get(0).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("co_material_map id: {err}"))
        })?;
        let material = row.get::<_, String>(1).map_err(|err| {
            ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("co_material_map.material: {err}"),
            )
        })?;
        if out.insert(id, material).is_some() {
            return Err(ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("duplicate co_material_map id {id}"),
            ));
        }
    }
    Ok(out)
}

fn cutoff_seconds(ctx: &ImporterContext<'_>) -> Result<Option<i64>, ImportFailure> {
    let Some(days) = ctx.since_days else {
        return Ok(None);
    };
    if days < 0 {
        return Err(ImportFailure::new(
            "E_INVALID_OPTION",
            format!("--since must be a non-negative number of days, got {days}"),
        ));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| ImportFailure::new("E_IO", format!("system clock: {err}")))?
        .as_secs() as i64;
    let window = days
        .checked_mul(86_400)
        .ok_or_else(|| ImportFailure::new("E_INVALID_OPTION", "--since window overflow"))?;
    Ok(Some(now.saturating_sub(window)))
}

fn scan_counts(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
) -> Result<Counts, ImportFailure> {
    let mut counts = Counts {
        users: meta.users.len() as u64,
        worlds: meta.worlds.len() as u64,
        materials: meta.materials.len() as u64,
        ..Counts::default()
    };
    stream_blocks(source, meta, cutoff, |batch| {
        counts.blocks += batch.len() as u64;
        counts.rolled_back += batch.iter().filter(|r| r.rolled_back == 1).count() as u64;
        Ok(())
    })?;
    stream_containers(source, meta, cutoff, |batch| {
        counts.containers += batch.len() as u64;
        counts.rolled_back += batch.iter().filter(|r| r.rolled_back == 1).count() as u64;
        Ok(())
    })?;
    stream_messages(source, meta, cutoff, "co_chat", "chat", |batch| {
        counts.chat += batch.len() as u64;
        Ok(())
    })?;
    stream_messages(source, meta, cutoff, "co_command", "command", |batch| {
        counts.command += batch.len() as u64;
        Ok(())
    })?;
    stream_sessions(source, meta, cutoff, |batch| {
        counts.sessions += batch.len() as u64;
        counts.rolled_back += batch.iter().filter(|r| r.rolled_back == 1).count() as u64;
        Ok(())
    })?;
    Ok(counts)
}

fn stream_blocks<F>(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
    mut on_batch: F,
) -> Result<(), ImportFailure>
where
    F: FnMut(Vec<BlockRow>) -> Result<(), ImportFailure>,
{
    let mut last_row: Option<i64> = None;
    loop {
        let sql = "SELECT row, time, user, wid, x, y, z, type, data, meta, blockdata, action, rolled_back \
                   FROM co_block WHERE row > ?1 AND (?2 IS NULL OR time >= ?2) ORDER BY row LIMIT ?3";
        let mut stmt = source.prepare(sql).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_block: {err}"))
        })?;
        let mut rows = stmt
            .query(params![last_row.unwrap_or(i64::MIN), cutoff, BATCH_SIZE])
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read co_block: {err}"))
            })?;
        let mut batch = Vec::new();
        let mut fetched = 0i64;
        while let Some(row) = rows
            .next()
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read co_block: {err}")))?
        {
            fetched += 1;
            let row_id: i64 = row.get(0).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_block.row: {err}"))
            })?;
            let time: i64 = row.get(1).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_block {row_id} time: {err}"))
            })?;
            let created_at_ms = time_to_ms(time, "co_block", row_id)?;
            let user_id: i64 = row.get(2).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_block {row_id} user: {err}"))
            })?;
            let wid: i64 = row.get(3).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_block {row_id} wid: {err}"))
            })?;
            let world = meta.worlds.get(&wid).cloned().ok_or_else(|| {
                ImportFailure::new(
                    "E_WORLD_UNRESOLVED",
                    format!("co_block row {row_id} references unknown wid {wid}"),
                )
            })?;
            let x: i64 = read_coord(row, 4, "co_block", row_id)?;
            let y: i64 = read_coord(row, 5, "co_block", row_id)?;
            let z: i64 = read_coord(row, 6, "co_block", row_id)?;
            let type_id: i64 = row.get(7).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_block {row_id} type: {err}"))
            })?;
            let data: i64 = row
                .get::<_, Option<i64>>(8)
                .map_err(|err| {
                    ImportFailure::new("E_CORRUPT_TABLE", format!("co_block {row_id} data: {err}"))
                })?
                .unwrap_or(0);
            let meta_bytes = read_optional_blob(row, 9, "co_block.meta", row_id)?;
            let blockdata = read_optional_blob(row, 10, "co_block.blockdata", row_id)?;
            let action_code: i64 = row.get(11).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_block {row_id} action: {err}"),
                )
            })?;
            let action = map_block_action(action_code, row_id)?;
            let rolled_back = read_rolled_back(row, 12, "co_block", row_id)?;
            let material_raw = meta.materials.get(&type_id).ok_or_else(|| {
                ImportFailure::new(
                    "E_BLOCK_STATE_UNMAPPED",
                    format!(
                        "co_block row {row_id} at ({x},{y},{z}) references unknown material id {type_id}"
                    ),
                )
            })?;
            let material = canonical_block_material(material_raw, row_id, x, y, z)?;
            let meta_text = match meta_bytes.as_deref() {
                None => String::new(),
                Some(bytes) => std::str::from_utf8(bytes).map_err(|err| {
                    ImportFailure::new(
                        "E_BLOCK_STATE_UNMAPPED",
                        format!(
                            "co_block row {row_id} at ({x},{y},{z}) has non-UTF-8 block meta: {err}"
                        ),
                    )
                })?.to_owned(),
            };
            let props = parse_block_props(&meta_text, data, row_id, x, y, z)?;
            let block_state = if props.is_empty() {
                material.clone()
            } else {
                format!("{material}[{props}]")
            };
            if let Some(nbt) = blockdata.as_deref() {
                validate_nbt(nbt, &format!("co_block row {row_id} blockdata"))?;
            }
            let raw_state = match blockdata.as_deref() {
                Some(bytes) => bytes.to_vec(),
                None => format!("type={type_id};data={data};meta={meta_text}").into_bytes(),
            };
            let raw_state_sha256 = sha256_hex(&raw_state);
            batch.push(BlockRow {
                row_id,
                created_at_ms,
                actor: meta.actor(user_id),
                world,
                x,
                y,
                z,
                action,
                rolled_back,
                block_state,
                raw_state,
                raw_state_sha256,
                block_entity_nbt: blockdata,
            });
            last_row = Some(row_id);
        }
        if !batch.is_empty() {
            on_batch(batch)?;
        }
        if fetched < BATCH_SIZE {
            break;
        }
    }
    Ok(())
}

fn stream_containers<F>(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
    mut on_batch: F,
) -> Result<(), ImportFailure>
where
    F: FnMut(Vec<ContainerRow>) -> Result<(), ImportFailure>,
{
    let mut last_row: Option<i64> = None;
    loop {
        let sql = "SELECT row, time, user, wid, x, y, z, type, data, amount, metadata, action, rolled_back \
                   FROM co_container WHERE row > ?1 AND (?2 IS NULL OR time >= ?2) ORDER BY row LIMIT ?3";
        let mut stmt = source.prepare(sql).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_container: {err}"))
        })?;
        let mut rows = stmt
            .query(params![last_row.unwrap_or(i64::MIN), cutoff, BATCH_SIZE])
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read co_container: {err}"))
            })?;
        let mut batch = Vec::new();
        let mut fetched = 0i64;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_container: {err}"))
        })? {
            fetched += 1;
            let row_id: i64 = row.get(0).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_container.row: {err}"))
            })?;
            let time: i64 = row.get(1).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_container {row_id} time: {err}"),
                )
            })?;
            let created_at_ms = time_to_ms(time, "co_container", row_id)?;
            let user_id: i64 = row.get(2).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_container {row_id} user: {err}"),
                )
            })?;
            let wid: i64 = row.get(3).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_container {row_id} wid: {err}"),
                )
            })?;
            let world = meta.worlds.get(&wid).cloned().ok_or_else(|| {
                ImportFailure::new(
                    "E_WORLD_UNRESOLVED",
                    format!("co_container row {row_id} references unknown wid {wid}"),
                )
            })?;
            let x: i64 = read_coord(row, 4, "co_container", row_id)?;
            let y: i64 = read_coord(row, 5, "co_container", row_id)?;
            let z: i64 = read_coord(row, 6, "co_container", row_id)?;
            let type_id: i64 = row.get(7).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_container {row_id} type: {err}"),
                )
            })?;
            let _data: i64 = row
                .get::<_, Option<i64>>(8)
                .map_err(|err| {
                    ImportFailure::new(
                        "E_CORRUPT_TABLE",
                        format!("co_container {row_id} data: {err}"),
                    )
                })?
                .unwrap_or(0);
            let amount: i64 = row
                .get::<_, Option<i64>>(9)
                .map_err(|err| {
                    ImportFailure::new(
                        "E_CORRUPT_TABLE",
                        format!("co_container {row_id} amount: {err}"),
                    )
                })?
                .unwrap_or(0);
            let metadata = read_optional_blob(row, 10, "co_container.metadata", row_id)?;
            let action_code: i64 = row.get(11).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_container {row_id} action: {err}"),
                )
            })?;
            let action = map_container_action(action_code, row_id)?;
            let rolled_back = read_rolled_back(row, 12, "co_container", row_id)?;
            let material_raw = meta.materials.get(&type_id).ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNMAPPED",
                    format!(
                        "co_container row {row_id} at ({x},{y},{z}) references unknown material id {type_id}"
                    ),
                )
            })?;
            let material = canonical_item_material(material_raw, row_id, x, y, z)?;
            if let Some(nbt) = metadata.as_deref() {
                validate_nbt(nbt, &format!("co_container row {row_id} metadata"))?;
            }
            let item_nbt_sha256 = metadata.as_deref().map(sha256_hex);
            batch.push(ContainerRow {
                row_id,
                created_at_ms,
                actor: meta.actor(user_id),
                world,
                x,
                y,
                z,
                action,
                material,
                amount,
                item_nbt: metadata,
                item_nbt_sha256,
                rolled_back,
            });
            last_row = Some(row_id);
        }
        if !batch.is_empty() {
            on_batch(batch)?;
        }
        if fetched < BATCH_SIZE {
            break;
        }
    }
    Ok(())
}

fn stream_messages<F>(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
    table: &'static str,
    kind: &'static str,
    mut on_batch: F,
) -> Result<(), ImportFailure>
where
    F: FnMut(Vec<MessageRow>) -> Result<(), ImportFailure>,
{
    let mut last_row: Option<i64> = None;
    loop {
        let sql = format!(
            "SELECT row, time, user, wid, x, y, z, message FROM {table} \
             WHERE row > ?1 AND (?2 IS NULL OR time >= ?2) ORDER BY row LIMIT ?3"
        );
        let mut stmt = source
            .prepare(&sql)
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read {table}: {err}")))?;
        let mut rows = stmt
            .query(params![last_row.unwrap_or(i64::MIN), cutoff, BATCH_SIZE])
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read {table}: {err}")))?;
        let mut batch = Vec::new();
        let mut fetched = 0i64;
        while let Some(row) = rows
            .next()
            .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("read {table}: {err}")))?
        {
            fetched += 1;
            let row_id: i64 = row.get(0).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("{table}.row: {err}"))
            })?;
            let time: i64 = row.get(1).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("{table} {row_id} time: {err}"))
            })?;
            let created_at_ms = time_to_ms(time, table, row_id)?;
            let user_id: i64 = row.get(2).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("{table} {row_id} user: {err}"))
            })?;
            let wid: i64 = row.get(3).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("{table} {row_id} wid: {err}"))
            })?;
            let world = meta.worlds.get(&wid).cloned().ok_or_else(|| {
                ImportFailure::new(
                    "E_WORLD_UNRESOLVED",
                    format!("{table} row {row_id} references unknown wid {wid}"),
                )
            })?;
            let x: i64 = read_coord(row, 4, table, row_id)?;
            let y: i64 = read_coord(row, 5, table, row_id)?;
            let z: i64 = read_coord(row, 6, table, row_id)?;
            let message: String = row.get(7).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("{table} {row_id} message: {err}"),
                )
            })?;
            batch.push(MessageRow {
                source_table: table,
                kind,
                row_id,
                created_at_ms,
                actor: meta.actor(user_id),
                world,
                x,
                y,
                z,
                message,
            });
            last_row = Some(row_id);
        }
        if !batch.is_empty() {
            on_batch(batch)?;
        }
        if fetched < BATCH_SIZE {
            break;
        }
    }
    Ok(())
}

fn stream_sessions<F>(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
    mut on_batch: F,
) -> Result<(), ImportFailure>
where
    F: FnMut(Vec<SessionRow>) -> Result<(), ImportFailure>,
{
    let mut last_row: Option<i64> = None;
    loop {
        let sql = "SELECT row, time, user, wid, x, y, z, action, rolled_back \
                   FROM co_session WHERE row > ?1 AND (?2 IS NULL OR time >= ?2) ORDER BY row LIMIT ?3";
        let mut stmt = source.prepare(sql).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_session: {err}"))
        })?;
        let mut rows = stmt
            .query(params![last_row.unwrap_or(i64::MIN), cutoff, BATCH_SIZE])
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read co_session: {err}"))
            })?;
        let mut batch = Vec::new();
        let mut fetched = 0i64;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read co_session: {err}"))
        })? {
            fetched += 1;
            let row_id: i64 = row.get(0).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_session.row: {err}"))
            })?;
            let time: i64 = row.get(1).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_session {row_id} time: {err}"),
                )
            })?;
            let created_at_ms = time_to_ms(time, "co_session", row_id)?;
            let user_id: i64 = row.get(2).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_session {row_id} user: {err}"),
                )
            })?;
            let wid: i64 = row.get(3).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("co_session {row_id} wid: {err}"))
            })?;
            let world = meta.worlds.get(&wid).cloned().ok_or_else(|| {
                ImportFailure::new(
                    "E_WORLD_UNRESOLVED",
                    format!("co_session row {row_id} references unknown wid {wid}"),
                )
            })?;
            let x: i64 = read_coord(row, 4, "co_session", row_id)?;
            let y: i64 = read_coord(row, 5, "co_session", row_id)?;
            let z: i64 = read_coord(row, 6, "co_session", row_id)?;
            let action_code: i64 = row.get(7).map_err(|err| {
                ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("co_session {row_id} action: {err}"),
                )
            })?;
            let action = map_session_action(action_code, row_id)?;
            let rolled_back = read_rolled_back(row, 8, "co_session", row_id)?;
            batch.push(SessionRow {
                row_id,
                created_at_ms,
                actor: meta.actor(user_id),
                world,
                x,
                y,
                z,
                action,
                rolled_back,
            });
            last_row = Some(row_id);
        }
        if !batch.is_empty() {
            on_batch(batch)?;
        }
        if fetched < BATCH_SIZE {
            break;
        }
    }
    Ok(())
}

fn read_optional_string(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
) -> Result<Option<String>, ImportFailure> {
    match row
        .get_ref(index)
        .map_err(|err| ImportFailure::new("E_CORRUPT_TABLE", format!("{label}: {err}")))?
    {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("{label} not UTF-8: {err}"))
            })?;
            Ok(Some(text.to_owned()))
        }
        ValueRef::Integer(value) => Ok(Some(value.to_string())),
        ValueRef::Real(_) => Err(ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{label} has non-string value"),
        )),
    }
}

fn read_optional_blob(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
    row_id: i64,
) -> Result<Option<Vec<u8>>, ImportFailure> {
    match row.get_ref(index).map_err(|err| {
        ImportFailure::new("E_CORRUPT_TABLE", format!("{label} on row {row_id}: {err}"))
    })? {
        ValueRef::Null => Ok(None),
        ValueRef::Blob(bytes) | ValueRef::Text(bytes) => Ok(Some(bytes.to_vec())),
        ValueRef::Integer(value) => Ok(Some(value.to_string().into_bytes())),
        ValueRef::Real(_) => Err(ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{label} on row {row_id} has non-blob value"),
        )),
    }
}

fn read_coord(
    row: &rusqlite::Row<'_>,
    index: usize,
    table: &str,
    row_id: i64,
) -> Result<i64, ImportFailure> {
    let value: i64 = row.get(index).map_err(|err| {
        ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} {row_id} coordinate: {err}"),
        )
    })?;
    if value.abs() > MAX_COORDINATE {
        return Err(ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} row {row_id} coordinate {value} out of range"),
        ));
    }
    Ok(value)
}

fn read_rolled_back(
    row: &rusqlite::Row<'_>,
    index: usize,
    table: &str,
    row_id: i64,
) -> Result<i64, ImportFailure> {
    let value: i64 = row
        .get::<_, Option<i64>>(index)
        .map_err(|err| {
            ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("{table} {row_id} rolled_back: {err}"),
            )
        })?
        .unwrap_or(0);
    match value {
        0 | 1 => Ok(value),
        other => Err(ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} row {row_id} has invalid rolled_back value {other}"),
        )),
    }
}

fn time_to_ms(time: i64, table: &str, row_id: i64) -> Result<i64, ImportFailure> {
    if !(1..=32_503_680_000).contains(&time) {
        return Err(ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} row {row_id} has out-of-range Unix time {time}"),
        ));
    }
    time.checked_mul(1000).ok_or_else(|| {
        ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} row {row_id} time overflow"),
        )
    })
}

fn map_block_action(code: i64, row_id: i64) -> Result<&'static str, ImportFailure> {
    match code {
        0 => Ok("break"),
        1 => Ok("place"),
        2 => Ok("interact"),
        _ => Err(ImportFailure::new(
            "E_ACTION_UNKNOWN",
            format!("co_block row {row_id} has unknown action code {code}"),
        )),
    }
}

fn map_container_action(code: i64, row_id: i64) -> Result<&'static str, ImportFailure> {
    match code {
        0 => Ok("remove"),
        1 => Ok("add"),
        _ => Err(ImportFailure::new(
            "E_ACTION_UNKNOWN",
            format!("co_container row {row_id} has unknown action code {code}"),
        )),
    }
}

fn map_session_action(code: i64, row_id: i64) -> Result<&'static str, ImportFailure> {
    match code {
        0 => Ok("login"),
        1 => Ok("logout"),
        _ => Err(ImportFailure::new(
            "E_ACTION_UNKNOWN",
            format!("co_session row {row_id} has unknown action code {code}"),
        )),
    }
}

fn legacy_material(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_uppercase().as_str() {
        "AIR" => Some("air"),
        "STONE" => Some("stone"),
        "GRASS" | "GRASS_BLOCK" => Some("grass_block"),
        "DIRT" => Some("dirt"),
        "COBBLESTONE" => Some("cobblestone"),
        "OAK_PLANKS" | "WOOD" => Some("oak_planks"),
        "OAK_LOG" | "LOG" => Some("oak_log"),
        "SAND" => Some("sand"),
        "GRAVEL" => Some("gravel"),
        "BEDROCK" => Some("bedrock"),
        "GLASS" => Some("glass"),
        "CHEST" => Some("chest"),
        "OAK_SIGN" | "SIGN" => Some("oak_sign"),
        _ => None,
    }
}

fn canonical_material(
    raw: &str,
    row_id: i64,
    x: i64,
    y: i64,
    z: i64,
    code: &str,
    label: &str,
) -> Result<String, ImportFailure> {
    let trimmed = raw.trim();
    let (namespace, id) = if let Some((ns, id)) = trimmed.split_once(':') {
        (ns.to_ascii_lowercase(), id.to_ascii_lowercase())
    } else if let Some(id) = legacy_material(trimmed) {
        ("minecraft".to_owned(), id.to_owned())
    } else {
        return Err(ImportFailure::new(
            code,
            format!("{label} row {row_id} at ({x},{y},{z}) has unmappable legacy material '{raw}'"),
        ));
    };
    let valid_id = !id.is_empty()
        && id.chars().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '.' | '-' | '/')
        });
    if namespace != "minecraft" || !valid_id {
        return Err(ImportFailure::new(
            code,
            format!("{label} row {row_id} at ({x},{y},{z}) has unmappable material '{raw}'"),
        ));
    }
    Ok(format!("minecraft:{id}"))
}

fn canonical_block_material(
    raw: &str,
    row_id: i64,
    x: i64,
    y: i64,
    z: i64,
) -> Result<String, ImportFailure> {
    canonical_material(raw, row_id, x, y, z, "E_BLOCK_STATE_UNMAPPED", "co_block")
}

fn canonical_item_material(
    raw: &str,
    row_id: i64,
    x: i64,
    y: i64,
    z: i64,
) -> Result<String, ImportFailure> {
    canonical_material(raw, row_id, x, y, z, "E_ITEM_UNMAPPED", "co_container")
}

fn parse_block_props(
    meta: &str,
    data: i64,
    row_id: i64,
    x: i64,
    y: i64,
    z: i64,
) -> Result<String, ImportFailure> {
    let trimmed = meta.trim();
    if trimmed.is_empty() {
        if data != 0 {
            return Err(ImportFailure::new(
                "E_BLOCK_STATE_UNMAPPED",
                format!(
                    "co_block row {row_id} at ({x},{y},{z}) has legacy data {data} without state meta"
                ),
            ));
        }
        return Ok(String::new());
    }
    let mut props = BTreeMap::new();
    for part in trimmed.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((key, value)) = part.split_once('=') else {
            return Err(ImportFailure::new(
                "E_BLOCK_STATE_UNMAPPED",
                format!(
                    "co_block row {row_id} at ({x},{y},{z}) has malformed block property '{part}'"
                ),
            ));
        };
        let key = key.trim();
        let value = value.trim();
        let valid_key = !key.is_empty()
            && key
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_');
        let valid_value = !value.is_empty()
            && value.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '_' | '.' | '-' | '#')
            });
        if !valid_key || !valid_value || props.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(ImportFailure::new(
                "E_BLOCK_STATE_UNMAPPED",
                format!(
                    "co_block row {row_id} at ({x},{y},{z}) has invalid block property '{}={}'",
                    key, value
                ),
            ));
        }
    }
    let rendered: Vec<String> = props
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    Ok(rendered.join(","))
}

fn validate_nbt(bytes: &[u8], label: &str) -> Result<(), ImportFailure> {
    if bytes.is_empty() {
        return Err(ImportFailure::new(
            "E_NBT_MALFORMED",
            format!("{label} is empty NBT payload"),
        ));
    }
    let decoded = if bytes.starts_with(&[0x1f, 0x8b]) {
        let decoder = GzDecoder::new(bytes);
        let mut limited = decoder.take(64 * 1024 * 1024);
        let mut out = Vec::new();
        limited.read_to_end(&mut out).map_err(|err| {
            ImportFailure::new(
                "E_NBT_MALFORMED",
                format!("{label} gzip decode failed: {err}"),
            )
        })?;
        out
    } else {
        bytes.to_vec()
    };
    if decoded.first() != Some(&10u8) {
        return Err(ImportFailure::new(
            "E_NBT_MALFORMED",
            format!("{label} is not a compound NBT payload"),
        ));
    }
    Ok(())
}

fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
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

fn write_target(
    source: &Connection,
    meta: &SourceMeta,
    cutoff: Option<i64>,
    ctx: &ImporterContext<'_>,
    target: &Path,
) -> Result<(), ImportFailure> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            ImportFailure::new("E_IO", format!("create {}: {err}", parent.display()))
        })?;
    }
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let path = PathBuf::from(format!("{}{suffix}", target.display()));
        if path.exists() {
            fs::remove_file(&path).map_err(|err| {
                ImportFailure::new("E_IO", format!("remove {}: {err}", path.display()))
            })?;
        }
    }
    let mut conn = Connection::open(target)
        .map_err(|err| ImportFailure::new("E_IO", format!("create {}: {err}", target.display())))?;
    conn.execute_batch(
        "PRAGMA page_size = 4096;
         PRAGMA journal_mode = DELETE;
         PRAGMA synchronous = FULL;
         CREATE TABLE meta (
           key TEXT PRIMARY KEY,
           value TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE users (
           source_id INTEGER PRIMARY KEY,
           actor TEXT NOT NULL,
           actor_kind TEXT NOT NULL CHECK (actor_kind IN ('player', 'system', 'unknown')),
           uuid TEXT,
           name TEXT,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE worlds (
           source_id INTEGER PRIMARY KEY,
           name TEXT NOT NULL UNIQUE,
           source_name TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE materials (
           source_id INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE blocks (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           source_table TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           created_at_ms INTEGER NOT NULL,
           actor TEXT NOT NULL,
           actor_kind TEXT NOT NULL,
           world_id TEXT NOT NULL,
           x INTEGER NOT NULL,
           y INTEGER NOT NULL,
           z INTEGER NOT NULL,
           action TEXT NOT NULL CHECK (action IN ('break', 'place', 'interact')),
           rolled_back INTEGER NOT NULL CHECK (rolled_back IN (0, 1)),
           block_state TEXT NOT NULL,
           raw_state BLOB NOT NULL,
           raw_state_sha256 TEXT NOT NULL,
           block_entity_nbt BLOB,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (source_table, source_row_id)
         );
         CREATE INDEX blocks_time ON blocks (created_at_ms);
         CREATE INDEX blocks_position ON blocks (world_id, x, y, z, created_at_ms);
         CREATE INDEX blocks_actor ON blocks (actor, created_at_ms);
         CREATE TABLE containers (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           source_table TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           created_at_ms INTEGER NOT NULL,
           actor TEXT NOT NULL,
           actor_kind TEXT NOT NULL,
           world_id TEXT NOT NULL,
           x INTEGER NOT NULL,
           y INTEGER NOT NULL,
           z INTEGER NOT NULL,
           action TEXT NOT NULL CHECK (action IN ('remove', 'add')),
           material TEXT NOT NULL,
           amount INTEGER NOT NULL,
           item_nbt BLOB,
           item_nbt_sha256 TEXT,
           rolled_back INTEGER NOT NULL CHECK (rolled_back IN (0, 1)),
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (source_table, source_row_id)
         );
         CREATE INDEX containers_time ON containers (created_at_ms);
         CREATE INDEX containers_position ON containers (world_id, x, y, z, created_at_ms);
         CREATE TABLE messages (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           source_table TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           created_at_ms INTEGER NOT NULL,
           actor TEXT NOT NULL,
           actor_kind TEXT NOT NULL,
           world_id TEXT NOT NULL,
           x INTEGER NOT NULL,
           y INTEGER NOT NULL,
           z INTEGER NOT NULL,
           kind TEXT NOT NULL CHECK (kind IN ('chat', 'command')),
           message TEXT NOT NULL,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (source_table, source_row_id)
         );
         CREATE INDEX messages_time ON messages (created_at_ms);
         CREATE TABLE sessions (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           source_table TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           created_at_ms INTEGER NOT NULL,
           actor TEXT NOT NULL,
           actor_kind TEXT NOT NULL,
           world_id TEXT NOT NULL,
           x INTEGER NOT NULL,
           y INTEGER NOT NULL,
           z INTEGER NOT NULL,
           action TEXT NOT NULL CHECK (action IN ('login', 'logout')),
           rolled_back INTEGER NOT NULL CHECK (rolled_back IN (0, 1)),
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (source_table, source_row_id)
         );
         CREATE INDEX sessions_time ON sessions (created_at_ms);
         CREATE INDEX sessions_actor ON sessions (actor, created_at_ms);",
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("create target schema: {err}")))?;

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin meta tx: {err}")))?;
        for (key, value) in [
            ("schema_version", TARGET_SCHEMA_VERSION.to_owned()),
            ("source_schema", meta.signature.clone()),
            ("source_version", meta.version.to_string()),
        ] {
            tx.execute(
                "INSERT INTO meta (key, value, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![key, value, SOURCE_SYSTEM, "meta", ctx.run_id],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write meta '{key}': {err}")))?;
        }
        for (source_id, actor) in &meta.users {
            tx.execute(
                "INSERT INTO users (source_id, actor, actor_kind, uuid, name, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    source_id,
                    actor.actor,
                    actor.actor_kind,
                    actor.uuid,
                    actor.name,
                    SOURCE_SYSTEM,
                    format!("co_user/{source_id}"),
                    ctx.run_id
                ],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write user {source_id}: {err}")))?;
        }
        for (source_id, name) in &meta.worlds {
            tx.execute(
                "INSERT INTO worlds (source_id, name, source_name, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    source_id,
                    name,
                    meta.world_source_names
                        .get(source_id)
                        .cloned()
                        .unwrap_or_default(),
                    SOURCE_SYSTEM,
                    format!("co_world/{source_id}"),
                    ctx.run_id
                ],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write world {source_id}: {err}")))?;
        }
        for (source_id, raw) in &meta.materials {
            let name = normalize_material_display(raw);
            tx.execute(
                "INSERT INTO materials (source_id, name, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    source_id,
                    name,
                    SOURCE_SYSTEM,
                    format!("co_material_map/{source_id}"),
                    ctx.run_id
                ],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write material {source_id}: {err}")))?;
        }
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit meta tx: {err}")))?;
    }

    stream_blocks(source, meta, cutoff, |batch| {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin blocks tx: {err}")))?;
        for row in &batch {
            tx.execute(
                "INSERT INTO blocks (source_table, source_row_id, created_at_ms, actor, actor_kind, world_id, x, y, z, action, rolled_back, block_state, raw_state, raw_state_sha256, block_entity_nbt, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    "co_block",
                    row.row_id.to_string(),
                    row.created_at_ms,
                    row.actor.actor,
                    row.actor.actor_kind,
                    row.world,
                    row.x,
                    row.y,
                    row.z,
                    row.action,
                    row.rolled_back,
                    row.block_state,
                    row.raw_state,
                    row.raw_state_sha256,
                    row.block_entity_nbt,
                    SOURCE_SYSTEM,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write co_block row {}: {err}", row.row_id),
                )
            })?;
        }
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit blocks batch: {err}")))
    })?;

    stream_containers(source, meta, cutoff, |batch| {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin containers tx: {err}")))?;
        for row in &batch {
            tx.execute(
                "INSERT INTO containers (source_table, source_row_id, created_at_ms, actor, actor_kind, world_id, x, y, z, action, material, amount, item_nbt, item_nbt_sha256, rolled_back, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    "co_container",
                    row.row_id.to_string(),
                    row.created_at_ms,
                    row.actor.actor,
                    row.actor.actor_kind,
                    row.world,
                    row.x,
                    row.y,
                    row.z,
                    row.action,
                    row.material,
                    row.amount,
                    row.item_nbt,
                    row.item_nbt_sha256,
                    row.rolled_back,
                    SOURCE_SYSTEM,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write co_container row {}: {err}", row.row_id),
                )
            })?;
        }
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit containers batch: {err}")))
    })?;

    for (table, kind) in [("co_chat", "chat"), ("co_command", "command")] {
        stream_messages(source, meta, cutoff, table, kind, |batch| {
            let tx = conn
                .transaction()
                .map_err(|err| ImportFailure::new("E_IO", format!("begin {table} tx: {err}")))?;
            for row in &batch {
                tx.execute(
                    "INSERT INTO messages (source_table, source_row_id, created_at_ms, actor, actor_kind, world_id, x, y, z, kind, message, source_system, import_run_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        row.source_table,
                        row.row_id.to_string(),
                        row.created_at_ms,
                        row.actor.actor,
                        row.actor.actor_kind,
                        row.world,
                        row.x,
                        row.y,
                        row.z,
                        row.kind,
                        row.message,
                        SOURCE_SYSTEM,
                        ctx.run_id
                    ],
                )
                .map_err(|err| {
                    ImportFailure::new(
                        "E_IO",
                        format!("write {table} row {}: {err}", row.row_id),
                    )
                })?;
            }
            tx.commit()
                .map_err(|err| ImportFailure::new("E_IO", format!("commit {table} batch: {err}")))
        })?;
    }

    stream_sessions(source, meta, cutoff, |batch| {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin sessions tx: {err}")))?;
        for row in &batch {
            tx.execute(
                "INSERT INTO sessions (source_table, source_row_id, created_at_ms, actor, actor_kind, world_id, x, y, z, action, rolled_back, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    "co_session",
                    row.row_id.to_string(),
                    row.created_at_ms,
                    row.actor.actor,
                    row.actor.actor_kind,
                    row.world,
                    row.x,
                    row.y,
                    row.z,
                    row.action,
                    row.rolled_back,
                    SOURCE_SYSTEM,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write co_session row {}: {err}", row.row_id),
                )
            })?;
        }
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit sessions batch: {err}")))
    })?;

    let _ = source;
    Ok(())
}

fn normalize_material_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        trimmed.to_ascii_lowercase()
    } else if let Some(id) = legacy_material(trimmed) {
        format!("minecraft:{id}")
    } else {
        trimmed.to_ascii_lowercase()
    }
}

fn verify_parity(target: &Path, counts: &Counts) -> Result<(), ImportFailure> {
    let conn =
        Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("open staged target {}: {err}", target.display()),
            )
        })?;
    let expected = [
        ("users", counts.users),
        ("worlds", counts.worlds),
        ("materials", counts.materials),
        ("blocks", counts.blocks),
        ("containers", counts.containers),
        ("messages", counts.chat + counts.command),
        ("sessions", counts.sessions),
    ];
    for (table, want) in expected {
        let actual: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|err| ImportFailure::new("E_IO", format!("count target {table}: {err}")))?;
        if actual < 0 || actual as u64 != want {
            return Err(ImportFailure::new(
                "E_PARITY_MISMATCH",
                format!(
                    "CoreProtect target table '{table}' has {actual} row(s); source has {want}"
                ),
            ));
        }
    }
    let raw_provenance: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM blocks WHERE source_system != 'coreprotect' OR source_row_id = '' OR import_run_id = '')
                  + (SELECT COUNT(*) FROM containers WHERE source_system != 'coreprotect' OR source_row_id = '' OR import_run_id = '')
                  + (SELECT COUNT(*) FROM messages WHERE source_system != 'coreprotect' OR source_row_id = '' OR import_run_id = '')
                  + (SELECT COUNT(*) FROM sessions WHERE source_system != 'coreprotect' OR source_row_id = '' OR import_run_id = '')",
            [],
            |row| row.get(0),
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("verify target provenance: {err}")))?;
    if raw_provenance != 0 {
        return Err(ImportFailure::new(
            "E_PARITY_MISMATCH",
            format!("{raw_provenance} imported CoreProtect row(s) are missing provenance"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_validation_accepts_canonical_shape_only() {
        assert!(is_valid_uuid("00000000-0000-0000-0000-000000000901"));
        assert!(!is_valid_uuid("Player901"));
        assert!(!is_valid_uuid("00000000000000000000000000000901"));
        assert!(!is_valid_uuid("zzzzzzzz-0000-0000-0000-000000000901"));
    }

    #[test]
    fn block_properties_are_sorted_and_reject_legacy_data() {
        assert_eq!(
            parse_block_props("half=bottom,facing=north", 0, 1, 0, 0, 0).unwrap(),
            "facing=north,half=bottom"
        );
        let err = parse_block_props("", 3, 1, 0, 0, 0).unwrap_err();
        assert_eq!(err.code, "E_BLOCK_STATE_UNMAPPED");
        let err = parse_block_props("bad", 0, 1, 0, 0, 0).unwrap_err();
        assert_eq!(err.code, "E_BLOCK_STATE_UNMAPPED");
    }

    #[test]
    fn action_tables_fail_loud_on_unknown_codes() {
        assert_eq!(map_block_action(0, 1).unwrap(), "break");
        assert_eq!(map_block_action(1, 1).unwrap(), "place");
        assert_eq!(map_block_action(2, 1).unwrap(), "interact");
        assert_eq!(map_block_action(9, 1).unwrap_err().code, "E_ACTION_UNKNOWN");
        assert_eq!(map_container_action(0, 1).unwrap(), "remove");
        assert_eq!(map_container_action(1, 1).unwrap(), "add");
        assert_eq!(map_session_action(0, 1).unwrap(), "login");
        assert_eq!(map_session_action(1, 1).unwrap(), "logout");
        assert_eq!(
            map_session_action(7, 1).unwrap_err().code,
            "E_ACTION_UNKNOWN"
        );
    }

    #[test]
    fn nbt_validation_accepts_compound_and_rejects_garbage() {
        assert!(validate_nbt(&[10, 0, 0, 0], "test").is_ok());
        assert!(validate_nbt(&[1, 2, 3], "test").is_err());
        assert!(validate_nbt(&[], "test").is_err());
    }

    #[test]
    fn world_aliases_map_to_migrated_worlds() {
        let known = BTreeSet::from(["world", "world_nether", "world_the_end"]);
        assert_eq!(map_world_name("minecraft:overworld", &known), Some("world"));
        assert_eq!(
            map_world_name("minecraft:the_nether", &known),
            Some("world_nether")
        );
        assert_eq!(map_world_name("world", &known), Some("world"));
        assert_eq!(
            map_world_name("minecraft:the_end", &known),
            Some("world_the_end")
        );
        assert_eq!(map_world_name("world_extra", &known), None);
    }
}
