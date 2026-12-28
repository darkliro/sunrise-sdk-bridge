use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map as JsonMap, Value as Json, json};
use serde_yaml::Value as Yaml;

use super::importer::{
    CertifiedImporter, ImportFailure, ImporterAnalysis, ImporterContext, ImporterStageReport,
    PlannedFile,
};
use super::ledger::{FileDigest, sha256_file};
use super::scan::Diagnostic;

pub const IMPORTER_ID: &str = "essentialsx";
pub const TARGET_PATH: &str = "plugins/sunrise-essentials/essentials.sqlite";
pub const TARGET_SCHEMA_VERSION: &str = "1";
const SOURCE_SYSTEM: &str = "essentialsx";
const DEFAULT_CURRENCY_SYMBOL: &str = "$";
const DEFAULT_CURRENCY_SCALE: i64 = 2;
const MAX_CURRENCY_SCALE: i64 = 9;
const MIN_TIMESTAMP_MS: i64 = 946_684_800_000;
const MAX_TIMESTAMP_MS: i64 = 4_102_444_800_000;
const MAX_COORDINATE: f64 = 30_000_000.0;

const USER_KEYS: &[&str] = &[
    "last-account-name",
    "teleport-enabled",
    "homes",
    "money",
    "kitCooldowns",
    "timestamps",
    "ignore",
    "nickname",
    "muted",
    "jailed",
    "lastlocation",
];
const LOCATION_KEYS: &[&str] = &["world", "x", "y", "z", "yaw", "pitch"];
const KIT_KEYS: &[&str] = &["delay", "items"];
const ITEM_KEYS: &[&str] = &["==", "type", "amount", "damage", "meta"];
const ITEM_META_KEYS: &[&str] = &[
    "==",
    "meta-type",
    "display-name",
    "lore",
    "enchants",
    "color",
    "potion",
    "durability",
    "unbreakable",
    "nbt",
];
const EXTERNAL_ECONOMY_PLUGINS: &[&str] = &[
    "cmi",
    "adminshop",
    "shopguiplus",
    "chestshop",
    "conomy",
    "iconomy",
    "bosseconomy",
    "feathereconomy",
    "mineconomy",
    "treasurieconomy",
    "econ",
];

#[derive(Debug, Clone, PartialEq)]
struct LocationIr {
    world: String,
    x: f64,
    y: f64,
    z: f64,
    yaw: f64,
    pitch: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UserIr {
    uuid: String,
    last_account_name: Option<String>,
    teleport_enabled: bool,
    ignore_json: String,
    nickname: Option<String>,
    muted: bool,
    jailed: bool,
    last_location_json: Option<String>,
    timestamps_json: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq)]
struct HomeIr {
    uuid: String,
    name: String,
    location: LocationIr,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BalanceIr {
    uuid: String,
    amount_minor: i64,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KitCooldownIr {
    uuid: String,
    kit_name: String,
    cooldown_until_ms: i64,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq)]
struct WarpIr {
    name: String,
    location: LocationIr,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq)]
struct SpawnIr {
    location: LocationIr,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KitItemIr {
    slot_index: i64,
    item_json: String,
    source_row_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KitIr {
    name: String,
    delay_seconds: i64,
    items: Vec<KitItemIr>,
    source_row_id: String,
}

#[derive(Debug, Clone)]
struct EssentialsIr {
    signature: String,
    currency_symbol: String,
    currency_scale: i64,
    users: BTreeMap<String, UserIr>,
    homes: BTreeMap<(String, String), HomeIr>,
    balances: BTreeMap<String, BalanceIr>,
    balance_total_minor: i128,
    kit_cooldowns: BTreeMap<(String, String), KitCooldownIr>,
    warps: BTreeMap<String, WarpIr>,
    spawn: Option<SpawnIr>,
    kits: BTreeMap<String, KitIr>,
    warnings: Vec<Diagnostic>,
    acknowledgements: Vec<String>,
}

impl EssentialsIr {
    fn schema_name(&self) -> String {
        self.signature.clone()
    }

    fn counts(&self) -> BTreeMap<String, u64> {
        let mut counts = BTreeMap::new();
        counts.insert("users".to_owned(), self.users.len() as u64);
        counts.insert("homes".to_owned(), self.homes.len() as u64);
        counts.insert("balances".to_owned(), self.balances.len() as u64);
        counts.insert(
            "accounts_with_balance".to_owned(),
            self.balances.len() as u64,
        );
        counts.insert("kit_cooldowns".to_owned(), self.kit_cooldowns.len() as u64);
        counts.insert("warps".to_owned(), self.warps.len() as u64);
        counts.insert("spawn".to_owned(), u64::from(self.spawn.is_some()));
        counts.insert("kits".to_owned(), self.kits.len() as u64);
        counts.insert(
            "kit_items".to_owned(),
            self.kits
                .values()
                .map(|kit| kit.items.len() as u64)
                .sum::<u64>(),
        );
        counts.insert(
            "acknowledgements".to_owned(),
            self.acknowledgements.len() as u64,
        );
        counts
    }

    fn paper_bytes(&self) -> u64 {
        let rows = self.users.len()
            + self.homes.len()
            + self.balances.len()
            + self.kit_cooldowns.len()
            + self.warps.len()
            + usize::from(self.spawn.is_some())
            + self.kits.len()
            + self.kits.values().map(|kit| kit.items.len()).sum::<usize>();
        8192 + 384 * rows as u64
    }
}

pub struct EssentialsImporter;

impl CertifiedImporter for EssentialsImporter {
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
            schema: Some(ir.schema_name()),
            status: "imported".to_owned(),
            counts: ir.counts(),
            outputs: vec![FileDigest {
                path: TARGET_PATH.to_owned(),
                sha256: format!("sha256:{hash}"),
                size,
            }],
            acknowledgements: ir.acknowledgements,
            unsupported_flags: Vec::new(),
        })
    }
}

fn plugin_dir(source_root: &Path) -> PathBuf {
    source_root.join("plugins").join("Essentials")
}

fn load_ir(ctx: &ImporterContext<'_>) -> Result<EssentialsIr, ImportFailure> {
    let base = plugin_dir(ctx.source_root);
    let config_path = base.join("config.yml");
    let userdata_dir = base.join("userdata");
    let warps_dir = base.join("warps");
    let kits_path = base.join("kits.yml");
    let spawn_path = base.join("spawn.yml");
    let has_config = config_path.is_file();
    let has_userdata = userdata_dir.is_dir();
    let has_warps = warps_dir.is_dir();
    let has_kits = kits_path.is_file();
    let has_spawn = spawn_path.is_file();
    if !has_config && !has_userdata && !has_warps && !has_kits && !has_spawn {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "no certified EssentialsX data detected under {} (expected config.yml, userdata/, warps/, kits.yml, spawn.yml)",
                base.display()
            ),
        ));
    }
    let currency_scale = ctx.currency_scale.unwrap_or(DEFAULT_CURRENCY_SCALE);
    if !(0..=MAX_CURRENCY_SCALE).contains(&currency_scale) {
        return Err(ImportFailure::new(
            "E_CURRENCY_SCALE",
            format!(
                "--currency-scale {currency_scale} is outside supported range 0..={MAX_CURRENCY_SCALE}"
            ),
        ));
    }
    let currency_symbol = if has_config {
        load_currency_symbol(&config_path)?
    } else {
        DEFAULT_CURRENCY_SYMBOL.to_owned()
    };

    let mut acknowledgements = Vec::new();
    let mut signature_parts = Vec::new();
    if has_config {
        signature_parts.push("config");
    }
    if has_userdata {
        signature_parts.push("userdata");
    }
    if has_warps {
        signature_parts.push("warps");
    }
    if has_spawn {
        signature_parts.push("spawn");
    }
    if has_kits {
        signature_parts.push("kits");
    }
    let signature = format!("essentialsx:2.x:{}", signature_parts.join("+"));

    let worlds = &ctx.scan.minecraft.worlds;
    let mut users = BTreeMap::new();
    let mut homes = BTreeMap::new();
    let mut balances = BTreeMap::new();
    let mut kit_cooldowns = BTreeMap::new();
    let mut balance_total_minor: i128 = 0;

    if has_userdata {
        for (file_name, path) in list_userdata_files(&userdata_dir)? {
            let stem = file_stem(&file_name);
            let uuid = if is_uuid_shape(&stem) {
                validate_uuid(&stem, &format!("userdata/{file_name}"))?
            } else if is_legacy_name(&stem) {
                resolve_legacy_userdata(ctx, &stem, &mut acknowledgements)?
            } else {
                return Err(ImportFailure::new(
                    "E_INVALID_UUID",
                    format!(
                        "{} is not a valid UUID-named EssentialsX userdata file",
                        path.display()
                    ),
                ));
            };
            if users.contains_key(&uuid) {
                return Err(ImportFailure::new(
                    "E_DUPLICATE_CONFLICT",
                    format!(
                        "multiple EssentialsX userdata files resolve to UUID '{uuid}' ({})",
                        path.display()
                    ),
                ));
            }
            let doc = read_yaml_file(&path)?;
            let mapping = expect_mapping(&doc, &path)?;
            let source_row_id = format!("userdata/{file_name}");
            let parsed = parse_user_doc(
                mapping,
                &path,
                &uuid,
                &source_row_id,
                ctx,
                &mut acknowledgements,
            )?;
            for home in parsed.homes {
                let key = (uuid.clone(), home.name.clone());
                if homes.insert(key, home).is_some() {
                    return Err(ImportFailure::new(
                        "E_DUPLICATE_CONFLICT",
                        format!("duplicate home name in {}", path.display()),
                    ));
                }
            }
            if let Some(balance) = parsed.balance {
                balance_total_minor = balance_total_minor
                    .checked_add(balance.amount_minor as i128)
                    .ok_or_else(|| {
                        ImportFailure::new(
                            "E_BALANCE_CONSERVATION",
                            format!("balance sum overflow while reading {}", path.display()),
                        )
                    })?;
                balances.insert(uuid.clone(), balance);
            }
            for cooldown in parsed.kit_cooldowns {
                let key = (uuid.clone(), cooldown.kit_name.clone());
                if kit_cooldowns.insert(key, cooldown).is_some() {
                    return Err(ImportFailure::new(
                        "E_DUPLICATE_CONFLICT",
                        format!("duplicate kit cooldown in {}", path.display()),
                    ));
                }
            }
            if let Some(location) = parsed.last_location_json {
                let mut user = parsed.user;
                user.last_location_json = Some(location);
                users.insert(uuid, user);
            } else {
                users.insert(uuid, parsed.user);
            }
        }
    }

    let mut warps = BTreeMap::new();
    if has_warps {
        for (file_name, path) in list_yml_files(&warps_dir)? {
            let name = file_stem(&file_name);
            if name.is_empty() {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("warps file {} has an empty name", path.display()),
                ));
            }
            let doc = read_yaml_file(&path)?;
            let mapping = expect_mapping(&doc, &path)?;
            let label = format!("warps/{file_name}");
            let location = parse_location(mapping, &path, &label, true, Some(worlds))?;
            let source_row_id = format!("warps/{file_name}");
            if warps
                .insert(
                    name.clone(),
                    WarpIr {
                        name,
                        location,
                        source_row_id,
                    },
                )
                .is_some()
            {
                return Err(ImportFailure::new(
                    "E_DUPLICATE_CONFLICT",
                    format!("duplicate warp name in {}", path.display()),
                ));
            }
        }
    }

    let spawn = if has_spawn {
        let doc = read_yaml_file(&spawn_path)?;
        let mapping = expect_mapping(&doc, &spawn_path)?;
        let location = parse_location(mapping, &spawn_path, "spawn.yml", true, Some(worlds))?;
        Some(SpawnIr {
            location,
            source_row_id: "spawn.yml".to_owned(),
        })
    } else {
        None
    };

    let kits = if has_kits {
        load_kits(&kits_path)?
    } else {
        BTreeMap::new()
    };

    let mut warnings = Vec::new();
    let (external_candidates, vault_present) = detect_economy_candidates(ctx.source_root);
    if !balances.is_empty() {
        validate_economy_provider(ctx, &external_candidates, &mut acknowledgements)?;
        let mut candidate_list = vec!["essentials".to_owned()];
        if vault_present {
            candidate_list.push("vault".to_owned());
        }
        candidate_list.extend(external_candidates.iter().cloned());
        let total = format_minor(balance_total_minor, currency_scale);
        warnings.push(Diagnostic::new(
            "W_ESSENTIALS_ECONOMY",
            format!(
                "economy provider=essentials candidates={} accounts_with_balance={} total_minor={} scale={} total={} currency_symbol={}",
                candidate_list.join(","),
                balances.len(),
                balance_total_minor,
                currency_scale,
                total,
                currency_symbol
            ),
        ));
    }

    acknowledgements.sort();
    acknowledgements.dedup();
    Ok(EssentialsIr {
        signature,
        currency_symbol,
        currency_scale,
        users,
        homes,
        balances,
        balance_total_minor,
        kit_cooldowns,
        warps,
        spawn,
        kits,
        warnings,
        acknowledgements,
    })
}

fn load_currency_symbol(path: &Path) -> Result<String, ImportFailure> {
    let doc = read_yaml_file(path)?;
    if matches!(doc, Yaml::Null) {
        return Ok(DEFAULT_CURRENCY_SYMBOL.to_owned());
    }
    let mapping = expect_mapping(&doc, path)?;
    match mapping.get(Yaml::String("currency-symbol".to_owned())) {
        None | Some(Yaml::Null) => Ok(DEFAULT_CURRENCY_SYMBOL.to_owned()),
        Some(Yaml::String(symbol)) if !symbol.is_empty() => Ok(symbol.clone()),
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!(
                "{} key 'currency-symbol' must be a non-empty string",
                path.display()
            ),
        )),
    }
}

fn detect_economy_candidates(source_root: &Path) -> (Vec<String>, bool) {
    let plugins_dir = source_root.join("plugins");
    let mut external = BTreeSet::new();
    let mut vault_present = false;
    let Ok(entries) = fs::read_dir(&plugins_dir) else {
        return (Vec::new(), false);
    };
    for entry in entries.flatten() {
        let raw = entry.file_name().to_string_lossy().into_owned();
        let lower = raw.to_ascii_lowercase();
        let stem = lower
            .strip_suffix(".jar")
            .or_else(|| lower.strip_suffix(".smod"))
            .unwrap_or(&lower);
        let normalized: String = stem
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric())
            .collect();
        if normalized == "vault" || normalized.starts_with("vault") {
            vault_present = true;
        }
        if EXTERNAL_ECONOMY_PLUGINS
            .iter()
            .any(|name| normalized == *name || normalized.starts_with(name))
        {
            external.insert(normalized);
        }
    }
    (external.into_iter().collect(), vault_present)
}

fn normalize_provider(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn validate_economy_provider(
    ctx: &ImporterContext<'_>,
    external_candidates: &[String],
    acknowledgements: &mut Vec<String>,
) -> Result<(), ImportFailure> {
    if let Some(selected) = ctx.economy_provider {
        let normalized = normalize_provider(selected);
        if normalized == "essentials" || normalized == "essentialsx" {
            acknowledgements.push("essentials.economy-provider:essentials".to_owned());
            return Ok(());
        }
        return Err(ImportFailure::new(
            "E_EXTERNAL_ECONOMY",
            format!(
                "economy provider '{selected}' selected, so EssentialsX balances are not authoritative and cannot be imported without loss"
            ),
        ));
    }
    if external_candidates.len() > 1 {
        return Err(ImportFailure::new(
            "E_ECONOMY_PROVIDER_AMBIGUOUS",
            format!(
                "multiple competing economy provider candidates detected ({}); pass --economy-provider essentials to confirm EssentialsX is authoritative",
                external_candidates.join(", ")
            ),
        ));
    }
    if let Some(candidate) = external_candidates.first() {
        return Err(ImportFailure::new(
            "E_EXTERNAL_ECONOMY",
            format!(
                "competing economy provider '{candidate}' detected; pass --economy-provider essentials to confirm EssentialsX is authoritative"
            ),
        ));
    }
    Ok(())
}

struct ParsedUser {
    user: UserIr,
    homes: Vec<HomeIr>,
    balance: Option<BalanceIr>,
    kit_cooldowns: Vec<KitCooldownIr>,
    last_location_json: Option<String>,
}

fn parse_user_doc(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    uuid: &str,
    source_row_id: &str,
    ctx: &ImporterContext<'_>,
    acknowledgements: &mut Vec<String>,
) -> Result<ParsedUser, ImportFailure> {
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains a non-string key", path.display()),
            ));
        };
        if USER_KEYS.contains(&key) {
            continue;
        }
        let ack_key = format!("essentials.key:{key}");
        if ctx.scan.acknowledgements.iter().any(|ack| ack == &ack_key) {
            acknowledgements.push(ack_key);
        } else {
            return Err(ImportFailure::new(
                "E_UNKNOWN_KEY",
                format!(
                    "{} contains unknown userdata key '{key}' (acknowledge with --acknowledge {ack_key})",
                    path.display()
                ),
            ));
        }
    }
    let last_account_name = match map_get(mapping, "last-account-name") {
        None | Some(Yaml::Null) => None,
        Some(Yaml::String(name)) if !name.is_empty() => Some(name.clone()),
        Some(_) => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} key 'last-account-name' must be a non-empty string",
                    path.display()
                ),
            ));
        }
    };
    let teleport_enabled = parse_optional_bool(mapping, "teleport-enabled", true, path)?;
    let muted = parse_optional_bool(mapping, "muted", false, path)?;
    let jailed = parse_optional_bool(mapping, "jailed", false, path)?;
    let nickname = match map_get(mapping, "nickname") {
        None | Some(Yaml::Null) => None,
        Some(Yaml::String(nickname)) if !nickname.is_empty() => Some(nickname.clone()),
        Some(_) => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!(
                    "{} key 'nickname' must be a non-empty string",
                    path.display()
                ),
            ));
        }
    };

    let ignore_json = match map_get(mapping, "ignore") {
        None | Some(Yaml::Null) => "[]".to_owned(),
        Some(value) => {
            let sequence = value.as_sequence().ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} key 'ignore' must be a sequence", path.display()),
                )
            })?;
            let mut ignored = Vec::with_capacity(sequence.len());
            for item in sequence {
                let name = item.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} key 'ignore' entries must be strings", path.display()),
                    )
                })?;
                if name.is_empty() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} key 'ignore' entries must not be empty", path.display()),
                    ));
                }
                ignored.push(name.to_owned());
            }
            serde_json::to_string(&ignored).expect("string list serializes")
        }
    };

    let timestamps_json = match map_get(mapping, "timestamps") {
        None | Some(Yaml::Null) => "{}".to_owned(),
        Some(value) => {
            let entries = value.as_mapping().ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} key 'timestamps' must be a mapping", path.display()),
                )
            })?;
            let mut parsed = BTreeMap::new();
            for (key, value) in entries {
                let key = key.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} timestamps keys must be strings", path.display()),
                    )
                })?;
                if key.is_empty() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} timestamps keys must not be empty", path.display()),
                    ));
                }
                let stamp = value.as_i64().ok_or_else(|| {
                    ImportFailure::new(
                        "E_TIMESTAMP_INVALID",
                        format!(
                            "{} timestamp '{key}' must be an integer epoch millisecond",
                            path.display()
                        ),
                    )
                })?;
                parsed.insert(key.to_owned(), stamp);
            }
            serde_json::to_string(&parsed).expect("timestamp map serializes")
        }
    };

    let worlds = &ctx.scan.minecraft.worlds;
    let mut homes = Vec::new();
    match map_get(mapping, "homes") {
        None | Some(Yaml::Null) => {}
        Some(value) => {
            let home_map = value.as_mapping().ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} key 'homes' must be a mapping", path.display()),
                )
            })?;
            for (key, value) in home_map {
                let name = key.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} home names must be strings", path.display()),
                    )
                })?;
                if name.is_empty() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} contains an empty home name", path.display()),
                    ));
                }
                let home_mapping = expect_mapping(value, path)?;
                let label = format!("{source_row_id}#homes/{name}");
                let location = parse_location(home_mapping, path, &label, false, Some(worlds))?;
                homes.push(HomeIr {
                    uuid: uuid.to_owned(),
                    name: name.to_owned(),
                    location,
                    source_row_id: label,
                });
            }
        }
    }

    let balance = match map_get(mapping, "money") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            let source_key = format!("{source_row_id}#money");
            let amount_minor = parse_money_value(
                value,
                path,
                &source_key,
                ctx.currency_scale.unwrap_or(DEFAULT_CURRENCY_SCALE),
            )?;
            Some(BalanceIr {
                uuid: uuid.to_owned(),
                amount_minor,
                source_row_id: source_key,
            })
        }
    };

    let mut kit_cooldowns = Vec::new();
    match map_get(mapping, "kitCooldowns") {
        None | Some(Yaml::Null) => {}
        Some(value) => {
            let cooldown_map = value.as_mapping().ok_or_else(|| {
                ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} key 'kitCooldowns' must be a mapping", path.display()),
                )
            })?;
            for (key, value) in cooldown_map {
                let kit_name = key.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} kitCooldowns keys must be strings", path.display()),
                    )
                })?;
                if kit_name.is_empty() {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} kitCooldowns keys must not be empty", path.display()),
                    ));
                }
                let raw = value.as_i64().ok_or_else(|| {
                    ImportFailure::new(
                        "E_TIMESTAMP_INVALID",
                        format!(
                            "{} kitCooldowns '{kit_name}' must be an integer epoch millisecond",
                            path.display()
                        ),
                    )
                })?;
                if !(raw == 0 || (MIN_TIMESTAMP_MS..=MAX_TIMESTAMP_MS).contains(&raw)) {
                    return Err(ImportFailure::new(
                        "E_TIMESTAMP_INVALID",
                        format!(
                            "{} kitCooldowns '{kit_name}' value {raw} is outside sane bounds",
                            path.display()
                        ),
                    ));
                }
                kit_cooldowns.push(KitCooldownIr {
                    uuid: uuid.to_owned(),
                    kit_name: kit_name.to_owned(),
                    cooldown_until_ms: raw,
                    source_row_id: format!("{source_row_id}#kitCooldowns/{kit_name}"),
                });
            }
        }
    }

    let last_location_json = match map_get(mapping, "lastlocation") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            let location_mapping = expect_mapping(value, path)?;
            let label = format!("{source_row_id}#lastlocation");
            let location = parse_location(location_mapping, path, &label, false, Some(worlds))?;
            Some(location_json(&location))
        }
    };

    Ok(ParsedUser {
        user: UserIr {
            uuid: uuid.to_owned(),
            last_account_name,
            teleport_enabled,
            ignore_json,
            nickname,
            muted,
            jailed,
            last_location_json: None,
            timestamps_json,
            source_row_id: source_row_id.to_owned(),
        },
        homes,
        balance,
        kit_cooldowns,
        last_location_json,
    })
}

fn parse_location(
    mapping: &serde_yaml::Mapping,
    path: &Path,
    label: &str,
    require_yaw_pitch: bool,
    worlds: Option<&[String]>,
) -> Result<LocationIr, ImportFailure> {
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) contains a non-string key", path.display()),
            ));
        };
        if !LOCATION_KEYS.contains(&key) {
            return Err(ImportFailure::new(
                "E_UNKNOWN_KEY",
                format!("{} ({label}) contains unknown key '{key}'", path.display()),
            ));
        }
    }
    let world = match map_get(mapping, "world") {
        Some(Yaml::String(world)) if !world.is_empty() => world.clone(),
        _ => {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} ({label}) is missing string key 'world'", path.display()),
            ));
        }
    };
    if let Some(worlds) = worlds
        && !worlds.iter().any(|known| known == &world)
    {
        return Err(ImportFailure::new(
            "E_WORLD_MISSING",
            format!(
                "{} ({label}) references world '{world}' which is not among migrated worlds [{}]",
                path.display(),
                worlds.join(", ")
            ),
        ));
    }
    let x = parse_required_coordinate(mapping, "x", path, label)?;
    let y = parse_required_coordinate(mapping, "y", path, label)?;
    let z = parse_required_coordinate(mapping, "z", path, label)?;
    let yaw = parse_optional_coordinate(mapping, "yaw", path, label, require_yaw_pitch)?;
    let pitch = parse_optional_coordinate(mapping, "pitch", path, label, require_yaw_pitch)?;
    Ok(LocationIr {
        world,
        x,
        y,
        z,
        yaw,
        pitch,
    })
}

fn parse_required_coordinate(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<f64, ImportFailure> {
    let value = map_get(mapping, key).ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) is missing key '{key}'", path.display()),
        )
    })?;
    parse_coordinate_value(value, key, path, label)
}

fn parse_optional_coordinate(
    mapping: &serde_yaml::Mapping,
    key: &str,
    path: &Path,
    label: &str,
    required: bool,
) -> Result<f64, ImportFailure> {
    match map_get(mapping, key) {
        Some(value) => parse_coordinate_value(value, key, path, label),
        None if required => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} ({label}) is missing key '{key}'", path.display()),
        )),
        None => Ok(0.0),
    }
}

fn parse_coordinate_value(
    value: &Yaml,
    key: &str,
    path: &Path,
    label: &str,
) -> Result<f64, ImportFailure> {
    let number = match value {
        Yaml::Number(number) => number.as_f64(),
        Yaml::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!("{} ({label}) key '{key}' must be a number", path.display()),
        )
    })?;
    if !number.is_finite() || number.abs() > MAX_COORDINATE {
        return Err(ImportFailure::new(
            "E_COORDINATE_INVALID",
            format!(
                "{} ({label}) key '{key}' value {number} is not finite/in bounds",
                path.display()
            ),
        ));
    }
    Ok(number)
}

fn location_json(location: &LocationIr) -> String {
    let mut map = BTreeMap::new();
    map.insert("world", json!(location.world));
    map.insert("x", json!(location.x));
    map.insert("y", json!(location.y));
    map.insert("z", json!(location.z));
    map.insert("yaw", json!(location.yaw));
    map.insert("pitch", json!(location.pitch));
    serde_json::to_string(&map).expect("location map serializes")
}

fn parse_optional_bool(
    mapping: &serde_yaml::Mapping,
    key: &str,
    default: bool,
    path: &Path,
) -> Result<bool, ImportFailure> {
    match map_get(mapping, key) {
        None | Some(Yaml::Null) => Ok(default),
        Some(Yaml::Bool(flag)) => Ok(*flag),
        Some(_) => Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key '{key}' must be a boolean", path.display()),
        )),
    }
}

fn load_kits(path: &Path) -> Result<BTreeMap<String, KitIr>, ImportFailure> {
    let doc = read_yaml_file(path)?;
    let mapping = expect_mapping(&doc, path)?;
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains a non-string key", path.display()),
            ));
        };
        if key != "kits" {
            return Err(ImportFailure::new(
                "E_UNKNOWN_KEY",
                format!("{} contains unknown top-level key '{key}'", path.display()),
            ));
        }
    }
    let kits_value = map_get(mapping, "kits").ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} is missing required key 'kits'", path.display()),
        )
    })?;
    if matches!(kits_value, Yaml::Null) {
        return Ok(BTreeMap::new());
    }
    let kits_map = kits_value.as_mapping().ok_or_else(|| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("{} key 'kits' must be a mapping", path.display()),
        )
    })?;
    let mut kits = BTreeMap::new();
    for (key, value) in kits_map {
        let name = key.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} kit names must be strings", path.display()),
            )
        })?;
        if name.is_empty() {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("{} contains an empty kit name", path.display()),
            ));
        }
        let kit_mapping = expect_mapping(value, path)?;
        for kit_key in kit_mapping.keys() {
            let Some(kit_key) = kit_key.as_str() else {
                return Err(ImportFailure::new(
                    "E_SCHEMA_UNSUPPORTED",
                    format!("{} kit '{name}' contains a non-string key", path.display()),
                ));
            };
            if !KIT_KEYS.contains(&kit_key) {
                return Err(ImportFailure::new(
                    "E_UNKNOWN_KEY",
                    format!(
                        "{} kit '{name}' contains unknown key '{kit_key}'",
                        path.display()
                    ),
                ));
            }
        }
        let delay_seconds = match map_get(kit_mapping, "delay") {
            None | Some(Yaml::Null) => 0,
            Some(value) => {
                let raw = value.as_i64().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!(
                            "{} kit '{name}' delay must be an integer number of seconds",
                            path.display()
                        ),
                    )
                })?;
                if raw < 0 {
                    return Err(ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} kit '{name}' delay must not be negative", path.display()),
                    ));
                }
                raw
            }
        };
        let mut items = Vec::new();
        match map_get(kit_mapping, "items") {
            None | Some(Yaml::Null) => {}
            Some(value) => {
                let sequence = value.as_sequence().ok_or_else(|| {
                    ImportFailure::new(
                        "E_SCHEMA_UNSUPPORTED",
                        format!("{} kit '{name}' items must be a sequence", path.display()),
                    )
                })?;
                for (index, item) in sequence.iter().enumerate() {
                    let item_json = parse_kit_item(item, name, index)?;
                    items.push(KitItemIr {
                        slot_index: index as i64,
                        item_json,
                        source_row_id: format!("kits.yml#kits/{name}/items/{index}"),
                    });
                }
            }
        }
        if kits
            .insert(
                name.to_owned(),
                KitIr {
                    name: name.to_owned(),
                    delay_seconds,
                    items,
                    source_row_id: format!("kits.yml#kits/{name}"),
                },
            )
            .is_some()
        {
            return Err(ImportFailure::new(
                "E_DUPLICATE_CONFLICT",
                format!("{} contains duplicate kit '{name}'", path.display()),
            ));
        }
    }
    Ok(kits)
}

fn parse_kit_item(value: &Yaml, kit: &str, index: usize) -> Result<String, ImportFailure> {
    match value {
        Yaml::String(text) => parse_simple_item(text, kit, index),
        Yaml::Mapping(mapping) => parse_serialized_item(mapping, kit, index),
        _ => Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} must be a string or serialized item map"),
        )),
    }
}

fn parse_simple_item(text: &str, kit: &str, index: usize) -> Result<String, ImportFailure> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} is empty"),
        ));
    }
    let (material_raw, amount) = match trimmed.rsplit_once(':') {
        Some((material, amount_raw)) if amount_raw.chars().all(|ch| ch.is_ascii_digit()) => {
            let amount = amount_raw.parse::<i64>().map_err(|_| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} has invalid amount '{amount_raw}'"),
                )
            })?;
            (material, amount)
        }
        _ => (trimmed, 1),
    };
    if amount <= 0 {
        return Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} amount must be positive"),
        ));
    }
    let material = normalize_material(material_raw, kit, index)?;
    let mut object = JsonMap::new();
    object.insert("type".to_owned(), json!(material));
    object.insert("amount".to_owned(), json!(amount));
    Ok(Json::Object(object).to_string())
}

fn parse_serialized_item(
    mapping: &serde_yaml::Mapping,
    kit: &str,
    index: usize,
) -> Result<String, ImportFailure> {
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} contains a non-string key"),
            ));
        };
        if !ITEM_KEYS.contains(&key) {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!(
                    "kit '{kit}' item {index} contains unsupported key '{key}' (E_ITEM_UNSUPPORTED)"
                ),
            ));
        }
    }
    match map_get(mapping, "==") {
        None => {}
        Some(Yaml::String(tag)) if !tag.trim().is_empty() => {}
        Some(_) => {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} has invalid '==' serialization tag"),
            ));
        }
    }
    let type_value = map_get(mapping, "type").ok_or_else(|| {
        ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} is missing required key 'type'"),
        )
    })?;
    let type_raw = type_value.as_str().ok_or_else(|| {
        ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} key 'type' must be a string"),
        )
    })?;
    let material = normalize_material(type_raw, kit, index)?;
    let amount = match map_get(mapping, "amount") {
        None | Some(Yaml::Null) => 1,
        Some(value) => {
            let amount = value.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} key 'amount' must be an integer"),
                )
            })?;
            if amount <= 0 {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} amount must be positive"),
                ));
            }
            amount
        }
    };
    let mut object = JsonMap::new();
    object.insert("type".to_owned(), json!(material));
    object.insert("amount".to_owned(), json!(amount));
    if let Some(damage_value) = map_get(mapping, "damage") {
        if matches!(damage_value, Yaml::Null) {
            // absent damage is equivalent to 0
        } else {
            let damage = damage_value.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} key 'damage' must be an integer"),
                )
            })?;
            if damage < 0 {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} key 'damage' must not be negative"),
                ));
            }
            object.insert("damage".to_owned(), json!(damage));
        }
    }
    if let Some(meta_value) = map_get(mapping, "meta")
        && !matches!(meta_value, Yaml::Null)
    {
        let meta_mapping = meta_value.as_mapping().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} key 'meta' must be a mapping"),
            )
        })?;
        let meta = parse_item_meta(meta_mapping, kit, index)?;
        if !meta.is_empty() {
            object.insert("meta".to_owned(), Json::Object(meta));
        }
    }
    Ok(Json::Object(object).to_string())
}

fn parse_item_meta(
    mapping: &serde_yaml::Mapping,
    kit: &str,
    index: usize,
) -> Result<JsonMap<String, Json>, ImportFailure> {
    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta contains a non-string key"),
            ));
        };
        if !ITEM_META_KEYS.contains(&key) {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta contains unsupported key '{key}'"),
            ));
        }
    }
    let mut meta = JsonMap::new();
    if let Some(value) = map_get(mapping, "==") {
        let tag = value.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta '==' must be a string"),
            )
        })?;
        if tag.trim().is_empty() {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta '==' must not be empty"),
            ));
        }
    }
    if let Some(value) = map_get(mapping, "meta-type") {
        let tag = value.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'meta-type' must be a string"),
            )
        })?;
        if tag.trim().is_empty() {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'meta-type' must not be empty"),
            ));
        }
    }
    if let Some(value) = map_get(mapping, "display-name") {
        let display = value.as_str().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'display-name' must be a string"),
            )
        })?;
        meta.insert("display_name".to_owned(), json!(display));
    }
    if let Some(value) = map_get(mapping, "lore") {
        let sequence = value.as_sequence().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'lore' must be a sequence"),
            )
        })?;
        let mut lore = Vec::with_capacity(sequence.len());
        for line in sequence {
            let line = line.as_str().ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} meta 'lore' entries must be strings"),
                )
            })?;
            lore.push(json!(line));
        }
        meta.insert("lore".to_owned(), json!(lore));
    }
    if let Some(value) = map_get(mapping, "enchants") {
        let enchants_map = value.as_mapping().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'enchants' must be a mapping"),
            )
        })?;
        let mut enchants = BTreeMap::new();
        for (key, value) in enchants_map {
            let raw_name = key.as_str().ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} enchant names must be strings"),
                )
            })?;
            let canonical = canonical_enchant(raw_name).ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} has unknown enchantment '{raw_name}'"),
                )
            })?;
            let level = value.as_i64().ok_or_else(|| {
                ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!(
                        "kit '{kit}' item {index} enchantment '{raw_name}' level must be an integer"
                    ),
                )
            })?;
            if level <= 0 {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!(
                        "kit '{kit}' item {index} enchantment '{raw_name}' level must be positive"
                    ),
                ));
            }
            enchants.insert(canonical.to_owned(), level);
        }
        let mut object = JsonMap::new();
        for (name, level) in enchants {
            object.insert(name, json!(level));
        }
        meta.insert("enchants".to_owned(), Json::Object(object));
    }
    if let Some(value) = map_get(mapping, "color") {
        let color = match value {
            Yaml::String(text) if !text.is_empty() => json!(text),
            Yaml::Number(number) if number.as_i64().is_some() => json!(number.as_i64().unwrap()),
            _ => {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!(
                        "kit '{kit}' item {index} meta 'color' must be a non-empty string or integer"
                    ),
                ));
            }
        };
        meta.insert("color".to_owned(), color);
    }
    if let Some(value) = map_get(mapping, "potion") {
        let potion = match value {
            Yaml::String(text) if !text.is_empty() => json!(text),
            Yaml::Mapping(_) => yaml_to_json(value, kit, index)?,
            _ => {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} meta 'potion' must be a string or mapping"),
                ));
            }
        };
        meta.insert("potion".to_owned(), potion);
    }
    if let Some(value) = map_get(mapping, "durability") {
        let durability = value.as_i64().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'durability' must be an integer"),
            )
        })?;
        if durability < 0 {
            return Err(ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'durability' must not be negative"),
            ));
        }
        meta.insert("durability".to_owned(), json!(durability));
    }
    if let Some(value) = map_get(mapping, "unbreakable") {
        let flag = value.as_bool().ok_or_else(|| {
            ImportFailure::new(
                "E_ITEM_UNSUPPORTED",
                format!("kit '{kit}' item {index} meta 'unbreakable' must be a boolean"),
            )
        })?;
        meta.insert("unbreakable".to_owned(), json!(flag));
    }
    if let Some(value) = map_get(mapping, "nbt") {
        let nbt = match value {
            Yaml::String(text) if !text.is_empty() => json!(text),
            Yaml::Mapping(_) => yaml_to_json(value, kit, index)?,
            _ => {
                return Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!(
                        "kit '{kit}' item {index} meta 'nbt' must be a non-empty string or mapping"
                    ),
                ));
            }
        };
        meta.insert("nbt".to_owned(), nbt);
    }
    Ok(meta)
}

fn yaml_to_json(value: &Yaml, kit: &str, index: usize) -> Result<Json, ImportFailure> {
    match value {
        Yaml::Null => Ok(Json::Null),
        Yaml::Bool(flag) => Ok(json!(flag)),
        Yaml::Number(number) => {
            if let Some(int) = number.as_i64() {
                Ok(json!(int))
            } else if let Some(uint) = number.as_u64() {
                Ok(json!(uint))
            } else if let Some(float) = number.as_f64()
                && float.is_finite()
            {
                Ok(json!(float))
            } else {
                Err(ImportFailure::new(
                    "E_ITEM_UNSUPPORTED",
                    format!("kit '{kit}' item {index} has a non-finite number in metadata"),
                ))
            }
        }
        Yaml::String(text) => Ok(json!(text)),
        Yaml::Sequence(sequence) => {
            let mut out = Vec::with_capacity(sequence.len());
            for item in sequence {
                out.push(yaml_to_json(item, kit, index)?);
            }
            Ok(Json::Array(out))
        }
        Yaml::Mapping(mapping) => {
            let mut out = JsonMap::new();
            for (key, value) in mapping {
                let key = key.as_str().ok_or_else(|| {
                    ImportFailure::new(
                        "E_ITEM_UNSUPPORTED",
                        format!("kit '{kit}' item {index} metadata keys must be strings"),
                    )
                })?;
                out.insert(key.to_owned(), yaml_to_json(value, kit, index)?);
            }
            Ok(Json::Object(out))
        }
        Yaml::Tagged(_) => Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} contains unsupported YAML tags"),
        )),
    }
}

fn normalize_material(raw: &str, kit: &str, index: usize) -> Result<String, ImportFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} has an empty material"),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let (namespace, path) = match lower.split_once(':') {
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", lower.as_str()),
    };
    let valid = |text: &str| {
        !text.is_empty()
            && text.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '_' | '.' | '-' | '/')
            })
    };
    if !valid(namespace) || !valid(path) {
        return Err(ImportFailure::new(
            "E_ITEM_UNSUPPORTED",
            format!("kit '{kit}' item {index} has unsupported material '{raw}'"),
        ));
    }
    Ok(format!("{namespace}:{path}"))
}

fn canonical_enchant(raw: &str) -> Option<&'static str> {
    let lowered = raw.trim().to_ascii_lowercase();
    let normalized = lowered
        .strip_prefix("minecraft:")
        .unwrap_or(&lowered)
        .replace('-', "_");
    let name = match normalized.as_str() {
        "protection" | "protect_environmental" => "protection",
        "fire_protection" | "protect_fire" => "fire_protection",
        "feather_falling" | "protect_fall" => "feather_falling",
        "blast_protection" | "protect_explosions" => "blast_protection",
        "projectile_protection" | "protect_projectiles" => "projectile_protection",
        "respiration" | "oxygen" => "respiration",
        "aqua_affinity" | "water_worker" => "aqua_affinity",
        "thorns" => "thorns",
        "depth_strider" => "depth_strider",
        "frost_walker" => "frost_walker",
        "binding_curse" => "binding_curse",
        "soul_speed" => "soul_speed",
        "swift_sneak" => "swift_sneak",
        "sharpness" | "damage_all" => "sharpness",
        "smite" | "damage_undead" => "smite",
        "bane_of_arthropods" | "damage_arthropods" => "bane_of_arthropods",
        "knockback" => "knockback",
        "fire_aspect" => "fire_aspect",
        "looting" | "loot_bonus_mobs" => "looting",
        "sweeping" | "sweeping_edge" => "sweeping_edge",
        "efficiency" | "dig_speed" => "efficiency",
        "silk_touch" => "silk_touch",
        "unbreaking" | "durability" => "unbreaking",
        "fortune" | "loot_bonus_blocks" => "fortune",
        "power" | "arrow_damage" => "power",
        "punch" | "arrow_knockback" => "punch",
        "flame" | "arrow_fire" => "flame",
        "infinity" | "arrow_infinite" => "infinity",
        "luck_of_the_sea" | "luck" => "luck_of_the_sea",
        "lure" => "lure",
        "loyalty" => "loyalty",
        "impaling" => "impaling",
        "riptide" => "riptide",
        "channeling" => "channeling",
        "multishot" => "multishot",
        "quick_charge" => "quick_charge",
        "piercing" => "piercing",
        "mending" => "mending",
        "vanishing_curse" => "vanishing_curse",
        "wind_burst" => "wind_burst",
        "density" => "density",
        "breach" => "breach",
        _ => return None,
    };
    Some(name)
}

fn parse_money_value(
    value: &Yaml,
    path: &Path,
    source_key: &str,
    scale: i64,
) -> Result<i64, ImportFailure> {
    let raw = match value {
        Yaml::String(text) => text.clone(),
        Yaml::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(uint) = number.as_u64() {
                uint.to_string()
            } else {
                number.to_string()
            }
        }
        _ => {
            return Err(ImportFailure::new(
                "E_INVALID_MONEY",
                format!(
                    "{} ({source_key}) money must be a decimal string or number",
                    path.display()
                ),
            ));
        }
    };
    parse_decimal_to_minor(&raw, scale, source_key)
}

fn parse_decimal_to_minor(raw: &str, scale: i64, source_key: &str) -> Result<i64, ImportFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance is empty"),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("nan") || lower.contains("inf") {
        return Err(ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' is not a finite decimal"),
        ));
    }
    let (negative, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if unsigned.is_empty() || unsigned.matches('.').count() > 1 {
        return Err(ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' is not a valid decimal"),
        ));
    }
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((int_part, frac_part)) => (int_part, frac_part),
        None => (unsigned, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' is not a valid decimal"),
        ));
    }
    if !int_part.chars().all(|ch| ch.is_ascii_digit())
        || !frac_part.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' is not a valid decimal"),
        ));
    }
    let scale_usize = usize::try_from(scale).map_err(|_| {
        ImportFailure::new(
            "E_CURRENCY_SCALE",
            format!("currency scale {scale} is invalid"),
        )
    })?;
    if frac_part.len() > scale_usize {
        return Err(ImportFailure::new(
            "E_CURRENCY_PRECISION",
            format!(
                "'{source_key}' balance '{raw}' has {} fractional digits but target scale is {scale}; pass --currency-scale explicitly to raise it",
                frac_part.len()
            ),
        ));
    }
    let mut digits = String::new();
    if int_part.is_empty() {
        digits.push('0');
    } else {
        digits.push_str(int_part);
    }
    digits.push_str(frac_part);
    for _ in frac_part.len()..scale_usize {
        digits.push('0');
    }
    let magnitude: i128 = digits.parse().map_err(|_| {
        ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' overflows fixed-point range"),
        )
    })?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).map_err(|_| {
        ImportFailure::new(
            "E_INVALID_MONEY",
            format!("'{source_key}' balance '{raw}' overflows 64-bit fixed-point range"),
        )
    })
}

fn format_minor(amount: i128, scale: i64) -> String {
    let negative = amount < 0;
    let magnitude = amount.unsigned_abs();
    let digits = magnitude.to_string();
    let scale = usize::try_from(scale).unwrap_or(0);
    let formatted = if scale == 0 {
        digits
    } else if digits.len() <= scale {
        let mut padded = "0".repeat(scale + 1 - digits.len());
        padded.push_str(&digits);
        let split = padded.len() - scale;
        format!("{}.{}", &padded[..split], &padded[split..])
    } else {
        let split = digits.len() - scale;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if negative {
        format!("-{formatted}")
    } else {
        formatted
    }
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

fn list_userdata_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, ImportFailure> {
    list_files(dir, "userdata")
}

fn list_yml_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, ImportFailure> {
    list_files(dir, "warps")
}

fn list_files(dir: &Path, label: &str) -> Result<Vec<(String, PathBuf)>, ImportFailure> {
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
                format!("unexpected non-file entry in {label}: {}", path.display()),
            ));
        }
        if !(file_name.ends_with(".yml") || file_name.ends_with(".yaml")) {
            return Err(ImportFailure::new(
                "E_SCHEMA_UNSUPPORTED",
                format!("unexpected {label} file: {}", path.display()),
            ));
        }
        files.push((file_name, path));
    }
    Ok(files)
}

fn file_stem(file_name: &str) -> String {
    for ext in [".yml", ".yaml"] {
        if let Some(stem) = file_name.strip_suffix(ext) {
            return stem.to_owned();
        }
    }
    file_name.to_owned()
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

fn is_legacy_name(text: &str) -> bool {
    (1..=16).contains(&text.len())
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn resolve_legacy_userdata(
    ctx: &ImporterContext<'_>,
    name: &str,
    acknowledgements: &mut Vec<String>,
) -> Result<String, ImportFailure> {
    if !ctx.resolve_legacy_userdata {
        return Err(ImportFailure::new(
            "E_LEGACY_USERDATA",
            format!(
                "legacy name-keyed EssentialsX userdata '{name}.yml' requires --resolve-legacy-userdata and an unambiguous usercache.json entry"
            ),
        ));
    }
    let cache_path = ctx.source_root.join("usercache.json");
    if !cache_path.is_file() {
        return Err(ImportFailure::new(
            "E_IDENTITY_UNRESOLVED",
            format!(
                "legacy userdata '{name}' cannot be resolved: {} is missing",
                cache_path.display()
            ),
        ));
    }
    let text = fs::read_to_string(&cache_path).map_err(|err| {
        ImportFailure::new("E_IO", format!("read {}: {err}", cache_path.display()))
    })?;
    let entries: Json = serde_json::from_str(&text).map_err(|err| {
        ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            format!("malformed usercache.json: {err}"),
        )
    })?;
    let Some(array) = entries.as_array() else {
        return Err(ImportFailure::new(
            "E_SCHEMA_UNSUPPORTED",
            "usercache.json must be a JSON array",
        ));
    };
    let mut found = BTreeSet::new();
    for entry in array {
        let Some(entry_name) = entry.get("name").and_then(Json::as_str) else {
            continue;
        };
        let Some(entry_uuid) = entry.get("uuid").and_then(Json::as_str) else {
            continue;
        };
        if entry_name.eq_ignore_ascii_case(name) {
            let uuid = validate_uuid(entry_uuid, "usercache.json")?;
            found.insert(uuid);
        }
    }
    if found.len() != 1 {
        return Err(ImportFailure::new(
            "E_IDENTITY_UNRESOLVED",
            format!(
                "legacy userdata '{name}' matched {} usercache.json UUID(s); exact unambiguous resolution required",
                found.len()
            ),
        ));
    }
    let uuid = found.into_iter().next().expect("single uuid");
    acknowledgements.push(format!("essentials.resolve-legacy-userdata:{name}:{uuid}"));
    Ok(uuid)
}

fn write_target_sqlite(ir: &EssentialsIr, ctx: &ImporterContext<'_>) -> Result<(), ImportFailure> {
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
         CREATE TABLE users (
           uuid TEXT PRIMARY KEY,
           last_account_name TEXT,
           teleport_enabled INTEGER NOT NULL,
           ignore_json TEXT NOT NULL,
           nickname TEXT,
           muted INTEGER NOT NULL,
           jailed INTEGER NOT NULL,
           last_location_json TEXT,
           timestamps_json TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE homes (
           uuid TEXT NOT NULL,
           name TEXT NOT NULL,
           world TEXT NOT NULL,
           x REAL NOT NULL,
           y REAL NOT NULL,
           z REAL NOT NULL,
           yaw REAL NOT NULL,
           pitch REAL NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (uuid, name)
         );
         CREATE TABLE balances (
           uuid TEXT PRIMARY KEY,
           amount_minor INTEGER NOT NULL,
           currency TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE kit_cooldowns (
           uuid TEXT NOT NULL,
           kit_name TEXT NOT NULL,
           cooldown_until_ms INTEGER NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (uuid, kit_name)
         );
         CREATE TABLE warps (
           name TEXT PRIMARY KEY,
           world TEXT NOT NULL,
           x REAL NOT NULL,
           y REAL NOT NULL,
           z REAL NOT NULL,
           yaw REAL NOT NULL,
           pitch REAL NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE spawn (
           id INTEGER PRIMARY KEY CHECK (id = 1),
           world TEXT NOT NULL,
           x REAL NOT NULL,
           y REAL NOT NULL,
           z REAL NOT NULL,
           yaw REAL NOT NULL,
           pitch REAL NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE kits (
           name TEXT PRIMARY KEY,
           delay_seconds INTEGER NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL
         );
         CREATE TABLE kit_items (
           kit_name TEXT NOT NULL,
           slot_index INTEGER NOT NULL,
           item_json TEXT NOT NULL,
           source_system TEXT NOT NULL,
           source_row_id TEXT NOT NULL,
           import_run_id TEXT NOT NULL,
           PRIMARY KEY (kit_name, slot_index)
         );",
    )
    .map_err(|err| ImportFailure::new("E_IO", format!("initialize target schema: {err}")))?;

    let run_id = ctx.run_id;
    let tx = conn
        .transaction()
        .map_err(|err| ImportFailure::new("E_IO", format!("begin target transaction: {err}")))?;
    for (key, value, source_row_id) in [
        (
            "schema_version",
            TARGET_SCHEMA_VERSION.to_owned(),
            "schema:version",
        ),
        (
            "currency_symbol",
            ir.currency_symbol.clone(),
            "config.yml#currency-symbol",
        ),
        (
            "currency_scale",
            ir.currency_scale.to_string(),
            "config.yml#currency-scale",
        ),
        ("source_schema", ir.signature.clone(), "schema:signature"),
    ] {
        tx.execute(
            "INSERT INTO meta (key, value, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![key, value, SOURCE_SYSTEM, source_row_id, run_id],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write meta '{key}': {err}")))?;
    }
    for user in ir.users.values() {
        tx.execute(
            "INSERT INTO users (uuid, last_account_name, teleport_enabled, ignore_json, nickname, muted, jailed, last_location_json, timestamps_json, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            rusqlite::params![
                user.uuid,
                user.last_account_name,
                i64::from(user.teleport_enabled),
                user.ignore_json,
                user.nickname,
                i64::from(user.muted),
                i64::from(user.jailed),
                user.last_location_json,
                user.timestamps_json,
                SOURCE_SYSTEM,
                user.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write user '{}': {err}", user.uuid)))?;
    }
    for home in ir.homes.values() {
        tx.execute(
            "INSERT INTO homes (uuid, name, world, x, y, z, yaw, pitch, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            rusqlite::params![
                home.uuid,
                home.name,
                home.location.world,
                home.location.x,
                home.location.y,
                home.location.z,
                home.location.yaw,
                home.location.pitch,
                SOURCE_SYSTEM,
                home.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write home '{}': {err}", home.name)))?;
    }
    for balance in ir.balances.values() {
        tx.execute(
            "INSERT INTO balances (uuid, amount_minor, currency, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                balance.uuid,
                balance.amount_minor,
                ir.currency_symbol,
                SOURCE_SYSTEM,
                balance.source_row_id,
                run_id
            ],
        )
        .map_err(|err| {
            ImportFailure::new("E_IO", format!("write balance '{}': {err}", balance.uuid))
        })?;
    }
    for cooldown in ir.kit_cooldowns.values() {
        tx.execute(
            "INSERT INTO kit_cooldowns (uuid, kit_name, cooldown_until_ms, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                cooldown.uuid,
                cooldown.kit_name,
                cooldown.cooldown_until_ms,
                SOURCE_SYSTEM,
                cooldown.source_row_id,
                run_id
            ],
        )
        .map_err(|err| {
            ImportFailure::new(
                "E_IO",
                format!("write kit cooldown '{}': {err}", cooldown.kit_name),
            )
        })?;
    }
    for warp in ir.warps.values() {
        tx.execute(
            "INSERT INTO warps (name, world, x, y, z, yaw, pitch, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                warp.name,
                warp.location.world,
                warp.location.x,
                warp.location.y,
                warp.location.z,
                warp.location.yaw,
                warp.location.pitch,
                SOURCE_SYSTEM,
                warp.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write warp '{}': {err}", warp.name)))?;
    }
    if let Some(spawn) = &ir.spawn {
        tx.execute(
            "INSERT INTO spawn (id, world, x, y, z, yaw, pitch, source_system, source_row_id, import_run_id)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                spawn.location.world,
                spawn.location.x,
                spawn.location.y,
                spawn.location.z,
                spawn.location.yaw,
                spawn.location.pitch,
                SOURCE_SYSTEM,
                spawn.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write spawn: {err}")))?;
    }
    for kit in ir.kits.values() {
        tx.execute(
            "INSERT INTO kits (name, delay_seconds, source_system, source_row_id, import_run_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                kit.name,
                kit.delay_seconds,
                SOURCE_SYSTEM,
                kit.source_row_id,
                run_id
            ],
        )
        .map_err(|err| ImportFailure::new("E_IO", format!("write kit '{}': {err}", kit.name)))?;
        for item in &kit.items {
            tx.execute(
                "INSERT INTO kit_items (kit_name, slot_index, item_json, source_system, source_row_id, import_run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    kit.name,
                    item.slot_index,
                    item.item_json,
                    SOURCE_SYSTEM,
                    item.source_row_id,
                    run_id
                ],
            )
            .map_err(|err| {
                ImportFailure::new("E_IO", format!("write kit item '{}': {err}", kit.name))
            })?;
        }
    }
    tx.commit()
        .map_err(|err| ImportFailure::new("E_IO", format!("commit target sqlite: {err}")))?;
    verify_balance_conservation(&conn, ir.balance_total_minor, ir.balances.len() as u64)?;
    conn.execute_batch("PRAGMA synchronous = FULL;")
        .map_err(|err| ImportFailure::new("E_IO", format!("finalize target pragma: {err}")))?;
    Ok(())
}

fn verify_balance_conservation(
    conn: &Connection,
    expected_total: i128,
    expected_count: u64,
) -> Result<(), ImportFailure> {
    let mut stmt = conn
        .prepare("SELECT amount_minor FROM balances ORDER BY uuid")
        .map_err(|err| {
            ImportFailure::new(
                "E_BALANCE_CONSERVATION",
                format!("read target balances for conservation check: {err}"),
            )
        })?;
    let rows = stmt
        .query_map([], |row| row.get::<_, i64>(0))
        .map_err(|err| {
            ImportFailure::new(
                "E_BALANCE_CONSERVATION",
                format!("query target balances for conservation check: {err}"),
            )
        })?;
    let mut total: i128 = 0;
    let mut count = 0u64;
    for row in rows {
        let amount = row.map_err(|err| {
            ImportFailure::new(
                "E_BALANCE_CONSERVATION",
                format!("read target balance row: {err}"),
            )
        })?;
        let next = total.checked_add(amount as i128).ok_or_else(|| {
            ImportFailure::new("E_BALANCE_CONSERVATION", "target balance sum overflow")
        })?;
        total = next;
        count += 1;
    }
    if total != expected_total || count != expected_count {
        return Err(ImportFailure::new(
            "E_BALANCE_CONSERVATION",
            format!(
                "balance conservation failed: source_total={expected_total} source_count={expected_count} target_total={total} target_count={count}"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixed_point_decimals_without_float_rounding() {
        assert_eq!(parse_decimal_to_minor("123.45", 2, "t").unwrap(), 12345);
        assert_eq!(parse_decimal_to_minor("-5.50", 2, "t").unwrap(), -550);
        assert_eq!(parse_decimal_to_minor("+0.01", 2, "t").unwrap(), 1);
        assert_eq!(parse_decimal_to_minor("7", 2, "t").unwrap(), 700);
        assert_eq!(parse_decimal_to_minor("7", 0, "t").unwrap(), 7);
        assert_eq!(parse_decimal_to_minor(".5", 2, "t").unwrap(), 50);
        assert_eq!(
            parse_decimal_to_minor("90071992547409.93", 2, "t").unwrap(),
            9_007_199_254_740_993
        );
        assert_eq!(parse_decimal_to_minor("0.001", 3, "t").unwrap(), 1);
    }

    #[test]
    fn rejects_precision_loss_and_non_finite_money() {
        let err = parse_decimal_to_minor("1.234", 2, "t").unwrap_err();
        assert_eq!(err.code, "E_CURRENCY_PRECISION");
        for bad in ["NaN", "Infinity", "-inf", "1e3", "12x", "--1", "1..2", ""] {
            let err = parse_decimal_to_minor(bad, 2, "t").unwrap_err();
            assert_eq!(err.code, "E_INVALID_MONEY", "input {bad}");
        }
    }

    #[test]
    fn validates_uuid_and_geyser_bedrock_ids() {
        assert_eq!(
            validate_uuid("00000000-0000-0000-0000-000000000102", "t").unwrap(),
            "00000000-0000-0000-0000-000000000102"
        );
        assert_eq!(
            validate_uuid("12345678-1234-4234-8234-123456789ABC", "t").unwrap(),
            "12345678-1234-4234-8234-123456789abc"
        );
        assert_eq!(
            validate_uuid("00000000-0000-0000-0000-000000000000", "t")
                .unwrap_err()
                .code,
            "E_INVALID_UUID"
        );
        assert_eq!(
            validate_uuid("not-a-uuid", "t").unwrap_err().code,
            "E_INVALID_UUID"
        );
        assert!(is_legacy_name("Player_01"));
        assert!(!is_legacy_name("Player-01"));
    }

    #[test]
    fn formats_minor_units_deterministically() {
        assert_eq!(format_minor(12345, 2), "123.45");
        assert_eq!(format_minor(-550, 2), "-5.50");
        assert_eq!(format_minor(5, 2), "0.05");
        assert_eq!(format_minor(5, 3), "0.005");
        assert_eq!(format_minor(42, 0), "42");
    }

    #[test]
    fn kit_item_codec_supports_simple_and_bukkit_maps() {
        let simple = parse_simple_item("STONE:16", "starter", 0).unwrap();
        assert_eq!(simple, r#"{"amount":16,"type":"minecraft:stone"}"#);
        let doc: Yaml = serde_yaml::from_str(
            "==: org.bukkit.inventory.ItemStack\ntype: DIAMOND_SWORD\namount: 1\nmeta:\n  ==: org.bukkit.inventory.meta.ItemMeta\n  meta-type: UNSPECIFIC\n  display-name: '&bBlade'\n  lore:\n    - '&7line'\n  enchants:\n    DAMAGE_ALL: 5\n    UNBREAKING: 2\n  unbreakable: true\n",
        )
        .unwrap();
        let mapping = doc.as_mapping().unwrap();
        let item = parse_serialized_item(mapping, "starter", 0).unwrap();
        let parsed: Json = serde_json::from_str(&item).unwrap();
        assert_eq!(parsed["type"], "minecraft:diamond_sword");
        assert_eq!(parsed["meta"]["display_name"], "&bBlade");
        assert_eq!(parsed["meta"]["lore"][0], "&7line");
        assert_eq!(parsed["meta"]["enchants"]["sharpness"], 5);
        assert_eq!(parsed["meta"]["enchants"]["unbreaking"], 2);
        assert_eq!(parsed["meta"]["unbreakable"], true);
    }

    #[test]
    fn kit_item_codec_fails_loud_on_unknown_item_parts() {
        let doc: Yaml = serde_yaml::from_str("type: STONE\ncustom-provider: thing\n").unwrap();
        let err = parse_serialized_item(doc.as_mapping().unwrap(), "starter", 2).unwrap_err();
        assert_eq!(err.code, "E_ITEM_UNSUPPORTED");
        let doc: Yaml =
            serde_yaml::from_str("type: STONE\nmeta:\n  enchants:\n    CUSTOM_ENCHANT: 1\n")
                .unwrap();
        let err = parse_serialized_item(doc.as_mapping().unwrap(), "starter", 3).unwrap_err();
        assert_eq!(err.code, "E_ITEM_UNSUPPORTED");
        assert!(err.message.contains("unknown enchantment"));
        let err = parse_simple_item("STONE:0", "starter", 1).unwrap_err();
        assert_eq!(err.code, "E_ITEM_UNSUPPORTED");
    }

    #[test]
    fn rejects_duplicate_yaml_mapping_keys() {
        let doc = serde_yaml::from_str::<Yaml>(
            "kits:\n  starter:\n    delay: 1\n  starter:\n    delay: 2\n",
        );
        assert!(doc.is_err(), "duplicate kit names must fail loudly");
    }

    #[test]
    fn balance_conservation_check_detects_drift() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE balances (uuid TEXT PRIMARY KEY, amount_minor INTEGER NOT NULL);
             INSERT INTO balances VALUES ('a', 100), ('b', -25);",
        )
        .unwrap();
        verify_balance_conservation(&conn, 75, 2).unwrap();
        let err = verify_balance_conservation(&conn, 76, 2).unwrap_err();
        assert_eq!(err.code, "E_BALANCE_CONSERVATION");
        let err = verify_balance_conservation(&conn, 75, 1).unwrap_err();
        assert_eq!(err.code, "E_BALANCE_CONSERVATION");
    }

    #[test]
    fn coordinate_validation_rejects_non_finite_and_out_of_bounds() {
        let path = Path::new("x.yml");
        assert_eq!(
            parse_coordinate_value(&Yaml::Number(serde_yaml::Number::from(64)), "y", path, "l")
                .unwrap(),
            64.0
        );
        let nan: Yaml = serde_yaml::from_str(".nan").unwrap();
        assert_eq!(
            parse_coordinate_value(&nan, "y", path, "l")
                .unwrap_err()
                .code,
            "E_COORDINATE_INVALID"
        );
        let huge = Yaml::Number(serde_yaml::Number::from(99_000_000));
        assert_eq!(
            parse_coordinate_value(&huge, "x", path, "l")
                .unwrap_err()
                .code,
            "E_COORDINATE_INVALID"
        );
    }
}
