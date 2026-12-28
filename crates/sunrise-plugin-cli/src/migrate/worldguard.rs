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

pub const IMPORTER_ID: &str = "worldguard";
pub const TARGET_PATH: &str = "plugins/sunrise-worldguard/regions.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "worldguard";
const MAX_COORDINATE: f64 = 30_000_000.0;

const REGION_KEYS: &[&str] = &[
    "min", "max", "type", "points", "priority", "parent", "owners", "members", "flags",
];
const POINT3_KEYS: &[&str] = &["x", "y", "z"];
const POINT2_KEYS: &[&str] = &["x", "z"];

const STATE_FLAGS: &[&str] = &[
    "annotation",
    "armor-stand-rotation",
    "block-break",
    "block-place",
    "block-push",
    "block-trampling",
    "build",
    "chest-access",
    "consume",
    "container-access",
    "coral-fade",
    "destroy-item-frame",
    "destroy-painting",
    "entity-item-frame",
    "entity-painting",
    "exp-drops",
    "fire-spread",
    "frostbite",
    "frosted-ice-melt",
    "grass-growth",
    "ice-form",
    "ice-melt",
    "interact",
    "invincible",
    "item-drop",
    "item-frame-rotation",
    "item-pickup",
    "lava-fire",
    "lava-flow",
    "leaf-decay",
    "lighter",
    "mob-damage",
    "mob-spawning",
    "mushroom-growth",
    "passthrough",
    "pvp",
    "receive-chat",
    "ride",
    "sculk-growth",
    "send-chat",
    "sleep",
    "snow-fall",
    "snow-melt",
    "soil-dry",
    "tnt",
    "use",
    "use-potions",
    "villager-farm",
    "villager-trade",
    "vine-growth",
    "water-flow",
];
const STRING_FLAGS: &[&str] = &[
    "deny-message",
    "entry",
    "exit",
    "farewell",
    "greeting",
    "time-lock",
    "weather-lock",
];
const INT_FLAGS: &[&str] = &["feed", "heal"];
const STRING_LIST_FLAGS: &[&str] = &["allowed-commands", "deny-spawn"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagType {
    State,
    Bool,
    String,
    Int,
    StringList,
}

impl FlagType {
    fn as_str(self) -> &'static str {
        match self {
            FlagType::State => "state",
            FlagType::Bool => "bool",
            FlagType::String => "string",
            FlagType::Int => "int",
            FlagType::StringList => "string_list",
        }
    }

    fn from_map_type(raw: &str) -> Option<Self> {
        match raw {
            "bool" => Some(FlagType::Bool),
            "string" => Some(FlagType::String),
            "int" => Some(FlagType::Int),
            "string_list" => Some(FlagType::StringList),
            _ => None,
        }
    }
}

fn lookup_builtin_flag(key: &str) -> Option<(&'static str, FlagType)> {
    if let Some(found) = STATE_FLAGS.iter().find(|flag| **flag == key) {
        return Some((found, FlagType::State));
    }
    if let Some(found) = STRING_FLAGS.iter().find(|flag| **flag == key) {
        return Some((found, FlagType::String));
    }
    if let Some(found) = INT_FLAGS.iter().find(|flag| **flag == key) {
        return Some((found, FlagType::Int));
    }
    if let Some(found) = STRING_LIST_FLAGS.iter().find(|flag| **flag == key) {
        return Some((found, FlagType::StringList));
    }
    None
}

#[derive(Debug, Clone)]
struct FlagMapping {
    target: String,
    flag_type: FlagType,
}

#[derive(Debug, Clone)]
enum Shape {
    Cuboid {
        min_x: f64,
        min_y: f64,
        min_z: f64,
        max_x: f64,
        max_y: f64,
        max_z: f64,
    },
    Poly2d {
        points: Vec<(f64, f64)>,
    },
    Global,
}

impl Shape {
    fn as_str(&self) -> &'static str {
        match self {
            Shape::Cuboid { .. } => "cuboid",
            Shape::Poly2d { .. } => "poly2d",
            Shape::Global => "global",
        }
    }
}

#[derive(Debug, Clone)]
struct MemberIr {
    uuid: String,
    name: Option<String>,
    role: &'static str,
    source_row_id: String,
}

#[derive(Debug, Clone)]
struct FlagIr {
    key: String,
    value_json: String,
    flag_type: String,
    source_row_id: String,
}

#[derive(Debug, Clone)]
struct RegionIr {
    world: String,
    name: String,
    shape: Shape,
    priority: i64,
    parent: Option<String>,
    owners: Vec<MemberIr>,
    members: Vec<MemberIr>,
    flags: Vec<FlagIr>,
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

    fn resolve_name(&self, name: &str, label: &str) -> Result<String, ImportFailure> {
        let Some(uuids) = self.by_name.get(&name.to_ascii_lowercase()) else {
            return Err(ImportFailure::new(
                "E_MEMBER_UNRESOLVED",
                format!("{label}: name '{name}' cannot be resolved to a UUID"),
            ));
        };
        if uuids.len() != 1 {
            return Err(ImportFailure::new(
                "E_MEMBER_UNRESOLVED",
                format!(
                    "{label}: name '{name}' is ambiguous across {} UUID(s)",
                    uuids.len()
                ),
            ));
        }
        Ok(uuids.iter().next().expect("single uuid").clone())
    }
}

struct WorldGuardIr {
    signature: String,
    worlds: BTreeSet<String>,
    regions: BTreeMap<(String, String), RegionIr>,
    warnings: Vec<Diagnostic>,
    acknowledgements: Vec<String>,
    unsupported_flags: Vec<String>,
    blockers: Vec<Diagnostic>,
}

impl WorldGuardIr {
    fn schema_name(&self) -> String {
        self.signature.clone()
    }

    fn counts(&self) -> BTreeMap<String, u64> {
        let mut counts = BTreeMap::new();
        counts.insert("worlds".to_owned(), self.worlds.len() as u64);
        counts.insert("regions".to_owned(), self.regions.len() as u64);
        let mut cuboid = 0u64;
        let mut poly2d = 0u64;
        let mut global = 0u64;
        let mut owners = 0u64;
        let mut members = 0u64;
        let mut flags = 0u64;
        let mut parents = 0u64;
        for region in self.regions.values() {
            match region.shape {
                Shape::Cuboid { .. } => cuboid += 1,
                Shape::Poly2d { .. } => poly2d += 1,
                Shape::Global => global += 1,
            }
            owners += region.owners.len() as u64;
            members += region.members.len() as u64;
            flags += region.flags.len() as u64;
            if region.parent.is_some() {
                parents += 1;
            }
        }
        counts.insert("cuboid_regions".to_owned(), cuboid);
        counts.insert("poly2d_regions".to_owned(), poly2d);
        counts.insert("global_regions".to_owned(), global);
        counts.insert("owners".to_owned(), owners);
        counts.insert("members".to_owned(), members);
        counts.insert("flags".to_owned(), flags);
        counts.insert("parent_links".to_owned(), parents);
        counts.insert(
            "unsupported_flags".to_owned(),
            self.unsupported_flags.len() as u64,
        );
        counts.insert(
            "acknowledgements".to_owned(),
            self.acknowledgements.len() as u64,
        );
        counts
    }

    fn paper_bytes(&self) -> u64 {
        let members: usize = self
            .regions
            .values()
            .map(|region| region.owners.len() + region.members.len())
            .sum();
        let flags: usize = self.regions.values().map(|region| region.flags.len()).sum();
        8192 + 512 * (self.worlds.len() + self.regions.len() + members + flags) as u64
    }
}

pub struct WorldGuardImporter;

impl CertifiedImporter for WorldGuardImporter {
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
            blockers: ir.blockers.clone(),
            warnings: ir.warnings.clone(),
            target_files: vec![PlannedFile {
                path: TARGET_PATH.to_owned(),
                estimated_bytes: ir.paper_bytes(),
                schema_version: Some(TARGET_SCHEMA_VERSION.to_owned()),
            }],
            unsupported_flags: ir.unsupported_flags.clone(),
        })
    }

    fn stage(&self, ctx: &ImporterContext<'_>) -> Result<ImporterStageReport, ImportFailure> {
        let ir = load_ir(ctx)?;
        if let Some(blocker) = ir.blockers.first() {
            return Err(ImportFailure::new(&blocker.code, blocker.message.clone()));
        }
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
            acknowledgements: ir.acknowledgements,
            unsupported_flags: ir.unsupported_flags,
        })
    }
}

fn plugin_dir(source_root: &Path) -> PathBuf {
    source_root.join("plugins").join("WorldGuard")
}

fn load_ir(ctx: &ImporterContext<'_>) -> Result<WorldGuardIr, ImportFailure> {
    let base = plugin_dir(ctx.source_root);
    let worlds_dir = base.join("worlds");
    let legacy_file = base.join("regions.yml");
    let config_file = base.join("config.yml");

    let mut region_files: Vec<(String, PathBuf, bool)> = Vec::new();
    if worlds_dir.is_dir() {
        let entries = fs::read_dir(&worlds_dir).map_err(|err| {
            ImportFailure::new("E_IO", format!("read {}: {err}", worlds_dir.display()))
        })?;
        let mut world_dirs: Vec<String> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                ImportFailure::new("E_IO", format!("read {}: {err}", worlds_dir.display()))
            })?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            world_dirs.push(entry.file_name().to_string_lossy().into_owned());
        }
        world_dirs.sort();
        for world in world_dirs {
            let file = worlds_dir.join(&world).join("regions.yml");
            if file.is_file() {
                region_files.push((world, file, false));
            }
        }
    }
    let has_legacy = legacy_file.is_file();
    if has_legacy {
        let world = if ctx.scan.server.level_name.is_empty() {
            ctx.scan.minecraft.configured_level_name.clone()
        } else {
            ctx.scan.server.level_name.clone()
        };
        region_files.push((world, legacy_file.clone(), true));
    }
    if region_files.is_empty() {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "no certified WorldGuard regions.yml found under {} or {}",
                worlds_dir.display(),
                legacy_file.display()
            ),
        ));
    }

    let has_config = config_file.is_file();
    let signature = if has_legacy && !region_files.iter().any(|(_, _, legacy)| !*legacy) {
        let mut sig = "worldguard:6.x:legacy-regions-yml".to_owned();
        if has_config {
            sig.push_str("+config");
        }
        sig
    } else {
        let mut sig = "worldguard:7.x:worlds-regions-yml".to_owned();
        if has_legacy {
            sig.push_str("+legacy");
        }
        if has_config {
            sig.push_str("+config");
        }
        sig
    };

    let flag_map = load_flag_map(ctx)?;
    let identity = build_identity_graph(ctx.source_root)?;

    let mut warnings = Vec::new();
    let mut acknowledgements = Vec::new();
    let mut unsupported_flags = Vec::new();
    let mut blockers = Vec::new();
    let mut worlds = BTreeSet::new();
    let mut regions: BTreeMap<(String, String), RegionIr> = BTreeMap::new();

    if has_legacy {
        let legacy_world = region_files
            .iter()
            .find(|(_, _, legacy)| *legacy)
            .map(|(world, _, _)| world.clone())
            .unwrap_or_default();
        warnings.push(Diagnostic::new(
            "W_WORLDGUARD_LEGACY",
            format!(
                "legacy WorldGuard regions file {} imported into world '{}'",
                legacy_file.display(),
                legacy_world
            ),
        ));
    }

    for (world, path, is_legacy) in &region_files {
        if !ctx.scan.minecraft.worlds.iter().any(|known| known == world) {
            return Err(ImportFailure::new(
                "E_WORLD_MISSING",
                format!(
                    "{} references world '{world}' which is not among migrated worlds [{}]",
                    path.display(),
                    ctx.scan.minecraft.worlds.join(", ")
                ),
            ));
        }
        worlds.insert(world.clone());
        parse_regions_file(
            path,
            world,
            *is_legacy,
            &flag_map,
            &identity,
            ctx,
            &mut regions,
            &mut acknowledgements,
            &mut unsupported_flags,
            &mut blockers,
        )?;
    }

    validate_hierarchy(&regions, &mut blockers)?;

    acknowledgements.sort();
    acknowledgements.dedup();
    unsupported_flags.sort();
    unsupported_flags.dedup();

    Ok(WorldGuardIr {
        signature,
        worlds,
        regions,
        warnings,
        acknowledgements,
        unsupported_flags,
        blockers,
    })
}

fn load_flag_map(
    ctx: &ImporterContext<'_>,
) -> Result<BTreeMap<String, FlagMapping>, ImportFailure> {
    let Some(path) = ctx.flag_map else {
        return Ok(BTreeMap::new());
    };
    let text = fs::read_to_string(path)
        .map_err(|err| ImportFailure::new("E_IO", format!("read {}: {err}", path.display())))?;
    let value: toml::Value = toml::from_str(&text).map_err(|err| {
        ImportFailure::new(
            "E_FLAG_MAP_INVALID",
            format!("malformed flag map {}: {err}", path.display()),
        )
    })?;
    let root = value.as_table().ok_or_else(|| {
        ImportFailure::new(
            "E_FLAG_MAP_INVALID",
            format!("flag map {} must be a TOML table", path.display()),
        )
    })?;
    let table = if root.len() == 1 && root.contains_key("flags") {
        root.get("flags")
            .and_then(toml::Value::as_table)
            .ok_or_else(|| {
                ImportFailure::new(
                    "E_FLAG_MAP_INVALID",
                    format!("flag map {} key 'flags' must be a table", path.display()),
                )
            })?
    } else {
        root
    };
    let mut map = BTreeMap::new();
    for (key, raw) in table {
        let Some(entry) = raw.as_table() else {
            return Err(ImportFailure::new(
                "E_FLAG_MAP_INVALID",
                format!("flag map entry '{key}' must be a table"),
            ));
        };
        for field in entry.keys() {
            if field != "target" && field != "type" {
                return Err(ImportFailure::new(
                    "E_FLAG_MAP_INVALID",
                    format!("flag map entry '{key}' has unknown field '{field}'"),
                ));
            }
        }
        let target = entry
            .get("target")
            .and_then(toml::Value::as_str)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| {
                ImportFailure::new(
                    "E_FLAG_MAP_INVALID",
                    format!("flag map entry '{key}' requires non-empty string 'target'"),
                )
            })?;
        let raw_type = entry
            .get("type")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| {
                ImportFailure::new(
                    "E_FLAG_MAP_INVALID",
                    format!("flag map entry '{key}' requires string 'type'"),
                )
            })?;
        let flag_type = FlagType::from_map_type(raw_type).ok_or_else(|| {
            ImportFailure::new(
                "E_FLAG_MAP_INVALID",
                format!(
                    "flag map entry '{key}' has unsupported type '{raw_type}' (expected bool|string|int|string_list)"
                ),
            )
        })?;
        map.insert(
            key.clone(),
            FlagMapping {
                target: target.to_owned(),
                flag_type,
            },
        );
    }
    Ok(map)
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

#[allow(clippy::too_many_arguments)]
fn parse_regions_file(
    path: &Path,
    world: &str,
    is_legacy: bool,
    flag_map: &BTreeMap<String, FlagMapping>,
    identity: &IdentityGraph,
    ctx: &ImporterContext<'_>,
    regions: &mut BTreeMap<(String, String), RegionIr>,
    acknowledgements: &mut Vec<String>,
    unsupported_flags: &mut Vec<String>,
    blockers: &mut Vec<Diagnostic>,
) -> Result<(), ImportFailure> {
    let doc = read_yaml_file(path)?;
    let mapping = expect_mapping(&doc, path)?;
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains a non-string top-level key", path.display()),
            ));
        };
        if key != "regions" {
            return Err(ImportFailure::new(
                "E_UNKNOWN_KEY",
                format!("{} contains unknown top-level key '{key}'", path.display()),
            ));
        }
    }
    let regions_value = map_get(mapping, "regions").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} is missing required top-level key 'regions'",
                path.display()
            ),
        )
    })?;
    let regions_mapping = regions_value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key 'regions' must be a mapping", path.display()),
        )
    })?;

    let file_kind = if is_legacy {
        "regions.yml".to_owned()
    } else {
        format!("worlds/{world}/regions.yml")
    };
    let mut parsed_regions: BTreeMap<String, RegionIr> = BTreeMap::new();
    for (key, value) in regions_mapping {
        let name = key.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains a non-string region name", path.display()),
            )
        })?;
        if name.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains an empty region name", path.display()),
            ));
        }
        let region_mapping = expect_mapping(value, path)?;
        let label = format!("world '{world}' region '{name}'");
        for region_key in region_mapping.keys() {
            let Some(region_key) = region_key.as_str() else {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} ({label}) contains a non-string key", path.display()),
                ));
            };
            if !REGION_KEYS.contains(&region_key) {
                return Err(ImportFailure::new(
                    "E_UNKNOWN_KEY",
                    format!(
                        "{} ({label}) contains unknown region key '{region_key}'",
                        path.display()
                    ),
                ));
            }
        }
        let shape = parse_shape(region_mapping, name, path, &label)?;
        let priority = parse_priority(region_mapping, path, &label)?;
        let parent = parse_parent(region_mapping, name, path, &label)?;
        let source_row_id = format!("{file_kind}#{name}");
        let owners = parse_member_list(
            region_mapping,
            "owners",
            "owner",
            world,
            name,
            path,
            &label,
            identity,
        )?;
        let members = parse_member_list(
            region_mapping,
            "members",
            "member",
            world,
            name,
            path,
            &label,
            identity,
        )?;
        let flags = parse_flags(
            region_mapping,
            world,
            name,
            path,
            &label,
            flag_map,
            ctx,
            acknowledgements,
            unsupported_flags,
            blockers,
        )?;
        let region = RegionIr {
            world: world.to_owned(),
            name: name.to_owned(),
            shape,
            priority,
            parent,
            owners,
            members,
            flags,
            source_row_id,
        };
        if parsed_regions.insert(name.to_owned(), region).is_some() {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!("{} contains duplicate region name '{name}'", path.display()),
            ));
        }
    }
    for (name, region) in parsed_regions {
        let key = (world.to_owned(), name.clone());
        if regions.insert(key, region).is_some() {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!(
                    "duplicate region name '{name}' in world '{world}' across WorldGuard files"
                ),
            ));
        }
    }
    Ok(())
}

fn parse_shape(
    mapping: &serde_yaml::Mapping,
    name: &str,
    path: &Path,
    label: &str,
) -> Result<Shape, ImportFailure> {
    let type_raw = match map_get(mapping, "type") {
        None | Some(Yaml::Null) => None,
        Some(Yaml::String(text)) => Some(text.as_str()),
        Some(_) => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) key 'type' must be a string", path.display()),
            ));
        }
    };
    let declared = match type_raw {
        Some("cuboid") => "cuboid",
        Some("poly2d") => "poly2d",
        Some("global") => "global",
        Some(other) => {
            return Err(ImportFailure::new(
                "E_SHAPE_UNSUPPORTED",
                format!(
                    "{} ({label}) has unsupported region type '{other}'",
                    path.display()
                ),
            ));
        }
        None => {
            if name == "__global__" {
                "global"
            } else {
                "cuboid"
            }
        }
    };
    if name == "__global__" && declared != "global" {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) reserves '__global__' for the global region but declares type '{declared}'",
                path.display()
            ),
        ));
    }
    match declared {
        "global" => {
            for forbidden in ["min", "max", "points"] {
                if map_get(mapping, forbidden).is_some() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) global region must not declare '{forbidden}'",
                            path.display()
                        ),
                    ));
                }
            }
            Ok(Shape::Global)
        }
        "poly2d" => {
            for forbidden in ["min", "max"] {
                if map_get(mapping, forbidden).is_some() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) poly2d region must not declare '{forbidden}'",
                            path.display()
                        ),
                    ));
                }
            }
            let points_value = map_get(mapping, "points").ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) poly2d region is missing 'points'",
                        path.display()
                    ),
                )
            })?;
            let sequence = points_value.as_sequence().ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) key 'points' must be a sequence",
                        path.display()
                    ),
                )
            })?;
            if sequence.len() < 3 {
                return Err(ImportFailure::new(
                    "E_DEGENERATE_GEOMETRY",
                    format!(
                        "{} ({label}) poly2d region needs at least 3 vertices, found {}",
                        path.display(),
                        sequence.len()
                    ),
                ));
            }
            let mut points = Vec::with_capacity(sequence.len());
            for (index, point) in sequence.iter().enumerate() {
                let point_mapping = point.as_mapping().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) poly2d point {index} must be a mapping",
                            path.display()
                        ),
                    )
                })?;
                for key in point_mapping.keys() {
                    let Some(key) = key.as_str() else {
                        return Err(ImportFailure::new(
                            "E_SCHEMA_UNSUPPORTED",
                            format!(
                                "{} ({label}) poly2d point {index} contains a non-string key",
                                path.display()
                            ),
                        ));
                    };
                    if !POINT2_KEYS.contains(&key) {
                        return Err(ImportFailure::new(
                            "E_UNKNOWN_KEY",
                            format!(
                                "{} ({label}) poly2d point {index} contains unknown key '{key}'",
                                path.display()
                            ),
                        ));
                    }
                }
                let x = parse_coordinate(point_mapping, "x", path, label)?;
                let z = parse_coordinate(point_mapping, "z", path, label)?;
                points.push((x, z));
            }
            let distinct: BTreeSet<(String, String)> = points
                .iter()
                .map(|(x, z)| (format!("{x}"), format!("{z}")))
                .collect();
            if distinct.len() < 3 {
                return Err(ImportFailure::new(
                    "E_DEGENERATE_GEOMETRY",
                    format!(
                        "{} ({label}) poly2d region has fewer than 3 distinct vertices",
                        path.display()
                    ),
                ));
            }
            let mut area = 0.0f64;
            for index in 0..points.len() {
                let (x1, z1) = points[index];
                let (x2, z2) = points[(index + 1) % points.len()];
                area += x1 * z2 - x2 * z1;
            }
            if !area.is_finite() || area.abs() < f64::EPSILON {
                return Err(ImportFailure::new(
                    "E_DEGENERATE_GEOMETRY",
                    format!("{} ({label}) poly2d region has zero area", path.display()),
                ));
            }
            Ok(Shape::Poly2d { points })
        }
        _ => {
            if map_get(mapping, "points").is_some() {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) cuboid region must not declare 'points'",
                        path.display()
                    ),
                ));
            }
            let min_value = map_get(mapping, "min").ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) cuboid region is missing 'min'",
                        path.display()
                    ),
                )
            })?;
            let max_value = map_get(mapping, "max").ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!(
                        "{} ({label}) cuboid region is missing 'max'",
                        path.display()
                    ),
                )
            })?;
            let min_mapping = expect_mapping(min_value, path)?;
            let max_mapping = expect_mapping(max_value, path)?;
            for (label_part, point_mapping) in [("min", min_mapping), ("max", max_mapping)] {
                for key in point_mapping.keys() {
                    let Some(key) = key.as_str() else {
                        return Err(ImportFailure::new(
                            "E_SCHEMA_UNSUPPORTED",
                            format!(
                                "{} ({label}) cuboid {label_part} contains a non-string key",
                                path.display()
                            ),
                        ));
                    };
                    if !POINT3_KEYS.contains(&key) {
                        return Err(ImportFailure::new(
                            "E_UNKNOWN_KEY",
                            format!(
                                "{} ({label}) cuboid {label_part} contains unknown key '{key}'",
                                path.display()
                            ),
                        ));
                    }
                }
            }
            let min_x = parse_coordinate(min_mapping, "x", path, label)?;
            let min_y = parse_coordinate(min_mapping, "y", path, label)?;
            let min_z = parse_coordinate(min_mapping, "z", path, label)?;
            let max_x = parse_coordinate(max_mapping, "x", path, label)?;
            let max_y = parse_coordinate(max_mapping, "y", path, label)?;
            let max_z = parse_coordinate(max_mapping, "z", path, label)?;
            if min_x > max_x || min_y > max_y || min_z > max_z {
                return Err(ImportFailure::new(
                    "E_DEGENERATE_GEOMETRY",
                    format!(
                        "{} ({label}) cuboid violates min <= max (({min_x},{min_y},{min_z}) > ({max_x},{max_y},{max_z}))",
                        path.display()
                    ),
                ));
            }
            Ok(Shape::Cuboid {
                min_x,
                min_y,
                min_z,
                max_x,
                max_y,
                max_z,
            })
        }
    }
}

fn parse_coordinate(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<f64, ImportFailure> {
    let value = map_get(mapping, key).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) coordinate is missing '{key}'", path.display()),
        )
    })?;
    let number = match value {
        Yaml::Number(number) => number.as_f64(),
        Yaml::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!(
                "{} ({label}) coordinate '{key}' must be a number",
                path.display()
            ),
        )
    })?;
    if !number.is_finite() || number.abs() > MAX_COORDINATE {
        return Err(ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!(
                "{} ({label}) coordinate '{key}' value {number} is not finite/in bounds",
                path.display()
            ),
        ));
    }
    Ok(number)
}

fn parse_priority(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
) -> Result<i64, ImportFailure> {
    match map_get(mapping, "priority") {
        None | Some(Yaml::Null) => Ok(0),
        Some(Yaml::Number(number)) => number.as_i64().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) priority must be an integer", path.display()),
            )
        }),
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) priority must be an integer", path.display()),
        )),
    }
}

fn parse_parent(
    mapping: &serde_yaml::Mapping,
    name: &str,
    path: &Path,
    label: &str,
) -> Result<Option<String>, ImportFailure> {
    match map_get(mapping, "parent") {
        None | Some(Yaml::Null) => Ok(None),
        Some(Yaml::String(parent)) if !parent.is_empty() => {
            if parent == name {
                return Err(ImportFailure::new(
                    "E_REGION_CYCLE",
                    format!("{} ({label}) declares itself as parent", path.display()),
                ));
            }
            Ok(Some(parent.clone()))
        }
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} ({label}) parent must be a non-empty string or null",
                path.display()
            ),
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_member_list(
    mapping: &serde_yaml::Mapping,
    key: &str,
    role: &'static str,
    world: &str,
    region: &str,
    path: &Path,
    label: &str,
    identity: &IdentityGraph,
) -> Result<Vec<MemberIr>, ImportFailure> {
    let value = match map_get(mapping, key) {
        None | Some(Yaml::Null) => return Ok(Vec::new()),
        Some(value) => value,
    };
    let mut members = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    match value {
        Yaml::Mapping(entries) => {
            let mut sorted: Vec<(&serde_yaml::Value, &serde_yaml::Value)> =
                entries.iter().collect();
            sorted.sort_by_key(|(uuid, _)| uuid.as_str().unwrap_or("").to_owned());
            for (raw_uuid, raw_name) in sorted {
                let uuid_text = raw_uuid.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) {key} map contains a non-string UUID key",
                            path.display()
                        ),
                    )
                })?;
                let uuid = validate_uuid(uuid_text, &format!("{label} {key}"))?;
                let name = match raw_name {
                    Yaml::Null => None,
                    Yaml::String(name) if !name.is_empty() => Some(name.clone()),
                    _ => {
                        return Err(ImportFailure::new(
                            "E_SCHEMA_UNSUPPORTED",
                            format!(
                                "{} ({label}) {key} map value for '{uuid}' must be a non-empty string or null",
                                path.display()
                            ),
                        ));
                    }
                };
                if !seen.insert(uuid.clone()) {
                    return Err(ImportFailure::new(
                        "E_DUPLICATE_CONFLICT",
                        format!("{} ({label}) duplicates {role} '{uuid}'", path.display()),
                    ));
                }
                members.push(MemberIr {
                    source_row_id: format!("worlds/{world}/regions.yml#{region}/{key}/{uuid}"),
                    uuid,
                    name,
                    role,
                });
            }
        }
        Yaml::Sequence(entries) => {
            for entry in entries {
                let text = entry.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) {key} list entries must be strings",
                            path.display()
                        ),
                    )
                })?;
                if text.is_empty() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} ({label}) {key} list contains an empty entry",
                            path.display()
                        ),
                    ));
                }
                let (uuid, name) = if is_uuid_shape(text) {
                    let uuid = validate_uuid(text, &format!("{label} {key}"))?;
                    let name = identity.uuid_names.get(&uuid).cloned();
                    (uuid, name)
                } else {
                    let uuid = identity.resolve_name(text, &format!("{label} {key}"))?;
                    (uuid, Some(text.to_owned()))
                };
                if !seen.insert(uuid.clone()) {
                    return Err(ImportFailure::new(
                        "E_DUPLICATE_CONFLICT",
                        format!("{} ({label}) duplicates {role} '{uuid}'", path.display()),
                    ));
                }
                members.push(MemberIr {
                    source_row_id: format!("worlds/{world}/regions.yml#{region}/{key}/{uuid}"),
                    uuid,
                    name,
                    role,
                });
            }
        }
        _ => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) key '{key}' must be a UUID-to-name map or a list of names",
                    path.display()
                ),
            ));
        }
    }
    Ok(members)
}

#[allow(clippy::too_many_arguments)]
fn parse_flags(
    mapping: &serde_yaml::Mapping,
    world: &str,
    region: &str,
    path: &Path,
    label: &str,
    flag_map: &BTreeMap<String, FlagMapping>,
    ctx: &ImporterContext<'_>,
    acknowledgements: &mut Vec<String>,
    unsupported_flags: &mut Vec<String>,
    blockers: &mut Vec<Diagnostic>,
) -> Result<Vec<FlagIr>, ImportFailure> {
    let flags_value = match map_get(mapping, "flags") {
        None | Some(Yaml::Null) => return Ok(Vec::new()),
        Some(value) => value,
    };
    let flags_mapping = flags_value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) key 'flags' must be a mapping", path.display()),
        )
    })?;
    let mut sorted: Vec<(&serde_yaml::Value, &serde_yaml::Value)> = flags_mapping.iter().collect();
    sorted.sort_by_key(|(key, _)| key.as_str().unwrap_or("").to_owned());
    let mut flags = Vec::new();
    for (raw_key, raw_value) in sorted {
        let key = raw_key.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} ({label}) flags contains a non-string key",
                    path.display()
                ),
            )
        })?;
        if key.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) flags contains an empty key", path.display()),
            ));
        }
        let resolved: Option<(String, FlagType)> = if let Some(mapped) = flag_map.get(key) {
            Some((mapped.target.clone(), mapped.flag_type))
        } else {
            lookup_builtin_flag(key).map(|(target, flag_type)| (target.to_owned(), flag_type))
        };
        let Some((target_key, flag_type)) = resolved else {
            let ack_key = format!("worldguard.flag:{world}/{region}/{key}");
            if ctx
                .scan
                .acknowledgements
                .iter()
                .any(|acknowledged| acknowledged == &ack_key)
            {
                acknowledgements.push(ack_key);
                unsupported_flags.push(format!(
                    "{world}/{region}/{key}={}",
                    value_display(raw_value)
                ));
            } else {
                blockers.push(Diagnostic::new(
                    "E_UNKNOWN_FLAG",
                    format!(
                        "{} ({label}) has unknown flag '{key}' value {} (map it with --flag-map or acknowledge with --acknowledge {ack_key})",
                        path.display(),
                        value_display(raw_value)
                    ),
                ));
            }
            continue;
        };
        let value_json =
            convert_flag_value(raw_value, flag_type, &format!("{label} flag '{key}'"), path)?;
        flags.push(FlagIr {
            key: target_key,
            value_json,
            flag_type: flag_type.as_str().to_owned(),
            source_row_id: format!("worlds/{world}/regions.yml#{region}/flags/{key}"),
        });
    }
    Ok(flags)
}

fn value_display(value: &Yaml) -> String {
    match serde_json::to_string(value) {
        Ok(text) => text,
        Err(_) => format!("{value:?}"),
    }
}

fn convert_flag_value(
    value: &Yaml,
    flag_type: FlagType,
    label: &str,
    path: &Path,
) -> Result<String, ImportFailure> {
    let invalid = || {
        ImportFailure::new(
            "E_FLAG_VALUE_INVALID",
            format!(
                "{} ({label}) value {} is not valid for type {}",
                path.display(),
                value_display(value),
                flag_type.as_str()
            ),
        )
    };
    match flag_type {
        FlagType::State => match value {
            Yaml::String(raw) if raw == "allow" || raw == "deny" => {
                Ok(Json::String(raw.clone()).to_string())
            }
            _ => Err(invalid()),
        },
        FlagType::Bool => match value {
            Yaml::Bool(flag) => Ok(json!(flag).to_string()),
            Yaml::String(raw) if raw == "true" || raw == "false" => {
                Ok(json!(raw == "true").to_string())
            }
            _ => Err(invalid()),
        },
        FlagType::String => match value {
            Yaml::String(raw) => Ok(Json::String(raw.clone()).to_string()),
            _ => Err(invalid()),
        },
        FlagType::Int => match value {
            Yaml::Number(number) => number
                .as_i64()
                .map(|int| json!(int).to_string())
                .ok_or_else(invalid),
            _ => Err(invalid()),
        },
        FlagType::StringList => match value {
            Yaml::Sequence(entries) => {
                let mut items = Vec::with_capacity(entries.len());
                for entry in entries {
                    let Some(text) = entry.as_str() else {
                        return Err(invalid());
                    };
                    items.push(Json::String(text.to_owned()));
                }
                Ok(Json::Array(items).to_string())
            }
            _ => Err(invalid()),
        },
    }
}

fn validate_hierarchy(
    regions: &BTreeMap<(String, String), RegionIr>,
    blockers: &mut Vec<Diagnostic>,
) -> Result<(), ImportFailure> {
    let mut global_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for ((world, _), region) in regions {
        if matches!(region.shape, Shape::Global) {
            *global_counts.entry(world.as_str()).or_default() += 1;
        }
    }
    for (world, count) in global_counts {
        if count > 1 {
            blockers.push(Diagnostic::new(
                "E_GLOBAL_DUPLICATE",
                format!(
                    "world '{world}' declares {count} global regions; exactly one global region is allowed"
                ),
            ));
        }
    }
    for ((world, name), region) in regions {
        let Some(parent) = &region.parent else {
            continue;
        };
        if !regions.contains_key(&(world.clone(), parent.clone())) {
            blockers.push(Diagnostic::new(
                "E_REGION_PARENT_MISSING",
                format!("world '{world}' region '{name}' references missing parent '{parent}'"),
            ));
            continue;
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        visited.insert(name.as_str());
        let mut current = parent.as_str();
        loop {
            if !visited.insert(current) {
                blockers.push(Diagnostic::new(
                    "E_REGION_CYCLE",
                    format!(
                        "world '{world}' region '{name}' parent chain contains a cycle at '{current}'"
                    ),
                ));
                break;
            }
            let Some(next_region) = regions.get(&(world.clone(), current.to_owned())) else {
                break;
            };
            match next_region.parent.as_deref() {
                Some(next) => current = next,
                None => break,
            }
        }
    }
    Ok(())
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

fn write_target_sqlite(ir: &WorldGuardIr, ctx: &ImporterContext<'_>) -> Result<(), ImportFailure> {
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
         CREATE TABLE regions (
           id INTEGER PRIMARY KEY,
           world_id INTEGER NOT NULL REFERENCES worlds(id),
           name TEXT NOT NULL,
           shape TEXT NOT NULL CHECK (shape IN ('cuboid', 'poly2d', 'global')),
           type TEXT NOT NULL,
           min_x REAL,
           min_y REAL,
           min_z REAL,
           max_x REAL,
           max_y REAL,
           max_z REAL,
           polygon_points TEXT,
           priority INTEGER NOT NULL DEFAULT 0,
           parent_id INTEGER REFERENCES regions(id),
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           UNIQUE (world_id, name)
         );
         CREATE TABLE region_members (
           region_id INTEGER NOT NULL REFERENCES regions(id),
           uuid TEXT NOT NULL,
           role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
           name TEXT,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (region_id, uuid, role)
         );
         CREATE TABLE region_flags (
           region_id INTEGER NOT NULL REFERENCES regions(id),
           flag_key TEXT NOT NULL,
           value_json TEXT NOT NULL,
           type TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (region_id, flag_key)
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
    let ordered_regions: Vec<&RegionIr> = ir.regions.values().collect();
    let region_ids: BTreeMap<(String, String), i64> = ir
        .regions
        .keys()
        .enumerate()
        .map(|(index, key)| (key.clone(), index as i64 + 1))
        .collect();
    for (index, region) in ordered_regions.iter().enumerate() {
        let id = index as i64 + 1;
        let world_id = *world_ids
            .get(&region.world)
            .expect("region world must be registered");
        let parent_id = region.parent.as_ref().map(|parent| {
            *region_ids
                .get(&(region.world.clone(), parent.clone()))
                .expect("parent validated during load")
        });
        let (min_x, min_y, min_z, max_x, max_y, max_z, polygon_points) = match &region.shape {
            Shape::Cuboid {
                min_x,
                min_y,
                min_z,
                max_x,
                max_y,
                max_z,
            } => (
                Some(*min_x),
                Some(*min_y),
                Some(*min_z),
                Some(*max_x),
                Some(*max_y),
                Some(*max_z),
                None,
            ),
            Shape::Poly2d { points } => {
                let value = Json::Array(
                    points
                        .iter()
                        .map(|(x, z)| json!({"x": x, "z": z}))
                        .collect(),
                );
                (None, None, None, None, None, None, Some(value.to_string()))
            }
            Shape::Global => (None, None, None, None, None, None, None),
        };
        tx.execute(
            "INSERT INTO regions (id, world_id, name, shape, type, min_x, min_y, min_z, max_x, max_y, max_z, polygon_points, priority, parent_id, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            rusqlite::params![
                id,
                world_id,
                region.name,
                region.shape.as_str(),
                region.shape.as_str(),
                min_x,
                min_y,
                min_z,
                max_x,
                max_y,
                max_z,
                polygon_points,
                region.priority,
                parent_id,
                SOURCE_SYSTEM,
                region.source_row_id,
                ctx.run_id
            ],
        )
        .map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("write region '{}/{}': {err}", region.world, region.name),
            )
        })?;
        for member in region.owners.iter().chain(region.members.iter()) {
            tx.execute(
                "INSERT INTO region_members (region_id, uuid, role, name, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    id,
                    member.uuid,
                    member.role,
                    member.name,
                    SOURCE_SYSTEM,
                    member.source_row_id,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!(
                        "write member '{}' for region '{}/{}': {err}",
                        member.uuid, region.world, region.name
                    ),
                )
            })?;
        }
        for flag in &region.flags {
            tx.execute(
                "INSERT INTO region_flags (region_id, flag_key, value_json, type, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    id,
                    flag.key,
                    flag.value_json,
                    flag.flag_type,
                    SOURCE_SYSTEM,
                    flag.source_row_id,
                    ctx.run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new(
                    "E_IO",
                    format!(
                        "write flag '{}' for region '{}/{}': {err}",
                        flag.key, region.world, region.name
                    ),
                )
            })?;
        }
    }
    tx.commit()
        .map_err(|err| ImportFailure::new("E_IO", format!("commit target sqlite: {err}")))?;
    verify_parity(&conn, ir)?;
    conn.execute_batch("PRAGMA synchronous = FULL;")
        .map_err(|err| ImportFailure::new("E_IO", format!("finalize target pragma: {err}")))?;
    Ok(())
}

fn verify_parity(conn: &Connection, ir: &WorldGuardIr) -> Result<(), ImportFailure> {
    let expected_members: u64 = ir
        .regions
        .values()
        .map(|region| (region.owners.len() + region.members.len()) as u64)
        .sum();
    let expected_flags: u64 = ir
        .regions
        .values()
        .map(|region| region.flags.len() as u64)
        .sum();
    let checks = [
        ("worlds", ir.worlds.len() as u64),
        ("regions", ir.regions.len() as u64),
        ("region_members", expected_members),
        ("region_flags", expected_flags),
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
    fn flag_registry_types_and_unknowns() {
        assert_eq!(lookup_builtin_flag("pvp"), Some(("pvp", FlagType::State)));
        assert_eq!(
            lookup_builtin_flag("greeting"),
            Some(("greeting", FlagType::String))
        );
        assert_eq!(lookup_builtin_flag("heal"), Some(("heal", FlagType::Int)));
        assert_eq!(
            lookup_builtin_flag("deny-spawn"),
            Some(("deny-spawn", FlagType::StringList))
        );
        assert_eq!(lookup_builtin_flag("worldguardextraflags:fly"), None);
    }

    #[test]
    fn converts_flag_values_by_type() {
        let path = Path::new("regions.yml");
        let allow: Yaml = serde_yaml::from_str("allow").unwrap();
        assert_eq!(
            convert_flag_value(&allow, FlagType::State, "pvp", path).unwrap(),
            "\"allow\""
        );
        let deny: Yaml = serde_yaml::from_str("deny").unwrap();
        assert_eq!(
            convert_flag_value(&deny, FlagType::State, "pvp", path).unwrap(),
            "\"deny\""
        );
        let flag: Yaml = serde_yaml::from_str("true").unwrap();
        assert_eq!(
            convert_flag_value(&flag, FlagType::Bool, "fly", path).unwrap(),
            "true"
        );
        let number: Yaml = serde_yaml::from_str("42").unwrap();
        assert_eq!(
            convert_flag_value(&number, FlagType::Int, "heal", path).unwrap(),
            "42"
        );
        let list: Yaml = serde_yaml::from_str("[a, b]").unwrap();
        assert_eq!(
            convert_flag_value(&list, FlagType::StringList, "deny-spawn", path).unwrap(),
            "[\"a\",\"b\"]"
        );
        let bad: Yaml = serde_yaml::from_str("maybe").unwrap();
        assert_eq!(
            convert_flag_value(&bad, FlagType::State, "pvp", path)
                .unwrap_err()
                .code,
            "E_FLAG_VALUE_INVALID"
        );
        let text: Yaml = serde_yaml::from_str("hi").unwrap();
        assert_eq!(
            convert_flag_value(&text, FlagType::Int, "heal", path)
                .unwrap_err()
                .code,
            "E_FLAG_VALUE_INVALID"
        );
    }

    #[test]
    fn validates_uuid_shapes() {
        assert_eq!(
            validate_uuid("00000000-0000-0000-0000-000000000101", "t").unwrap(),
            "00000000-0000-0000-0000-000000000101"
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
}
