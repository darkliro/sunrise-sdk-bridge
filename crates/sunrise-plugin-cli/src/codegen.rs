//! Deterministic typed Rust code generation for migrated Sunrise plugins.

use std::collections::BTreeSet;

use crate::contracts::{
    CodegenOutput, CommandDecl, ConfigField, ConfigSchema, ConfigValueKind, EventHandlerSpec,
    GeneratedFile, MigrationSpec, ScaffoldVariant, SqlColumn, SqlSchema, SqlTable,
    StructuredDiagnostic,
};

pub fn generate_plugin_files(
    spec: &MigrationSpec,
    name: &str,
    struct_name: &str,
    variant: ScaffoldVariant,
) -> CodegenOutput {
    let _ = name;
    let mut files = Vec::new();
    let mut diagnostics = Vec::new();

    if let Some(config) = &spec.config {
        files.push(GeneratedFile {
            path: "src/config.rs".to_owned(),
            content: render_config_rs(config),
        });
        files.push(GeneratedFile {
            path: "resources/config.toml".to_owned(),
            content: render_config_toml(config),
        });
    }
    if !spec.commands.is_empty() {
        files.push(GeneratedFile {
            path: "src/commands.rs".to_owned(),
            content: render_commands_rs(&spec.commands),
        });
    }
    if !spec.event_handlers.is_empty() {
        files.push(GeneratedFile {
            path: "src/events.rs".to_owned(),
            content: render_events_rs(&spec.event_handlers, &mut diagnostics),
        });
    }
    if let Some(sql) = &spec.sql {
        files.push(GeneratedFile {
            path: "src/storage.rs".to_owned(),
            content: render_storage_rs(sql),
        });
    }

    files.push(GeneratedFile {
        path: "sim.toml".to_owned(),
        content: crate::oracle_gen::render_sim_toml(spec, struct_name, variant),
    });

    CodegenOutput { files, diagnostics }
}

pub fn extra_cargo_deps(spec: &MigrationSpec) -> Vec<String> {
    let mut deps = Vec::new();
    if spec.config.is_some() {
        deps.push("serde = { version = \"1\", features = [\"derive\"] }".to_owned());
        deps.push("toml = \"0.8\"".to_owned());
    }
    if spec.sql.is_some() {
        deps.push(
            "rusqlite = { version = \"0.41\", default-features = false, features = [\"bundled\"] }"
                .to_owned(),
        );
    }
    deps
}

fn render_commands_rs(commands: &[CommandDecl]) -> String {
    let mut lines = vec![
        "use sunrise_plugin_sdk::prelude::*;".to_owned(),
        String::new(),
        "pub fn register_commands(ctx: &mut PluginContext<'_>) -> SdkResult<()> {".to_owned(),
    ];

    for command in commands {
        let name = command.name.trim();
        if name.is_empty() {
            continue;
        }
        let description = command
            .description
            .as_deref()
            .map(str::trim)
            .filter(|description| !description.is_empty())
            .unwrap_or("Migrated command");
        let usage = command
            .usage
            .as_deref()
            .map(str::trim)
            .filter(|usage| !usage.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("/{name}"));

        let mut spec = format!("CommandSpec::new({})", rust_string(name));
        spec.push_str(&format!(".description({})", rust_string(description)));
        spec.push_str(&format!(".usage({})", rust_string(&usage)));
        for alias in &command.aliases {
            let alias = alias.trim();
            if !alias.is_empty() {
                spec.push_str(&format!(".alias({})", rust_string(alias)));
            }
        }
        let permission = command
            .permission
            .as_deref()
            .map(str::trim)
            .filter(|permission| !permission.is_empty());
        if let Some(permission) = permission {
            spec.push_str(&format!(".permission({})", rust_string(permission)));
        }

        lines.push(format!(
            "    ctx.register_command({spec}, Box::new(|command_ctx, server, sink| {{"
        ));
        if let Some(permission) = permission {
            let message = crate::oracle_gen::command_denial_message(command);
            lines.push(format!(
                "        if !command_ctx.actor.has_permission(server.permissions(), {}) {{",
                rust_string(permission)
            ));
            lines.push(format!(
                "            sink.send_message({});",
                rust_string(&message)
            ));
            lines.push(format!(
                "            return CommandResult::Denied(String::from({}));",
                rust_string(&message)
            ));
            lines.push("        }".to_owned());
        }
        lines.push(format!(
            "        sink.send_message({});",
            rust_string(&crate::oracle_gen::command_success_message(name))
        ));
        lines.push("        CommandResult::Ok(Some(String::from(\"ok\")))".to_owned());
        lines.push("    }))?;".to_owned());
    }

    lines.push("    Ok(())".to_owned());
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

fn render_events_rs(
    handlers: &[EventHandlerSpec],
    diagnostics: &mut Vec<StructuredDiagnostic>,
) -> String {
    let mut lines = vec![
        "use sunrise_plugin_sdk::prelude::*;".to_owned(),
        String::new(),
        "pub fn register_events(ctx: &mut PluginContext<'_>) {".to_owned(),
    ];
    let mut registered = 0usize;

    for handler in handlers {
        let mapped = if handler.supported {
            handler.sdk_event.as_deref().and_then(normalize_event_path)
        } else {
            None
        };
        if let Some(path) = mapped {
            let method = sanitize_comment(&handler.method_name);
            let method = if method.is_empty() {
                "handler".to_owned()
            } else {
                method
            };
            let file = sanitize_comment(&handler.file);
            lines.push(format!(
                "    ctx.subscribe::<{path}>({}, |_event, _server| {{",
                event_priority(&handler.priority)
            ));
            lines.push(format!(
                "        // Migrated from @EventHandler {method} ({file}:{})",
                handler.line
            ));
            lines.push("    });".to_owned());
            registered += 1;
        } else {
            diagnostics.push(StructuredDiagnostic {
                level: "warning".to_owned(),
                code: Some("codegen.event_unsupported".to_owned()),
                file: Some(handler.file.clone()),
                line: Some(handler.line),
                column: None,
                message: format!(
                    "Event `{}` handled by `{}` is not mapped to a supported Sunrise SDK event.",
                    handler.event_type, handler.method_name
                ),
                hint: Some(
                    "Map this @EventHandler to an SDK event or bridge it explicitly before migrating."
                        .to_owned(),
                ),
            });
        }
    }

    if registered == 0 {
        lines.push("    let _ = ctx;".to_owned());
    }
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

fn event_priority(raw: &str) -> &'static str {
    let normalized = raw.trim().to_ascii_uppercase();
    match normalized.as_str() {
        "LOWEST" | "EVENTPRIORITY::LOWEST" => "EventPriority::Lowest",
        "LOW" | "EVENTPRIORITY::LOW" => "EventPriority::Low",
        "HIGH" | "EVENTPRIORITY::HIGH" => "EventPriority::High",
        "HIGHEST" | "EVENTPRIORITY::HIGHEST" => "EventPriority::Highest",
        "MONITOR" | "EVENTPRIORITY::MONITOR" => "EventPriority::Monitor",
        _ => "EventPriority::Normal",
    }
}

fn normalize_event_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("::") {
        if !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == ':')
        {
            return None;
        }
        return if trimmed.starts_with("events::") {
            Some(format!("sunrise_plugin_sdk::{trimmed}"))
        } else {
            Some(trimmed.to_owned())
        };
    }
    if !is_rust_ident(trimmed) {
        return None;
    }
    Some(
        canonical_event_path(trimmed)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("sunrise_plugin_sdk::events::{trimmed}")),
    )
}

fn canonical_event_path(name: &str) -> Option<&'static str> {
    let path = match name {
        "BlockBreakEvent" => "sunrise_plugin_sdk::events::block::BlockBreakEvent",
        "BlockPlaceEvent" => "sunrise_plugin_sdk::events::block::BlockPlaceEvent",
        "BlockDamageEvent" => "sunrise_plugin_sdk::events::block::BlockDamageEvent",
        "BlockBurnEvent" => "sunrise_plugin_sdk::events::block::BlockBurnEvent",
        "BlockIgniteEvent" => "sunrise_plugin_sdk::events::block::BlockIgniteEvent",
        "BlockExplodeEvent" => "sunrise_plugin_sdk::events::block::BlockExplodeEvent",
        "BlockFromToEvent" => "sunrise_plugin_sdk::events::block::BlockFromToEvent",
        "BlockGrowEvent" => "sunrise_plugin_sdk::events::block::BlockGrowEvent",
        "BlockSpreadEvent" => "sunrise_plugin_sdk::events::block::BlockSpreadEvent",
        "BlockFadeEvent" => "sunrise_plugin_sdk::events::block::BlockFadeEvent",
        "BlockPhysicsEvent" => "sunrise_plugin_sdk::events::block::BlockPhysicsEvent",
        "BlockRedstoneEvent" => "sunrise_plugin_sdk::events::block::BlockRedstoneEvent",
        "SignChangeEvent" => "sunrise_plugin_sdk::events::block::SignChangeEvent",
        "LeavesDecayEvent" => "sunrise_plugin_sdk::events::block::LeavesDecayEvent",
        "BlockPistonExtendEvent" => "sunrise_plugin_sdk::events::block::BlockPistonExtendEvent",
        "BlockPistonRetractEvent" => "sunrise_plugin_sdk::events::block::BlockPistonRetractEvent",
        "BlockFormEvent" => "sunrise_plugin_sdk::events::block::BlockFormEvent",
        "BlockFertilizeEvent" => "sunrise_plugin_sdk::events::block::BlockFertilizeEvent",
        "CampfireStartEvent" => "sunrise_plugin_sdk::events::block::CampfireStartEvent",
        "BlockDispenseEvent" => "sunrise_plugin_sdk::events::block::BlockDispenseEvent",
        "ChunkLoadEvent" => "sunrise_plugin_sdk::events::chunk::ChunkLoadEvent",
        "ChunkUnloadEvent" => "sunrise_plugin_sdk::events::chunk::ChunkUnloadEvent",
        "ChunkPopulateEvent" => "sunrise_plugin_sdk::events::chunk::ChunkPopulateEvent",
        "EntitySpawnEvent" => "sunrise_plugin_sdk::events::entity::EntitySpawnEvent",
        "CreatureSpawnEvent" => "sunrise_plugin_sdk::events::entity::CreatureSpawnEvent",
        "EntityDeathEvent" => "sunrise_plugin_sdk::events::entity::EntityDeathEvent",
        "EntityDamageEvent" => "sunrise_plugin_sdk::events::entity::EntityDamageEvent",
        "EntityDamageByEntityEvent" => {
            "sunrise_plugin_sdk::events::entity::EntityDamageByEntityEvent"
        }
        "EntityDamageByBlockEvent" => {
            "sunrise_plugin_sdk::events::entity::EntityDamageByBlockEvent"
        }
        "EntityRegainHealthEvent" => "sunrise_plugin_sdk::events::entity::EntityRegainHealthEvent",
        "EntityTargetEvent" => "sunrise_plugin_sdk::events::entity::EntityTargetEvent",
        "EntityTeleportEvent" => "sunrise_plugin_sdk::events::entity::EntityTeleportEvent",
        "EntityExplodeEvent" => "sunrise_plugin_sdk::events::entity::EntityExplodeEvent",
        "EntityCombustEvent" => "sunrise_plugin_sdk::events::entity::EntityCombustEvent",
        "EntityPotionEffectEvent" => "sunrise_plugin_sdk::events::entity::EntityPotionEffectEvent",
        "EntityPickupItemEvent" => "sunrise_plugin_sdk::events::entity::EntityPickupItemEvent",
        "ProjectileLaunchEvent" => "sunrise_plugin_sdk::events::entity::ProjectileLaunchEvent",
        "ProjectileHitEvent" => "sunrise_plugin_sdk::events::entity::ProjectileHitEvent",
        "FoodLevelChangeEvent" => "sunrise_plugin_sdk::events::entity::FoodLevelChangeEvent",
        "EntityChangeBlockEvent" => "sunrise_plugin_sdk::events::entity::EntityChangeBlockEvent",
        "InventoryOpenEvent" => "sunrise_plugin_sdk::events::inventory::InventoryOpenEvent",
        "InventoryCloseEvent" => "sunrise_plugin_sdk::events::inventory::InventoryCloseEvent",
        "InventoryClickEvent" => "sunrise_plugin_sdk::events::inventory::InventoryClickEvent",
        "InventoryDragEvent" => "sunrise_plugin_sdk::events::inventory::InventoryDragEvent",
        "InventoryInteractEvent" => "sunrise_plugin_sdk::events::inventory::InventoryInteractEvent",
        "InventoryMoveItemEvent" => "sunrise_plugin_sdk::events::inventory::InventoryMoveItemEvent",
        "CraftItemEvent" => "sunrise_plugin_sdk::events::inventory::CraftItemEvent",
        "PrepareItemCraftEvent" => "sunrise_plugin_sdk::events::inventory::PrepareItemCraftEvent",
        "PrepareAnvilEvent" => "sunrise_plugin_sdk::events::inventory::PrepareAnvilEvent",
        "FurnaceSmeltEvent" => "sunrise_plugin_sdk::events::inventory::FurnaceSmeltEvent",
        "VehicleEnterEvent" => "sunrise_plugin_sdk::events::misc::VehicleEnterEvent",
        "VehicleExitEvent" => "sunrise_plugin_sdk::events::misc::VehicleExitEvent",
        "VehicleDestroyEvent" => "sunrise_plugin_sdk::events::misc::VehicleDestroyEvent",
        "VehicleMoveEvent" => "sunrise_plugin_sdk::events::misc::VehicleMoveEvent",
        "HangingBreakEvent" => "sunrise_plugin_sdk::events::misc::HangingBreakEvent",
        "HangingPlaceEvent" => "sunrise_plugin_sdk::events::misc::HangingPlaceEvent",
        "EnchantItemEvent" => "sunrise_plugin_sdk::events::misc::EnchantItemEvent",
        "PrepareItemEnchantEvent" => "sunrise_plugin_sdk::events::misc::PrepareItemEnchantEvent",
        "RaidTriggerEvent" => "sunrise_plugin_sdk::events::misc::RaidTriggerEvent",
        "RaidFinishEvent" => "sunrise_plugin_sdk::events::misc::RaidFinishEvent",
        "AsyncPlayerPreLoginEvent" => {
            "sunrise_plugin_sdk::events::player::AsyncPlayerPreLoginEvent"
        }
        "PlayerLoginEvent" => "sunrise_plugin_sdk::events::player::PlayerLoginEvent",
        "PlayerJoinEvent" => "sunrise_plugin_sdk::events::player::PlayerJoinEvent",
        "PlayerQuitEvent" => "sunrise_plugin_sdk::events::player::PlayerQuitEvent",
        "PlayerKickEvent" => "sunrise_plugin_sdk::events::player::PlayerKickEvent",
        "PlayerMoveEvent" => "sunrise_plugin_sdk::events::player::PlayerMoveEvent",
        "PlayerTeleportEvent" => "sunrise_plugin_sdk::events::player::PlayerTeleportEvent",
        "PlayerRespawnEvent" => "sunrise_plugin_sdk::events::player::PlayerRespawnEvent",
        "PlayerDeathEvent" => "sunrise_plugin_sdk::events::player::PlayerDeathEvent",
        "PlayerInteractEvent" => "sunrise_plugin_sdk::events::player::PlayerInteractEvent",
        "PlayerInteractEntityEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerInteractEntityEvent"
        }
        "PlayerDropItemEvent" => "sunrise_plugin_sdk::events::player::PlayerDropItemEvent",
        "PlayerItemConsumeEvent" => "sunrise_plugin_sdk::events::player::PlayerItemConsumeEvent",
        "PlayerItemHeldEvent" => "sunrise_plugin_sdk::events::player::PlayerItemHeldEvent",
        "PlayerSwapHandItemsEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerSwapHandItemsEvent"
        }
        "PlayerCommandPreprocessEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerCommandPreprocessEvent"
        }
        "PlayerGameModeChangeEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerGameModeChangeEvent"
        }
        "PlayerToggleSneakEvent" => "sunrise_plugin_sdk::events::player::PlayerToggleSneakEvent",
        "PlayerToggleSprintEvent" => "sunrise_plugin_sdk::events::player::PlayerToggleSprintEvent",
        "PlayerToggleFlightEvent" => "sunrise_plugin_sdk::events::player::PlayerToggleFlightEvent",
        "PlayerExpChangeEvent" => "sunrise_plugin_sdk::events::player::PlayerExpChangeEvent",
        "PlayerLevelChangeEvent" => "sunrise_plugin_sdk::events::player::PlayerLevelChangeEvent",
        "PlayerChangedWorldEvent" => "sunrise_plugin_sdk::events::player::PlayerChangedWorldEvent",
        "PlayerBucketFillEvent" => "sunrise_plugin_sdk::events::player::PlayerBucketFillEvent",
        "PlayerBucketEmptyEvent" => "sunrise_plugin_sdk::events::player::PlayerBucketEmptyEvent",
        "PlayerArmorStandManipulateEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerArmorStandManipulateEvent"
        }
        "AsyncChatEvent" => "sunrise_plugin_sdk::events::player::AsyncChatEvent",
        "PlayerItemBreakEvent" => "sunrise_plugin_sdk::events::player::PlayerItemBreakEvent",
        "PlayerPickupArrowEvent" => "sunrise_plugin_sdk::events::player::PlayerPickupArrowEvent",
        "PlayerTakeLecternBookEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerTakeLecternBookEvent"
        }
        "PluginMessageEvent" => "sunrise_plugin_sdk::events::player::PluginMessageEvent",
        "PlayerRegisterChannelEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerRegisterChannelEvent"
        }
        "PlayerUnregisterChannelEvent" => {
            "sunrise_plugin_sdk::events::player::PlayerUnregisterChannelEvent"
        }
        "ServerLoadEvent" => "sunrise_plugin_sdk::events::server::ServerLoadEvent",
        "ServerListPingEvent" => "sunrise_plugin_sdk::events::server::ServerListPingEvent",
        "ServerCommandEvent" => "sunrise_plugin_sdk::events::server::ServerCommandEvent",
        "TabCompleteEvent" => "sunrise_plugin_sdk::events::server::TabCompleteEvent",
        "PluginEnableEvent" => "sunrise_plugin_sdk::events::server::PluginEnableEvent",
        "PluginDisableEvent" => "sunrise_plugin_sdk::events::server::PluginDisableEvent",
        "BroadcastMessageEvent" => "sunrise_plugin_sdk::events::server::BroadcastMessageEvent",
        "WorldLoadEvent" => "sunrise_plugin_sdk::events::world::WorldLoadEvent",
        "WorldUnloadEvent" => "sunrise_plugin_sdk::events::world::WorldUnloadEvent",
        "WorldSaveEvent" => "sunrise_plugin_sdk::events::world::WorldSaveEvent",
        "SpawnChangeEvent" => "sunrise_plugin_sdk::events::world::SpawnChangeEvent",
        "PortalCreateEvent" => "sunrise_plugin_sdk::events::world::PortalCreateEvent",
        "WeatherChangeEvent" => "sunrise_plugin_sdk::events::world::WeatherChangeEvent",
        "ThunderChangeEvent" => "sunrise_plugin_sdk::events::world::ThunderChangeEvent",
        "LightningStrikeEvent" => "sunrise_plugin_sdk::events::world::LightningStrikeEvent",
        _ => return None,
    };
    Some(path)
}

fn render_storage_rs(sql: &SqlSchema) -> String {
    let mut lines = vec![
        "use std::path::Path;".to_owned(),
        String::new(),
        "use rusqlite::Connection;".to_owned(),
        String::new(),
        "pub const CREATE_TABLES: &[&str] = &[".to_owned(),
    ];
    for table in &sql.tables {
        lines.push(format!("    {},", rust_string(&table_create_sql(table))));
    }
    lines.push("];".to_owned());
    lines.push(String::new());

    let mut used_types = BTreeSet::new();
    for table in &sql.tables {
        let struct_name = unique_type_name(&table.name, &mut used_types);
        lines.push("#[allow(dead_code)]".to_owned());
        lines.push("#[derive(Debug, Clone, PartialEq)]".to_owned());
        lines.push(format!("pub struct {struct_name} {{"));
        let mut used_fields = BTreeSet::new();
        for column in &table.columns {
            let ident = unique_ident(&rust_ident(&column.name), &mut used_fields);
            let base = sql_rust_type(&column.sql_type);
            let field_type = if column.nullable {
                format!("Option<{base}>")
            } else {
                base.to_owned()
            };
            lines.push(format!("    pub {ident}: {field_type},"));
        }
        lines.push("}".to_owned());
        lines.push(String::new());
    }

    lines.extend([
        "pub struct Storage {".to_owned(),
        "    connection: Connection,".to_owned(),
        "}".to_owned(),
        String::new(),
        "impl Storage {".to_owned(),
        "    pub fn open(path: impl AsRef<Path>) -> Result<Self, rusqlite::Error> {".to_owned(),
        "        let connection = Connection::open(path)?;".to_owned(),
        "        Ok(Self { connection })".to_owned(),
        "    }".to_owned(),
        String::new(),
        "    pub fn from_connection(connection: Connection) -> Self {".to_owned(),
        "        Self { connection }".to_owned(),
        "    }".to_owned(),
        String::new(),
        "    pub fn connection(&self) -> &Connection {".to_owned(),
        "        &self.connection".to_owned(),
        "    }".to_owned(),
        String::new(),
        "    pub fn connection_mut(&mut self) -> &mut Connection {".to_owned(),
        "        &mut self.connection".to_owned(),
        "    }".to_owned(),
        String::new(),
        "    pub fn migrate(&self) -> Result<(), rusqlite::Error> {".to_owned(),
        "        for statement in CREATE_TABLES {".to_owned(),
        "            self.connection.execute_batch(statement)?;".to_owned(),
        "        }".to_owned(),
        "        Ok(())".to_owned(),
        "    }".to_owned(),
        String::new(),
        "    pub fn schema_sql(&self) -> String {".to_owned(),
        "        CREATE_TABLES.join(\"\\n\\n\")".to_owned(),
        "    }".to_owned(),
        "}".to_owned(),
        String::new(),
        "pub fn schema_sql() -> String {".to_owned(),
        "    CREATE_TABLES.join(\"\\n\\n\")".to_owned(),
        "}".to_owned(),
    ]);

    lines.join("\n") + "\n"
}

fn table_create_sql(table: &SqlTable) -> String {
    let trimmed = table.create_sql.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    let mut definitions = Vec::new();
    for column in &table.columns {
        definitions.push(sql_column_definition(column));
    }
    format!(
        "CREATE TABLE IF NOT EXISTS {} ({});",
        quote_sql_ident(&table.name),
        definitions.join(", ")
    )
}

fn sql_column_definition(column: &SqlColumn) -> String {
    let mut definition = format!(
        "{} {}",
        quote_sql_ident(&column.name),
        column.sql_type.trim()
    );
    if column.primary_key {
        definition.push_str(" PRIMARY KEY");
    }
    if !column.nullable && !column.primary_key {
        definition.push_str(" NOT NULL");
    }
    if let Some(default) = column.default.as_deref() {
        let default = default.trim();
        if !default.is_empty() {
            definition.push_str(&format!(" DEFAULT {default}"));
        }
    }
    definition
}

fn quote_sql_ident(raw: &str) -> String {
    format!("\"{}\"", raw.replace('"', "\"\""))
}

fn sql_rust_type(sql_type: &str) -> &'static str {
    let upper = sql_type.trim().to_ascii_uppercase();
    if upper.contains("BOOL") {
        "bool"
    } else if upper.contains("INT") {
        "i64"
    } else if upper.contains("REAL")
        || upper.contains("FLOA")
        || upper.contains("DOUB")
        || upper.contains("DEC")
        || upper.contains("NUM")
    {
        "f64"
    } else if upper.contains("BLOB") || upper.contains("BINARY") {
        "Vec<u8>"
    } else {
        "String"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarKind {
    String,
    Integer,
    Float,
    Boolean,
    StringList,
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FieldType {
    Scalar(ScalarKind),
    Table(String),
}

#[derive(Debug, Clone)]
struct ModelField {
    key: String,
    ident: String,
    ty: FieldType,
    default: Option<String>,
    required: bool,
}

#[derive(Debug, Clone)]
struct TableDef {
    name: String,
    fields: Vec<ModelField>,
}

#[derive(Debug, Clone)]
struct ConfigModel {
    tables: Vec<TableDef>,
}

impl ConfigModel {
    fn table(&self, name: &str) -> Option<&TableDef> {
        self.tables.iter().find(|table| table.name == name)
    }
}

#[derive(Debug, Clone)]
struct OwnedField {
    key: String,
    kind: ConfigValueKind,
    default: Option<String>,
    required: bool,
    children: Vec<OwnedField>,
}

fn render_config_rs(schema: &ConfigSchema) -> String {
    let model = build_config_model(schema);
    let mut lines = vec![
        "use serde::{Deserialize, Serialize};".to_owned(),
        String::new(),
    ];

    for table in &model.tables {
        lines.push("#[derive(Debug, Clone, Serialize, Deserialize)]".to_owned());
        lines.push(format!("pub struct {} {{", table.name));
        for field in &table.fields {
            lines.push(format!(
                "    #[serde(rename = {})]",
                rust_string(&field.key)
            ));
            if field.uses_serde_default() {
                if matches!(&field.ty, FieldType::Table(_)) {
                    lines.push("    #[serde(default)]".to_owned());
                } else if field.needs_default_helper(&table.name) {
                    lines.push(format!(
                        "    #[serde(default = {})]",
                        rust_string(&default_helper_name(&table.name, &field.ident))
                    ));
                }
            }
            lines.push(format!("    pub {}: {},", field.ident, field.rust_type()));
        }
        lines.push("}".to_owned());
        lines.push(String::new());

        lines.push(format!("impl Default for {} {{", table.name));
        lines.push("    fn default() -> Self {".to_owned());
        lines.push("        Self {".to_owned());
        for field in &table.fields {
            lines.push(format!(
                "            {}: {},",
                field.ident,
                field.default_expr(&table.name)
            ));
        }
        lines.push("        }".to_owned());
        lines.push("    }".to_owned());
        lines.push("}".to_owned());
        lines.push(String::new());

        for field in &table.fields {
            if field.uses_serde_default()
                && !matches!(&field.ty, FieldType::Table(_))
                && field.needs_default_helper(&table.name)
            {
                lines.push(format!(
                    "fn {}() -> {} {{",
                    default_helper_name(&table.name, &field.ident),
                    field.rust_type()
                ));
                lines.push(format!("    {}", field.default_expr(&table.name)));
                lines.push("}".to_owned());
                lines.push(String::new());
            }
        }
    }

    lines.push("pub fn load_config(raw: &str) -> Result<PluginConfig, String> {".to_owned());
    lines.push("    toml::from_str::<PluginConfig>(raw).map_err(|err| err.to_string())".to_owned());
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

fn render_config_toml(schema: &ConfigSchema) -> String {
    let model = build_config_model(schema);
    let mut lines = Vec::new();
    if let Some(root) = model.table("PluginConfig") {
        render_toml_section(&model, root, &[], &mut lines);
    }
    lines.join("\n") + "\n"
}

fn render_toml_section(
    model: &ConfigModel,
    table: &TableDef,
    path: &[String],
    lines: &mut Vec<String>,
) {
    for field in &table.fields {
        if let FieldType::Scalar(kind) = &field.ty {
            lines.push(format!(
                "{} = {}",
                toml_key(&field.key),
                render_toml_scalar(*kind, field.default.as_deref())
            ));
        }
    }
    for field in &table.fields {
        if let FieldType::Table(type_name) = &field.ty {
            let Some(child) = model.table(type_name) else {
                continue;
            };
            let mut child_path = path.to_vec();
            child_path.push(toml_key(&field.key));
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("[{}]", child_path.join(".")));
            render_toml_section(model, child, &child_path, lines);
        }
    }
}

fn build_config_model(schema: &ConfigSchema) -> ConfigModel {
    let owned = normalize_config_fields(&schema.fields);
    let mut nested = Vec::new();
    let root_fields = convert_fields(owned, "", &mut nested);
    nested.insert(
        0,
        TableDef {
            name: "PluginConfig".to_owned(),
            fields: root_fields,
        },
    );
    ConfigModel { tables: nested }
}

fn normalize_config_fields(fields: &[ConfigField]) -> Vec<OwnedField> {
    let flat_paths = fields.iter().all(|field| field.children.is_empty())
        && fields
            .iter()
            .any(|field| field.path.contains('.') || field.path.contains('/'));
    if flat_paths {
        let mut owned = Vec::new();
        for field in fields {
            let raw_path = field.path.trim();
            let path = if raw_path.is_empty() {
                field.key.as_str()
            } else {
                raw_path
            };
            let segments: Vec<&str> = if path.contains('.') {
                path.split('.')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect()
            } else if path.contains('/') {
                path.split('/')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect()
            } else {
                vec![path]
            };
            if segments.is_empty() {
                continue;
            }
            insert_path_field(&mut owned, &segments, field);
        }
        return owned;
    }
    fields
        .iter()
        .map(|field| {
            let children = if field.children.is_empty() {
                Vec::new()
            } else {
                normalize_config_fields(&field.children)
            };
            OwnedField {
                key: field.key.clone(),
                kind: field.kind,
                default: field.default.clone(),
                required: field.required,
                children,
            }
        })
        .collect()
}

fn insert_path_field(owned: &mut Vec<OwnedField>, segments: &[&str], field: &ConfigField) {
    let Some((head, tail)) = segments.split_first() else {
        return;
    };
    let key = head.trim();
    if key.is_empty() {
        return;
    }
    if tail.is_empty() {
        let leaf = OwnedField {
            key: key.to_owned(),
            kind: field.kind,
            default: field.default.clone(),
            required: field.required,
            children: Vec::new(),
        };
        if let Some(existing) = owned.iter_mut().find(|item| item.key == key) {
            *existing = leaf;
        } else {
            owned.push(leaf);
        }
        return;
    }
    let index = if let Some(index) = owned.iter().position(|item| item.key == key) {
        index
    } else {
        owned.push(OwnedField {
            key: key.to_owned(),
            kind: ConfigValueKind::Table,
            default: None,
            required: false,
            children: Vec::new(),
        });
        owned.len() - 1
    };
    insert_path_field(&mut owned[index].children, tail, field);
}

fn convert_fields(
    owned: Vec<OwnedField>,
    parent_prefix: &str,
    nested: &mut Vec<TableDef>,
) -> Vec<ModelField> {
    let mut fields = Vec::new();
    let mut used_idents = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    for field in owned {
        if !seen_keys.insert(field.key.clone()) {
            continue;
        }
        let ident = unique_ident(&rust_ident(&field.key), &mut used_idents);
        let ty = if field.kind == ConfigValueKind::Table || !field.children.is_empty() {
            let pascal = pascal_case(&field.key);
            let pascal = if pascal.is_empty() {
                "Table".to_owned()
            } else {
                pascal
            };
            let type_name = format!("{parent_prefix}{pascal}Config");
            let child_prefix = format!("{parent_prefix}{pascal}");
            let child_fields = convert_fields(field.children, &child_prefix, nested);
            nested.push(TableDef {
                name: type_name.clone(),
                fields: child_fields,
            });
            FieldType::Table(type_name)
        } else {
            FieldType::Scalar(scalar_kind(field.kind))
        };
        fields.push(ModelField {
            key: field.key,
            ident,
            ty,
            default: field.default,
            required: field.required,
        });
    }
    fields
}

fn scalar_kind(kind: ConfigValueKind) -> ScalarKind {
    match kind {
        ConfigValueKind::String => ScalarKind::String,
        ConfigValueKind::Integer => ScalarKind::Integer,
        ConfigValueKind::Float => ScalarKind::Float,
        ConfigValueKind::Boolean => ScalarKind::Boolean,
        ConfigValueKind::StringList => ScalarKind::StringList,
        ConfigValueKind::Any | ConfigValueKind::Table => ScalarKind::Any,
    }
}

impl ModelField {
    fn uses_serde_default(&self) -> bool {
        !self.required || self.default.is_some()
    }

    fn needs_default_helper(&self, _table_name: &str) -> bool {
        self.default.is_some() || !self.required
    }

    fn rust_type(&self) -> String {
        match &self.ty {
            FieldType::Scalar(kind) => match kind {
                ScalarKind::String => "String".to_owned(),
                ScalarKind::Integer => "i64".to_owned(),
                ScalarKind::Float => "f64".to_owned(),
                ScalarKind::Boolean => "bool".to_owned(),
                ScalarKind::StringList => "Vec<String>".to_owned(),
                ScalarKind::Any => "toml::Value".to_owned(),
            },
            FieldType::Table(name) => name.clone(),
        }
    }

    fn default_expr(&self, _table_name: &str) -> String {
        match &self.ty {
            FieldType::Scalar(kind) => scalar_default_expr(*kind, self.default.as_deref()),
            FieldType::Table(name) => format!("{name}::default()"),
        }
    }
}

fn scalar_default_expr(kind: ScalarKind, default: Option<&str>) -> String {
    match kind {
        ScalarKind::String => format!(
            "String::from({})",
            rust_string(&parse_string_default(default).unwrap_or_default())
        ),
        ScalarKind::Integer => parse_i64_default(default).to_string(),
        ScalarKind::Float => format_float_default(parse_f64_default(default)),
        ScalarKind::Boolean => parse_bool_default(default).to_string(),
        ScalarKind::StringList => {
            let items = parse_string_list_default(default);
            if items.is_empty() {
                "Vec::new()".to_owned()
            } else {
                let rendered = items
                    .iter()
                    .map(|item| format!("String::from({})", rust_string(item)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("vec![{rendered}]")
            }
        }
        ScalarKind::Any => match parse_string_default(default) {
            Some(value) if !value.is_empty() => {
                format!("toml::Value::String(String::from({}))", rust_string(&value))
            }
            _ => "toml::Value::String(String::new())".to_owned(),
        },
    }
}

fn render_toml_scalar(kind: ScalarKind, default: Option<&str>) -> String {
    match kind {
        ScalarKind::String => toml_string(&parse_string_default(default).unwrap_or_default()),
        ScalarKind::Integer => parse_i64_default(default).to_string(),
        ScalarKind::Float => format_float_default(parse_f64_default(default)),
        ScalarKind::Boolean => parse_bool_default(default).to_string(),
        ScalarKind::StringList => {
            let items = parse_string_list_default(default);
            let rendered = items
                .iter()
                .map(|item| toml_string(item))
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{rendered}]")
        }
        ScalarKind::Any => toml_string(&parse_string_default(default).unwrap_or_default()),
    }
}

fn default_helper_name(table_name: &str, field_ident: &str) -> String {
    format!(
        "default_{}_{}",
        table_name.to_ascii_lowercase(),
        field_ident
    )
}

fn parse_string_default(default: Option<&str>) -> Option<String> {
    let raw = default?.trim();
    if raw.len() >= 2 {
        let bytes = raw.as_bytes();
        let first = bytes[0];
        let last = bytes[raw.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return Some(raw[1..raw.len() - 1].to_owned());
        }
    }
    Some(raw.to_owned())
}

fn parse_string_list_default(default: Option<&str>) -> Vec<String> {
    let Some(raw) = default else {
        return Vec::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut items = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(value) = parse_string_default(Some(part)) {
            items.push(value);
        }
    }
    items
}

fn parse_i64_default(default: Option<&str>) -> i64 {
    default
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

fn parse_f64_default(default: Option<&str>) -> f64 {
    default
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn parse_bool_default(default: Option<&str>) -> bool {
    matches!(
        default
            .map(|raw| raw.trim().to_ascii_lowercase())
            .as_deref(),
        Some("true") | Some("1") | Some("yes") | Some("on")
    )
}

fn format_float_default(value: f64) -> String {
    let rendered = format!("{value:?}");
    if rendered.contains('.') || rendered.contains('e') || rendered.contains('E') {
        rendered
    } else {
        format!("{rendered}.0")
    }
}

fn toml_key(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        raw.to_owned()
    } else {
        toml_string(raw)
    }
}

fn toml_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn rust_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn sanitize_comment(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn rust_ident(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "field".to_owned();
    }
    if out.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if is_rust_keyword(&out) {
        out.push('_');
    }
    out
}

fn is_rust_keyword(raw: &str) -> bool {
    matches!(
        raw,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "dyn"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
            | "try"
            | "gen"
    )
}

fn is_rust_ident(raw: &str) -> bool {
    let mut chars = raw.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn pascal_case(raw: &str) -> String {
    let mut out = String::new();
    for part in raw.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        out.insert(0, 'T');
    }
    out
}

fn unique_ident(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn unique_type_name(raw_table_name: &str, used: &mut BTreeSet<String>) -> String {
    let pascal = pascal_case(raw_table_name);
    let base_name = if pascal.is_empty() {
        "Table"
    } else {
        pascal.as_str()
    };
    let base = format!("{base_name}Row");
    unique_ident(&base, used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::PermissionDecl;

    fn base_spec() -> MigrationSpec {
        MigrationSpec {
            plugin_name: "demo".to_owned(),
            main_class: None,
            commands: Vec::new(),
            permissions: Vec::new(),
            event_handlers: Vec::new(),
            config: None,
            sql: None,
            capabilities: Vec::new(),
            findings: Vec::new(),
        }
    }

    fn file<'a>(output: &'a CodegenOutput, path: &str) -> &'a GeneratedFile {
        output
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("missing generated file {path}"))
    }

    fn assert_clean(content: &str, path: &str) {
        for needle in ["unsafe", ".unwrap(", ".expect(", "panic!", "std::fs"] {
            assert!(
                !content.contains(needle),
                "generated {path} must not contain {needle}"
            );
        }
    }

    #[test]
    fn config_generates_typed_structs_defaults_and_toml() {
        let mut spec = base_spec();
        spec.config = Some(ConfigSchema {
            source_file: "config.yml".to_owned(),
            fields: vec![
                ConfigField {
                    path: "motd".to_owned(),
                    key: "motd".to_owned(),
                    kind: ConfigValueKind::String,
                    default: Some("Welcome".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
                ConfigField {
                    path: "max-players".to_owned(),
                    key: "max-players".to_owned(),
                    kind: ConfigValueKind::Integer,
                    default: Some("20".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
                ConfigField {
                    path: "ratio".to_owned(),
                    key: "ratio".to_owned(),
                    kind: ConfigValueKind::Float,
                    default: Some("1.5".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
                ConfigField {
                    path: "enabled".to_owned(),
                    key: "enabled".to_owned(),
                    kind: ConfigValueKind::Boolean,
                    default: Some("true".to_owned()),
                    children: Vec::new(),
                    required: true,
                },
                ConfigField {
                    path: "worlds".to_owned(),
                    key: "worlds".to_owned(),
                    kind: ConfigValueKind::StringList,
                    default: Some("[\"world\", \"nether\"]".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
                ConfigField {
                    path: "server".to_owned(),
                    key: "server".to_owned(),
                    kind: ConfigValueKind::Table,
                    default: None,
                    children: vec![
                        ConfigField {
                            path: "server.port".to_owned(),
                            key: "port".to_owned(),
                            kind: ConfigValueKind::Integer,
                            default: Some("25565".to_owned()),
                            children: Vec::new(),
                            required: false,
                        },
                        ConfigField {
                            path: "server.mode".to_owned(),
                            key: "mode".to_owned(),
                            kind: ConfigValueKind::String,
                            default: Some("\"survival\"".to_owned()),
                            children: Vec::new(),
                            required: false,
                        },
                    ],
                    required: false,
                },
                ConfigField {
                    path: "extra".to_owned(),
                    key: "extra".to_owned(),
                    kind: ConfigValueKind::Any,
                    default: None,
                    children: Vec::new(),
                    required: false,
                },
            ],
        });

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        assert!(output.diagnostics.is_empty());
        let config_rs = file(&output, "src/config.rs");
        let config_toml = file(&output, "resources/config.toml");
        assert_clean(&config_rs.content, "src/config.rs");
        assert_clean(&config_toml.content, "resources/config.toml");

        assert!(
            config_rs
                .content
                .contains("#[derive(Debug, Clone, Serialize, Deserialize)]")
        );
        assert!(config_rs.content.contains("pub struct PluginConfig"));
        assert!(config_rs.content.contains("pub struct ServerConfig"));
        assert!(
            config_rs
                .content
                .contains("#[serde(rename = \"max-players\")]")
        );
        assert!(config_rs.content.contains("pub max_players: i64,"));
        assert!(config_rs.content.contains("pub ratio: f64,"));
        assert!(config_rs.content.contains("pub enabled: bool,"));
        assert!(config_rs.content.contains("pub worlds: Vec<String>,"));
        assert!(config_rs.content.contains("pub server: ServerConfig,"));
        assert!(config_rs.content.contains("pub extra: toml::Value,"));
        assert!(config_rs.content.contains("impl Default for PluginConfig"));
        assert!(config_rs.content.contains("impl Default for ServerConfig"));
        assert!(config_rs.content.contains("String::from(\"Welcome\")"));
        assert!(config_rs.content.contains("String::from(\"survival\")"));
        assert!(
            config_rs
                .content
                .contains("pub fn load_config(raw: &str) -> Result<PluginConfig, String>")
        );
        assert!(
            config_rs
                .content
                .contains("toml::from_str::<PluginConfig>(raw)")
        );

        assert!(config_toml.content.contains("motd = \"Welcome\""));
        assert!(config_toml.content.contains("max-players = 20"));
        assert!(config_toml.content.contains("ratio = 1.5"));
        assert!(config_toml.content.contains("enabled = true"));
        assert!(
            config_toml
                .content
                .contains("worlds = [\"world\", \"nether\"]")
        );
        assert!(config_toml.content.contains("[server]"));
        assert!(config_toml.content.contains("port = 25565"));
        assert!(config_toml.content.contains("mode = \"survival\""));
        assert!(config_toml.content.contains("extra = \"\""));
    }

    #[test]
    fn config_normalizes_flat_dotted_paths() {
        let mut spec = base_spec();
        spec.config = Some(ConfigSchema {
            source_file: "config.yml".to_owned(),
            fields: vec![
                ConfigField {
                    path: "database.host".to_owned(),
                    key: "host".to_owned(),
                    kind: ConfigValueKind::String,
                    default: Some("localhost".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
                ConfigField {
                    path: "database.port".to_owned(),
                    key: "port".to_owned(),
                    kind: ConfigValueKind::Integer,
                    default: Some("5432".to_owned()),
                    children: Vec::new(),
                    required: false,
                },
            ],
        });

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        let config_rs = file(&output, "src/config.rs");
        let config_toml = file(&output, "resources/config.toml");
        assert!(config_rs.content.contains("pub struct DatabaseConfig"));
        assert!(config_rs.content.contains("pub host: String,"));
        assert!(config_rs.content.contains("pub port: i64,"));
        assert!(config_toml.content.contains("[database]"));
        assert!(config_toml.content.contains("host = \"localhost\""));
        assert!(config_toml.content.contains("port = 5432"));
    }

    #[test]
    fn commands_register_real_names_aliases_and_permissions() {
        let mut spec = base_spec();
        spec.commands = vec![
            CommandDecl {
                name: "demo".to_owned(),
                description: Some("Demo command".to_owned()),
                aliases: vec!["d".to_owned(), "dm".to_owned()],
                permission: Some("demo.use".to_owned()),
                permission_message: Some("No demo for you.".to_owned()),
                usage: Some("/demo <arg>".to_owned()),
            },
            CommandDecl {
                name: "help".to_owned(),
                description: None,
                aliases: Vec::new(),
                permission: None,
                permission_message: None,
                usage: None,
            },
        ];

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        assert!(output.diagnostics.is_empty());
        let commands = file(&output, "src/commands.rs");
        assert_clean(&commands.content, "src/commands.rs");

        assert!(
            commands
                .content
                .contains("pub fn register_commands(ctx: &mut PluginContext<'_>) -> SdkResult<()>")
        );
        assert!(commands.content.contains("CommandSpec::new(\"demo\")"));
        assert!(commands.content.contains(".description(\"Demo command\")"));
        assert!(commands.content.contains(".usage(\"/demo <arg>\")"));
        assert!(commands.content.contains(".alias(\"d\")"));
        assert!(commands.content.contains(".alias(\"dm\")"));
        assert!(commands.content.contains(".permission(\"demo.use\")"));
        assert_eq!(commands.content.matches(".permission(\"").count(), 1);
        assert!(
            commands
                .content
                .contains("command_ctx.actor.has_permission(server.permissions(), \"demo.use\")")
        );
        assert!(commands.content.contains("No demo for you."));
        assert!(commands.content.contains("CommandSpec::new(\"help\")"));
        assert!(
            commands
                .content
                .contains(".description(\"Migrated command\")")
        );
        assert!(commands.content.contains(".usage(\"/help\")"));
        assert!(commands.content.contains("Command /demo executed."));

        let sim = file(&output, "sim.toml");
        assert!(sim.content.contains("plugin_type = \"DemoPlugin\""));
        assert!(sim.content.contains("[[cases]]"));
        assert!(sim.content.contains("name = \"permission_denied\""));
        assert!(sim.content.contains("name = \"permission_granted\""));
        assert!(
            sim.content
                .contains("\"assert_perm TestPlayer demo.use undefined\"")
        );
        assert!(sim.content.contains("\"grant_perm TestPlayer demo.use\""));
        assert!(
            sim.content
                .contains("\"assert_perm TestPlayer demo.use true\"")
        );
        assert!(sim.content.contains("\"cmd TestPlayer /demo\""));
        assert!(sim.content.contains("\"assert_msg No demo for you.\""));
        assert!(
            sim.content
                .contains("\"assert_msg Command /demo executed.\"")
        );
        assert!(sim.content.contains("name = \"lifecycle_reload\""));
        assert!(sim.content.contains("\"join TestPlayer\""));
        assert!(sim.content.contains("\"quit TestPlayer\""));
    }

    #[test]
    fn events_subscribe_mapped_handlers_and_diagnose_unmapped() {
        let mut spec = base_spec();
        spec.event_handlers = vec![
            EventHandlerSpec {
                event_type: "PlayerJoinEvent".to_owned(),
                method_name: "onJoin".to_owned(),
                priority: "HIGH".to_owned(),
                ignore_cancelled: false,
                file: "src/Main.java".to_owned(),
                line: 42,
                sdk_event: Some("PlayerJoinEvent".to_owned()),
                supported: true,
            },
            EventHandlerSpec {
                event_type: "FutureEvent".to_owned(),
                method_name: "onFuture".to_owned(),
                priority: "NORMAL".to_owned(),
                ignore_cancelled: true,
                file: "src/Future.java".to_owned(),
                line: 7,
                sdk_event: None,
                supported: false,
            },
            EventHandlerSpec {
                event_type: "PlayerQuitEvent".to_owned(),
                method_name: "onQuit".to_owned(),
                priority: "MONITOR".to_owned(),
                ignore_cancelled: false,
                file: "src/Main.java".to_owned(),
                line: 50,
                sdk_event: Some("sunrise_plugin_sdk::events::player::PlayerQuitEvent".to_owned()),
                supported: true,
            },
        ];

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        let events = file(&output, "src/events.rs");
        assert_clean(&events.content, "src/events.rs");

        assert!(
            events
                .content
                .contains("pub fn register_events(ctx: &mut PluginContext<'_>)")
        );
        assert!(events.content.contains(
            "ctx.subscribe::<sunrise_plugin_sdk::events::player::PlayerJoinEvent>(EventPriority::High"
        ));
        assert!(events.content.contains(
            "ctx.subscribe::<sunrise_plugin_sdk::events::player::PlayerQuitEvent>(EventPriority::Monitor"
        ));
        assert!(events.content.contains("onJoin"));
        assert!(!events.content.contains("onFuture"));
        assert!(!events.content.contains("FutureEvent"));

        assert_eq!(output.diagnostics.len(), 1);
        let diagnostic = &output.diagnostics[0];
        assert_eq!(diagnostic.level, "warning");
        assert_eq!(
            diagnostic.code.as_deref(),
            Some("codegen.event_unsupported")
        );
        assert_eq!(diagnostic.file.as_deref(), Some("src/Future.java"));
        assert_eq!(diagnostic.line, Some(7));
        assert!(diagnostic.message.contains("FutureEvent"));
        assert!(diagnostic.message.contains("onFuture"));
    }

    #[test]
    fn events_emit_empty_registration_when_all_unsupported() {
        let mut spec = base_spec();
        spec.event_handlers = vec![EventHandlerSpec {
            event_type: "FutureEvent".to_owned(),
            method_name: "onFuture".to_owned(),
            priority: "NORMAL".to_owned(),
            ignore_cancelled: false,
            file: "src/Future.java".to_owned(),
            line: 7,
            sdk_event: None,
            supported: false,
        }];

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        let events = file(&output, "src/events.rs");
        assert!(events.content.contains("let _ = ctx;"));
        assert_eq!(output.diagnostics.len(), 1);
    }

    #[test]
    fn storage_generates_schema_rows_and_helpers() {
        let mut spec = base_spec();
        spec.sql = Some(SqlSchema {
            tables: vec![
                SqlTable {
                    name: "player_stats".to_owned(),
                    columns: vec![
                        SqlColumn {
                            name: "id".to_owned(),
                            sql_type: "TEXT".to_owned(),
                            nullable: false,
                            primary_key: true,
                            default: None,
                        },
                        SqlColumn {
                            name: "score".to_owned(),
                            sql_type: "INTEGER".to_owned(),
                            nullable: false,
                            primary_key: false,
                            default: Some("0".to_owned()),
                        },
                        SqlColumn {
                            name: "ratio".to_owned(),
                            sql_type: "REAL".to_owned(),
                            nullable: true,
                            primary_key: false,
                            default: None,
                        },
                        SqlColumn {
                            name: "active".to_owned(),
                            sql_type: "BOOLEAN".to_owned(),
                            nullable: false,
                            primary_key: false,
                            default: Some("true".to_owned()),
                        },
                    ],
                    create_sql: "CREATE TABLE IF NOT EXISTS player_stats (id TEXT PRIMARY KEY, score INTEGER NOT NULL, ratio REAL, active BOOLEAN NOT NULL);".to_owned(),
                },
                SqlTable {
                    name: "logs".to_owned(),
                    columns: vec![SqlColumn {
                        name: "payload".to_owned(),
                        sql_type: "BLOB".to_owned(),
                        nullable: true,
                        primary_key: false,
                        default: None,
                    }],
                    create_sql: String::new(),
                },
            ],
        });

        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Storage);
        assert!(output.diagnostics.is_empty());
        let storage = file(&output, "src/storage.rs");
        assert_clean(&storage.content, "src/storage.rs");

        assert!(
            storage
                .content
                .contains("pub const CREATE_TABLES: &[&str] = &[")
        );
        assert!(
            storage
                .content
                .contains("CREATE TABLE IF NOT EXISTS player_stats")
        );
        assert!(
            storage
                .content
                .contains("CREATE TABLE IF NOT EXISTS \\\"logs\\\" (\\\"payload\\\" BLOB)")
        );
        assert!(storage.content.contains("pub struct PlayerStatsRow"));
        assert!(storage.content.contains("pub id: String,"));
        assert!(storage.content.contains("pub score: i64,"));
        assert!(storage.content.contains("pub ratio: Option<f64>,"));
        assert!(storage.content.contains("pub active: bool,"));
        assert!(storage.content.contains("pub struct LogsRow"));
        assert!(storage.content.contains("pub payload: Option<Vec<u8>>,"));
        assert!(storage.content.contains("use rusqlite::Connection;"));
        assert!(
            storage
                .content
                .contains("pub fn open(path: impl AsRef<Path>) -> Result<Self, rusqlite::Error>")
        );
        assert!(
            storage
                .content
                .contains("pub fn migrate(&self) -> Result<(), rusqlite::Error>")
        );
        assert!(
            storage
                .content
                .contains("pub fn schema_sql(&self) -> String")
        );
        assert!(storage.content.contains("pub fn schema_sql() -> String"));
    }

    #[test]
    fn conditional_cargo_deps_follow_config_and_sql() {
        let mut spec = base_spec();
        assert!(extra_cargo_deps(&spec).is_empty());

        spec.config = Some(ConfigSchema {
            source_file: "config.yml".to_owned(),
            fields: Vec::new(),
        });
        let config_deps = extra_cargo_deps(&spec);
        assert_eq!(config_deps.len(), 2);
        assert!(config_deps.iter().any(|dep| dep.starts_with("serde ")));
        assert!(config_deps.iter().any(|dep| dep.starts_with("toml ")));
        assert!(!config_deps.iter().any(|dep| dep.starts_with("rusqlite ")));

        let mut sql_spec = base_spec();
        sql_spec.sql = Some(SqlSchema { tables: Vec::new() });
        let sql_deps = extra_cargo_deps(&sql_spec);
        assert_eq!(sql_deps.len(), 1);
        assert!(sql_deps.iter().any(|dep| dep.starts_with("rusqlite ")));
        assert!(!sql_deps.iter().any(|dep| dep.contains("serde")));
        assert!(!sql_deps.iter().any(|dep| dep.contains("toml")));

        spec.sql = sql_spec.sql;
        let all_deps = extra_cargo_deps(&spec);
        assert_eq!(all_deps.len(), 3);
        assert!(all_deps.iter().any(|dep| dep.starts_with("serde ")));
        assert!(all_deps.iter().any(|dep| dep.starts_with("toml ")));
        assert!(all_deps.iter().any(|dep| dep.starts_with("rusqlite ")));
    }

    #[test]
    fn sim_scenario_handles_command_without_permission() {
        let mut spec = base_spec();
        spec.commands = vec![CommandDecl {
            name: "ping".to_owned(),
            description: None,
            aliases: Vec::new(),
            permission: None,
            permission_message: None,
            usage: None,
        }];
        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Minimal);
        let sim = file(&output, "sim.toml");
        assert!(sim.content.contains("[[cases]]"));
        assert!(sim.content.contains("name = \"command_smoke_ping\""));
        assert!(sim.content.contains("name = \"lifecycle_reload\""));
        assert!(sim.content.contains("\"join TestPlayer\""));
        assert!(sim.content.contains("\"cmd TestPlayer /ping\""));
        assert!(
            sim.content
                .contains("\"assert_msg Command /ping executed.\"")
        );
        assert!(sim.content.contains("\"quit TestPlayer\""));
        assert!(!sim.content.contains("\"perm "));
    }

    #[test]
    fn empty_spec_generates_only_sim_scenario() {
        let spec = base_spec();
        let output = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Minimal);
        assert!(output.diagnostics.is_empty());
        assert_eq!(output.files.len(), 1);
        let sim = file(&output, "sim.toml");
        assert!(sim.content.contains("[[cases]]"));
        assert!(sim.content.contains("name = \"lifecycle_reload\""));
        assert!(sim.content.contains("\"join TestPlayer\""));
        assert!(sim.content.contains("\"quit TestPlayer\""));
        assert!(!sim.content.contains("\"cmd "));
        assert!(!sim.content.contains("\"assert_msg "));
    }

    #[test]
    fn generation_is_deterministic_and_clean_everywhere() {
        let mut spec = base_spec();
        spec.commands = vec![CommandDecl {
            name: "run".to_owned(),
            description: Some("Run \"it\"".to_owned()),
            aliases: vec!["r".to_owned()],
            permission: Some("demo.run".to_owned()),
            permission_message: None,
            usage: Some("/run".to_owned()),
        }];
        spec.event_handlers = vec![EventHandlerSpec {
            event_type: "BlockBreakEvent".to_owned(),
            method_name: "onBreak".to_owned(),
            priority: "LOW".to_owned(),
            ignore_cancelled: true,
            file: "src/Break.java".to_owned(),
            line: 12,
            sdk_event: Some("BlockBreakEvent".to_owned()),
            supported: true,
        }];
        spec.config = Some(ConfigSchema {
            source_file: "config.yml".to_owned(),
            fields: vec![ConfigField {
                path: "name".to_owned(),
                key: "name".to_owned(),
                kind: ConfigValueKind::String,
                default: Some("line1\nline2".to_owned()),
                children: Vec::new(),
                required: false,
            }],
        });
        spec.sql = Some(SqlSchema {
            tables: vec![SqlTable {
                name: "items".to_owned(),
                columns: vec![SqlColumn {
                    name: "id".to_owned(),
                    sql_type: "INTEGER".to_owned(),
                    nullable: false,
                    primary_key: true,
                    default: None,
                }],
                create_sql: "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY);".to_owned(),
            }],
        });
        spec.permissions = vec![PermissionDecl {
            node: "demo.run".to_owned(),
            description: None,
            default: None,
        }];

        let first = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        let second = generate_plugin_files(&spec, "demo", "DemoPlugin", ScaffoldVariant::Standard);
        assert_eq!(first, second);

        let paths: Vec<&str> = first.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "src/config.rs",
                "resources/config.toml",
                "src/commands.rs",
                "src/events.rs",
                "src/storage.rs",
                "sim.toml",
            ]
        );
        for generated in &first.files {
            assert_clean(&generated.content, &generated.path);
        }
        let config_rs = file(&first, "src/config.rs");
        assert!(config_rs.content.contains("line1\\nline2"));
        let commands = file(&first, "src/commands.rs");
        assert!(commands.content.contains("Run \\\"it\\\""));
        let sim = file(&first, "sim.toml");
        assert!(sim.content.contains("[[cases]]"));
        assert!(sim.content.contains("name = \"permission_denied\""));
        assert!(sim.content.contains("name = \"permission_granted\""));
        assert!(sim.content.contains("\"grant_perm TestPlayer demo.run\""));
        assert!(
            sim.content
                .contains("\"assert_perm TestPlayer demo.run undefined\"")
        );
        assert!(
            sim.content
                .contains("\"assert_perm TestPlayer demo.run true\"")
        );
        assert!(sim.content.contains("name = \"lifecycle_reload\""));
        assert!(sim.content.contains("name = \"crash_persistence\""));
        let events = file(&first, "src/events.rs");
        assert!(
            events
                .content
                .contains("sunrise_plugin_sdk::events::block::BlockBreakEvent")
        );
    }
}
