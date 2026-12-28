use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params};
use serde_yaml::Value as Yaml;

use super::importer::{
    CertifiedImporter, ImportFailure, ImporterAnalysis, ImporterContext, ImporterStageReport,
    PlannedFile,
};
use super::ledger::{FileDigest, sha256_file};
use super::scan::Diagnostic;

pub const IMPORTER_ID: &str = "litebans";
pub const TARGET_PATH: &str = "plugins/sunrise-moderation/moderation.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "litebans";
const SOURCE_VERSION: &str = "2";
const SIGNATURE: &str = "litebans:2:sqlite";
const PERMANENT_UNTIL: i64 = 0;
const MIN_EPOCH_MS: i64 = 100_000_000_000;
const BATCH_SIZE: i64 = 512;

const REQUIRED_TABLES: &[(&str, &[&str])] = &[
    (
        "litebans_bans",
        &[
            "id",
            "time",
            "until",
            "uuid",
            "ip",
            "reason",
            "banned_by_uuid",
            "banned_by_name",
            "removed_by_uuid",
            "removed_by_name",
            "removed_by_date",
            "ipban",
            "active",
            "server_scope",
            "server_origin",
            "silent",
        ],
    ),
    (
        "litebans_mutes",
        &[
            "id",
            "time",
            "until",
            "uuid",
            "ip",
            "reason",
            "muted_by_uuid",
            "muted_by_name",
            "removed_by_uuid",
            "removed_by_name",
            "removed_by_date",
            "active",
            "server_scope",
            "server_origin",
            "silent",
        ],
    ),
    (
        "litebans_warnings",
        &[
            "id",
            "time",
            "until",
            "uuid",
            "reason",
            "warned_by_uuid",
            "warned_by_name",
            "removed_by_uuid",
            "removed_by_name",
            "removed_by_date",
            "active",
            "server_scope",
            "server_origin",
            "silent",
        ],
    ),
    (
        "litebans_kicks",
        &[
            "id",
            "time",
            "uuid",
            "reason",
            "kicked_by_uuid",
            "kicked_by_name",
            "server_scope",
            "server_origin",
            "silent",
        ],
    ),
    (
        "litebans_history",
        &[
            "id",
            "date",
            "uuid",
            "name",
            "ip",
            "action",
            "reason",
            "actor_uuid",
            "actor_name",
            "server_scope",
            "server_origin",
        ],
    ),
];

const OPTIONAL_TABLES: &[(&str, &[&str])] = &[("litebans_players", &["uuid", "name", "ip"])];

type IdentityGraph = BTreeMap<String, BTreeSet<String>>;
type RemovedFields = (Option<String>, Option<String>, Option<i64>);
type StagedPunishment = (
    String,
    Option<String>,
    Option<String>,
    String,
    Option<i64>,
    i64,
);

#[derive(Debug, Clone, Default)]
struct SourceMeta {
    signature: String,
    identities: IdentityGraph,
}

#[derive(Debug, Default, Clone)]
struct Counts {
    bans: u64,
    ipbans: u64,
    mutes: u64,
    warnings: u64,
    kicks: u64,
    history: u64,
    active: u64,
    temporary: u64,
    permanent: u64,
}

impl Counts {
    fn into_map(self) -> BTreeMap<String, u64> {
        BTreeMap::from([
            ("bans".to_owned(), self.bans),
            ("ipbans".to_owned(), self.ipbans),
            ("mutes".to_owned(), self.mutes),
            ("warnings".to_owned(), self.warnings),
            ("kicks".to_owned(), self.kicks),
            ("history".to_owned(), self.history),
            ("active".to_owned(), self.active),
            ("temporary".to_owned(), self.temporary),
            ("permanent".to_owned(), self.permanent),
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PunishmentKind {
    Ban,
    IpBan,
    Mute,
}

impl PunishmentKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ban => "ban",
            Self::IpBan => "ipban",
            Self::Mute => "mute",
        }
    }
}

#[derive(Debug, Clone)]
struct PunishmentRow {
    kind: PunishmentKind,
    source_table: &'static str,
    source_row_id: i64,
    target_uuid: Option<String>,
    target_ip: Option<String>,
    reason: String,
    actor_uuid: Option<String>,
    actor_name: Option<String>,
    created_at_ms: i64,
    expires_at_ms: Option<i64>,
    active: i64,
    removed_by_uuid: Option<String>,
    removed_by_name: Option<String>,
    removed_by_date_ms: Option<i64>,
    server_scope: Option<String>,
    server_origin: Option<String>,
    silent: i64,
    ipban: i64,
}

#[derive(Debug, Clone)]
struct WarningRow {
    source_row_id: i64,
    target_uuid: String,
    reason: String,
    actor_uuid: Option<String>,
    actor_name: Option<String>,
    created_at_ms: i64,
    expires_at_ms: Option<i64>,
    active: i64,
    removed_by_uuid: Option<String>,
    removed_by_name: Option<String>,
    removed_by_date_ms: Option<i64>,
    server_scope: Option<String>,
    server_origin: Option<String>,
    silent: i64,
}

#[derive(Debug, Clone)]
struct KickRow {
    source_row_id: i64,
    target_uuid: String,
    reason: String,
    actor_uuid: Option<String>,
    actor_name: Option<String>,
    created_at_ms: i64,
    server_scope: Option<String>,
    server_origin: Option<String>,
    silent: i64,
}

#[derive(Debug, Clone)]
struct HistoryRow {
    source_row_id: i64,
    target_uuid: Option<String>,
    target_name: Option<String>,
    target_ip: Option<String>,
    action_type: String,
    reason: String,
    actor_uuid: Option<String>,
    actor_name: Option<String>,
    occurred_at_ms: i64,
    server_scope: Option<String>,
    server_origin: Option<String>,
}

#[derive(Debug, Clone)]
struct ActiveBan {
    is_ip: bool,
    key: String,
}

pub struct LiteBansImporter;

impl CertifiedImporter for LiteBansImporter {
    fn id(&self) -> &str {
        IMPORTER_ID
    }

    fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure> {
        let source = open_source(ctx)?;
        let meta = inspect_source(&source, ctx)?;
        let now_ms = now_ms();
        let (counts, active) = scan_counts(&source, &meta, now_ms)?;
        let warnings = vanilla_conflicts(ctx.source_root, &active)?;
        let estimated = 16384
            + 256
                * (counts.bans
                    + counts.ipbans
                    + counts.mutes
                    + counts.warnings
                    + counts.kicks
                    + counts.history);
        Ok(ImporterAnalysis {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(meta.signature.clone()),
            status: "planned".to_owned(),
            counts: counts.into_map(),
            blockers: Vec::new(),
            warnings,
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
        let now_ms = now_ms();
        let target = ctx.stage_root.join(TARGET_PATH);
        let result = write_target(&source, &meta, now_ms, ctx, &target);
        if let Err(failure) = result {
            let _ = fs::remove_file(&target);
            return Err(failure);
        }
        let (counts, _) = scan_counts(&source, &meta, now_ms)?;
        verify_parity(&target, &counts)?;
        let mut outputs = Vec::new();
        let (hash, size) = sha256_file(&target)
            .map_err(|err| ImportFailure::new("E_IO", format!("hash target sqlite: {err}")))?;
        outputs.push(FileDigest {
            path: TARGET_PATH.to_owned(),
            sha256: format!("sha256:{hash}"),
            size,
        });
        for rel in merge_vanilla_lists(&target, ctx.stage_root)? {
            let path = ctx.stage_root.join(&rel);
            let (hash, size) = sha256_file(&path)
                .map_err(|err| ImportFailure::new("E_IO", format!("hash {rel}: {err}")))?;
            outputs.push(FileDigest {
                path: rel,
                sha256: format!("sha256:{hash}"),
                size,
            });
        }
        Ok(ImporterStageReport {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(meta.signature.clone()),
            status: "imported".to_owned(),
            counts: counts.into_map(),
            outputs,
            acknowledgements: Vec::new(),
            unsupported_flags: Vec::new(),
        })
    }
}

fn locate_data_dir(source_root: &Path) -> PathBuf {
    source_root.join("plugins").join("LiteBans")
}

fn open_source(ctx: &ImporterContext<'_>) -> Result<Connection, ImportFailure> {
    let base = locate_data_dir(ctx.source_root);
    let db_path = base.join("litebans.db");
    let config_path = base.join("config.yml");
    if !db_path.is_file() {
        let mut hints = Vec::new();
        if config_path.is_file() {
            hints.push(format!("{} is present", config_path.display()));
        }
        if let Ok(entries) = fs::read_dir(&base) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.ends_with(".mv.db") || name.ends_with(".h2.db") {
                    hints.push(format!(
                        "local H2 store {} is not readable",
                        entry.file_name().to_string_lossy()
                    ));
                }
            }
        }
        let suffix = if hints.is_empty() {
            String::new()
        } else {
            format!(" ({})", hints.join(", "))
        };
        return Err(ImportFailure::new(
            "E_SOURCE_UNSUPPORTED",
            format!(
                "no certified LiteBans SQLite database found at {}{suffix}; export LiteBans to SQLite litebans.db (H2 and MySQL/MariaDB storage are not readable here)",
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
    if config_path.is_file() {
        let _ = read_config_storage(&config_path)?;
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

fn read_config_storage(config_path: &Path) -> Result<Option<String>, ImportFailure> {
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
        return Ok(None);
    };
    for key in ["database", "storage", "storage-method"] {
        if let Some(value) = map.get(Yaml::String(key.to_owned()))
            && let Some(text) = value.as_str()
        {
            return Ok(Some(text.trim().to_ascii_lowercase()));
        }
    }
    Ok(None)
}

fn inspect_source(
    source: &Connection,
    ctx: &ImporterContext<'_>,
) -> Result<SourceMeta, ImportFailure> {
    let table_columns = inspect_schema(source)?;
    for (table, expected) in REQUIRED_TABLES {
        let Some(columns) = table_columns.get(*table) else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("missing required LiteBans table '{table}'"),
            ));
        };
        let expected: BTreeSet<String> = expected.iter().map(|c| (*c).to_owned()).collect();
        if columns != &expected {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "table '{table}' column set {:?} does not match certified LiteBans signature {:?}",
                    columns, expected
                ),
            ));
        }
    }
    for (table, expected) in OPTIONAL_TABLES {
        let Some(columns) = table_columns.get(*table) else {
            continue;
        };
        let expected: BTreeSet<String> = expected.iter().map(|c| (*c).to_owned()).collect();
        if columns != &expected {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "table '{table}' column set {:?} does not match certified LiteBans signature {:?}",
                    columns, expected
                ),
            ));
        }
    }
    let mut known: BTreeSet<&str> = REQUIRED_TABLES.iter().map(|(t, _)| *t).collect();
    for (table, _) in OPTIONAL_TABLES {
        known.insert(table);
    }
    for table in table_columns.keys() {
        if table.starts_with("litebans_") && !known.contains(table.as_str()) {
            return Err(ImportFailure::new(
                "E_UNKNOWN_TABLE",
                format!("LiteBans table '{table}' is outside the certified schema"),
            ));
        }
    }
    let mut identities = load_identity_graph(ctx.source_root)?;
    if table_columns.contains_key("litebans_players") {
        merge_player_identities(source, &mut identities)?;
    }
    Ok(SourceMeta {
        signature: SIGNATURE.to_owned(),
        identities,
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

fn load_identity_graph(source_root: &Path) -> Result<IdentityGraph, ImportFailure> {
    let mut by_name: IdentityGraph = BTreeMap::new();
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
            .entry(name.trim().to_ascii_lowercase())
            .or_default()
            .insert(uuid);
    }
    Ok(by_name)
}

fn merge_player_identities(
    source: &Connection,
    identities: &mut IdentityGraph,
) -> Result<(), ImportFailure> {
    let mut stmt = source
        .prepare("SELECT uuid, name FROM litebans_players ORDER BY uuid")
        .map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_players: {err}"))
        })?;
    let mut rows = stmt.query([]).map_err(|err| {
        ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_players: {err}"))
    })?;
    while let Some(row) = rows.next().map_err(|err| {
        ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_players: {err}"))
    })? {
        let uuid = read_optional_string(row, 0, "litebans_players.uuid")?.ok_or_else(|| {
            ImportFailure::new("E_CORRUPT_TABLE", "litebans_players.uuid is NULL")
        })?;
        let name = read_optional_string(row, 1, "litebans_players.name")?.ok_or_else(|| {
            ImportFailure::new("E_CORRUPT_TABLE", "litebans_players.name is NULL")
        })?;
        let normalized = uuid.trim().to_ascii_lowercase();
        if !is_valid_uuid(&normalized) {
            return Err(ImportFailure::new(
                "E_IDENTITY_INVALID",
                format!("litebans_players has invalid uuid '{uuid}'"),
            ));
        }
        identities
            .entry(name.trim().to_ascii_lowercase())
            .or_default()
            .insert(normalized);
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

fn read_optional_text(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
) -> Result<Option<String>, ImportFailure> {
    let Some(value) = read_optional_string(row, index, label)? else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

fn read_required_string(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
) -> Result<String, ImportFailure> {
    read_optional_string(row, index, label)?
        .ok_or_else(|| ImportFailure::new("E_CORRUPT_TABLE", format!("{label} is NULL")))
}

fn read_i64(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
    table: &str,
    row_id: i64,
) -> Result<i64, ImportFailure> {
    row.get::<_, Option<i64>>(index)
        .map_err(|err| {
            ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("{table} row {row_id} {label}: {err}"),
            )
        })?
        .ok_or_else(|| {
            ImportFailure::new(
                "E_CORRUPT_TABLE",
                format!("{table} row {row_id} {label} is NULL"),
            )
        })
}

fn read_optional_i64(
    row: &rusqlite::Row<'_>,
    index: usize,
    label: &str,
    table: &str,
    row_id: i64,
) -> Result<Option<i64>, ImportFailure> {
    row.get::<_, Option<i64>>(index).map_err(|err| {
        ImportFailure::new(
            "E_CORRUPT_TABLE",
            format!("{table} row {row_id} {label}: {err}"),
        )
    })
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

fn validate_epoch_ms(
    value: i64,
    table: &str,
    row_id: i64,
    column: &str,
) -> Result<i64, ImportFailure> {
    if value <= 0 || value < MIN_EPOCH_MS {
        return Err(ImportFailure::new(
            "E_TIMESTAMP_UNIT",
            format!(
                "{table} row {row_id} column '{column}' value {value} is not Unix epoch milliseconds (schema mismatch)"
            ),
        ));
    }
    Ok(value)
}

fn map_expiry(until: i64, table: &str, row_id: i64) -> Result<Option<i64>, ImportFailure> {
    if until == PERMANENT_UNTIL {
        return Ok(None);
    }
    if until < 0 || until == i64::MAX || until < MIN_EPOCH_MS {
        return Err(ImportFailure::new(
            "E_SENTINEL_UNKNOWN",
            format!("{table} row {row_id} has unknown permanent/expiry sentinel 'until'={until}"),
        ));
    }
    Ok(Some(until))
}

fn validate_flag(value: i64, table: &str, row_id: i64, column: &str) -> Result<i64, ImportFailure> {
    match value {
        0 | 1 => Ok(value),
        other => Err(ImportFailure::new(
            "E_STATE_INCONSISTENT",
            format!("{table} row {row_id} column '{column}' must be 0 or 1, found {other}"),
        )),
    }
}

fn validate_active_state(
    active: i64,
    expires_at_ms: Option<i64>,
    removed_by_date_ms: Option<i64>,
    table: &str,
    row_id: i64,
    now_ms: i64,
) -> Result<i64, ImportFailure> {
    let active = validate_flag(active, table, row_id, "active")?;
    if active == 1 {
        if let Some(expires) = expires_at_ms
            && expires <= now_ms
        {
            return Err(ImportFailure::new(
                "E_STATE_INCONSISTENT",
                format!("{table} row {row_id} is marked active=1 but expired at {expires} ms"),
            ));
        }
        if let Some(removed) = removed_by_date_ms {
            return Err(ImportFailure::new(
                "E_STATE_INCONSISTENT",
                format!("{table} row {row_id} is marked active=1 but was removed at {removed} ms"),
            ));
        }
    }
    Ok(active)
}

fn validate_removed_date(
    value: Option<i64>,
    table: &str,
    row_id: i64,
) -> Result<Option<i64>, ImportFailure> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value <= 0 {
        return Err(ImportFailure::new(
            "E_SENTINEL_UNKNOWN",
            format!("{table} row {row_id} has unknown removed_by_date sentinel {value}"),
        ));
    }
    validate_epoch_ms(value, table, row_id, "removed_by_date").map(Some)
}

fn validate_ip(
    raw: Option<String>,
    table: &str,
    row_id: i64,
) -> Result<Option<String>, ImportFailure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<IpAddr>()
        .map(|_| Some(trimmed.to_owned()))
        .map_err(|_| {
            ImportFailure::new(
                "E_IDENTITY_INVALID",
                format!("{table} row {row_id} has invalid IP address '{trimmed}'"),
            )
        })
}

fn validate_uuid_opt(
    raw: Option<String>,
    table: &str,
    row_id: i64,
    label: &str,
) -> Result<Option<String>, ImportFailure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.to_ascii_lowercase();
    if !is_valid_uuid(&normalized) {
        return Err(ImportFailure::new(
            "E_IDENTITY_INVALID",
            format!("{table} row {row_id} {label} '{trimmed}' is not a canonical UUID"),
        ));
    }
    Ok(Some(normalized))
}

fn is_console_marker(name: &str) -> bool {
    name.starts_with('#') || name.eq_ignore_ascii_case("console")
}

fn resolve_actor(
    uuid: Option<String>,
    name: Option<String>,
    identities: &IdentityGraph,
    table: &str,
    row_id: i64,
    label: &str,
) -> Result<(Option<String>, Option<String>), ImportFailure> {
    let uuid = validate_uuid_opt(uuid, table, row_id, label)?;
    let name = name
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if let Some(uuid) = uuid {
        return Ok((Some(uuid), name));
    }
    let Some(actor_name) = name.clone() else {
        return Err(ImportFailure::new(
            "E_IDENTITY_INVALID",
            format!("{table} row {row_id} {label} has neither UUID nor name"),
        ));
    };
    if is_console_marker(&actor_name) {
        return Ok((None, Some(actor_name)));
    }
    if let Some(uuids) = identities.get(&actor_name.to_ascii_lowercase()) {
        if uuids.len() == 1 {
            let resolved = uuids.iter().next().expect("single uuid").clone();
            return Ok((Some(resolved), Some(actor_name)));
        }
        if uuids.len() > 1 {
            return Err(ImportFailure::new(
                "E_IDENTITY_CONFLICT",
                format!(
                    "{table} row {row_id} {label} name '{actor_name}' resolves to multiple UUIDs"
                ),
            ));
        }
    }
    Err(ImportFailure::new(
        "E_IDENTITY_UNRESOLVED",
        format!(
            "{table} row {row_id} {label} name '{actor_name}' has no UUID and is not a console marker"
        ),
    ))
}

fn resolve_target_uuid(
    uuid: Option<String>,
    name: Option<&str>,
    identities: &IdentityGraph,
    table: &str,
    row_id: i64,
    allow_name_only: bool,
) -> Result<Option<String>, ImportFailure> {
    if let Some(uuid) = validate_uuid_opt(uuid, table, row_id, "uuid")? {
        return Ok(Some(uuid));
    }
    if allow_name_only
        && let Some(name) = name.map(str::trim).filter(|value| !value.is_empty())
        && let Some(uuids) = identities.get(&name.to_ascii_lowercase())
    {
        if uuids.len() == 1 {
            return Ok(uuids.iter().next().cloned());
        }
        if uuids.len() > 1 {
            return Err(ImportFailure::new(
                "E_IDENTITY_CONFLICT",
                format!("{table} row {row_id} name '{name}' resolves to multiple UUIDs"),
            ));
        }
    }
    if allow_name_only {
        return Ok(None);
    }
    Err(ImportFailure::new(
        "E_IDENTITY_INVALID",
        format!("{table} row {row_id} is missing a canonical UUID"),
    ))
}

fn read_removed_fields(
    row: &rusqlite::Row<'_>,
    idx_uuid: usize,
    idx_name: usize,
    idx_date: usize,
    table: &str,
    row_id: i64,
) -> Result<RemovedFields, ImportFailure> {
    let removed_by_uuid = validate_uuid_opt(
        read_optional_text(row, idx_uuid, "removed_by_uuid")?,
        table,
        row_id,
        "removed_by_uuid",
    )?;
    let removed_by_name = read_optional_text(row, idx_name, "removed_by_name")?;
    let removed_by_date_ms = validate_removed_date(
        read_optional_i64(row, idx_date, "removed_by_date", table, row_id)?,
        table,
        row_id,
    )?;
    Ok((removed_by_uuid, removed_by_name, removed_by_date_ms))
}

fn stream_bans(
    source: &Connection,
    meta: &SourceMeta,
    now_ms: i64,
    mut on_row: impl FnMut(PunishmentRow) -> Result<(), ImportFailure>,
) -> Result<(), ImportFailure> {
    let mut last_id = i64::MIN;
    loop {
        let mut stmt = source
            .prepare(
                "SELECT id, time, until, uuid, ip, reason, banned_by_uuid, banned_by_name,
                        removed_by_uuid, removed_by_name, removed_by_date, ipban, active,
                        server_scope, server_origin, silent
                 FROM litebans_bans WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_bans: {err}"))
            })?;
        let mut rows = stmt.query(params![last_id, BATCH_SIZE]).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_bans: {err}"))
        })?;
        let mut batch = 0usize;
        let mut max_id = last_id;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_bans: {err}"))
        })? {
            let table = "litebans_bans";
            let id = read_i64(row, 0, "id", table, 0)?;
            max_id = max_id.max(id);
            batch += 1;
            let time = read_i64(row, 1, "time", table, id)?;
            let until = read_i64(row, 2, "until", table, id)?;
            let uuid = read_optional_text(row, 3, "uuid")?;
            let ip = read_optional_text(row, 4, "ip")?;
            let reason = read_required_string(row, 5, "reason")?;
            let actor_uuid = read_optional_text(row, 6, "banned_by_uuid")?;
            let actor_name = read_optional_text(row, 7, "banned_by_name")?;
            let (removed_by_uuid, removed_by_name, removed_by_date_ms) =
                read_removed_fields(row, 8, 9, 10, table, id)?;
            let ipban = validate_flag(read_i64(row, 11, "ipban", table, id)?, table, id, "ipban")?;
            let active = read_i64(row, 12, "active", table, id)?;
            let server_scope = read_optional_text(row, 13, "server_scope")?;
            let server_origin = read_optional_text(row, 14, "server_origin")?;
            let silent =
                validate_flag(read_i64(row, 15, "silent", table, id)?, table, id, "silent")?;

            let created_at_ms = validate_epoch_ms(time, table, id, "time")?;
            let expires_at_ms = map_expiry(until, table, id)?;
            let active = validate_active_state(
                active,
                expires_at_ms,
                removed_by_date_ms,
                table,
                id,
                now_ms,
            )?;
            let target_uuid = validate_uuid_opt(uuid, table, id, "uuid")?;
            let target_ip = validate_ip(ip, table, id)?;
            let (actor_uuid, actor_name) = resolve_actor(
                actor_uuid,
                actor_name,
                &meta.identities,
                table,
                id,
                "banned_by",
            )?;

            let kind = if ipban == 1 {
                if target_ip.is_none() {
                    return Err(ImportFailure::new(
                        "E_STATE_INCONSISTENT",
                        format!("{table} row {id} has ipban=1 without a valid ip target"),
                    ));
                }
                PunishmentKind::IpBan
            } else if target_uuid.is_none() {
                if target_ip.is_none() {
                    return Err(ImportFailure::new(
                        "E_IDENTITY_INVALID",
                        format!("{table} row {id} has neither uuid nor ip target"),
                    ));
                }
                PunishmentKind::IpBan
            } else {
                PunishmentKind::Ban
            };

            on_row(PunishmentRow {
                kind,
                source_table: table,
                source_row_id: id,
                target_uuid,
                target_ip,
                reason,
                actor_uuid,
                actor_name,
                created_at_ms,
                expires_at_ms,
                active,
                removed_by_uuid,
                removed_by_name,
                removed_by_date_ms,
                server_scope,
                server_origin,
                silent,
                ipban,
            })?;
        }
        if batch < BATCH_SIZE as usize {
            break;
        }
        last_id = max_id;
    }
    Ok(())
}

fn stream_mutes(
    source: &Connection,
    meta: &SourceMeta,
    now_ms: i64,
    mut on_row: impl FnMut(PunishmentRow) -> Result<(), ImportFailure>,
) -> Result<(), ImportFailure> {
    let mut last_id = i64::MIN;
    loop {
        let mut stmt = source
            .prepare(
                "SELECT id, time, until, uuid, ip, reason, muted_by_uuid, muted_by_name,
                        removed_by_uuid, removed_by_name, removed_by_date, active,
                        server_scope, server_origin, silent
                 FROM litebans_mutes WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_mutes: {err}"))
            })?;
        let mut rows = stmt.query(params![last_id, BATCH_SIZE]).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_mutes: {err}"))
        })?;
        let mut batch = 0usize;
        let mut max_id = last_id;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_mutes: {err}"))
        })? {
            let table = "litebans_mutes";
            let id = read_i64(row, 0, "id", table, 0)?;
            max_id = max_id.max(id);
            batch += 1;
            let time = read_i64(row, 1, "time", table, id)?;
            let until = read_i64(row, 2, "until", table, id)?;
            let uuid = read_optional_text(row, 3, "uuid")?;
            let ip = read_optional_text(row, 4, "ip")?;
            let reason = read_required_string(row, 5, "reason")?;
            let actor_uuid = read_optional_text(row, 6, "muted_by_uuid")?;
            let actor_name = read_optional_text(row, 7, "muted_by_name")?;
            let (removed_by_uuid, removed_by_name, removed_by_date_ms) =
                read_removed_fields(row, 8, 9, 10, table, id)?;
            let active = read_i64(row, 11, "active", table, id)?;
            let server_scope = read_optional_text(row, 12, "server_scope")?;
            let server_origin = read_optional_text(row, 13, "server_origin")?;
            let silent =
                validate_flag(read_i64(row, 14, "silent", table, id)?, table, id, "silent")?;

            let created_at_ms = validate_epoch_ms(time, table, id, "time")?;
            let expires_at_ms = map_expiry(until, table, id)?;
            let active = validate_active_state(
                active,
                expires_at_ms,
                removed_by_date_ms,
                table,
                id,
                now_ms,
            )?;
            let Some(target_uuid) = validate_uuid_opt(uuid, table, id, "uuid")? else {
                return Err(ImportFailure::new(
                    "E_IDENTITY_INVALID",
                    format!("{table} row {id} is missing a canonical UUID"),
                ));
            };
            let target_ip = validate_ip(ip, table, id)?;
            let (actor_uuid, actor_name) = resolve_actor(
                actor_uuid,
                actor_name,
                &meta.identities,
                table,
                id,
                "muted_by",
            )?;

            on_row(PunishmentRow {
                kind: PunishmentKind::Mute,
                source_table: table,
                source_row_id: id,
                target_uuid: Some(target_uuid),
                target_ip,
                reason,
                actor_uuid,
                actor_name,
                created_at_ms,
                expires_at_ms,
                active,
                removed_by_uuid,
                removed_by_name,
                removed_by_date_ms,
                server_scope,
                server_origin,
                silent,
                ipban: 0,
            })?;
        }
        if batch < BATCH_SIZE as usize {
            break;
        }
        last_id = max_id;
    }
    Ok(())
}

fn stream_warnings(
    source: &Connection,
    meta: &SourceMeta,
    now_ms: i64,
    mut on_row: impl FnMut(WarningRow) -> Result<(), ImportFailure>,
) -> Result<(), ImportFailure> {
    let mut last_id = i64::MIN;
    loop {
        let mut stmt = source
            .prepare(
                "SELECT id, time, until, uuid, reason, warned_by_uuid, warned_by_name,
                        removed_by_uuid, removed_by_name, removed_by_date, active,
                        server_scope, server_origin, silent
                 FROM litebans_warnings WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_warnings: {err}"))
            })?;
        let mut rows = stmt.query(params![last_id, BATCH_SIZE]).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_warnings: {err}"))
        })?;
        let mut batch = 0usize;
        let mut max_id = last_id;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_warnings: {err}"))
        })? {
            let table = "litebans_warnings";
            let id = read_i64(row, 0, "id", table, 0)?;
            max_id = max_id.max(id);
            batch += 1;
            let time = read_i64(row, 1, "time", table, id)?;
            let until = read_i64(row, 2, "until", table, id)?;
            let uuid = read_optional_text(row, 3, "uuid")?;
            let reason = read_required_string(row, 4, "reason")?;
            let actor_uuid = read_optional_text(row, 5, "warned_by_uuid")?;
            let actor_name = read_optional_text(row, 6, "warned_by_name")?;
            let (removed_by_uuid, removed_by_name, removed_by_date_ms) =
                read_removed_fields(row, 7, 8, 9, table, id)?;
            let active = read_i64(row, 10, "active", table, id)?;
            let server_scope = read_optional_text(row, 11, "server_scope")?;
            let server_origin = read_optional_text(row, 12, "server_origin")?;
            let silent =
                validate_flag(read_i64(row, 13, "silent", table, id)?, table, id, "silent")?;

            let created_at_ms = validate_epoch_ms(time, table, id, "time")?;
            let expires_at_ms = map_expiry(until, table, id)?;
            let active = validate_active_state(
                active,
                expires_at_ms,
                removed_by_date_ms,
                table,
                id,
                now_ms,
            )?;
            let Some(target_uuid) = validate_uuid_opt(uuid, table, id, "uuid")? else {
                return Err(ImportFailure::new(
                    "E_IDENTITY_INVALID",
                    format!("{table} row {id} is missing a canonical UUID"),
                ));
            };
            let (actor_uuid, actor_name) = resolve_actor(
                actor_uuid,
                actor_name,
                &meta.identities,
                table,
                id,
                "warned_by",
            )?;

            on_row(WarningRow {
                source_row_id: id,
                target_uuid,
                reason,
                actor_uuid,
                actor_name,
                created_at_ms,
                expires_at_ms,
                active,
                removed_by_uuid,
                removed_by_name,
                removed_by_date_ms,
                server_scope,
                server_origin,
                silent,
            })?;
        }
        if batch < BATCH_SIZE as usize {
            break;
        }
        last_id = max_id;
    }
    Ok(())
}

fn stream_kicks(
    source: &Connection,
    meta: &SourceMeta,
    mut on_row: impl FnMut(KickRow) -> Result<(), ImportFailure>,
) -> Result<(), ImportFailure> {
    let mut last_id = i64::MIN;
    loop {
        let mut stmt = source
            .prepare(
                "SELECT id, time, uuid, reason, kicked_by_uuid, kicked_by_name,
                        server_scope, server_origin, silent
                 FROM litebans_kicks WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_kicks: {err}"))
            })?;
        let mut rows = stmt.query(params![last_id, BATCH_SIZE]).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_kicks: {err}"))
        })?;
        let mut batch = 0usize;
        let mut max_id = last_id;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_kicks: {err}"))
        })? {
            let table = "litebans_kicks";
            let id = read_i64(row, 0, "id", table, 0)?;
            max_id = max_id.max(id);
            batch += 1;
            let time = read_i64(row, 1, "time", table, id)?;
            let uuid = read_optional_text(row, 2, "uuid")?;
            let reason = read_required_string(row, 3, "reason")?;
            let actor_uuid = read_optional_text(row, 4, "kicked_by_uuid")?;
            let actor_name = read_optional_text(row, 5, "kicked_by_name")?;
            let server_scope = read_optional_text(row, 6, "server_scope")?;
            let server_origin = read_optional_text(row, 7, "server_origin")?;
            let silent =
                validate_flag(read_i64(row, 8, "silent", table, id)?, table, id, "silent")?;
            let created_at_ms = validate_epoch_ms(time, table, id, "time")?;
            let Some(target_uuid) = validate_uuid_opt(uuid, table, id, "uuid")? else {
                return Err(ImportFailure::new(
                    "E_IDENTITY_INVALID",
                    format!("{table} row {id} is missing a canonical UUID"),
                ));
            };
            let (actor_uuid, actor_name) = resolve_actor(
                actor_uuid,
                actor_name,
                &meta.identities,
                table,
                id,
                "kicked_by",
            )?;
            on_row(KickRow {
                source_row_id: id,
                target_uuid,
                reason,
                actor_uuid,
                actor_name,
                created_at_ms,
                server_scope,
                server_origin,
                silent,
            })?;
        }
        if batch < BATCH_SIZE as usize {
            break;
        }
        last_id = max_id;
    }
    Ok(())
}

fn stream_history(
    source: &Connection,
    meta: &SourceMeta,
    mut on_row: impl FnMut(HistoryRow) -> Result<(), ImportFailure>,
) -> Result<(), ImportFailure> {
    let mut last_id = i64::MIN;
    loop {
        let mut stmt = source
            .prepare(
                "SELECT id, date, uuid, name, ip, action, reason, actor_uuid, actor_name,
                        server_scope, server_origin
                 FROM litebans_history WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(|err| {
                ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_history: {err}"))
            })?;
        let mut rows = stmt.query(params![last_id, BATCH_SIZE]).map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_history: {err}"))
        })?;
        let mut batch = 0usize;
        let mut max_id = last_id;
        while let Some(row) = rows.next().map_err(|err| {
            ImportFailure::new("E_CORRUPT_TABLE", format!("read litebans_history: {err}"))
        })? {
            let table = "litebans_history";
            let id = read_i64(row, 0, "id", table, 0)?;
            max_id = max_id.max(id);
            batch += 1;
            let date = read_i64(row, 1, "date", table, id)?;
            let uuid = read_optional_text(row, 2, "uuid")?;
            let name = read_optional_text(row, 3, "name")?;
            let ip = read_optional_text(row, 4, "ip")?;
            let action = read_required_string(row, 5, "action")?;
            let action = action.trim().to_owned();
            if action.is_empty() {
                return Err(ImportFailure::new(
                    "E_CORRUPT_TABLE",
                    format!("{table} row {id} has empty action"),
                ));
            }
            let reason = read_required_string(row, 6, "reason")?;
            let actor_uuid = read_optional_text(row, 7, "actor_uuid")?;
            let actor_name = read_optional_text(row, 8, "actor_name")?;
            let server_scope = read_optional_text(row, 9, "server_scope")?;
            let server_origin = read_optional_text(row, 10, "server_origin")?;

            let occurred_at_ms = validate_epoch_ms(date, table, id, "date")?;
            let target_uuid =
                resolve_target_uuid(uuid, name.as_deref(), &meta.identities, table, id, true)?;
            let target_ip = validate_ip(ip, table, id)?;
            let (actor_uuid, actor_name) =
                resolve_actor(actor_uuid, actor_name, &meta.identities, table, id, "actor")?;
            on_row(HistoryRow {
                source_row_id: id,
                target_uuid,
                target_name: name,
                target_ip,
                action_type: action,
                reason,
                actor_uuid,
                actor_name,
                occurred_at_ms,
                server_scope,
                server_origin,
            })?;
        }
        if batch < BATCH_SIZE as usize {
            break;
        }
        last_id = max_id;
    }
    Ok(())
}

fn scan_counts(
    source: &Connection,
    meta: &SourceMeta,
    now_ms: i64,
) -> Result<(Counts, Vec<ActiveBan>), ImportFailure> {
    let mut counts = Counts::default();
    let mut active_bans = Vec::new();
    stream_bans(source, meta, now_ms, |row| {
        match row.kind {
            PunishmentKind::Ban => counts.bans += 1,
            PunishmentKind::IpBan => counts.ipbans += 1,
            PunishmentKind::Mute => counts.mutes += 1,
        }
        if row.expires_at_ms.is_some() {
            counts.temporary += 1;
        } else {
            counts.permanent += 1;
        }
        if row.active == 1 {
            counts.active += 1;
            if matches!(row.kind, PunishmentKind::Ban | PunishmentKind::IpBan) {
                let (is_ip, key) = if row.kind == PunishmentKind::IpBan {
                    (
                        true,
                        row.target_ip.clone().expect("validated ipban target ip"),
                    )
                } else {
                    (
                        false,
                        row.target_uuid.clone().expect("validated ban target uuid"),
                    )
                };
                active_bans.push(ActiveBan { is_ip, key });
            }
        }
        Ok(())
    })?;
    stream_mutes(source, meta, now_ms, |row| {
        counts.mutes += 1;
        if row.expires_at_ms.is_some() {
            counts.temporary += 1;
        } else {
            counts.permanent += 1;
        }
        if row.active == 1 {
            counts.active += 1;
        }
        Ok(())
    })?;
    stream_warnings(source, meta, now_ms, |row| {
        counts.warnings += 1;
        if row.expires_at_ms.is_some() {
            counts.temporary += 1;
        } else {
            counts.permanent += 1;
        }
        if row.active == 1 {
            counts.active += 1;
        }
        Ok(())
    })?;
    stream_kicks(source, meta, |_| {
        counts.kicks += 1;
        Ok(())
    })?;
    stream_history(source, meta, |_| {
        counts.history += 1;
        Ok(())
    })?;
    Ok((counts, active_bans))
}

fn write_target(
    source: &Connection,
    meta: &SourceMeta,
    now_ms: i64,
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
         CREATE TABLE punishments (
           id INTEGER PRIMARY KEY,
           kind TEXT NOT NULL CHECK (kind IN ('ban', 'ipban', 'mute')),
           target_uuid TEXT,
           target_ip TEXT,
           reason TEXT NOT NULL,
           actor_uuid TEXT,
           actor_name TEXT,
           created_at_ms INTEGER NOT NULL,
           expires_at_ms INTEGER,
           active INTEGER NOT NULL CHECK (active IN (0, 1)),
           removed_by_uuid TEXT,
           removed_by_name TEXT,
           removed_by_date_ms INTEGER,
           server_scope TEXT,
           server_origin TEXT,
           silent INTEGER NOT NULL CHECK (silent IN (0, 1)),
           ipban INTEGER NOT NULL CHECK (ipban IN (0, 1)),
           source_table TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (source_table, source_row_id)
         );
         CREATE INDEX punishments_kind_target ON punishments (kind, target_uuid, target_ip, active);
         CREATE TABLE warnings (
           id INTEGER PRIMARY KEY,
           target_uuid TEXT NOT NULL,
           reason TEXT NOT NULL,
           actor_uuid TEXT,
           actor_name TEXT,
           created_at_ms INTEGER NOT NULL,
           expires_at_ms INTEGER,
           active INTEGER NOT NULL CHECK (active IN (0, 1)),
           removed_by_uuid TEXT,
           removed_by_name TEXT,
           removed_by_date_ms INTEGER,
           server_scope TEXT,
           server_origin TEXT,
           silent INTEGER NOT NULL CHECK (silent IN (0, 1)),
           source_row_id TEXT NOT NULL UNIQUE,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE kicks (
           id INTEGER PRIMARY KEY,
           target_uuid TEXT NOT NULL,
           reason TEXT NOT NULL,
           actor_uuid TEXT,
           actor_name TEXT,
           created_at_ms INTEGER NOT NULL,
           server_scope TEXT,
           server_origin TEXT,
           silent INTEGER NOT NULL CHECK (silent IN (0, 1)),
           source_row_id TEXT NOT NULL UNIQUE,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE history (
           id INTEGER PRIMARY KEY,
           target_uuid TEXT,
           target_name TEXT,
           target_ip TEXT,
           action_type TEXT NOT NULL,
           reason TEXT NOT NULL,
           actor_name TEXT,
           actor_uuid TEXT,
           occurred_at_ms INTEGER NOT NULL,
           server_scope TEXT,
           server_origin TEXT,
           source_row_id TEXT NOT NULL UNIQUE,
           source_system TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE INDEX history_target ON history (target_uuid, occurred_at_ms);",
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("create target schema: {err}")))?;

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin meta tx: {err}")))?;
        for (key, value) in [
            ("schema_version", TARGET_SCHEMA_VERSION.to_owned()),
            ("source_schema", meta.signature.clone()),
            ("source_version", SOURCE_VERSION.to_owned()),
        ] {
            tx.execute(
                "INSERT INTO meta (key, value, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![key, value, SOURCE_SYSTEM, "meta", ctx.run_id],
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("write meta '{key}': {err}")))?;
        }
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit meta: {err}")))?;
    }

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin bans tx: {err}")))?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO punishments (kind, target_uuid, target_ip, reason, actor_uuid, actor_name,
                   created_at_ms, expires_at_ms, active, removed_by_uuid, removed_by_name,
                   removed_by_date_ms, server_scope, server_origin, silent, ipban,
                   source_table, source_row_id, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("prepare bans insert: {err}")))?;
        stream_bans(source, meta, now_ms, |row| {
            stmt.execute(params![
                row.kind.as_str(),
                row.target_uuid,
                row.target_ip,
                row.reason,
                row.actor_uuid,
                row.actor_name,
                row.created_at_ms,
                row.expires_at_ms,
                row.active,
                row.removed_by_uuid,
                row.removed_by_name,
                row.removed_by_date_ms,
                row.server_scope,
                row.server_origin,
                row.silent,
                row.ipban,
                row.source_table,
                row.source_row_id.to_string(),
                SOURCE_SYSTEM,
                ctx.run_id
            ])
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write litebans_bans row {}: {err}", row.source_row_id),
                )
            })?;
            Ok(())
        })?;
        drop(stmt);
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit bans: {err}")))?;
    }

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin mutes tx: {err}")))?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO punishments (kind, target_uuid, target_ip, reason, actor_uuid, actor_name,
                   created_at_ms, expires_at_ms, active, removed_by_uuid, removed_by_name,
                   removed_by_date_ms, server_scope, server_origin, silent, ipban,
                   source_table, source_row_id, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("prepare mutes insert: {err}")))?;
        stream_mutes(source, meta, now_ms, |row| {
            stmt.execute(params![
                row.kind.as_str(),
                row.target_uuid,
                row.target_ip,
                row.reason,
                row.actor_uuid,
                row.actor_name,
                row.created_at_ms,
                row.expires_at_ms,
                row.active,
                row.removed_by_uuid,
                row.removed_by_name,
                row.removed_by_date_ms,
                row.server_scope,
                row.server_origin,
                row.silent,
                row.ipban,
                row.source_table,
                row.source_row_id.to_string(),
                SOURCE_SYSTEM,
                ctx.run_id
            ])
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write litebans_mutes row {}: {err}", row.source_row_id),
                )
            })?;
            Ok(())
        })?;
        drop(stmt);
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit mutes: {err}")))?;
    }

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin warnings tx: {err}")))?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO warnings (target_uuid, reason, actor_uuid, actor_name, created_at_ms,
                   expires_at_ms, active, removed_by_uuid, removed_by_name, removed_by_date_ms,
                   server_scope, server_origin, silent, source_row_id, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("prepare warnings insert: {err}")))?;
        stream_warnings(source, meta, now_ms, |row| {
            stmt.execute(params![
                row.target_uuid,
                row.reason,
                row.actor_uuid,
                row.actor_name,
                row.created_at_ms,
                row.expires_at_ms,
                row.active,
                row.removed_by_uuid,
                row.removed_by_name,
                row.removed_by_date_ms,
                row.server_scope,
                row.server_origin,
                row.silent,
                row.source_row_id.to_string(),
                SOURCE_SYSTEM,
                ctx.run_id
            ])
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write litebans_warnings row {}: {err}", row.source_row_id),
                )
            })?;
            Ok(())
        })?;
        drop(stmt);
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit warnings: {err}")))?;
    }

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin kicks tx: {err}")))?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO kicks (target_uuid, reason, actor_uuid, actor_name, created_at_ms,
                   server_scope, server_origin, silent, source_row_id, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("prepare kicks insert: {err}")))?;
        stream_kicks(source, meta, |row| {
            stmt.execute(params![
                row.target_uuid,
                row.reason,
                row.actor_uuid,
                row.actor_name,
                row.created_at_ms,
                row.server_scope,
                row.server_origin,
                row.silent,
                row.source_row_id.to_string(),
                SOURCE_SYSTEM,
                ctx.run_id
            ])
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write litebans_kicks row {}: {err}", row.source_row_id),
                )
            })?;
            Ok(())
        })?;
        drop(stmt);
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit kicks: {err}")))?;
    }

    {
        let tx = conn
            .transaction()
            .map_err(|err| ImportFailure::new("E_IO", format!("begin history tx: {err}")))?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO history (target_uuid, target_name, target_ip, action_type, reason,
                   actor_name, actor_uuid, occurred_at_ms, server_scope, server_origin,
                   source_row_id, source_system, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("prepare history insert: {err}")))?;
        stream_history(source, meta, |row| {
            stmt.execute(params![
                row.target_uuid,
                row.target_name,
                row.target_ip,
                row.action_type,
                row.reason,
                row.actor_name,
                row.actor_uuid,
                row.occurred_at_ms,
                row.server_scope,
                row.server_origin,
                row.source_row_id.to_string(),
                SOURCE_SYSTEM,
                ctx.run_id
            ])
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write litebans_history row {}: {err}", row.source_row_id),
                )
            })?;
            Ok(())
        })?;
        drop(stmt);
        tx.commit()
            .map_err(|err| ImportFailure::new("E_IO", format!("commit history: {err}")))?;
    }

    Ok(())
}

fn verify_parity(target: &Path, counts: &Counts) -> Result<(), ImportFailure> {
    let conn =
        Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("open staged target {}: {err}", target.display()),
            )
        })?;
    let scalar = |sql: &str| -> Result<i64, ImportFailure> {
        conn.query_row(sql, [], |row| row.get(0))
            .map_err(|err| ImportFailure::new("E_IO", format!("verify target: {err}")))
    };
    let expected = [
        (
            "punishments total",
            scalar("SELECT COUNT(*) FROM punishments")?,
            counts.bans + counts.ipbans + counts.mutes,
        ),
        (
            "punishments kind='ban'",
            scalar("SELECT COUNT(*) FROM punishments WHERE kind = 'ban'")?,
            counts.bans,
        ),
        (
            "punishments kind='ipban'",
            scalar("SELECT COUNT(*) FROM punishments WHERE kind = 'ipban'")?,
            counts.ipbans,
        ),
        (
            "punishments kind='mute'",
            scalar("SELECT COUNT(*) FROM punishments WHERE kind = 'mute'")?,
            counts.mutes,
        ),
        (
            "warnings",
            scalar("SELECT COUNT(*) FROM warnings")?,
            counts.warnings,
        ),
        ("kicks", scalar("SELECT COUNT(*) FROM kicks")?, counts.kicks),
        (
            "history",
            scalar("SELECT COUNT(*) FROM history")?,
            counts.history,
        ),
        (
            "active rows",
            scalar(
                "SELECT (SELECT COUNT(*) FROM punishments WHERE active = 1)
                      + (SELECT COUNT(*) FROM warnings WHERE active = 1)",
            )?,
            counts.active,
        ),
        (
            "temporary rows",
            scalar(
                "SELECT (SELECT COUNT(*) FROM punishments WHERE expires_at_ms IS NOT NULL)
                      + (SELECT COUNT(*) FROM warnings WHERE expires_at_ms IS NOT NULL)",
            )?,
            counts.temporary,
        ),
        (
            "permanent rows",
            scalar(
                "SELECT (SELECT COUNT(*) FROM punishments WHERE expires_at_ms IS NULL)
                      + (SELECT COUNT(*) FROM warnings WHERE expires_at_ms IS NULL)",
            )?,
            counts.permanent,
        ),
    ];
    for (label, actual, want) in expected {
        if actual < 0 || actual as u64 != want {
            return Err(ImportFailure::new(
                "E_PARITY_MISMATCH",
                format!("LiteBans target '{label}' has {actual} row(s); source has {want}"),
            ));
        }
    }
    let missing_provenance = scalar(
        "SELECT (SELECT COUNT(*) FROM punishments WHERE source_system != 'litebans' OR source_row_id = '' OR import_run_id = '')
              + (SELECT COUNT(*) FROM warnings WHERE source_system != 'litebans' OR source_row_id = '' OR import_run_id = '')
              + (SELECT COUNT(*) FROM kicks WHERE source_system != 'litebans' OR source_row_id = '' OR import_run_id = '')
              + (SELECT COUNT(*) FROM history WHERE source_system != 'litebans' OR source_row_id = '' OR import_run_id = '')",
    )?;
    if missing_provenance != 0 {
        return Err(ImportFailure::new(
            "E_PARITY_MISMATCH",
            format!("{missing_provenance} imported LiteBans row(s) are missing provenance"),
        ));
    }
    Ok(())
}

fn read_existing_list(path: &Path) -> Result<Vec<serde_json::Value>, ImportFailure> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("malformed {}: {err}", path.display()),
        )
    })?;
    let Some(entries) = value.as_array() else {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} must contain a JSON array", path.display()),
        ));
    };
    Ok(entries.clone())
}

fn list_key(entry: &serde_json::Value, is_ip: bool) -> Option<String> {
    let field = if is_ip { "ip" } else { "uuid" };
    entry
        .get(field)
        .and_then(|value| value.as_str())
        .map(|value| {
            if is_ip {
                value.trim().to_owned()
            } else {
                value.trim().to_ascii_lowercase()
            }
        })
}

fn vanilla_conflicts(
    source_root: &Path,
    active: &[ActiveBan],
) -> Result<Vec<Diagnostic>, ImportFailure> {
    let players = read_existing_list(&source_root.join("banned-players.json"))?;
    let ips = read_existing_list(&source_root.join("banned-ips.json"))?;
    let player_keys: BTreeSet<String> = players
        .iter()
        .filter_map(|entry| list_key(entry, false))
        .collect();
    let ip_keys: BTreeSet<String> = ips
        .iter()
        .filter_map(|entry| list_key(entry, true))
        .collect();
    let mut warnings = Vec::new();
    for entry in active {
        let (file, keys) = if entry.is_ip {
            ("banned-ips.json", &ip_keys)
        } else {
            ("banned-players.json", &player_keys)
        };
        if keys.contains(&entry.key) {
            warnings.push(
                Diagnostic::new(
                    "W_LITEBANS_VANILLA_CONFLICT",
                    format!(
                        "active LiteBans punishment for {} conflicts with existing vanilla entry; existing entry preserved",
                        entry.key
                    ),
                )
                .with_location(file),
            );
        }
    }
    Ok(warnings)
}

fn merge_vanilla_lists(target: &Path, stage_root: &Path) -> Result<Vec<String>, ImportFailure> {
    let conn =
        Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("open staged target {}: {err}", target.display()),
            )
        })?;
    let rows: Vec<StagedPunishment> = {
        let mut stmt = conn
            .prepare(
                "SELECT kind, target_uuid, target_ip, reason, expires_at_ms, created_at_ms
                 FROM punishments
                 WHERE active = 1 AND kind IN ('ban', 'ipban')
                 ORDER BY kind, COALESCE(target_uuid, target_ip), created_at_ms, id",
            )
            .map_err(|err| ImportFailure::new("E_IO", format!("read staged punishments: {err}")))?;
        let mapped = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .map_err(|err| ImportFailure::new("E_IO", format!("read staged punishments: {err}")))?;
        mapped
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| ImportFailure::new("E_IO", format!("read staged punishments: {err}")))?
    };

    let mut players = BTreeMap::new();
    let mut ips = BTreeMap::new();
    for (kind, uuid, ip, reason, expires, created) in rows {
        if kind == "ipban" {
            if let Some(ip) = ip {
                ips.insert(ip, vanilla_entry(Some("ip"), &reason, expires, created));
            }
        } else if let Some(uuid) = uuid {
            let mut entry = vanilla_entry(Some("uuid"), &reason, expires, created);
            if let Some(object) = entry.as_object_mut() {
                object.insert("name".to_owned(), serde_json::Value::String(String::new()));
            }
            players.insert(uuid, entry);
        }
    }
    let mut changed = Vec::new();
    if merge_list_file(&stage_root.join("banned-players.json"), false, &players)? {
        changed.push("banned-players.json".to_owned());
    }
    if merge_list_file(&stage_root.join("banned-ips.json"), true, &ips)? {
        changed.push("banned-ips.json".to_owned());
    }
    Ok(changed)
}

fn vanilla_entry(
    key_field: Option<&str>,
    reason: &str,
    expires_at_ms: Option<i64>,
    created_at_ms: i64,
) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    if let Some(field) = key_field {
        object.insert(field.to_owned(), serde_json::Value::String(String::new()));
    }
    object.insert(
        "created".to_owned(),
        serde_json::Value::String(format_epoch_ms_iso(created_at_ms)),
    );
    object.insert(
        "source".to_owned(),
        serde_json::Value::String("LiteBans".to_owned()),
    );
    object.insert(
        "expires".to_owned(),
        serde_json::Value::String(match expires_at_ms {
            Some(ms) => format_epoch_ms_iso(ms),
            None => "forever".to_owned(),
        }),
    );
    object.insert(
        "reason".to_owned(),
        serde_json::Value::String(reason.to_owned()),
    );
    serde_json::Value::Object(object)
}

fn merge_list_file(
    path: &Path,
    is_ip: bool,
    additions: &BTreeMap<String, serde_json::Value>,
) -> Result<bool, ImportFailure> {
    if !path.is_file() {
        return Ok(false);
    }
    let mut entries = read_existing_list(path)?;
    let existing_keys: BTreeSet<String> = entries
        .iter()
        .filter_map(|entry| list_key(entry, is_ip))
        .collect();
    let key_field = if is_ip { "ip" } else { "uuid" };
    let mut changed = false;
    for (key, template) in additions {
        if existing_keys.contains(key) {
            continue;
        }
        let mut entry = template.clone();
        if let Some(object) = entry.as_object_mut() {
            object.insert(key_field.to_owned(), serde_json::Value::String(key.clone()));
        }
        entries.push(entry);
        changed = true;
    }
    if !changed {
        return Ok(false);
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Array(entries)).map_err(|err| {
        ImportFailure::new("E_IO", format!("serialize {}: {err}", path.display()))
    })?;
    fs::write(path, format!("{text}\n"))
        .map_err(|err| ImportFailure::new("E_IO", format!("write {}: {err}", path.display())))?;
    Ok(true)
}

fn format_epoch_ms_iso(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let secs_of_day = seconds.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_validation_accepts_canonical_shape_only() {
        assert!(is_valid_uuid("00000000-0000-0000-0000-000000000a01"));
        assert!(!is_valid_uuid("Alice"));
        assert!(!is_valid_uuid("00000000000000000000000000000a01"));
        assert!(!is_valid_uuid("zzzzzzzz-0000-0000-0000-000000000a01"));
    }

    #[test]
    fn timestamps_must_be_epoch_milliseconds() {
        assert_eq!(
            validate_epoch_ms(1_700_000_000_000, "litebans_bans", 1, "time").unwrap(),
            1_700_000_000_000
        );
        assert_eq!(
            validate_epoch_ms(1_700_000_000, "litebans_bans", 1, "time")
                .unwrap_err()
                .code,
            "E_TIMESTAMP_UNIT"
        );
        assert_eq!(map_expiry(0, "litebans_bans", 1).unwrap(), None);
        assert_eq!(
            map_expiry(1_700_000_000_000, "litebans_bans", 1).unwrap(),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            map_expiry(-1, "litebans_bans", 1).unwrap_err().code,
            "E_SENTINEL_UNKNOWN"
        );
        assert_eq!(
            map_expiry(i64::MAX, "litebans_bans", 1).unwrap_err().code,
            "E_SENTINEL_UNKNOWN"
        );
    }

    #[test]
    fn active_state_consistency_is_enforced() {
        let now = 1_700_000_000_000;
        assert_eq!(
            validate_active_state(1, None, None, "litebans_bans", 1, now).unwrap(),
            1
        );
        assert_eq!(
            validate_active_state(1, Some(now + 1), None, "litebans_bans", 1, now).unwrap(),
            1
        );
        assert_eq!(
            validate_active_state(1, Some(now - 1), None, "litebans_bans", 1, now)
                .unwrap_err()
                .code,
            "E_STATE_INCONSISTENT"
        );
        assert_eq!(
            validate_active_state(1, None, Some(now - 1), "litebans_bans", 1, now)
                .unwrap_err()
                .code,
            "E_STATE_INCONSISTENT"
        );
        assert_eq!(
            validate_active_state(2, None, None, "litebans_bans", 1, now)
                .unwrap_err()
                .code,
            "E_STATE_INCONSISTENT"
        );
    }

    #[test]
    fn iso_timestamps_are_utc_with_milliseconds() {
        assert_eq!(
            format_epoch_ms_iso(1_700_000_000_000),
            "2023-11-14T22:13:20.000Z"
        );
        assert_eq!(
            format_epoch_ms_iso(4_102_444_800_123),
            "2100-01-01T00:00:00.123Z"
        );
    }

    #[test]
    fn ip_and_console_validation() {
        assert!(validate_ip(Some("203.0.113.7".to_owned()), "t", 1).is_ok());
        assert!(validate_ip(Some("2001:db8::1".to_owned()), "t", 1).is_ok());
        assert_eq!(
            validate_ip(Some("not-an-ip".to_owned()), "t", 1)
                .unwrap_err()
                .code,
            "E_IDENTITY_INVALID"
        );
        assert!(is_console_marker("#console"));
        assert!(is_console_marker("CONSOLE"));
        assert!(!is_console_marker("Mod"));
    }
}
