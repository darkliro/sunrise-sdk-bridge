#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use crate::contracts::{
    CommandDecl, EventHandlerSpec, JavaApiFinding, JavaAuditReport, JavaAuditSummary, JavaLocation,
    JavaProjectStructure, MAX_LOCATIONS, MigrationPhase, MigrationPlan, PermissionDecl,
    StructuredDiagnostic, TargetStatus, TargetSummary,
};
use crate::java_project::{
    PluginYmlParsed, extract_sql_schema, parse_config_schema, parse_plugin_yml,
};
use crate::java_syntax::parse_java_source;

const CAPABILITY_ORDER: &[&str] = &[
    "batch",
    "chunk_world",
    "display",
    "inventory_tx",
    "network",
    "hologram",
    "effect",
    "custom_entity",
    "advancement",
    "loot",
    "enchantment",
    "multitick_scheduler",
    "crash_safe_persistence",
    "world_uuid_guard",
];

struct Rule {
    java_api: &'static str,
    sunrise_equivalent: &'static str,
    live_status: TargetStatus,
    bridge_status: TargetStatus,
    note: &'static str,
    patterns: &'static [&'static str],
    capabilities: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        java_api: "@EventHandler / Listener",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Register event listeners through EventBus::subscribe instead of Bukkit's Listener registry.",
        patterns: &[
            "@EventHandler",
            "implements Listener",
            "implements org.bukkit.event.Listener",
            "org.bukkit.event.Listener",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "EventPriority / event ordering",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Preserve listener ordering explicitly when registering EventBus subscriptions.",
        patterns: &["EventPriority"],
        capabilities: &[],
    },
    Rule {
        java_api: "Cancellable events",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Return a veto/decision from the EventBus handler instead of mutating a Cancellable event.",
        patterns: &["Cancellable", "setCancelled"],
        capabilities: &[],
    },
    Rule {
        java_api: "Block events (BlockPlaceEvent / BlockBreakEvent / PlayerInteractEvent)",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Port block interaction events to EventBus subscriptions; use BatchHost for grouped world edits.",
        patterns: &[
            "BlockPlaceEvent",
            "BlockBreakEvent",
            "BlockInteractEvent",
            "PlayerInteractEvent",
            "BlockPhysicsEvent",
        ],
        capabilities: &["batch"],
    },
    Rule {
        java_api: "EntityDamageEvent / DamageCause",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Model damage hooks as EventBus subscriptions with explicit cancellation.",
        patterns: &[
            "EntityDamageEvent",
            "EntityDamageByEntityEvent",
            "DamageCause",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "Player lifecycle events (join/quit/respawn/move)",
        sunrise_equivalent: "EventBus::subscribe",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Attach player lifecycle handling to EventBus subscriptions.",
        patterns: &[
            "PlayerJoinEvent",
            "PlayerQuitEvent",
            "PlayerRespawnEvent",
            "PlayerMoveEvent",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "CommandExecutor / TabCompleter",
        sunrise_equivalent: "CommandHost / CommandSpec",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Declare commands with CommandSpec and handle dispatch through CommandHost.",
        patterns: &[
            "CommandExecutor",
            "TabCompleter",
            "onCommand(",
            "onTabComplete(",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "Brigadier / LiteralArgumentBuilder",
        sunrise_equivalent: "CommandHost / CommandSpec",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Replace Brigadier argument trees with CommandSpec argument declarations and CommandHost dispatch.",
        patterns: &[
            "com.mojang.brigadier",
            "LiteralArgumentBuilder",
            "RequiredArgumentBuilder",
            "StringArgumentType",
            "IntegerArgumentType",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "BukkitScheduler / BukkitRunnable / Folia region schedulers",
        sunrise_equivalent: "GlobalRegionScheduler::run_at_fixed_rate",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::BridgeGap,
        note: "multitick_scheduler: replace Bukkit wall-clock timers and Folia schedulers with GlobalRegionScheduler::run_at_fixed_rate.",
        patterns: &[
            "Bukkit.getScheduler",
            "BukkitRunnable",
            "BukkitScheduler",
            "GlobalRegionScheduler",
            "RegionScheduler",
            "EntityScheduler",
            "AsyncScheduler",
            "getScheduler()",
            "runTaskTimer",
            "runTaskLater",
            "runTaskAsynchronously",
        ],
        capabilities: &["multitick_scheduler"],
    },
    Rule {
        java_api: "Adventure / MiniMessage text",
        sunrise_equivalent: "Component / MiniMessage",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Use Sunrise text components and MiniMessage parsing for chat and item text.",
        patterns: &[
            "net.kyori.adventure",
            "MiniMessage",
            "Component.text",
            "TextComponent",
            "Audience",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "Legacy chat formatting (ChatColor)",
        sunrise_equivalent: "Component / MiniMessage",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "Convert legacy ChatColor formatting to Adventure MiniMessage or structured text components.",
        patterns: &["ChatColor", "org.bukkit.ChatColor"],
        capabilities: &[],
    },
    Rule {
        java_api: "PersistentDataContainer / NamespacedKey / PersistentDataType",
        sunrise_equivalent: "sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Use sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue} via Entity::pdc / Player::pdc with typed PdcValue entries.",
        patterns: &[
            "PersistentDataContainer",
            "PersistentDataType",
            "NamespacedKey",
            "getPersistentDataContainer",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "NBT containers (NBTTagCompound / CompoundTag)",
        sunrise_equivalent: "NbtCompound / crash_safe_persistence",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "crash_safe_persistence: port raw NBT mutation to NbtCompound values persisted through the SDK.",
        patterns: &["NBTTagCompound", "CompoundTag", "NbtCompound", "NBT"],
        capabilities: &["crash_safe_persistence"],
    },
    Rule {
        java_api: "NMS internals (net.minecraft.*)",
        sunrise_equivalent: "NetworkHost / unsupported NMS",
        live_status: TargetStatus::Unsupported,
        bridge_status: TargetStatus::Unsupported,
        note: "Direct net.minecraft access is unsupported; rewrite the behavior through NetworkHost or a supported host capability.",
        patterns: &["net.minecraft", "NMS", "ServerLevel", "MinecraftServer"],
        capabilities: &["network"],
    },
    Rule {
        java_api: "CraftBukkit internals",
        sunrise_equivalent: "unsupported craftbukkit server internals",
        live_status: TargetStatus::Unsupported,
        bridge_status: TargetStatus::Unsupported,
        note: "CraftBukkit server classes are not available on Sunrise; rewrite against ServerContext APIs.",
        patterns: &[
            "craftbukkit",
            "CraftServer",
            "CraftWorld",
            "CraftPlayer",
            "CraftItemStack",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "ProtocolLib / PacketEvent",
        sunrise_equivalent: "NetworkHost",
        live_status: TargetStatus::Unsupported,
        bridge_status: TargetStatus::Unsupported,
        note: "ProtocolLib packet interception is unsupported; port packet hooks to NetworkHost or remove them.",
        patterns: &[
            "ProtocolLib",
            "com.comphenix.protocol",
            "PacketEvent",
            "PacketListener",
            "PacketContainer",
        ],
        capabilities: &["network"],
    },
    Rule {
        java_api: "Economy / Vault",
        sunrise_equivalent: "ServiceRegistry (sunrise-vault)",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Recipe,
        note: "Use ServiceRegistry to obtain the sunrise-vault economy service.",
        patterns: &["Economy", "Vault", "net.milkbowl.vault", "EconomyResponse"],
        capabilities: &[],
    },
    Rule {
        java_api: "PlaceholderAPI expansion",
        sunrise_equivalent: "Sunrise placeholder/context adapter",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "PlaceholderAPI is an external plugin API; rewrite placeholders as Sunrise context values or a manual adapter.",
        patterns: &[
            "PlaceholderAPI",
            "me.clip.placeholderapi",
            "PlaceholderExpansion",
            "setPlaceholders",
            "PlaceholderHook",
        ],
        capabilities: &[],
    },
    Rule {
        java_api: "BungeeCord / Velocity plugin messaging",
        sunrise_equivalent: "NetworkHost",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::BridgeGap,
        note: "Replace plugin message channels with NetworkHost messaging or an external bridge.",
        patterns: &[
            "PluginMessageListener",
            "sendPluginMessage",
            "registerOutgoingPluginChannel",
            "BungeeCord",
            "bungeecord:main",
            "velocity:player_info",
        ],
        capabilities: &["network"],
    },
    Rule {
        java_api: "JDBC / SQLite storage",
        sunrise_equivalent: "crash_safe_persistence / plugin data storage",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "Replace direct JDBC/SQLite connections with Sunrise persistence and structured data storage.",
        patterns: &[
            "java.sql.",
            "DriverManager",
            "SQLite",
            "PreparedStatement",
            "jdbc:",
        ],
        capabilities: &["crash_safe_persistence"],
    },
    Rule {
        java_api: "YAML configuration (FileConfiguration / config.yml)",
        sunrise_equivalent: "config.toml / typed plugin config",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "Port Bukkit YAML configuration loading to the Sunrise config.toml manifest and typed config structs.",
        patterns: &[
            "FileConfiguration",
            "YamlConfiguration",
            "getConfig()",
            "saveDefaultConfig",
            "config.yml",
        ],
        capabilities: &["crash_safe_persistence"],
    },
    Rule {
        java_api: "Inventory / GUI menus",
        sunrise_equivalent: "InventoryTxHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Inventory transaction bridge coverage in InventoryTxHost is still incomplete.",
        patterns: &[
            "Inventory",
            "InventoryClickEvent",
            "InventoryHolder",
            "InventoryOpenEvent",
        ],
        capabilities: &["inventory_tx"],
    },
    Rule {
        java_api: "Scoreboard / BossBar",
        sunrise_equivalent: "DisplayHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "DisplayHost bridge coverage for scoreboards and boss bars is not complete yet.",
        patterns: &[
            "Scoreboard",
            "BossBar",
            "ScoreboardManager",
            "Objective",
            "BarColor",
            "BarStyle",
        ],
        capabilities: &["display"],
    },
    Rule {
        java_api: "spawnParticle / playSound",
        sunrise_equivalent: "EffectHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "EffectHost particle and sound bridging still has gaps.",
        patterns: &["spawnParticle", "playSound", "Particle", "SoundCategory"],
        capabilities: &["effect"],
    },
    Rule {
        java_api: "World#getUID / Bukkit.getWorld",
        sunrise_equivalent: "WorldUuid",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "world_uuid_guard: resolve worlds with WorldUuid and guard Bukkit.getWorld lookups.",
        patterns: &["getUID()", "Bukkit.getWorld"],
        capabilities: &["world_uuid_guard"],
    },
    Rule {
        java_api: "WorldCreator / chunk lifecycle",
        sunrise_equivalent: "ChunkWorldHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "chunk_world: port world creation, unload, and chunk ticket management to ChunkWorldHost.",
        patterns: &[
            "WorldCreator",
            "createWorld",
            "unloadWorld",
            "loadWorld",
            "getWorlds",
            "ChunkTicket",
            "addChunkTicket",
            "pregen",
        ],
        capabilities: &["chunk_world"],
    },
    Rule {
        java_api: "ItemStack / ItemMeta",
        sunrise_equivalent: "ItemStack / ItemMeta",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::Supported,
        note: "Rebuild item construction with Sunrise ItemStack and ItemMeta APIs.",
        patterns: &["ItemStack", "ItemMeta", "ItemFactory", "ItemBuilder"],
        capabilities: &[],
    },
    Rule {
        java_api: "BlockData / block writes",
        sunrise_equivalent: "BatchHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Group block mutations into BatchHost transactions and flush atomically.",
        patterns: &["BlockData", "setBlockData", "setType(", "BlockState"],
        capabilities: &["batch"],
    },
    Rule {
        java_api: "Holograms / ArmorStand rendering",
        sunrise_equivalent: "HologramHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Replace ArmorStand/hologram plugins with the Sunrise hologram capability.",
        patterns: &["Hologram", "holographicdisplays", "ArmorStand"],
        capabilities: &["hologram"],
    },
    Rule {
        java_api: "Custom entities / NPCs",
        sunrise_equivalent: "CustomEntityHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Port custom entities and NPC integrations to Sunrise custom entities.",
        patterns: &[
            "CustomEntity",
            "MythicMobs",
            "Citizens",
            "CitizensAPI",
            "NPCRegistry",
        ],
        capabilities: &["custom_entity"],
    },
    Rule {
        java_api: "Advancements",
        sunrise_equivalent: "AdvancementHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Port advancement registration and progress hooks to the AdvancementHost capability.",
        patterns: &[
            "Advancement",
            "AdvancementProgress",
            "displayToast",
            "AdvancementDisplay",
        ],
        capabilities: &["advancement"],
    },
    Rule {
        java_api: "Loot tables",
        sunrise_equivalent: "LootHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Port loot generation hooks to the Sunrise loot capability.",
        patterns: &["LootTable", "LootGenerateEvent", "LootContext", "LootEntry"],
        capabilities: &["loot"],
    },
    Rule {
        java_api: "Custom enchantments",
        sunrise_equivalent: "EnchantmentHost",
        live_status: TargetStatus::Supported,
        bridge_status: TargetStatus::BridgeGap,
        note: "Port custom enchantment registration and effects to the EnchantmentHost capability.",
        patterns: &[
            "Enchantment",
            "EnchantmentWrapper",
            "EnchantmentTarget",
            "RegisteredEnchantment",
        ],
        capabilities: &["enchantment"],
    },
    Rule {
        java_api: "Permissions / LuckPerms",
        sunrise_equivalent: "Sunrise permission checks / external groups",
        live_status: TargetStatus::Recipe,
        bridge_status: TargetStatus::Recipe,
        note: "Map hasPermission checks onto Sunrise permission checks; LuckPerms integrations need an external adapter.",
        patterns: &[
            "PermissionAttachment",
            "hasPermission",
            "LuckPerms",
            "PermissionDefault",
        ],
        capabilities: &[],
    },
];

struct RuleMatch {
    total: usize,
    locations: Vec<JavaLocation>,
}

pub fn audit_java_plugin(dir: &Path) -> Result<JavaAuditReport, String> {
    if !dir.is_dir() {
        return Err(format!(
            "plugin directory does not exist: {}",
            dir.display()
        ));
    }

    let mut parse_diagnostics: Vec<StructuredDiagnostic> = Vec::new();
    let manifest_path = find_manifest(dir);
    let manifest = match &manifest_path {
        Some(path) => {
            let content = fs::read_to_string(path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            match parse_plugin_yml(path, &content) {
                Ok(parsed) => parsed,
                Err(message) => {
                    parse_diagnostics.push(StructuredDiagnostic {
                        level: "error".to_owned(),
                        code: Some("manifest.parse".to_owned()),
                        file: Some(relative_path(dir, path)),
                        line: None,
                        column: None,
                        message,
                        hint: Some(
                            "Fix plugin.yml/paper-plugin.yml so metadata, commands, and permissions are extracted."
                                .to_owned(),
                        ),
                    });
                    Default::default()
                }
            }
        }
        None => Default::default(),
    };

    let (build_system, submodules) = detect_build(dir)?;

    let mut java_files: Vec<PathBuf> = Vec::new();
    collect_java_files(dir, &mut java_files)?;
    java_files.sort();

    let mut rule_matches: Vec<RuleMatch> = RULES
        .iter()
        .map(|_| RuleMatch {
            total: 0,
            locations: Vec::new(),
        })
        .collect();
    let mut models = Vec::new();
    for path in &java_files {
        let source = fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let relative = relative_path(dir, path);
        match parse_java_source(&relative, &source) {
            Ok(model) => models.push(model),
            Err(message) => parse_diagnostics.push(StructuredDiagnostic {
                level: "error".to_owned(),
                code: Some("java.parse".to_owned()),
                file: Some(relative.clone()),
                line: None,
                column: None,
                message,
                hint: Some(
                    "Fix Java syntax errors so structure extraction and API findings stay accurate."
                        .to_owned(),
                ),
            }),
        }
        let cleaned = strip_java_comments_and_literals(&source);
        for (line_index, line) in cleaned.lines().enumerate() {
            if line.trim_start().starts_with("import ") {
                continue;
            }
            let line_number = (line_index + 1) as u32;
            for (rule_index, rule) in RULES.iter().enumerate() {
                if rule.patterns.iter().any(|pattern| line.contains(pattern)) {
                    let matched = &mut rule_matches[rule_index];
                    matched.total += 1;
                    if matched.locations.len() < MAX_LOCATIONS {
                        matched.locations.push(JavaLocation {
                            file: relative.clone(),
                            line: line_number,
                        });
                    }
                }
            }
        }
    }

    let mut package = None;
    let mut imports = Vec::new();
    let mut types = Vec::new();
    let mut event_handlers = Vec::new();
    for model in &models {
        if package.is_none() {
            package = model.package.clone();
        }
        imports.extend(model.imports.iter().cloned());
        for ty in &model.types {
            for method in &ty.methods {
                for annotation in &method.annotations {
                    if annotation_simple_name(&annotation.name) != "EventHandler" {
                        continue;
                    }
                    let event_type = method
                        .params
                        .first()
                        .map(|param| simple_type_name(&param.ty))
                        .unwrap_or_default();
                    let priority = annotation
                        .arguments
                        .iter()
                        .find(|arg| arg.name.as_deref() == Some("priority"))
                        .or_else(|| annotation.arguments.iter().find(|arg| arg.name.is_none()))
                        .map(|arg| normalize_priority(&arg.value))
                        .unwrap_or_else(|| "NORMAL".to_owned());
                    let ignore_cancelled = annotation
                        .arguments
                        .iter()
                        .find(|arg| arg.name.as_deref() == Some("ignoreCancelled"))
                        .is_some_and(|arg| arg.value.trim().eq_ignore_ascii_case("true"));
                    let sdk_event = canonical_event_path(&event_type).map(str::to_owned);
                    event_handlers.push(EventHandlerSpec {
                        event_type,
                        method_name: method.name.clone(),
                        priority,
                        ignore_cancelled,
                        file: model.path.clone(),
                        line: annotation.line,
                        supported: sdk_event.is_some(),
                        sdk_event,
                    });
                }
            }
        }
        types.extend(model.types.iter().cloned());
    }

    let config = match find_config_file(dir, manifest_path.as_deref()) {
        Some(path) => {
            let content = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            let relative = relative_path(dir, &path);
            match parse_config_schema(&relative, &content) {
                Ok(schema) => Some(schema),
                Err(message) => {
                    parse_diagnostics.push(StructuredDiagnostic {
                        level: "error".to_owned(),
                        code: Some("config.parse".to_owned()),
                        file: Some(relative),
                        line: None,
                        column: None,
                        message,
                        hint: Some(
                            "Fix config.yml YAML syntax so config fields can be extracted."
                                .to_owned(),
                        ),
                    });
                    None
                }
            }
        }
        None => None,
    };

    let sql = match extract_sql_schema(&models) {
        Ok(schema) => schema,
        Err(diagnostics) => {
            parse_diagnostics.extend(diagnostics);
            None
        }
    };

    let structure = JavaProjectStructure {
        package,
        imports,
        types,
        event_handlers,
        config,
        sql,
    };

    let findings: Vec<JavaApiFinding> = RULES
        .iter()
        .zip(rule_matches)
        .filter(|(_, matched)| matched.total > 0)
        .map(|(rule, matched)| {
            let locations_truncated = matched.total > matched.locations.len();
            let omitted_locations = matched.total - matched.locations.len();
            JavaApiFinding {
                java_api: rule.java_api.to_owned(),
                sunrise_equivalent: rule.sunrise_equivalent.to_owned(),
                live_status: rule.live_status,
                bridge_status: rule.bridge_status,
                occurrences: matched.total,
                total_occurrences: matched.total,
                locations: matched.locations,
                location_limit: MAX_LOCATIONS,
                locations_truncated,
                omitted_locations,
                note: rule.note.to_owned(),
                capabilities: rule
                    .capabilities
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect(),
            }
        })
        .collect();

    let mut live = TargetSummary::default();
    let mut bridge = TargetSummary::default();
    for finding in &findings {
        increment_summary(&mut live, finding.live_status);
        increment_summary(&mut bridge, finding.bridge_status);
    }
    let summary = JavaAuditSummary { live, bridge };

    let recommended_capabilities = recommended_capabilities_for(&findings);
    let migration_plan = build_migration_plan(
        &manifest,
        &structure,
        &build_system,
        &submodules,
        &findings,
        &summary,
        &recommended_capabilities,
    );

    let commands = command_names(&manifest.command_details);
    let permissions = permission_nodes(&manifest.permission_details);

    Ok(JavaAuditReport {
        schema_version: 3,
        plugin_name: manifest.name,
        main_class: manifest.main,
        version: manifest.version,
        api_version: manifest.api_version,
        folia_supported: manifest.folia_supported,
        depend: manifest.depend,
        softdepend: manifest.softdepend,
        libraries: manifest.libraries,
        commands,
        permissions,
        aliases: manifest.aliases,
        command_details: manifest.command_details,
        permission_details: manifest.permission_details,
        structure,
        build_system,
        submodules,
        java_files_scanned: java_files.len(),
        parse_diagnostics,
        findings,
        summary,
        migration_plan,
    })
}

fn command_names(commands: &[CommandDecl]) -> Vec<String> {
    commands
        .iter()
        .map(|command| command.name.clone())
        .collect()
}

fn permission_nodes(permissions: &[PermissionDecl]) -> Vec<String> {
    permissions
        .iter()
        .map(|permission| permission.node.clone())
        .collect()
}

fn increment_summary(summary: &mut TargetSummary, status: TargetStatus) {
    match status {
        TargetStatus::Supported => summary.supported += 1,
        TargetStatus::Recipe => summary.recipe += 1,
        TargetStatus::BridgeGap => summary.bridge_gap += 1,
        TargetStatus::Unsupported => summary.unsupported += 1,
    }
}

fn status_label(status: TargetStatus) -> &'static str {
    match status {
        TargetStatus::Supported => "supported",
        TargetStatus::Recipe => "recipe",
        TargetStatus::BridgeGap => "bridge-gap",
        TargetStatus::Unsupported => "unsupported",
    }
}

fn relative_path(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn annotation_simple_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name).trim()
}

fn simple_type_name(ty: &str) -> String {
    let trimmed = ty.trim();
    let without_final = trimmed.strip_prefix("final ").unwrap_or(trimmed).trim();
    let without_generics = without_final
        .split('<')
        .next()
        .unwrap_or(without_final)
        .trim();
    let without_array = without_generics.trim_end_matches("[]").trim();
    without_array
        .rsplit('.')
        .next()
        .unwrap_or(without_array)
        .trim()
        .to_owned()
}

fn normalize_priority(raw: &str) -> String {
    let trimmed = raw.trim();
    let short = trimmed.rsplit(['.', ':']).next().unwrap_or(trimmed).trim();
    let upper = short.to_ascii_uppercase();
    if upper.is_empty() {
        "NORMAL".to_owned()
    } else {
        upper
    }
}

pub fn format_migration_plan_markdown(report: &JavaAuditReport) -> String {
    let mut out = String::new();
    out.push_str("# Java → Sunrise Migration Plan\n\n");
    let name = report.plugin_name.as_deref().unwrap_or("<plugin>");
    out.push_str(&format!("- **Plugin:** {name}\n"));
    if let Some(version) = &report.version {
        out.push_str(&format!("- **Version:** {version}\n"));
    }
    out.push_str(&format!(
        "- **Complexity:** {}\n",
        report.migration_plan.complexity
    ));
    out.push_str(&format!(
        "- **Java files scanned:** {}\n",
        report.java_files_scanned
    ));
    if let Some(build_system) = &report.build_system {
        out.push_str(&format!("- **Build system:** {build_system}\n"));
    }
    if !report.submodules.is_empty() {
        out.push_str(&format!(
            "- **Submodules:** {}\n",
            report.submodules.join(", ")
        ));
    }
    out.push('\n');

    out.push_str("## Extracted structure\n\n");
    let structure = &report.structure;
    out.push_str(&format!(
        "- **Package:** {}\n",
        structure.package.as_deref().unwrap_or("<unknown>")
    ));
    out.push_str(&format!("- **Imports:** {}\n", structure.imports.len()));
    out.push_str(&format!("- **Types:** {}\n", structure.types.len()));
    out.push_str(&format!(
        "- **Event handlers:** {}\n",
        structure.event_handlers.len()
    ));
    for handler in &structure.event_handlers {
        let sdk = handler.sdk_event.as_deref().unwrap_or("unmapped");
        let support = if handler.supported {
            "supported"
        } else {
            "unsupported"
        };
        out.push_str(&format!(
            "  - `{}` handles `{}` (priority `{}`, ignoreCancelled `{}`) -> `{}` [{}] at {}:{}\n",
            handler.method_name,
            handler.event_type,
            handler.priority,
            handler.ignore_cancelled,
            sdk,
            support,
            handler.file,
            handler.line
        ));
    }
    match &structure.config {
        Some(config) => {
            out.push_str(&format!(
                "- **Config:** `{}` ({} fields)\n",
                config.source_file,
                count_config_fields(&config.fields)
            ));
        }
        None => out.push_str("- **Config:** none extracted\n"),
    }
    match &structure.sql {
        Some(sql) => {
            let tables = sql
                .tables
                .iter()
                .map(|table| format!("{} ({} columns)", table.name, table.columns.len()))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "- **SQL schema:** {} table(s): {tables}\n",
                sql.tables.len()
            ));
        }
        None => out.push_str("- **SQL schema:** none extracted\n"),
    }
    out.push_str(&format!(
        "- **Commands:** {} declared; **Permissions:** {}\n",
        report.command_details.len(),
        report.permission_details.len()
    ));
    if !report.parse_diagnostics.is_empty() {
        out.push_str(&format!(
            "- **Parse diagnostics:** {}\n",
            report.parse_diagnostics.len()
        ));
    }
    out.push('\n');

    out.push_str("## Blockers\n\n");
    if report.migration_plan.blockers.is_empty() {
        out.push_str("None detected.\n\n");
    } else {
        for blocker in &report.migration_plan.blockers {
            out.push_str(&format!("- {blocker}\n"));
        }
        out.push('\n');
    }

    out.push_str("## Recommended capabilities\n\n");
    let capabilities = &report.migration_plan.recommended_capabilities;
    if capabilities.is_empty() {
        out.push_str("No optional capabilities are required by the detected API usage.\n\n");
        out.push_str(&format!("`sunrise-plugin scaffold {name}`\n\n"));
    } else {
        let csv = capabilities.join(",");
        out.push_str(&format!(
            "`sunrise-plugin scaffold {name} --capabilities {csv}`\n\n"
        ));
        for capability in capabilities {
            out.push_str(&format!("- `{capability}`\n"));
        }
        out.push('\n');
    }

    out.push_str("## Findings\n\n");
    if report.findings.is_empty() {
        out.push_str("No Java API usage detected.\n\n");
    } else {
        for finding in &report.findings {
            out.push_str(&format!("### {}\n\n", finding.java_api));
            out.push_str(&format!(
                "- **Sunrise equivalent:** {}\n",
                finding.sunrise_equivalent
            ));
            out.push_str(&format!(
                "- **Live target:** {}\n",
                status_label(finding.live_status)
            ));
            out.push_str(&format!(
                "- **Bridge target:** {}\n",
                status_label(finding.bridge_status)
            ));
            out.push_str(&format!(
                "- **Occurrences:** {} ({} location(s) recorded, limit {})\n",
                finding.total_occurrences,
                finding.locations.len(),
                finding.location_limit
            ));
            if finding.locations_truncated {
                out.push_str(&format!(
                    "- **Truncation:** {} additional location(s) omitted (showing first {})\n",
                    finding.omitted_locations,
                    finding.locations.len()
                ));
            }
            if !finding.capabilities.is_empty() {
                out.push_str(&format!(
                    "- **Capabilities:** {}\n",
                    finding.capabilities.join(", ")
                ));
            }
            if !finding.locations.is_empty() {
                let locations = finding
                    .locations
                    .iter()
                    .map(|location| format!("{}:{}", location.file, location.line))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("- **Locations:** {locations}\n"));
            }
            out.push_str(&format!("- **Note:** {}\n\n", finding.note));
        }
    }

    out.push_str("## Phases\n\n");
    for phase in &report.migration_plan.phases {
        out.push_str(&format!("### {}. {}\n\n", phase.order, phase.title));
        out.push_str(&format!("{}\n\n", phase.description));
        for action in &phase.actions {
            out.push_str(&format!("- {action}\n"));
        }
        out.push('\n');
    }

    out.push_str("## Audit summary\n\n");
    out.push_str(&format!(
        "- **Live target:** supported {}, recipe {}, bridge gap {}, unsupported {}\n",
        report.summary.live.supported,
        report.summary.live.recipe,
        report.summary.live.bridge_gap,
        report.summary.live.unsupported
    ));
    out.push_str(&format!(
        "- **Bridge target:** supported {}, recipe {}, bridge gap {}, unsupported {}\n",
        report.summary.bridge.supported,
        report.summary.bridge.recipe,
        report.summary.bridge.bridge_gap,
        report.summary.bridge.unsupported
    ));
    out
}

fn count_config_fields(fields: &[crate::contracts::ConfigField]) -> usize {
    fields
        .iter()
        .map(|field| 1 + count_config_fields(&field.children))
        .sum()
}

fn recommended_capabilities_for(findings: &[JavaApiFinding]) -> Vec<String> {
    CAPABILITY_ORDER
        .iter()
        .filter(|capability| {
            findings.iter().any(|finding| {
                finding
                    .capabilities
                    .iter()
                    .any(|used| used.as_str() == **capability)
            })
        })
        .map(|capability| (*capability).to_owned())
        .collect()
}

fn build_migration_plan(
    manifest: &PluginYmlParsed,
    structure: &JavaProjectStructure,
    build_system: &Option<String>,
    submodules: &[String],
    findings: &[JavaApiFinding],
    summary: &JavaAuditSummary,
    recommended_capabilities: &[String],
) -> MigrationPlan {
    let blockers: Vec<String> = findings
        .iter()
        .filter(|finding| {
            finding.live_status == TargetStatus::Unsupported
                || finding.bridge_status == TargetStatus::Unsupported
        })
        .map(|finding| {
            format!(
                "{} -> {} ({} occurrence(s) at {}; manual rewrite required)",
                finding.java_api,
                finding.sunrise_equivalent,
                finding.total_occurrences,
                finding
                    .locations
                    .first()
                    .map(|location| format!("{}:{}", location.file, location.line))
                    .unwrap_or_else(|| "unknown".to_owned())
            )
        })
        .collect();

    let total_occurrences: usize = findings.iter().map(|f| f.total_occurrences).sum();
    let complexity = if !blockers.is_empty() {
        "high-risk"
    } else if findings.len() >= 14 || total_occurrences >= 100 || summary.bridge.bridge_gap >= 8 {
        "large"
    } else if findings.len() >= 5 || total_occurrences >= 25 || summary.bridge.bridge_gap >= 3 {
        "medium"
    } else {
        "small"
    };

    let name = manifest.name.as_deref().unwrap_or("<plugin>");
    let capabilities_csv = recommended_capabilities.join(",");
    let scaffold_command = if capabilities_csv.is_empty() {
        format!("sunrise-plugin scaffold {name}")
    } else {
        format!("sunrise-plugin scaffold {name} --capabilities {capabilities_csv}")
    };

    let mut manifest_actions = vec![
        "Convert plugin.yml/paper-plugin.yml metadata into the Sunrise manifest and plugin crate."
            .to_owned(),
        format!(
            "Run `{scaffold_command}` and replace the generated entrypoint with the ported Java main class."
        ),
    ];
    if let Some(main_class) = &manifest.main {
        manifest_actions.push(format!(
            "Preserve entrypoint behavior from `{main_class}` (on_enable/on_disable lifecycle)."
        ));
    }
    if let Some(api_version) = &manifest.api_version {
        manifest_actions.push(format!(
            "Record target API version `{api_version}` and validate host compatibility with `sunrise-plugin doctor`."
        ));
    }
    if manifest.folia_supported {
        manifest_actions.push(
            "Keep Folia-compatible region/entity scheduler semantics during porting.".to_owned(),
        );
    }
    if !manifest.depend.is_empty() || !manifest.softdepend.is_empty() {
        manifest_actions.push(format!(
            "Resolve dependencies: depend [{}], softdepend [{}].",
            manifest.depend.join(", "),
            manifest.softdepend.join(", ")
        ));
    }
    if !manifest.libraries.is_empty() {
        manifest_actions.push(format!(
            "Replace shaded runtime libraries [{}] with Sunrise SDK equivalents.",
            manifest.libraries.join(", ")
        ));
    }
    match build_system {
        Some(system) if submodules.is_empty() => manifest_actions.push(format!(
            "Preserve the {system} project namespace while consolidating into the Sunrise plugin crate."
        )),
        Some(system) => manifest_actions.push(format!(
            "Port {system} modules [{}] in dependency order or confirm which modules belong to the ported plugin.",
            submodules.join(", ")
        )),
        None => {}
    }

    let mut storage_actions = vec![
        "Move YAML/FileConfiguration data into config.toml with typed deserialization and validation."
            .to_owned(),
        "Replace PersistentDataContainer stores with sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue} through Entity::pdc / Player::pdc."
            .to_owned(),
        "Replace JDBC/SQLite storage with Sunrise persistence or plugin data-directory storage."
            .to_owned(),
    ];
    if let Some(config) = &structure.config {
        storage_actions.push(format!(
            "Port {} config field(s) from {} into typed config.toml sections.",
            count_config_fields(&config.fields),
            config.source_file
        ));
    }
    if let Some(sql) = &structure.sql {
        let tables = sql
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        storage_actions.push(format!(
            "Recreate SQL table(s) [{tables}] using Sunrise persistence or plugin storage."
        ));
    }

    let commands_actions = {
        let commands = command_names(&manifest.command_details);
        let permissions = permission_nodes(&manifest.permission_details);
        let mut actions = vec![format!(
            "Port declared commands [{}] to CommandSpec declarations and CommandHost dispatch.",
            commands.join(", ")
        )];
        if !manifest.aliases.is_empty() {
            actions.push(format!(
                "Carry command aliases [{}] into CommandSpec registrations.",
                manifest.aliases.join(", ")
            ));
        }
        if !permissions.is_empty() {
            actions.push(format!(
                "Recreate permissions [{}] with Sunrise permission checks.",
                permissions.join(", ")
            ));
        } else {
            actions.push("Audit hasPermission calls and declare any required permissions in the Sunrise manifest.".to_owned());
        }
        actions.push("Replace Brigadier argument builders with typed CommandSpec arguments and tab completion.".to_owned());
        actions
    };

    let event_actions = {
        let mut actions = vec![
            "Register listeners with EventBus::subscribe and preserve explicit event priorities/cancellation."
                .to_owned(),
            "Replace BukkitScheduler/BukkitRunnable and Folia schedulers with multitick_scheduler GlobalRegionScheduler::run_at_fixed_rate."
                .to_owned(),
        ];
        if !structure.event_handlers.is_empty() {
            let handlers = structure
                .event_handlers
                .iter()
                .map(|handler| format!("{}:{}", handler.method_name, handler.event_type))
                .collect::<Vec<_>>()
                .join(", ");
            actions.push(format!(
                "Port {} extracted @EventHandler method(s) [{handlers}] to EventBus subscriptions.",
                structure.event_handlers.len()
            ));
        }
        if !recommended_capabilities.is_empty() {
            actions.push(format!(
                "Wire optional host capabilities [{}] before porting their call sites.",
                recommended_capabilities.join(", ")
            ));
        }
        actions.push("Port world, inventory, display, effect, entity, and network hooks through their host traits with cleanup in on_disable.".to_owned());
        if !blockers.is_empty() {
            actions.push("Resolve listed blockers with manual rewrites before attempting event/scheduler parity.".to_owned());
        }
        actions
    };

    let verify_actions = vec![
        "Create .sim.toml scenarios covering each ported command, permission, and event path."
            .to_owned(),
        format!("Run `sunrise-plugin sim {name}` and `sunrise-plugin verify <plugin_dir>`."),
        format!(
            "Run `sunrise-plugin pack <plugin_dir> {name}.smod` and verify the launcher smoke test."
        ),
    ];

    let phases = vec![
        MigrationPhase {
            order: 1,
            title: "Manifest & Scaffold".to_owned(),
            description: "Establish the Sunrise plugin crate, manifest metadata, and capability set before touching gameplay logic.".to_owned(),
            actions: manifest_actions,
            capabilities: recommended_capabilities.to_vec(),
        },
        MigrationPhase {
            order: 2,
            title: "Config / Storage".to_owned(),
            description: "Port configuration, persistence, and database access to Sunrise-native storage.".to_owned(),
            actions: storage_actions,
            capabilities: recommended_capabilities
                .iter()
                .filter(|id| matches!(id.as_str(), "crash_safe_persistence" | "chunk_world"))
                .cloned()
                .collect(),
        },
        MigrationPhase {
            order: 3,
            title: "Commands & Permissions".to_owned(),
            description: "Port command registration, argument parsing, aliases, and permission checks.".to_owned(),
            actions: commands_actions,
            capabilities: Vec::new(),
        },
        MigrationPhase {
            order: 4,
            title: "Events & Schedulers".to_owned(),
            description: "Port listeners, timers, and host-capability integrations in dependency order.".to_owned(),
            actions: event_actions,
            capabilities: recommended_capabilities.to_vec(),
        },
        MigrationPhase {
            order: 5,
            title: "Simulation & Launcher Verify".to_owned(),
            description: "Prove behavioral parity with scenarios, verification, packaging, and a launcher run.".to_owned(),
            actions: verify_actions,
            capabilities: Vec::new(),
        },
    ];

    MigrationPlan {
        complexity: complexity.to_owned(),
        blockers,
        recommended_capabilities: recommended_capabilities.to_vec(),
        phases,
    }
}

fn find_manifest(dir: &Path) -> Option<PathBuf> {
    [
        "src/main/resources/paper-plugin.yml",
        "src/main/resources/plugin.yml",
        "paper-plugin.yml",
        "plugin.yml",
    ]
    .into_iter()
    .map(|rel| dir.join(rel))
    .find(|path| path.is_file())
}

fn find_config_file(dir: &Path, manifest_path: Option<&Path>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = manifest_path {
        if let Some(parent) = path.parent() {
            candidates.push(parent.join("config.yml"));
        }
    }
    candidates.push(dir.join("src/main/resources/config.yml"));
    candidates.push(dir.join("config.yml"));
    if let Some(found) = candidates.into_iter().find(|path| path.is_file()) {
        return Some(found);
    }
    find_file_named(dir, &["config.yml"]).ok().flatten()
}

fn detect_build(dir: &Path) -> Result<(Option<String>, Vec<String>), String> {
    let root_pom = dir.join("pom.xml");
    let root_settings_gradle = ["settings.gradle", "settings.gradle.kts"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file());
    let root_build_gradle = ["build.gradle", "build.gradle.kts"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file());

    let pom_path = if root_pom.is_file() {
        Some(root_pom)
    } else if root_settings_gradle.is_none() && root_build_gradle.is_none() {
        find_file_named(dir, &["pom.xml"])?
    } else {
        None
    };
    let settings_gradle_path = if root_settings_gradle.is_some() {
        root_settings_gradle
    } else if pom_path.is_none() {
        find_file_named(dir, &["settings.gradle", "settings.gradle.kts"])?
    } else {
        None
    };
    let build_gradle_path = if root_build_gradle.is_some() {
        root_build_gradle
    } else if pom_path.is_none() && settings_gradle_path.is_none() {
        find_file_named(dir, &["build.gradle", "build.gradle.kts"])?
    } else {
        None
    };

    if let Some(pom) = pom_path {
        let content = fs::read_to_string(&pom)
            .map_err(|err| format!("failed to read {}: {err}", pom.display()))?;
        let submodules = parse_maven_modules(&content);
        return Ok((Some("maven".to_owned()), submodules));
    }

    if settings_gradle_path.is_some() || build_gradle_path.is_some() {
        let submodules = match &settings_gradle_path {
            Some(path) => {
                let content = fs::read_to_string(path)
                    .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
                parse_gradle_submodules(&content)
            }
            None => Vec::new(),
        };
        return Ok((Some("gradle".to_owned()), submodules));
    }

    Ok((None, Vec::new()))
}

fn find_file_named(dir: &Path, names: &[&str]) -> Result<Option<PathBuf>, String> {
    let mut entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read directory entry: {err}"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_file()
            && names.iter().any(|name| {
                path.file_name()
                    .is_some_and(|f| f.to_string_lossy().as_ref() == *name)
            })
        {
            return Ok(Some(path));
        }
    }
    for entry in fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?
    {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if matches!(
            name.as_ref(),
            "target" | "build" | ".git" | ".gradle" | "node_modules"
        ) {
            continue;
        }
        if let Some(found) = find_file_named(&path, names)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn parse_maven_modules(content: &str) -> Vec<String> {
    let content = strip_xml_comments(content);
    let mut modules = Vec::new();
    let mut rest = content.as_str();
    while let Some(start) = rest.find("<modules>") {
        let after_start = &rest[start + "<modules>".len()..];
        let Some(end) = after_start.find("</modules>") else {
            break;
        };
        let block = &after_start[..end];
        let mut inner = block;
        while let Some(module_start) = inner.find("<module>") {
            let after_module = &inner[module_start + "<module>".len()..];
            let Some(module_end) = after_module.find("</module>") else {
                break;
            };
            let module = after_module[..module_end].trim();
            push_unique(&mut modules, module);
            inner = &after_module[module_end + "</module>".len()..];
        }
        rest = &after_start[end + "</modules>".len()..];
    }
    modules
}

fn strip_xml_comments(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn parse_gradle_submodules(content: &str) -> Vec<String> {
    let mut modules = Vec::new();
    let mut in_include = false;
    for raw in content.lines() {
        let line = strip_gradle_comment(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("includeBuild") {
            in_include = false;
            continue;
        }
        if trimmed.starts_with("include") {
            in_include = true;
            for item in extract_quoted_strings(trimmed) {
                push_unique(&mut modules, &normalize_gradle_module(&item));
            }
            if trimmed.contains('(') && !trimmed.contains(')') {
                continue;
            }
            in_include = false;
            continue;
        }
        if in_include {
            for item in extract_quoted_strings(trimmed) {
                push_unique(&mut modules, &normalize_gradle_module(&item));
            }
            if trimmed.contains(')') {
                in_include = false;
            }
        }
    }
    modules
}

fn strip_gradle_comment(line: &str) -> &str {
    let mut in_quote: Option<char> = None;
    let mut previous = ' ';
    for (index, ch) in line.char_indices() {
        match ch {
            quote @ ('"' | '\'') => {
                if in_quote == Some(quote) {
                    in_quote = None;
                } else if in_quote.is_none() {
                    in_quote = Some(quote);
                }
            }
            '/' if in_quote.is_none() && previous == '/' => return &line[..index - 1],
            _ => {}
        }
        previous = ch;
    }
    line
}

fn extract_quoted_strings(line: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch != '"' && ch != '\'' {
            continue;
        }
        let quote = ch;
        let mut value = String::new();
        while let Some(next) = chars.next() {
            if next == '\\' {
                if let Some(escaped) = chars.next() {
                    value.push(escaped);
                }
            } else if next == quote {
                break;
            } else {
                value.push(next);
            }
        }
        if !value.is_empty() {
            items.push(value);
        }
    }
    items
}

fn normalize_gradle_module(item: &str) -> String {
    item.trim().trim_start_matches(':').to_owned()
}

fn push_unique(target: &mut Vec<String>, item: &str) {
    let item = item.trim();
    if !item.is_empty() && !target.iter().any(|existing| existing == item) {
        target.push(item.to_owned());
    }
}

fn collect_java_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if matches!(name.as_ref(), "target" | "build" | ".git") {
                continue;
            }
            collect_java_files(&path, out)?;
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "java") {
            out.push(path);
        }
    }
    Ok(())
}

fn strip_java_comments_and_literals(source: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        LineComment,
        BlockComment,
        StringLit,
        CharLit,
        TextBlock,
    }

    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut state = State::Normal;

    while let Some(ch) = chars.next() {
        match state {
            State::Normal => {
                if ch == '/' && chars.peek() == Some(&'/') {
                    chars.next();
                    out.push_str("  ");
                    state = State::LineComment;
                } else if ch == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    out.push_str("  ");
                    state = State::BlockComment;
                } else if ch == '"' {
                    let mut lookahead = chars.clone();
                    if lookahead.next() == Some('"') && lookahead.next() == Some('"') {
                        chars.next();
                        chars.next();
                        out.push_str("   ");
                        state = State::TextBlock;
                    } else {
                        out.push(' ');
                        state = State::StringLit;
                    }
                } else if ch == '\'' {
                    out.push(' ');
                    state = State::CharLit;
                } else {
                    out.push(ch);
                }
            }
            State::LineComment => {
                if ch == '\n' {
                    out.push('\n');
                    state = State::Normal;
                } else {
                    out.push(' ');
                }
            }
            State::BlockComment => {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    out.push_str("  ");
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            State::StringLit => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        if next == '\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                    }
                } else if ch == '"' {
                    out.push(' ');
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            State::CharLit => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        if next == '\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                    }
                } else if ch == '\'' {
                    out.push(' ');
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            State::TextBlock => {
                if ch == '"' {
                    let mut lookahead = chars.clone();
                    if lookahead.next() == Some('"') && lookahead.next() == Some('"') {
                        chars.next();
                        chars.next();
                        out.push_str("   ");
                        state = State::Normal;
                    } else {
                        out.push(' ');
                    }
                } else if ch == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock before epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "sunrise-java-audit-{label}-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_java(root: &Path, relative: &str, source: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create java dir");
        }
        fs::write(path, source).expect("write java");
    }

    fn write_resources(root: &Path, plugin_yml: &str) {
        let resources = root.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(resources.join("plugin.yml"), plugin_yml).expect("write plugin.yml");
    }

    fn finding<'a>(report: &'a JavaAuditReport, api: &str) -> &'a JavaApiFinding {
        report
            .findings
            .iter()
            .find(|finding| finding.java_api == api)
            .unwrap_or_else(|| panic!("missing finding {api}"))
    }

    #[test]
    fn audits_plugin_with_structure_split_statuses_and_details() {
        let temp = TempDir::new("paper");
        write_resources(
            &temp.path,
            "name: DemoPlugin\n\
             version: 1.2.3\n\
             main: com.example.Main\n\
             commands:\n\
             \x20 hello:\n\
             \x20   description: Greet a player\n\
             \x20   aliases: [hi]\n\
             \x20   permission: demo.hello\n\
             \x20 balance:\n\
             permissions:\n\
             \x20 demo.use:\n\
             \x20   default: true\n\
             \x20 demo.admin:\n\
             \x20   default: op\n",
        );
        write_java(
            &temp.path,
            "src/main/java/com/example/Main.java",
            r#"package com.example;

import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.command.CommandExecutor;
import org.bukkit.scoreboard.Scoreboard;
import org.bukkit.inventory.Inventory;

public class Main implements Listener, CommandExecutor {
    public boolean onCommand() {
        return true;
    }

    @EventHandler(priority = EventPriority.HIGH, ignoreCancelled = true)
    public void onJoin(PlayerJoinEvent event) {
        Inventory inv = null;
        Scoreboard board = null;
    }
}
"#,
        );
        write_java(
            &temp.path,
            "target/generated/Ignored.java",
            "@EventHandler class Ignored {}",
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.schema_version, 3);
        assert_eq!(report.plugin_name.as_deref(), Some("DemoPlugin"));
        assert_eq!(report.main_class.as_deref(), Some("com.example.Main"));
        assert_eq!(report.version.as_deref(), Some("1.2.3"));
        assert_eq!(report.java_files_scanned, 1);
        assert_eq!(report.commands, vec!["hello", "balance"]);
        assert_eq!(report.permissions, vec!["demo.use", "demo.admin"]);
        assert_eq!(report.aliases, vec!["hi"]);
        assert_eq!(report.command_details.len(), 2);
        assert_eq!(
            report.command_details[0].description.as_deref(),
            Some("Greet a player")
        );
        assert_eq!(report.permission_details.len(), 2);
        assert_eq!(report.parse_diagnostics.len(), 0);

        let structure = &report.structure;
        assert_eq!(structure.package.as_deref(), Some("com.example"));
        assert_eq!(structure.imports.len(), 6);
        assert_eq!(structure.types.len(), 1);
        assert_eq!(structure.types[0].name, "Main");
        assert_eq!(structure.event_handlers.len(), 1);
        let handler = &structure.event_handlers[0];
        assert_eq!(handler.event_type, "PlayerJoinEvent");
        assert_eq!(handler.method_name, "onJoin");
        assert_eq!(handler.priority, "HIGH");
        assert!(handler.ignore_cancelled);
        assert_eq!(
            handler.sdk_event.as_deref(),
            Some("sunrise_plugin_sdk::events::player::PlayerJoinEvent")
        );
        assert!(handler.supported);
        assert_eq!(handler.file, "src/main/java/com/example/Main.java");

        let inventory = finding(&report, "Inventory / GUI menus");
        assert_eq!(inventory.live_status, TargetStatus::Supported);
        assert_eq!(inventory.bridge_status, TargetStatus::BridgeGap);
        let scoreboard = finding(&report, "Scoreboard / BossBar");
        assert_eq!(scoreboard.live_status, TargetStatus::Supported);
        assert_eq!(scoreboard.bridge_status, TargetStatus::BridgeGap);
        let commands = finding(&report, "CommandExecutor / TabCompleter");
        assert_eq!(commands.live_status, TargetStatus::Supported);
        assert_eq!(commands.bridge_status, TargetStatus::Supported);

        assert_eq!(report.summary.live.supported, report.findings.len());
        assert_eq!(report.summary.live.bridge_gap, 0);
        assert_eq!(report.summary.live.unsupported, 0);
        assert!(report.summary.bridge.bridge_gap >= 2);
        assert_eq!(report.migration_plan.phases.len(), 5);

        let markdown = format_migration_plan_markdown(&report);
        assert!(markdown.starts_with("# Java → Sunrise Migration Plan"));
        assert!(markdown.contains("**Complexity:**"));
        assert!(markdown.contains("## Extracted structure"));
        assert!(markdown.contains("**Live target:**"));
        assert!(markdown.contains("**Bridge target:**"));
        assert!(markdown.contains("### 1. Manifest & Scaffold"));
        assert!(markdown.contains("### 5. Simulation & Launcher Verify"));
        assert!(markdown.contains("## Audit summary"));
    }

    #[test]
    fn ignores_comments_and_string_literals_for_api_findings() {
        let temp = TempDir::new("false-positive");
        write_java(
            &temp.path,
            "src/Text.java",
            r#"class Text {
    // ProtocolLib net.minecraft.server @EventHandler PlayerJoinEvent
    /* PersistentDataContainer NTAG NBTTagCompound
       net.minecraft.server ProtocolLib
    */
    String s = "@EventHandler ProtocolLib net.minecraft.server PersistentDataContainer";
    String t = """
        ProtocolLib net.minecraft.server
        @EventHandler
        """;
    void run() {
        helper();
    }
}
"#,
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert!(
            report.findings.is_empty(),
            "findings: {:?}",
            report.findings
        );
        assert_eq!(report.summary.live.supported, 0);
        assert_eq!(report.summary.bridge.bridge_gap, 0);
    }

    #[test]
    fn maps_pdc_to_sdk_pdc_and_reports_live_vs_bridge_gap() {
        let temp = TempDir::new("pdc");
        write_java(
            &temp.path,
            "src/Pdc.java",
            r#"import org.bukkit.persistence.PersistentDataContainer;
import org.bukkit.persistence.PersistentDataType;
import org.bukkit.NamespacedKey;

class Pdc {
    void save(Entity entity, NamespacedKey key) {
        PersistentDataContainer container = entity.getPersistentDataContainer();
        container.set(key, PersistentDataType.STRING, "value");
    }
}
"#,
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        let pdc = finding(
            &report,
            "PersistentDataContainer / NamespacedKey / PersistentDataType",
        );
        assert_eq!(
            pdc.sunrise_equivalent,
            "sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}"
        );
        assert_eq!(pdc.live_status, TargetStatus::Supported);
        assert_eq!(pdc.bridge_status, TargetStatus::BridgeGap);
        assert!(pdc.note.contains("Entity::pdc"));
        assert!(pdc.note.contains("Player::pdc"));
        assert!(pdc.note.contains("PdcValue"));
        assert!(!pdc.note.contains("NbtCompound"));
        assert_eq!(pdc.locations.len(), 3);
        assert_eq!(pdc.locations[0].file, "src/Pdc.java");
        assert_eq!(pdc.locations[0].line, 6);
        assert_eq!(pdc.location_limit, MAX_LOCATIONS);
        assert!(!pdc.locations_truncated);
        assert_eq!(pdc.omitted_locations, 0);
        assert_eq!(pdc.total_occurrences, 3);

        assert_eq!(report.summary.live.supported, 1);
        assert_eq!(report.summary.live.bridge_gap, 0);
        assert_eq!(report.summary.bridge.supported, 0);
        assert_eq!(report.summary.bridge.bridge_gap, 1);

        let markdown = format_migration_plan_markdown(&report);
        assert!(markdown.contains(
            "sunrise_plugin_sdk::pdc::{PersistentDataContainer, NamespacedKey, PdcValue}"
        ));
        assert!(markdown.contains("**Live target:** supported"));
        assert!(markdown.contains("**Bridge target:** bridge-gap"));
        assert!(!markdown.contains("Replace PersistentDataContainer/NBT"));
    }

    #[test]
    fn truncates_locations_beyond_limit_with_accurate_flags() {
        let temp = TempDir::new("locations");
        let mut source = String::from("package com.example;\nclass Many {\n");
        for _ in 0..25 {
            source.push_str("    void f() { helper(); }\n");
        }
        source.push_str("}\n");
        write_java(&temp.path, "src/Many.java", &source);
        let mut scheduler = String::from(
            "class Scheduler {\n    void tick() {\n        Bukkit.getScheduler().runTaskTimer(null, null, 20L, 20L);\n",
        );
        for _ in 0..24 {
            scheduler.push_str("        scheduler.runTaskLater(null, 20L);\n");
        }
        scheduler.push_str("    }\n}\n");
        write_java(&temp.path, "src/Scheduler.java", &scheduler);

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        let finding = finding(
            &report,
            "BukkitScheduler / BukkitRunnable / Folia region schedulers",
        );
        assert_eq!(finding.total_occurrences, 25);
        assert_eq!(finding.occurrences, 25);
        assert_eq!(finding.locations.len(), MAX_LOCATIONS);
        assert_eq!(finding.location_limit, MAX_LOCATIONS);
        assert!(finding.locations_truncated);
        assert_eq!(finding.omitted_locations, 5);
        assert_eq!(finding.locations[0].file, "src/Scheduler.java");
        assert_eq!(finding.locations[0].line, 3);
        assert_eq!(finding.locations[19].line, 22);

        let markdown = format_migration_plan_markdown(&report);
        assert!(markdown.contains("**Truncation:** 5 additional location(s) omitted"));
    }

    #[test]
    fn extracts_config_and_sql_schema() {
        let temp = TempDir::new("config-sql");
        let resources = temp.path.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(
            resources.join("plugin.yml"),
            "name: StoragePlugin\nmain: com.example.Storage\n",
        )
        .expect("write plugin.yml");
        fs::write(
            resources.join("config.yml"),
            "enabled: true\n\
             limits:\n\
             \x20 max-homes: 5\n\
             \x20 motd: Welcome\n\
             messages:\n\
             \x20 - hello\n",
        )
        .expect("write config.yml");
        write_java(
            &temp.path,
            "src/main/java/com/example/Storage.java",
            r#"package com.example;

public class Storage {
    static final String DDL = "CREATE TABLE homes (id INTEGER PRIMARY KEY, owner TEXT NOT NULL, name TEXT, world TEXT NOT NULL)";
}
"#,
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        let config = report.structure.config.as_ref().expect("config schema");
        assert_eq!(config.source_file, "src/main/resources/config.yml");
        let top_level = config
            .fields
            .iter()
            .map(|field| field.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(top_level, vec!["enabled", "limits", "messages"]);
        assert_eq!(count_config_fields(&config.fields), 5);

        let sql = report.structure.sql.as_ref().expect("sql schema");
        assert_eq!(sql.tables.len(), 1);
        let table = &sql.tables[0];
        assert_eq!(table.name, "homes");
        assert_eq!(table.columns.len(), 4);
        assert_eq!(table.columns[0].name, "id");
        assert!(table.columns[0].primary_key);
        assert_eq!(table.columns[1].name, "owner");
        assert!(!table.columns[1].nullable);
        assert!(table.columns[2].nullable);
        assert_eq!(table.columns[3].name, "world");
        assert_eq!(report.parse_diagnostics.len(), 0);

        let markdown = format_migration_plan_markdown(&report);
        assert!(markdown.contains("**Config:** `src/main/resources/config.yml`"));
        assert!(markdown.contains("**SQL schema:** 1 table(s): homes (4 columns)"));
    }

    #[test]
    fn emits_parse_diagnostics_for_invalid_java_and_config() {
        let temp = TempDir::new("diagnostics");
        let resources = temp.path.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(
            resources.join("plugin.yml"),
            "name: BrokenPlugin\nmain: com.example.Broken\n",
        )
        .expect("write plugin.yml");
        fs::write(resources.join("config.yml"), "limits: [unclosed\n")
            .expect("write broken config");
        write_java(
            &temp.path,
            "src/Broken.java",
            "class Broken { void fail( { }\n",
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert!(report.parse_diagnostics.iter().any(|diagnostic| {
            diagnostic.level == "error"
                && diagnostic.file.as_deref() == Some("src/Broken.java")
                && diagnostic.code.as_deref() == Some("java.parse")
        }));
        assert!(report.parse_diagnostics.iter().any(|diagnostic| {
            diagnostic.level == "error"
                && diagnostic.file.as_deref() == Some("src/main/resources/config.yml")
                && diagnostic.code.as_deref() == Some("config.parse")
        }));
        assert!(report.structure.config.is_none());
    }

    #[test]
    fn extracts_unmapped_event_and_build_layouts() {
        let temp = TempDir::new("events-build");
        fs::write(temp.path.join("build.gradle.kts"), "plugins { java }\n").expect("write build");
        fs::write(
            temp.path.join("settings.gradle.kts"),
            "rootProject.name = \"demo\"\n\
             include(\":core\", \":platform:paper\")\n\
             // include(\":ignored\")\n",
        )
        .expect("write settings");
        write_java(
            &temp.path,
            "src/Listener.java",
            r#"class Listener {
    @org.bukkit.event.EventHandler
    public void onFuture(FutureEvent event) {
    }

    @EventHandler(priority = EventPriority.LOWEST, ignoreCancelled = false)
    public void onQuit(org.bukkit.event.player.PlayerQuitEvent event) {
    }
}
"#,
        );

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.build_system.as_deref(), Some("gradle"));
        assert_eq!(report.submodules, vec!["core", "platform:paper"]);
        assert_eq!(report.structure.event_handlers.len(), 2);
        let future = &report.structure.event_handlers[0];
        assert_eq!(future.event_type, "FutureEvent");
        assert_eq!(future.priority, "NORMAL");
        assert!(!future.ignore_cancelled);
        assert!(future.sdk_event.is_none());
        assert!(!future.supported);
        let quit = &report.structure.event_handlers[1];
        assert_eq!(quit.event_type, "PlayerQuitEvent");
        assert_eq!(quit.priority, "LOWEST");
        assert_eq!(
            quit.sdk_event.as_deref(),
            Some("sunrise_plugin_sdk::events::player::PlayerQuitEvent")
        );
        assert!(quit.supported);
    }
}
