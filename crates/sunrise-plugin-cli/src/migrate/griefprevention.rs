use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value as Json, json};
use serde_yaml::Value as Yaml;

use super::importer::{
    CertifiedImporter, ImportFailure, ImporterAnalysis, ImporterContext, ImporterStageReport,
    PlannedFile,
};
use super::ledger::{FileDigest, sha256_file};
use super::scan::Diagnostic;

pub const IMPORTER_ID: &str = "griefprevention";
pub const TARGET_PATH: &str = "plugins/sunrise-claims/claims.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "griefprevention";
const MAX_COORDINATE: i64 = 30_000_000;

const CLAIM_KEYS: &[&str] = &[
    "id",
    "owner",
    "world",
    "lesserBoundaryCorner",
    "greaterBoundaryCorner",
    "min",
    "max",
    "claimType",
    "parent",
    "subclaims",
    "spawn",
    "resizable",
    "AccessTrust",
    "ContainerTrust",
    "BuildTrust",
    "PermissionTrust",
    "Managers",
    "Manager",
];
const POINT3_KEYS: &[&str] = &["x", "y", "z"];
const SPAWN_KEYS: &[&str] = &["x", "y", "z", "yaw", "pitch"];
const PLAYER_KEYS: &[&str] = &["AccruedClaimBlocks", "BonusClaimBlocks"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TrustLevel {
    Access,
    Container,
    Build,
    Permission,
}

impl TrustLevel {
    fn as_str(self) -> &'static str {
        match self {
            TrustLevel::Access => "access",
            TrustLevel::Container => "container",
            TrustLevel::Build => "build",
            TrustLevel::Permission => "permission",
        }
    }
}

fn trust_key_level(key: &str) -> Option<TrustLevel> {
    match key {
        "AccessTrust" => Some(TrustLevel::Access),
        "ContainerTrust" => Some(TrustLevel::Container),
        "BuildTrust" => Some(TrustLevel::Build),
        "PermissionTrust" | "Managers" | "Manager" => Some(TrustLevel::Permission),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct TrustIr {
    grantee_uuid: Option<String>,
    public: bool,
    level: TrustLevel,
    source_row_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Box3 {
    min_x: i64,
    min_y: i64,
    min_z: i64,
    max_x: i64,
    max_y: i64,
    max_z: i64,
}

impl Box3 {
    fn overlaps(&self, other: &Box3, three_d: bool) -> bool {
        let xz = self.min_x <= other.max_x
            && other.min_x <= self.max_x
            && self.min_z <= other.max_z
            && other.min_z <= self.max_z;
        if !three_d {
            return xz;
        }
        xz && self.min_y <= other.max_y && other.min_y <= self.max_y
    }

    fn contains(&self, other: &Box3) -> bool {
        self.min_x <= other.min_x
            && self.min_y <= other.min_y
            && self.min_z <= other.min_z
            && self.max_x >= other.max_x
            && self.max_y >= other.max_y
            && self.max_z >= other.max_z
    }
}

#[derive(Debug, Clone)]
struct ClaimIr {
    id: i64,
    owner_uuid: Option<String>,
    world: String,
    bounds: Box3,
    claim_type: &'static str,
    parent_id: Option<i64>,
    resizable: bool,
    spawn_json: Option<String>,
    trust: Vec<TrustIr>,
    source_row_id: String,
}

impl ClaimIr {
    fn is_admin(&self) -> bool {
        self.owner_uuid.is_none()
    }

    fn is_three_d(&self) -> bool {
        self.claim_type == "3d"
    }
}

#[derive(Debug, Clone)]
struct PlayerIr {
    uuid: String,
    accrued_blocks: i64,
    bonus_blocks: i64,
    source_row_id: String,
}

#[derive(Debug, Clone, Default)]
struct IdentityGraph {
    by_name: BTreeMap<String, BTreeSet<String>>,
    uuid_names: BTreeMap<String, String>,
}

impl IdentityGraph {
    fn add(&mut self, uuid: &str, name: &str, source: &str) -> Result<(), ImportFailure> {
        let uuid = validate_uuid(uuid, source)?;
        self.by_name
            .entry(name.to_ascii_lowercase())
            .or_default()
            .insert(uuid.clone());
        self.uuid_names
            .entry(uuid)
            .or_insert_with(|| name.to_owned());
        Ok(())
    }

    fn resolve_name(
        &self,
        name: &str,
        label: &str,
        unresolved_code: &str,
    ) -> Result<String, ImportFailure> {
        let Some(uuids) = self.by_name.get(&name.to_ascii_lowercase()) else {
            return Err(ImportFailure::new(
                unresolved_code,
                format!("{label}: name '{name}' cannot be resolved to a UUID"),
            ));
        };
        if uuids.len() != 1 {
            return Err(ImportFailure::new(
                "E_IDENTITY_CONFLICT",
                format!(
                    "{label}: name '{name}' is ambiguous across {} UUID(s)",
                    uuids.len()
                ),
            ));
        }
        Ok(uuids.iter().next().expect("single uuid").clone())
    }
}

struct GriefPreventionIr {
    signature: String,
    worlds: BTreeSet<String>,
    claims: BTreeMap<i64, ClaimIr>,
    players: BTreeMap<String, PlayerIr>,
    warnings: Vec<Diagnostic>,
}

impl GriefPreventionIr {
    fn counts(&self) -> BTreeMap<String, u64> {
        let mut counts = BTreeMap::new();
        counts.insert("worlds".to_owned(), self.worlds.len() as u64);
        counts.insert("claims".to_owned(), self.claims.len() as u64);
        counts.insert(
            "admin_claims".to_owned(),
            self.claims
                .values()
                .filter(|claim| claim.is_admin())
                .count() as u64,
        );
        counts.insert(
            "subdivision_claims".to_owned(),
            self.claims
                .values()
                .filter(|claim| claim.parent_id.is_some())
                .count() as u64,
        );
        let trust_grants: usize = self.claims.values().map(|claim| claim.trust.len()).sum();
        counts.insert("trust_grants".to_owned(), trust_grants as u64);
        let public_grants: usize = self
            .claims
            .values()
            .flat_map(|claim| claim.trust.iter())
            .filter(|grant| grant.public)
            .count();
        counts.insert("public_grants".to_owned(), public_grants as u64);
        counts.insert("players".to_owned(), self.players.len() as u64);
        let accrued: i64 = self
            .players
            .values()
            .map(|player| player.accrued_blocks)
            .sum();
        let bonus: i64 = self
            .players
            .values()
            .map(|player| player.bonus_blocks)
            .sum();
        counts.insert("accrued_claim_blocks".to_owned(), accrued.max(0) as u64);
        counts.insert("bonus_claim_blocks".to_owned(), bonus.max(0) as u64);
        counts.insert("acknowledgements".to_owned(), 0);
        counts
    }

    fn paper_bytes(&self) -> u64 {
        let trust: usize = self.claims.values().map(|claim| claim.trust.len()).sum();
        8192 + 512 * (self.worlds.len() + self.claims.len() + trust + self.players.len()) as u64
    }
}

pub struct GriefPreventionImporter;

impl CertifiedImporter for GriefPreventionImporter {
    fn id(&self) -> &str {
        IMPORTER_ID
    }

    fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure> {
        let ir = load_ir(ctx)?;
        Ok(ImporterAnalysis {
            importer_id: IMPORTER_ID.to_owned(),
            version: self.version().to_owned(),
            schema: Some(ir.signature.clone()),
            status: "planned".to_owned(),
            counts: ir.counts(),
            blockers: Vec::new(),
            warnings: ir.warnings.clone(),
            target_files: vec![PlannedFile {
                path: TARGET_PATH.to_owned(),
                estimated_bytes: ir.paper_bytes(),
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
            schema: Some(ir.signature.clone()),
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

fn locate_data_dir(source_root: &Path) -> PathBuf {
    let modern = source_root.join("plugins").join("GriefPreventionData");
    if modern.exists() {
        return modern;
    }
    source_root.join("plugins").join("GriefPrevention")
}

fn load_ir(ctx: &ImporterContext<'_>) -> Result<GriefPreventionIr, ImportFailure> {
    let base = locate_data_dir(ctx.source_root);
    let claim_data_dir = base.join("ClaimData");
    let player_data_dir = base.join("PlayerData");
    let config_path = base.join("config.yml");

    let has_claim_data_dir = claim_data_dir.is_dir();
    let sqlite_db = find_sqlite_db(&base);
    let config_mode = read_config_mode(&config_path)?;

    if has_claim_data_dir && let Some(db) = sqlite_db.as_ref() {
        return Err(ImportFailure::new(
            "E_CLAIM_STORE_AMBIGUOUS",
            format!(
                "both flat-file ClaimData and SQLite store {} exist under {}; remove or select one store first",
                db.display(),
                base.display()
            ),
        ));
    }
    if !has_claim_data_dir {
        if let Some(db) = sqlite_db {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "GriefPrevention SQLite store {} is not accepted by the certified flat-file importer; use ClaimData flat-file storage or export claims to ClaimData/*.yml",
                    db.display()
                ),
            ));
        }
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "no GriefPrevention ClaimData directory found at {}",
                claim_data_dir.display()
            ),
        ));
    }
    if let Some(mode) = config_mode.as_deref() {
        match mode {
            "0" | "yaml" | "yml" | "flatfile" | "flat-file" | "file" => {}
            "1" | "sqlite" => {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} declares claims.mode='{mode}'; only flat-file ClaimData import is certified (SQLite guidance: export to ClaimData/*.yml)",
                        config_path.display()
                    ),
                ));
            }
            "2" | "mysql" | "mariadb" => {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} declares MySQL/MariaDB claim storage; not certified. Export claims to flat-file ClaimData/*.yml or migrate to SQLite manually",
                        config_path.display()
                    ),
                ));
            }
            other => {
                return Err(ImportFailure::new(
                    "E_CLAIM_STORE_AMBIGUOUS",
                    format!(
                        "{} declares unknown claims.mode='{other}'; cannot determine certified store",
                        config_path.display()
                    ),
                ));
            }
        }
    }

    let identity = build_identity_graph(ctx.source_root)?;
    let mut warnings = Vec::new();
    if config_path.is_file() {
        warnings.push(Diagnostic::new(
            "W_GRIEFPREVENTION_CONFIG_REAUTHOR",
            format!(
                "{} settings are reported for config re-authoring and are not silently mapped",
                config_path.display()
            ),
        ));
    }

    let claim_files = collect_yaml_files(&claim_data_dir, "ClaimData")?;
    if claim_files.is_empty() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} contains no claim .yml files; empty store is ambiguous",
                claim_data_dir.display()
            ),
        ));
    }

    let mut claims: BTreeMap<i64, ClaimIr> = BTreeMap::new();
    let mut worlds: BTreeSet<String> = BTreeSet::new();
    let mut raw_parent_refs: Vec<(i64, i64, String)> = Vec::new();
    let mut raw_subclaim_refs: Vec<(i64, i64, String)> = Vec::new();
    let mut file_claim_ids: BTreeMap<String, i64> = BTreeMap::new();

    for (rel_path, path) in &claim_files {
        let doc = read_yaml_file(path)?;
        let mapping = expect_mapping(&doc, path)?;
        let label = format!("claim file {rel_path}");
        for key in mapping.keys() {
            let Some(key) = key.as_str() else {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} contains a non-string top-level key", path.display()),
                ));
            };
            if !CLAIM_KEYS.contains(&key) {
                return Err(ImportFailure::new(
                    "E_UNKNOWN_CLAIM_FIELD",
                    format!(
                        "{} ({label}) contains unknown claim field '{key}'",
                        path.display()
                    ),
                ));
            }
        }
        let id = parse_claim_id(mapping, path, &label)?;
        let source_row_id = format!("ClaimData/{rel_path}");
        let world = parse_world(mapping, path, &label)?;
        if !ctx
            .scan
            .minecraft
            .worlds
            .iter()
            .any(|known| known == &world)
        {
            return Err(ImportFailure::new(
                "E_WORLD_MISSING",
                format!(
                    "{} ({label}) references world '{world}' which is not among migrated worlds [{}]",
                    path.display(),
                    ctx.scan.minecraft.worlds.join(", ")
                ),
            ));
        }
        worlds.insert(world.clone());
        let (bounds, swapped) = parse_bounds(mapping, &world, path, &label)?;
        if swapped {
            warnings.push(Diagnostic::new(
                "W_GRIEFPREVENTION_SWAPPED_CORNERS",
                format!(
                    "{} ({label}) had swapped boundary corners; normalized to min/max without loss",
                    path.display()
                ),
            ));
        }
        let claim_type = parse_claim_type(mapping, path, &label)?;
        let resizable = parse_resizable(mapping, path, &label)?;
        let spawn_json = parse_spawn(mapping, path, &label)?;
        let owner_uuid = parse_owner(mapping, path, &label, &identity)?;
        let trust = parse_trust(mapping, path, &label, id, &identity)?;
        let parent_id = parse_optional_claim_ref(mapping, "parent", path, &label)?;
        if parent_id == Some(id) {
            return Err(ImportFailure::new(
                "E_SUBDIVISION_CYCLE",
                format!("{} ({label}) declares itself as parent", path.display()),
            ));
        }
        if let Some(parent) = parent_id {
            raw_parent_refs.push((id, parent, path.display().to_string()));
        }
        for sub in parse_subclaims(mapping, path, &label)? {
            if sub == id {
                return Err(ImportFailure::new(
                    "E_SUBDIVISION_CYCLE",
                    format!("{} ({label}) lists itself as a subclaim", path.display()),
                ));
            }
            raw_subclaim_refs.push((sub, id, path.display().to_string()));
        }
        let claim = ClaimIr {
            id,
            owner_uuid,
            world,
            bounds,
            claim_type,
            parent_id,
            resizable,
            spawn_json,
            trust,
            source_row_id,
        };
        if file_claim_ids.insert(rel_path.clone(), id).is_some() {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CLAIM",
                format!("duplicate claim file mapping for id {id}"),
            ));
        }
        if claims.insert(id, claim).is_some() {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CLAIM",
                format!("duplicate claim id {id} across GriefPrevention ClaimData files"),
            ));
        }
    }

    apply_hierarchy(&mut claims, &raw_parent_refs, &raw_subclaim_refs)?;
    validate_claims(&claims)?;

    let mut players: BTreeMap<String, PlayerIr> = BTreeMap::new();
    let has_player_data_dir = player_data_dir.is_dir();
    if has_player_data_dir {
        let player_files = collect_yaml_files(&player_data_dir, "PlayerData")?;
        for (rel_path, path) in &player_files {
            let uuid = Path::new(rel_path)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} has an invalid PlayerData file name", path.display()),
                    )
                })?;
            let uuid = validate_uuid(uuid, &format!("PlayerData/{rel_path}"))?;
            let doc = read_yaml_file(path)?;
            let mapping = expect_mapping(&doc, path)?;
            let label = format!("player file {rel_path}");
            for key in mapping.keys() {
                let Some(key) = key.as_str() else {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} contains a non-string top-level key", path.display()),
                    ));
                };
                if !PLAYER_KEYS.contains(&key) {
                    return Err(ImportFailure::new(
                        "E_UNKNOWN_PLAYER_FIELD",
                        format!(
                            "{} ({label}) contains unknown player field '{key}'",
                            path.display()
                        ),
                    ));
                }
            }
            let accrued_blocks = parse_block_balance(mapping, "AccruedClaimBlocks", path, &label)?;
            let bonus_blocks = parse_block_balance(mapping, "BonusClaimBlocks", path, &label)?;
            let player = PlayerIr {
                uuid: uuid.clone(),
                accrued_blocks,
                bonus_blocks,
                source_row_id: format!("PlayerData/{rel_path}"),
            };
            if players.insert(uuid.clone(), player).is_some() {
                return Err(ImportFailure::new(
                    "E_DUPLICATE_PLAYER",
                    format!("duplicate PlayerData entry for UUID {uuid}"),
                ));
            }
        }
    }

    let mut signature = "griefprevention:16.x:claimdata-yml".to_owned();
    if has_player_data_dir {
        signature.push_str("+playerdata");
    }
    if config_path.is_file() {
        signature.push_str("+config");
    }

    Ok(GriefPreventionIr {
        signature,
        worlds,
        claims,
        players,
        warnings,
    })
}

fn find_sqlite_db(base: &Path) -> Option<PathBuf> {
    for name in ["database.db", "claims.db", "griefprevention.db"] {
        let path = base.join(name);
        if !path.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.starts_with(b"SQLite format 3\0") {
            return Some(path);
        }
    }
    None
}

fn read_config_mode(path: &Path) -> Result<Option<String>, ImportFailure> {
    if !path.is_file() {
        return Ok(None);
    }
    let doc = read_yaml_file(path)?;
    let Some(root) = doc.as_mapping() else {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} must contain a YAML mapping", path.display()),
        ));
    };
    let mut mode_value: Option<&Yaml> = None;
    for container_key in ["Claims", "claims"] {
        if let Some(Yaml::Mapping(inner)) = map_get(root, container_key) {
            for mode_key in ["Mode", "mode"] {
                if let Some(value) = map_get(inner, mode_key) {
                    mode_value = Some(value);
                    break;
                }
            }
        }
        if mode_value.is_some() {
            break;
        }
    }
    let Some(value) = mode_value else {
        return Ok(None);
    };
    match value {
        Yaml::Number(number) => {
            let mode = number.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_CLAIM_STORE_AMBIGUOUS",
                    format!(
                        "{} claims.mode must be an integer or string",
                        path.display()
                    ),
                )
            })?;
            Ok(Some(mode.to_string()))
        }
        Yaml::String(text) => Ok(Some(text.trim().to_ascii_lowercase())),
        _ => Err(ImportFailure::new(
            "E_CLAIM_STORE_AMBIGUOUS",
            format!(
                "{} claims.mode must be an integer or string",
                path.display()
            ),
        )),
    }
}

fn collect_yaml_files(dir: &Path, label: &str) -> Result<Vec<(String, PathBuf)>, ImportFailure> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = fs::read_dir(&current).map_err(|err| {
            ImportFailure::new("E_IO", format!("read {}: {err}", current.display()))
        })?;
        let mut entry_paths: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                ImportFailure::new("E_IO", format!("read {}: {err}", current.display()))
            })?;
            entry_paths.push(entry.path());
        }
        entry_paths.sort();
        for path in entry_paths {
            let meta = fs::symlink_metadata(&path).map_err(|err| {
                ImportFailure::new("E_IO", format!("stat {}: {err}", path.display()))
            })?;
            if meta.is_dir() {
                stack.push(path.clone());
            } else if meta.is_file() {
                let is_yaml = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("yml"));
                if !is_yaml {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} contains unsupported file {}; only .yml is certified in {label}",
                            dir.display(),
                            path.display()
                        ),
                    ));
                }
                let rel = path
                    .strip_prefix(dir)
                    .map_err(|err| ImportFailure::new("E_IO", format!("strip prefix: {err}")))?
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push((rel, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn parse_claim_id(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<i64, ImportFailure> {
    let value = map_get(mapping, "id").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing required field 'id'",
                path.display()
            ),
        )
    })?;
    let id = match value {
        Yaml::Number(number) => number.as_i64(),
        Yaml::String(text) => text.parse::<i64>().ok(),
        _ => None,
    };
    let id = id.ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) field 'id' must be an integer", path.display()),
        )
    })?;
    if id < 0 {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) field 'id' must be non-negative",
                path.display()
            ),
        ));
    }
    Ok(id)
}

fn parse_world(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<String, ImportFailure> {
    let value = map_get(mapping, "world").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing required field 'world'",
                path.display()
            ),
        )
    })?;
    let world = value
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) field 'world' must be a non-empty string",
                    path.display()
                ),
            )
        })?;
    Ok(world.to_owned())
}

fn parse_corner(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<(String, i64, i64, i64), ImportFailure> {
    let value = map_get(mapping, key).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing required corner '{key}'",
                path.display()
            ),
        )
    })?;
    match value {
        Yaml::Mapping(point) => {
            for point_key in point.keys() {
                let Some(point_key) = point_key.as_str() else {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) corner '{key}' has a non-string key",
                            path.display()
                        ),
                    ));
                };
                if !POINT3_KEYS.contains(&point_key) {
                    return Err(ImportFailure::new(
                        "E_UNKNOWN_CLAIM_FIELD",
                        format!(
                            "{} ({label}) corner '{key}' has unknown field '{point_key}'",
                            path.display()
                        ),
                    ));
                }
            }
            let x = parse_coordinate(point, "x", path, label, key)?;
            let y = parse_coordinate(point, "y", path, label, key)?;
            let z = parse_coordinate(point, "z", path, label, key)?;
            Ok((String::new(), x, y, z))
        }
        Yaml::String(text) => parse_corner_string(text, path, label, key),
        _ => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) corner '{key}' must be a mapping or 'world;x;y;z' string",
                path.display()
            ),
        )),
    }
}

fn parse_corner_string(
    text: &str,
    path: &Path,
    label: &str,
    key: &str,
) -> Result<(String, i64, i64, i64), ImportFailure> {
    let mut parts = text.split(';');
    let world = parts.next().unwrap_or_default().to_owned();
    let x = parts.next();
    let y = parts.next();
    let z = parts.next();
    if world.is_empty() || x.is_none() || y.is_none() || z.is_none() || parts.next().is_some() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) corner '{key}' string '{text}' must be 'world;x;y;z'",
                path.display()
            ),
        ));
    }
    let parse = |raw: Option<&str>, axis: &str| -> Result<i64, ImportFailure> {
        let raw = raw.expect("checked");
        let value = raw.parse::<i64>().map_err(|_| {
            ImportFailure::new(
                "E_COORDINATE_INVALID",
                format!(
                    "{} ({label}) corner '{key}' coordinate '{axis}' must be an integer",
                    path.display()
                ),
            )
        })?;
        validate_coordinate(value, path, label, axis)
    };
    Ok((world, parse(x, "x")?, parse(y, "y")?, parse(z, "z")?))
}

fn parse_coordinate(
    mapping: &serde_yaml::Mapping,
    axis: &str,
    path: &Path,
    label: &str,
    corner: &str,
) -> Result<i64, ImportFailure> {
    let value = map_get(mapping, axis).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) corner '{corner}' is missing coordinate '{axis}'",
                path.display()
            ),
        )
    })?;
    let number = match value {
        Yaml::Number(number) => number.as_i64(),
        Yaml::String(text) => text.parse::<i64>().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!(
                "{} ({label}) corner '{corner}' coordinate '{axis}' must be an integer",
                path.display()
            ),
        )
    })?;
    validate_coordinate(number, path, label, axis)
}

fn validate_coordinate(
    value: i64,
    path: &Path,
    label: &str,
    axis: &str,
) -> Result<i64, ImportFailure> {
    if value.abs() > MAX_COORDINATE {
        return Err(ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!(
                "{} ({label}) coordinate '{axis}' value {value} is out of bounds",
                path.display()
            ),
        ));
    }
    Ok(value)
}

fn parse_bounds_pair(
    mapping: &serde_yaml::Mapping,
    first_key: &str,
    second_key: &str,
    world: &str,
    path: &Path,
    label: &str,
) -> Result<(Box3, bool), ImportFailure> {
    let (world_a, ax, ay, az) = parse_corner(mapping, first_key, path, label)?;
    let (world_b, bx, by, bz) = parse_corner(mapping, second_key, path, label)?;
    for (corner_world, key) in [(&world_a, first_key), (&world_b, second_key)] {
        if !corner_world.is_empty() && corner_world != world {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) corner '{key}' world '{corner_world}' does not match claim world '{world}'",
                    path.display()
                ),
            ));
        }
    }
    let swapped = ax > bx || ay > by || az > bz;
    let bounds = Box3 {
        min_x: ax.min(bx),
        min_y: ay.min(by),
        min_z: az.min(bz),
        max_x: ax.max(bx),
        max_y: ay.max(by),
        max_z: az.max(bz),
    };
    Ok((bounds, swapped))
}

fn parse_bounds(
    mapping: &serde_yaml::Mapping,
    world: &str,
    path: &Path,
    label: &str,
) -> Result<(Box3, bool), ImportFailure> {
    let has_lesser = map_get(mapping, "lesserBoundaryCorner").is_some();
    let has_greater = map_get(mapping, "greaterBoundaryCorner").is_some();
    let has_min = map_get(mapping, "min").is_some();
    let has_max = map_get(mapping, "max").is_some();
    let has_lesser_pair = has_lesser && has_greater;
    let has_min_pair = has_min && has_max;
    if (has_lesser || has_greater) && !has_lesser_pair {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) must declare both lesserBoundaryCorner and greaterBoundaryCorner",
                path.display()
            ),
        ));
    }
    if (has_min || has_max) && !has_min_pair {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) must declare both min and max", path.display()),
        ));
    }
    match (has_lesser_pair, has_min_pair) {
        (true, true) => {
            let (first, swapped_a) = parse_bounds_pair(
                mapping,
                "lesserBoundaryCorner",
                "greaterBoundaryCorner",
                world,
                path,
                label,
            )?;
            let (second, swapped_b) = parse_bounds_pair(mapping, "min", "max", world, path, label)?;
            if first != second {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) declares conflicting lesser/greater and min/max boundary boxes",
                        path.display()
                    ),
                ));
            }
            Ok((first, swapped_a || swapped_b))
        }
        (true, false) => parse_bounds_pair(
            mapping,
            "lesserBoundaryCorner",
            "greaterBoundaryCorner",
            world,
            path,
            label,
        ),
        (false, true) => parse_bounds_pair(mapping, "min", "max", world, path, label),
        (false, false) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing boundary corners (lesserBoundaryCorner/greaterBoundaryCorner or min/max)",
                path.display()
            ),
        )),
    }
}

fn parse_claim_type(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<&'static str, ImportFailure> {
    let raw = match map_get(mapping, "claimType") {
        None | Some(Yaml::Null) => return Ok("2d"),
        Some(Yaml::String(text)) => text.to_ascii_lowercase(),
        Some(_) => {
            return Err(ImportFailure::new(
                "E_CLAIM_TYPE_INVALID",
                format!("{} ({label}) claimType must be a string", path.display()),
            ));
        }
    };
    match raw.as_str() {
        "2d" => Ok("2d"),
        "3d" => Ok("3d"),
        other => Err(ImportFailure::new(
            "E_CLAIM_TYPE_INVALID",
            format!(
                "{} ({label}) has unsupported claimType '{other}' (expected 2d or 3d)",
                path.display()
            ),
        )),
    }
}

fn parse_resizable(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<bool, ImportFailure> {
    match map_get(mapping, "resizable") {
        None | Some(Yaml::Null) => Ok(true),
        Some(Yaml::Bool(value)) => Ok(*value),
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) resizable must be a boolean", path.display()),
        )),
    }
}

fn parse_spawn(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<Option<String>, ImportFailure> {
    let value = match map_get(mapping, "spawn") {
        None | Some(Yaml::Null) => return Ok(None),
        Some(value) => value,
    };
    let spawn = value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) spawn must be a mapping", path.display()),
        )
    })?;
    for key in spawn.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) spawn has a non-string key", path.display()),
            ));
        };
        if !SPAWN_KEYS.contains(&key) {
            return Err(ImportFailure::new(
                "E_UNKNOWN_CLAIM_FIELD",
                format!(
                    "{} ({label}) spawn has unknown field '{key}'",
                    path.display()
                ),
            ));
        }
    }
    let mut object = serde_json::Map::new();
    for key in ["x", "y", "z"] {
        let raw = map_get(spawn, key).ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) spawn is missing '{key}'", path.display()),
            )
        })?;
        let number = yaml_number(raw).ok_or_else(|| {
            ImportFailure::new(
                "E_COORDINATE_INVALID",
                format!(
                    "{} ({label}) spawn '{key}' must be a number",
                    path.display()
                ),
            )
        })?;
        object.insert(key.to_owned(), json!(number));
    }
    for key in ["yaw", "pitch"] {
        if let Some(raw) = map_get(spawn, key) {
            let number = yaml_number(raw).ok_or_else(|| {
                ImportFailure::new(
                    "E_COORDINATE_INVALID",
                    format!(
                        "{} ({label}) spawn '{key}' must be a number",
                        path.display()
                    ),
                )
            })?;
            object.insert(key.to_owned(), json!(number));
        }
    }
    Ok(Some(Json::Object(object).to_string()))
}

fn yaml_number(value: &Yaml) -> Option<f64> {
    match value {
        Yaml::Number(number) => number.as_f64(),
        Yaml::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

fn parse_owner(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
    identity: &IdentityGraph,
) -> Result<Option<String>, ImportFailure> {
    let value = map_get(mapping, "owner").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing required field 'owner'",
                path.display()
            ),
        )
    })?;
    let raw = value
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) field 'owner' must be a non-empty string",
                    path.display()
                ),
            )
        })?;
    if raw.eq_ignore_ascii_case("admin") {
        return Ok(None);
    }
    if is_uuid_shape(raw) {
        let uuid = validate_uuid(raw, &format!("{label} owner"))?;
        return Ok(Some(uuid));
    }
    let uuid = identity.resolve_name(raw, &format!("{label} owner"), "E_OWNER_UNRESOLVED")?;
    Ok(Some(uuid))
}

fn parse_trust(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
    claim_id: i64,
    identity: &IdentityGraph,
) -> Result<Vec<TrustIr>, ImportFailure> {
    let mut trust = Vec::new();
    let mut seen: BTreeSet<(Option<String>, bool, TrustLevel)> = BTreeSet::new();
    let mut keys: Vec<String> = mapping
        .keys()
        .filter_map(Yaml::as_str)
        .filter(|key| trust_key_level(key).is_some())
        .map(str::to_owned)
        .collect();
    keys.sort();
    for key in keys {
        let level = trust_key_level(&key).expect("filtered trust key");
        let value = map_get(mapping, &key).expect("present key");
        let entries = match value {
            Yaml::Null => continue,
            Yaml::Sequence(entries) => entries,
            _ => {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) trust field '{key}' must be a list",
                        path.display()
                    ),
                ));
            }
        };
        for entry in entries {
            let raw = entry
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) trust field '{key}' entries must be non-empty strings",
                            path.display()
                        ),
                    )
                })?;
            let (grantee_uuid, public) =
                if raw.eq_ignore_ascii_case("public") || raw.eq_ignore_ascii_case("all") {
                    (None, true)
                } else if is_uuid_shape(raw) {
                    (Some(validate_uuid(raw, &format!("{label} {key}"))?), false)
                } else {
                    (
                        Some(identity.resolve_name(
                            raw,
                            &format!("{label} {key}"),
                            "E_TRUST_UNRESOLVED",
                        )?),
                        false,
                    )
                };
            if !seen.insert((grantee_uuid.clone(), public, level)) {
                return Err(ImportFailure::new(
                    "E_DUPLICATE_TRUST",
                    format!(
                        "{} ({label}) duplicates {} trust entry for '{}'",
                        path.display(),
                        level.as_str(),
                        raw
                    ),
                ));
            }
            let grantee_key = grantee_uuid.as_deref().unwrap_or("public").to_owned();
            trust.push(TrustIr {
                grantee_uuid,
                public,
                level,
                source_row_id: format!(
                    "ClaimData/{claim_id}/trust/{}/{}/{}",
                    key,
                    level.as_str(),
                    grantee_key
                ),
            });
        }
    }
    trust.sort_by(|a, b| {
        (a.level, a.public, a.grantee_uuid.as_deref()).cmp(&(
            b.level,
            b.public,
            b.grantee_uuid.as_deref(),
        ))
    });
    Ok(trust)
}

fn parse_optional_claim_ref(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<Option<i64>, ImportFailure> {
    match map_get(mapping, key) {
        None | Some(Yaml::Null) => Ok(None),
        Some(Yaml::Number(number)) => {
            let id = number.as_i64().filter(|id| *id >= 0).ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) '{key}' must be a non-negative integer",
                        path.display()
                    ),
                )
            })?;
            Ok(Some(id))
        }
        Some(Yaml::String(text)) => {
            let id = text
                .parse::<i64>()
                .ok()
                .filter(|id| *id >= 0)
                .ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) '{key}' must be a non-negative integer",
                            path.display()
                        ),
                    )
                })?;
            Ok(Some(id))
        }
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) '{key}' must be a non-negative integer",
                path.display()
            ),
        )),
    }
}

fn parse_subclaims(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<Vec<i64>, ImportFailure> {
    let value = match map_get(mapping, "subclaims") {
        None | Some(Yaml::Null) => return Ok(Vec::new()),
        Some(value) => value,
    };
    let entries = value.as_sequence().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) subclaims must be a list of ids",
                path.display()
            ),
        )
    })?;
    let mut out = Vec::new();
    for entry in entries {
        let id = match entry {
            Yaml::Number(number) => number.as_i64(),
            Yaml::String(text) => text.parse::<i64>().ok(),
            _ => None,
        }
        .filter(|id| *id >= 0)
        .ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) subclaims entries must be non-negative integers",
                    path.display()
                ),
            )
        })?;
        out.push(id);
    }
    Ok(out)
}

fn apply_hierarchy(
    claims: &mut BTreeMap<i64, ClaimIr>,
    parent_refs: &[(i64, i64, String)],
    subclaim_refs: &[(i64, i64, String)],
) -> Result<(), ImportFailure> {
    let mut assigned: BTreeMap<i64, i64> = BTreeMap::new();
    for (claim_id, parent_id, location) in parent_refs
        .iter()
        .map(|(child, parent, loc)| (*child, *parent, loc.clone()))
        .chain(
            subclaim_refs
                .iter()
                .map(|(child, parent, loc)| (*child, *parent, loc.clone())),
        )
    {
        if let Some(existing) = assigned.get(&claim_id) {
            if *existing != parent_id {
                return Err(ImportFailure::new(
                    "E_SUBDIVISION_CONFLICT",
                    format!(
                        "claim {claim_id} declares conflicting parents {existing} and {parent_id} ({location})"
                    ),
                ));
            }
        } else {
            assigned.insert(claim_id, parent_id);
        }
    }
    for (claim_id, parent_id) in assigned {
        let Some(parent) = claims.get(&parent_id) else {
            return Err(ImportFailure::new(
                "E_SUBDIVISION_ORPHAN",
                format!("claim {claim_id} references missing parent claim {parent_id}"),
            ));
        };
        let parent_world = parent.world.clone();
        let Some(claim) = claims.get(&claim_id) else {
            return Err(ImportFailure::new(
                "E_SUBDIVISION_ORPHAN",
                format!("claim {claim_id} referenced as subclaim does not exist"),
            ));
        };
        if claim.world != parent_world {
            return Err(ImportFailure::new(
                "E_SUBDIVISION_ORPHAN",
                format!(
                    "claim {claim_id} in world '{}' references parent {parent_id} in world '{parent_world}'",
                    claim.world
                ),
            ));
        }
        let child_bounds = claim.bounds;
        let parent_bounds = parent.bounds;
        if !parent_bounds.contains(&child_bounds) {
            return Err(ImportFailure::new(
                "E_SUBDIVISION_OUTSIDE_PARENT",
                format!(
                    "claim {claim_id} boundary is not contained within parent claim {parent_id}"
                ),
            ));
        }
        claims.get_mut(&claim_id).expect("claim exists").parent_id = Some(parent_id);
    }
    let keys: Vec<i64> = claims.keys().copied().collect();
    for start in &keys {
        let mut visited: BTreeSet<i64> = BTreeSet::new();
        let mut current = *start;
        while let Some(parent_id) = claims.get(&current).and_then(|claim| claim.parent_id) {
            if !visited.insert(current) {
                return Err(ImportFailure::new(
                    "E_SUBDIVISION_CYCLE",
                    format!("claim {start} parent chain contains a cycle at claim {current}"),
                ));
            }
            current = parent_id;
        }
    }
    Ok(())
}

fn validate_claims(claims: &BTreeMap<i64, ClaimIr>) -> Result<(), ImportFailure> {
    let values: Vec<&ClaimIr> = claims.values().collect();
    for (index, first) in values.iter().enumerate() {
        for second in values.iter().skip(index + 1) {
            if first.world != second.world {
                continue;
            }
            let three_d = first.is_three_d() && second.is_three_d();
            if !first.bounds.overlaps(&second.bounds, three_d) {
                continue;
            }
            let first_ancestor = is_ancestor(claims, second.id, first.id);
            let second_ancestor = is_ancestor(claims, first.id, second.id);
            if first_ancestor || second_ancestor {
                continue;
            }
            return Err(ImportFailure::new(
                "E_CLAIM_OVERLAP",
                format!(
                    "claims {} and {} in world '{}' overlap without a valid parent/subdivision hierarchy",
                    first.id, second.id, first.world
                ),
            ));
        }
    }
    Ok(())
}

fn is_ancestor(claims: &BTreeMap<i64, ClaimIr>, ancestor: i64, descendant: i64) -> bool {
    let mut current = descendant;
    let mut visited: BTreeSet<i64> = BTreeSet::new();
    while let Some(claim) = claims.get(&current) {
        if !visited.insert(current) {
            return false;
        }
        let Some(parent) = claim.parent_id else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
    false
}

fn parse_block_balance(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<i64, ImportFailure> {
    let value = map_get(mapping, key).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) is missing required field '{key}'",
                path.display()
            ),
        )
    })?;
    let amount = match value {
        Yaml::Number(number) => number.as_i64(),
        Yaml::String(text) => text.parse::<i64>().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        ImportFailure::new(
            "E_INVALID_PLAYER_BALANCE",
            format!(
                "{} ({label}) field '{key}' must be an integer",
                path.display()
            ),
        )
    })?;
    if amount < 0 {
        return Err(ImportFailure::new(
            "E_INVALID_PLAYER_BALANCE",
            format!(
                "{} ({label}) field '{key}' must be non-negative, got {amount}",
                path.display()
            ),
        ));
    }
    Ok(amount)
}

fn build_identity_graph(source_root: &Path) -> Result<IdentityGraph, ImportFailure> {
    let mut graph = IdentityGraph::default();
    for list in [
        "usercache.json",
        "ops.json",
        "whitelist.json",
        "banned-players.json",
    ] {
        let path = source_root.join(list);
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
        let value: Json = serde_json::from_str(&text).map_err(|err| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("malformed {}: {err}", path.display()),
            )
        })?;
        let entries = value.as_array().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} must contain a JSON array", path.display()),
            )
        })?;
        for entry in entries {
            let uuid = entry.get("uuid").and_then(Json::as_str).ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} entry missing string 'uuid'", path.display()),
                )
            })?;
            let name = entry.get("name").and_then(Json::as_str).ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} entry missing string 'name'", path.display()),
                )
            })?;
            if name.is_empty() {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} entry has empty 'name'", path.display()),
                ));
            }
            graph.add(uuid, name, list)?;
        }
    }
    Ok(graph)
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

fn expect_mapping<'a>(
    value: &'a Yaml,
    path: &Path,
) -> Result<&'a serde_yaml::Mapping, ImportFailure> {
    value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} must contain a YAML mapping", path.display()),
        )
    })
}

fn map_get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Yaml> {
    map.get(Yaml::String(key.to_owned()))
}

fn is_uuid_shape(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

fn validate_uuid(uuid: &str, source: &str) -> Result<String, ImportFailure> {
    if !is_uuid_shape(uuid) || uuid == "00000000-0000-0000-0000-000000000000" {
        return Err(ImportFailure::new(
            "E_INVALID_UUID",
            format!("invalid UUID '{uuid}' in '{source}'"),
        ));
    }
    Ok(uuid.to_ascii_lowercase())
}

fn write_target_sqlite(
    ir: &GriefPreventionIr,
    ctx: &ImporterContext<'_>,
) -> Result<(), ImportFailure> {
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
           key TEXT PRIMARY KEY,
           value TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE worlds (
           id INTEGER PRIMARY KEY,
           name TEXT NOT NULL UNIQUE,
           folder TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE claims (
           id INTEGER PRIMARY KEY,
           owner_uuid TEXT,
           world_id INTEGER NOT NULL REFERENCES worlds(id),
           min_x INTEGER NOT NULL,
           min_y INTEGER NOT NULL,
           min_z INTEGER NOT NULL,
           max_x INTEGER NOT NULL,
           max_y INTEGER NOT NULL,
           max_z INTEGER NOT NULL,
           type TEXT NOT NULL CHECK (type IN ('2d', '3d')),
           parent_id INTEGER REFERENCES claims(id),
           resizable INTEGER NOT NULL CHECK (resizable IN (0, 1)),
           spawn_json TEXT,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE claim_trust (
           id INTEGER PRIMARY KEY,
           claim_id INTEGER NOT NULL REFERENCES claims(id),
           grantee_uuid TEXT,
           public INTEGER NOT NULL CHECK (public IN (0, 1)),
           level TEXT NOT NULL CHECK (level IN ('access', 'container', 'build', 'permission')),
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           CHECK ((public = 1 AND grantee_uuid IS NULL) OR (public = 0 AND grantee_uuid IS NOT NULL))
         );
         CREATE UNIQUE INDEX claim_trust_unique
           ON claim_trust (claim_id, level, COALESCE(grantee_uuid, ''), public);
         CREATE TABLE player_claim_blocks (
           uuid TEXT PRIMARY KEY,
           accrued_blocks INTEGER NOT NULL CHECK (accrued_blocks >= 0),
           bonus_blocks INTEGER NOT NULL CHECK (bonus_blocks >= 0),
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );",
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("create target schema: {err}")))?;

    let tx = conn
        .transaction()
        .map_err(|err| ImportFailure::new("E_IO", format!("begin target tx: {err}")))?;
    for (key, value) in [
        ("schema_version", TARGET_SCHEMA_VERSION),
        ("source_schema", ir.signature.as_str()),
    ] {
        tx.execute(
            "INSERT INTO meta (key, value, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![key, value, SOURCE_SYSTEM, "meta", ctx.run_id],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write meta '{key}': {err}")))?;
    }
    let world_ids: BTreeMap<String, i64> = ir
        .worlds
        .iter()
        .enumerate()
        .map(|(index, world)| (world.clone(), index as i64 + 1))
        .collect();
    for (world, world_id) in &world_ids {
        tx.execute(
            "INSERT INTO worlds (id, name, folder, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                world_id,
                world,
                world,
                SOURCE_SYSTEM,
                format!("worlds/{world}"),
                ctx.run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write world '{world}': {err}")))?;
    }
    let mut trust_id = 0i64;
    for claim in ir.claims.values() {
        let world_id = *world_ids
            .get(&claim.world)
            .expect("claim world must be registered");
        if let Some(parent_id) = claim.parent_id {
            debug_assert!(ir.claims.contains_key(&parent_id));
        }
        tx.execute(
            "INSERT INTO claims (id, owner_uuid, world_id, min_x, min_y, min_z, max_x, max_y, max_z, type, parent_id, resizable, spawn_json, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            rusqlite::params![
                claim.id,
                claim.owner_uuid,
                world_id,
                claim.bounds.min_x,
                claim.bounds.min_y,
                claim.bounds.min_z,
                claim.bounds.max_x,
                claim.bounds.max_y,
                claim.bounds.max_z,
                claim.claim_type,
                claim.parent_id,
                if claim.resizable { 1 } else { 0 },
                claim.spawn_json,
                SOURCE_SYSTEM,
                claim.source_row_id,
                ctx.run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write claim {}: {err}", claim.id)))?;
        for grant in &claim.trust {
            trust_id += 1;
            tx.execute(
                "INSERT INTO claim_trust (id, claim_id, grantee_uuid, public, level, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    trust_id,
                    claim.id,
                    grant.grantee_uuid,
                    if grant.public { 1 } else { 0 },
                    grant.level.as_str(),
                    SOURCE_SYSTEM,
                    grant.source_row_id,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!("write trust grant for claim {}: {err}", claim.id),
                )
            })?;
        }
    }
    for player in ir.players.values() {
        tx.execute(
            "INSERT INTO player_claim_blocks (uuid, accrued_blocks, bonus_blocks, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                player.uuid,
                player.accrued_blocks,
                player.bonus_blocks,
                SOURCE_SYSTEM,
                player.source_row_id,
                ctx.run_id
            ],
        )
        .map_err(|err| {
            ImportFailure::new("E_IO", format!("write player blocks '{}': {err}", player.uuid))
        })?;
    }
    tx.commit()
        .map_err(|err| ImportFailure::new("E_IO", format!("commit target sqlite: {err}")))?;
    verify_parity(&conn, ir)?;
    conn.execute_batch("PRAGMA synchronous = FULL;")
        .map_err(|err| ImportFailure::new("E_IO", format!("finalize target pragma: {err}")))?;
    Ok(())
}

fn verify_parity(conn: &Connection, ir: &GriefPreventionIr) -> Result<(), ImportFailure> {
    let expected_trust: u64 = ir
        .claims
        .values()
        .map(|claim| claim.trust.len() as u64)
        .sum();
    let checks = [
        ("worlds", ir.worlds.len() as u64),
        ("claims", ir.claims.len() as u64),
        ("claim_trust", expected_trust),
        ("player_claim_blocks", ir.players.len() as u64),
    ];
    for (table, expected) in checks {
        let actual: u64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|err| {
                ImportFailure::new(
                    "E_VERIFY_PARITY",
                    format!("count target table {table}: {err}"),
                )
            })?;
        if actual != expected {
            return Err(ImportFailure::new(
                "E_VERIFY_PARITY",
                format!(
                    "target table {table} parity mismatch: expected {expected}, found {actual}"
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_keys_map_to_certified_levels() {
        assert_eq!(trust_key_level("AccessTrust"), Some(TrustLevel::Access));
        assert_eq!(
            trust_key_level("ContainerTrust"),
            Some(TrustLevel::Container)
        );
        assert_eq!(trust_key_level("BuildTrust"), Some(TrustLevel::Build));
        assert_eq!(
            trust_key_level("PermissionTrust"),
            Some(TrustLevel::Permission)
        );
        assert_eq!(trust_key_level("Managers"), Some(TrustLevel::Permission));
        assert_eq!(trust_key_level("Manager"), Some(TrustLevel::Permission));
        assert_eq!(trust_key_level("UnknownTrust"), None);
    }

    #[test]
    fn validates_uuid_shapes_and_rejects_nil() {
        assert_eq!(
            validate_uuid("00000000-0000-0000-0000-000000000501", "t").unwrap(),
            "00000000-0000-0000-0000-000000000501"
        );
        assert_eq!(
            validate_uuid("12345678-1234-4234-8234-123456789ABC", "t").unwrap(),
            "12345678-1234-4234-8234-123456789abc"
        );
        assert_eq!(
            validate_uuid("not-a-uuid", "t").unwrap_err().code,
            "E_INVALID_UUID"
        );
        assert_eq!(
            validate_uuid("00000000-0000-0000-0000-000000000000", "t")
                .unwrap_err()
                .code,
            "E_INVALID_UUID"
        );
    }

    #[test]
    fn box_overlap_is_dimension_aware() {
        let base = Box3 {
            min_x: 0,
            min_y: 0,
            min_z: 0,
            max_x: 10,
            max_y: 10,
            max_z: 10,
        };
        let above = Box3 {
            min_x: 0,
            min_y: 20,
            min_z: 0,
            max_x: 10,
            max_y: 30,
            max_z: 10,
        };
        assert!(!base.overlaps(&above, true));
        assert!(base.overlaps(&above, false));
        assert!(base.contains(&Box3 {
            min_x: 2,
            min_y: 2,
            min_z: 2,
            max_x: 8,
            max_y: 8,
            max_z: 8,
        }));
        assert!(!base.contains(&above));
    }
}
