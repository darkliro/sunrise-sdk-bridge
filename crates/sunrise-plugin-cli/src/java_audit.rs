#![forbid(unsafe_code)]

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_LOCATIONS: usize = 20;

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

#[derive(Debug, Clone, Serialize)]
pub struct JavaAuditReport {
    pub plugin_name: Option<String>,
    pub main_class: Option<String>,
    pub api_version: Option<String>,
    pub folia_supported: bool,
    pub depend: Vec<String>,
    pub softdepend: Vec<String>,
    pub libraries: Vec<String>,
    pub commands: Vec<String>,
    pub permissions: Vec<String>,
    pub aliases: Vec<String>,
    pub build_system: Option<String>,
    pub submodules: Vec<String>,
    pub java_files_scanned: usize,
    pub findings: Vec<JavaApiFinding>,
    pub summary: JavaAuditSummary,
    pub migration_plan: MigrationPlan,
}

#[derive(Debug, Clone, Serialize)]
pub struct JavaApiFinding {
    pub java_api: String,
    pub sunrise_equivalent: String,
    pub status: String,
    pub occurrences: usize,
    pub total_occurrences: usize,
    pub locations: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JavaAuditSummary {
    pub supported: usize,
    pub bridge_gap: usize,
    pub recipe: usize,
    pub unsupported: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationPlan {
    pub complexity: String,
    pub blockers: Vec<String>,
    pub recommended_capabilities: Vec<String>,
    pub phases: Vec<MigrationPhase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationPhase {
    pub order: usize,
    pub title: String,
    pub description: String,
    pub actions: Vec<String>,
    pub capabilities: Vec<String>,
}

struct Rule {
    java_api: &'static str,
    sunrise_equivalent: &'static str,
    status: &'static str,
    note: &'static str,
    patterns: &'static [&'static str],
    capabilities: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        java_api: "@EventHandler / Listener",
        sunrise_equivalent: "EventBus::subscribe",
        status: "supported",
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
        status: "supported",
        note: "Preserve listener ordering explicitly when registering EventBus subscriptions.",
        patterns: &["EventPriority"],
        capabilities: &[],
    },
    Rule {
        java_api: "Cancellable events",
        sunrise_equivalent: "EventBus::subscribe",
        status: "supported",
        note: "Return a veto/decision from the EventBus handler instead of mutating a Cancellable event.",
        patterns: &["Cancellable", "setCancelled"],
        capabilities: &[],
    },
    Rule {
        java_api: "Block events (BlockPlaceEvent / BlockBreakEvent / PlayerInteractEvent)",
        sunrise_equivalent: "EventBus::subscribe",
        status: "supported",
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
        status: "supported",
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
        status: "supported",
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
        status: "supported",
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
        status: "supported",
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
        status: "recipe",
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
        status: "supported",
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
        status: "recipe",
        note: "Convert legacy ChatColor formatting to Adventure MiniMessage or structured text components.",
        patterns: &["ChatColor", "org.bukkit.ChatColor"],
        capabilities: &[],
    },
    Rule {
        java_api: "PersistentDataContainer / NamespacedKey",
        sunrise_equivalent: "NbtCompound / crash_safe_persistence",
        status: "recipe",
        note: "crash_safe_persistence: use NbtCompound with crash-safe persistence instead of raw NBT containers.",
        patterns: &[
            "PersistentDataContainer",
            "PersistentDataType",
            "NamespacedKey",
            "getPersistentDataContainer",
        ],
        capabilities: &["crash_safe_persistence"],
    },
    Rule {
        java_api: "NBT containers (NBTTagCompound / CompoundTag)",
        sunrise_equivalent: "NbtCompound / crash_safe_persistence",
        status: "recipe",
        note: "crash_safe_persistence: port raw NBT mutation to NbtCompound values persisted through the SDK.",
        patterns: &["NBTTagCompound", "CompoundTag", "NbtCompound", "NBT"],
        capabilities: &["crash_safe_persistence"],
    },
    Rule {
        java_api: "NMS internals (net.minecraft.*)",
        sunrise_equivalent: "NetworkHost / unsupported NMS",
        status: "unsupported",
        note: "Direct net.minecraft access is unsupported; rewrite the behavior through NetworkHost or a supported host capability.",
        patterns: &["net.minecraft", "NMS", "ServerLevel", "MinecraftServer"],
        capabilities: &["network"],
    },
    Rule {
        java_api: "CraftBukkit internals",
        sunrise_equivalent: "unsupported craftbukkit server internals",
        status: "unsupported",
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
        status: "unsupported",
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
        status: "supported",
        note: "Use ServiceRegistry to obtain the sunrise-vault economy service.",
        patterns: &["Economy", "Vault", "net.milkbowl.vault", "EconomyResponse"],
        capabilities: &[],
    },
    Rule {
        java_api: "PlaceholderAPI expansion",
        sunrise_equivalent: "Sunrise placeholder/context adapter",
        status: "bridge-gap",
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
        status: "recipe",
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
        status: "recipe",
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
        status: "recipe",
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
        status: "bridge-gap",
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
        status: "bridge-gap",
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
        status: "bridge-gap",
        note: "EffectHost particle and sound bridging still has gaps.",
        patterns: &["spawnParticle", "playSound", "Particle", "SoundCategory"],
        capabilities: &["effect"],
    },
    Rule {
        java_api: "World#getUID / Bukkit.getWorld",
        sunrise_equivalent: "WorldUuid",
        status: "recipe",
        note: "world_uuid_guard: resolve worlds with WorldUuid and guard Bukkit.getWorld lookups.",
        patterns: &["getUID()", "Bukkit.getWorld"],
        capabilities: &["world_uuid_guard"],
    },
    Rule {
        java_api: "WorldCreator / chunk lifecycle",
        sunrise_equivalent: "ChunkWorldHost",
        status: "bridge-gap",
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
        status: "supported",
        note: "Rebuild item construction with Sunrise ItemStack and ItemMeta APIs.",
        patterns: &["ItemStack", "ItemMeta", "ItemFactory", "ItemBuilder"],
        capabilities: &[],
    },
    Rule {
        java_api: "BlockData / block writes",
        sunrise_equivalent: "BatchHost",
        status: "bridge-gap",
        note: "Group block mutations into BatchHost transactions and flush atomically.",
        patterns: &["BlockData", "setBlockData", "setType(", "BlockState"],
        capabilities: &["batch"],
    },
    Rule {
        java_api: "Holograms / ArmorStand rendering",
        sunrise_equivalent: "HologramHost",
        status: "bridge-gap",
        note: "Replace ArmorStand/hologram plugins with the Sunrise hologram capability.",
        patterns: &["Hologram", "holographicdisplays", "ArmorStand"],
        capabilities: &["hologram"],
    },
    Rule {
        java_api: "Custom entities / NPCs",
        sunrise_equivalent: "CustomEntityHost",
        status: "bridge-gap",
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
        status: "bridge-gap",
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
        status: "bridge-gap",
        note: "Port loot generation hooks to the Sunrise loot capability.",
        patterns: &["LootTable", "LootGenerateEvent", "LootContext", "LootEntry"],
        capabilities: &["loot"],
    },
    Rule {
        java_api: "Custom enchantments",
        sunrise_equivalent: "EnchantmentHost",
        status: "bridge-gap",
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
        status: "recipe",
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

pub fn audit_java_plugin(dir: &Path) -> Result<JavaAuditReport, String> {
    if !dir.is_dir() {
        return Err(format!(
            "plugin directory does not exist: {}",
            dir.display()
        ));
    }

    let manifest_path = find_manifest(dir);
    let manifest = match manifest_path {
        Some(path) => {
            let content = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            parse_manifest(&content)
        }
        None => PluginManifest::default(),
    };

    let (build_system, submodules) = detect_build(dir)?;

    let mut java_files: Vec<PathBuf> = Vec::new();
    collect_java_files(dir, &mut java_files)?;
    java_files.sort();

    let mut occurrences = vec![0usize; RULES.len()];
    let mut locations: Vec<Vec<String>> = vec![Vec::new(); RULES.len()];
    for path in &java_files {
        let source = fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let cleaned = strip_java_comments_and_literals(&source);
        let relative = path
            .strip_prefix(dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_index, line) in cleaned.lines().enumerate() {
            let line_number = line_index + 1;
            for (index, rule) in RULES.iter().enumerate() {
                if rule.patterns.iter().any(|pattern| line.contains(pattern)) {
                    occurrences[index] += 1;
                    if locations[index].len() < MAX_LOCATIONS {
                        locations[index].push(format!("{relative}:{line_number}"));
                    }
                }
            }
        }
    }

    let findings: Vec<JavaApiFinding> = RULES
        .iter()
        .zip(occurrences.iter().copied())
        .zip(locations)
        .filter(|((_, count), _)| *count > 0)
        .map(|((rule, count), locations)| JavaApiFinding {
            java_api: rule.java_api.to_owned(),
            sunrise_equivalent: rule.sunrise_equivalent.to_owned(),
            status: rule.status.to_owned(),
            occurrences: count,
            total_occurrences: count,
            locations,
            note: rule.note.to_owned(),
        })
        .collect();

    let mut summary = JavaAuditSummary {
        supported: 0,
        bridge_gap: 0,
        recipe: 0,
        unsupported: 0,
    };
    for finding in &findings {
        match finding.status.as_str() {
            "supported" => summary.supported += 1,
            "bridge-gap" => summary.bridge_gap += 1,
            "recipe" => summary.recipe += 1,
            "unsupported" => summary.unsupported += 1,
            _ => {}
        }
    }

    let recommended_capabilities = recommended_capabilities_for(&occurrences);
    let migration_plan = build_migration_plan(
        &manifest,
        &build_system,
        &submodules,
        &findings,
        &summary,
        &recommended_capabilities,
    );

    Ok(JavaAuditReport {
        plugin_name: manifest.name,
        main_class: manifest.main_class,
        api_version: manifest.api_version,
        folia_supported: manifest.folia_supported,
        depend: manifest.depend,
        softdepend: manifest.softdepend,
        libraries: manifest.libraries,
        commands: manifest.commands,
        permissions: manifest.permissions,
        aliases: manifest.aliases,
        build_system,
        submodules,
        java_files_scanned: java_files.len(),
        findings,
        summary,
        migration_plan,
    })
}

pub fn format_migration_plan_markdown(report: &JavaAuditReport) -> String {
    let mut out = String::new();
    out.push_str("# Java → Sunrise Migration Plan\n\n");
    let name = report.plugin_name.as_deref().unwrap_or("<plugin>");
    out.push_str(&format!("- **Plugin:** {name}\n"));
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
        "- Supported: {}\n- Recipe: {}\n- Bridge gap: {}\n- Unsupported: {}\n",
        report.summary.supported,
        report.summary.recipe,
        report.summary.bridge_gap,
        report.summary.unsupported
    ));
    out
}

fn recommended_capabilities_for(occurrences: &[usize]) -> Vec<String> {
    let mut used = vec![false; CAPABILITY_ORDER.len()];
    for (index, rule) in RULES.iter().enumerate() {
        if occurrences[index] == 0 {
            continue;
        }
        for capability in rule.capabilities {
            if let Some(position) = CAPABILITY_ORDER.iter().position(|id| id == capability) {
                used[position] = true;
            }
        }
    }
    CAPABILITY_ORDER
        .iter()
        .zip(used)
        .filter(|(_, used)| *used)
        .map(|(id, _)| (*id).to_owned())
        .collect()
}

fn build_migration_plan(
    manifest: &PluginManifest,
    build_system: &Option<String>,
    submodules: &[String],
    findings: &[JavaApiFinding],
    summary: &JavaAuditSummary,
    recommended_capabilities: &[String],
) -> MigrationPlan {
    let blockers: Vec<String> = findings
        .iter()
        .filter(|finding| finding.status == "unsupported")
        .map(|finding| {
            format!(
                "{} -> {} ({} occurrence(s) at {}; manual rewrite required)",
                finding.java_api,
                finding.sunrise_equivalent,
                finding.total_occurrences,
                finding
                    .locations
                    .first()
                    .map(String::as_str)
                    .unwrap_or("unknown")
            )
        })
        .collect();

    let total_occurrences: usize = findings.iter().map(|f| f.total_occurrences).sum();
    let complexity = if !blockers.is_empty() {
        "high-risk"
    } else if findings.len() >= 14 || total_occurrences >= 100 || summary.bridge_gap >= 8 {
        "large"
    } else if findings.len() >= 5 || total_occurrences >= 25 || summary.bridge_gap >= 3 {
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
    if let Some(main_class) = &manifest.main_class {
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

    let storage_actions = vec![
        "Move YAML/FileConfiguration data into config.toml with typed deserialization and validation."
            .to_owned(),
        "Replace PersistentDataContainer/NBT persistence with NbtCompound under crash_safe_persistence."
            .to_owned(),
        "Replace JDBC/SQLite storage with Sunrise persistence or plugin data-directory storage."
            .to_owned(),
    ];

    let commands_actions = {
        let mut actions = vec![format!(
            "Port declared commands [{}] to CommandSpec declarations and CommandHost dispatch.",
            manifest.commands.join(", ")
        )];
        if !manifest.aliases.is_empty() {
            actions.push(format!(
                "Carry command aliases [{}] into CommandSpec registrations.",
                manifest.aliases.join(", ")
            ));
        }
        if !manifest.permissions.is_empty() {
            actions.push(format!(
                "Recreate permissions [{}] with Sunrise permission checks.",
                manifest.permissions.join(", ")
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

#[derive(Default)]
struct PluginManifest {
    name: Option<String>,
    main_class: Option<String>,
    api_version: Option<String>,
    folia_supported: bool,
    depend: Vec<String>,
    softdepend: Vec<String>,
    libraries: Vec<String>,
    commands: Vec<String>,
    permissions: Vec<String>,
    aliases: Vec<String>,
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

fn parse_manifest(content: &str) -> PluginManifest {
    let mut manifest = PluginManifest::default();
    let mut section: Option<&str> = None;
    let mut list_indent: Option<usize> = None;
    let mut child_indent: Option<usize> = None;
    let mut aliases_indent: Option<usize> = None;

    for raw in content.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if indent == 0 && matches!(trimmed, "---" | "...") {
            continue;
        }

        if indent == 0 {
            section = None;
            list_indent = None;
            child_indent = None;
            aliases_indent = None;
            let (key, value) = split_key_value(trimmed);
            let key = normalize_manifest_key(unquote(key));
            let cleaned_value = value.map(|v| strip_inline_comment(v).trim());
            match key.as_str() {
                "name" => manifest.name = parse_scalar(cleaned_value),
                "main" => manifest.main_class = parse_scalar(cleaned_value),
                "api-version" => manifest.api_version = parse_scalar(cleaned_value),
                "folia-supported" => manifest.folia_supported = parse_bool(cleaned_value),
                "depend" => {
                    section = Some("depend");
                    push_value_items(&mut manifest, "depend", cleaned_value);
                }
                "softdepend" => {
                    section = Some("softdepend");
                    push_value_items(&mut manifest, "softdepend", cleaned_value);
                }
                "libraries" => {
                    section = Some("libraries");
                    push_value_items(&mut manifest, "libraries", cleaned_value);
                }
                "aliases" => {
                    section = Some("aliases");
                    push_value_items(&mut manifest, "aliases", cleaned_value);
                }
                "commands" => {
                    section = Some("commands");
                    if let Some(items) = cleaned_value.and_then(parse_inline_list) {
                        for item in items {
                            push_unique(&mut manifest.commands, &item);
                        }
                    }
                }
                "permissions" => {
                    section = Some("permissions");
                    if let Some(items) = cleaned_value.and_then(parse_inline_list) {
                        for item in items {
                            push_unique(&mut manifest.permissions, &item);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        let Some(sec) = section else {
            continue;
        };

        if sec == "commands" {
            if let Some(expected) = aliases_indent {
                if indent > expected || (indent == expected && trimmed.starts_with('-')) {
                    if let Some(rest) = trimmed.strip_prefix('-') {
                        let item = unquote(strip_inline_comment(rest).trim()).to_owned();
                        if !item.is_empty() {
                            push_unique(&mut manifest.aliases, &item);
                        }
                    }
                    continue;
                }
                aliases_indent = None;
            }
            match child_indent {
                None => child_indent = Some(indent),
                Some(expected) if indent < expected => {
                    child_indent = Some(indent);
                }
                Some(expected) if indent > expected => {
                    let (key, value) = split_key_value(trimmed);
                    if normalize_manifest_key(unquote(key)) == "aliases" {
                        let value = value
                            .map(|v| strip_inline_comment(v).trim())
                            .filter(|v| !v.is_empty());
                        match value {
                            Some(value) => {
                                if let Some(items) = parse_inline_list(value) {
                                    for item in items {
                                        push_unique(&mut manifest.aliases, &item);
                                    }
                                } else if let Some(item) = parse_scalar(Some(value)) {
                                    push_unique(&mut manifest.aliases, &item);
                                }
                            }
                            None => aliases_indent = Some(indent),
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if let Some(rest) = trimmed.strip_prefix('-') {
                let item = unquote(strip_inline_comment(rest).trim()).to_owned();
                if !item.is_empty() {
                    push_unique(&mut manifest.commands, &item);
                }
            } else {
                let (key, _) = split_key_value(trimmed);
                let key = unquote(key).trim();
                if !key.is_empty() {
                    push_unique(&mut manifest.commands, key);
                }
            }
            continue;
        }

        if sec == "permissions" {
            match child_indent {
                None => child_indent = Some(indent),
                Some(expected) if indent < expected => child_indent = Some(indent),
                Some(expected) if indent > expected => continue,
                _ => {}
            }
            let (key, _) = split_key_value(trimmed);
            let key = unquote(key).trim();
            if !key.is_empty() && !trimmed.starts_with('-') {
                push_unique(&mut manifest.permissions, key);
            }
            continue;
        }

        match list_indent {
            None => list_indent = Some(indent),
            Some(expected) if indent != expected => continue,
            _ => {}
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let item = unquote(strip_inline_comment(rest).trim()).to_owned();
            if !item.is_empty() {
                push_unique_item(&mut manifest, sec, &item);
            }
        } else if list_indent == Some(indent) && !trimmed.contains(':') {
            let item = unquote(strip_inline_comment(trimmed).trim()).to_owned();
            if !item.is_empty() {
                push_unique_item(&mut manifest, sec, &item);
            }
        }
    }

    manifest
}

fn push_value_items(manifest: &mut PluginManifest, section: &str, value: Option<&str>) {
    let Some(value) = value else {
        return;
    };
    if let Some(items) = parse_inline_list(value) {
        for item in items {
            push_unique_item(manifest, section, &item);
        }
    } else if let Some(item) = parse_scalar(Some(value)) {
        push_unique_item(manifest, section, &item);
    }
}

fn push_unique_item(manifest: &mut PluginManifest, section: &str, item: &str) {
    match section {
        "depend" => push_unique(&mut manifest.depend, item),
        "softdepend" => push_unique(&mut manifest.softdepend, item),
        "libraries" => push_unique(&mut manifest.libraries, item),
        "aliases" => push_unique(&mut manifest.aliases, item),
        "commands" => push_unique(&mut manifest.commands, item),
        "permissions" => push_unique(&mut manifest.permissions, item),
        _ => {}
    }
}

fn push_unique(target: &mut Vec<String>, item: &str) {
    let item = item.trim();
    if !item.is_empty() && !target.iter().any(|existing| existing == item) {
        target.push(item.to_owned());
    }
}

fn normalize_manifest_key(key: &str) -> String {
    key.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_ascii_lowercase()
        .replace('_', "-")
}

fn parse_scalar(value: Option<&str>) -> Option<String> {
    let value = value?;
    let cleaned = unquote(strip_inline_comment(value).trim()).trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

fn parse_bool(value: Option<&str>) -> bool {
    parse_scalar(value).is_some_and(|text| {
        matches!(
            text.to_ascii_lowercase().as_str(),
            "true" | "yes" | "on" | "1"
        )
    })
}

fn split_key_value(line: &str) -> (&str, Option<&str>) {
    let mut in_quote = false;
    for (index, ch) in line.char_indices() {
        match ch {
            '"' | '\'' => in_quote = !in_quote,
            ':' if !in_quote => {
                return (line[..index].trim(), Some(line[index + 1..].trim()));
            }
            _ => {}
        }
    }
    (line.trim(), None)
}

fn strip_inline_comment(value: &str) -> &str {
    let mut in_quote = false;
    let mut previous = ' ';
    for (index, ch) in value.char_indices() {
        match ch {
            '"' | '\'' => in_quote = !in_quote,
            '#' if !in_quote && previous.is_whitespace() => return &value[..index],
            _ => {}
        }
        previous = ch;
    }
    value
}

fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[trimmed.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[trimmed.len() - 1] == b'\'')
        {
            return &trimmed[1..trimmed.len() - 1];
        }
    }
    trimmed
}

fn parse_inline_list(value: &str) -> Option<Vec<String>> {
    let cleaned = strip_inline_comment(value).trim();
    let inner = cleaned.strip_prefix('[')?.strip_suffix(']')?;
    let items = inner
        .split(',')
        .map(|item| unquote(item.trim()).to_owned())
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>();
    Some(items)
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

    fn write_fixture(root: &Path) {
        let resources = root.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(
            resources.join("plugin.yml"),
            "name: DemoPlugin\n\
             version: 1.0.0\n\
             main: com.example.Main\n\
             commands:\n\
             \x20 hello:\n\
             \x20   description: Greet a player\n\
             \x20   aliases: [hi]\n\
             \x20 balance:\n\
             permissions:\n\
             \x20 demo.use:\n\
             \x20   default: true\n\
             \x20 demo.admin:\n\
             \x20   default: op\n",
        )
        .expect("write plugin.yml");
        let src = root.join("src/main/java/com/example");
        fs::create_dir_all(&src).expect("create java dir");
        fs::write(
            src.join("Main.java"),
            r#"package com.example;

import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;
import org.bukkit.command.CommandExecutor;
import org.bukkit.scoreboard.Scoreboard;

public class Main implements Listener, CommandExecutor {
    public boolean onCommand() {
        Bukkit.getScheduler().runTaskTimer(plugin, task, 20L, 20L);
        BossBar bar = null;
        Inventory inv = null;
        world.spawnParticle(...);
        player.playSound(...);
        PersistentDataContainer pdc = null;
        world.getUID();
        Economy economy = null;
        // @EventHandler in a comment should not count
        /* Energy should not match Economy */
        return true;
    }
}
"#,
        )
        .expect("write Main.java");
        let ignored = root.join("target/generated");
        fs::create_dir_all(&ignored).expect("create target dir");
        fs::write(
            ignored.join("Ignored.java"),
            "@EventHandler class Ignored {}",
        )
        .expect("write ignored java");
    }

    #[test]
    fn audits_synthetic_paper_plugin() {
        let temp = TempDir::new("paper");
        write_fixture(&temp.path);

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");

        assert_eq!(report.plugin_name.as_deref(), Some("DemoPlugin"));
        assert_eq!(report.main_class.as_deref(), Some("com.example.Main"));
        assert_eq!(report.java_files_scanned, 1);
        assert_eq!(report.commands, vec!["hello", "balance"]);
        assert_eq!(report.permissions, vec!["demo.use", "demo.admin"]);
        assert_eq!(report.aliases, vec!["hi"]);
        assert_eq!(report.build_system, None);
        assert!(report.submodules.is_empty());

        let event = report
            .findings
            .iter()
            .find(|finding| finding.sunrise_equivalent == "EventBus::subscribe")
            .expect("event finding");
        assert_eq!(event.status, "supported");
        assert_eq!(event.occurrences, 2);
        assert_eq!(event.total_occurrences, 2);
        assert_eq!(
            event.locations,
            vec![
                "src/main/java/com/example/Main.java:4",
                "src/main/java/com/example/Main.java:8",
            ]
        );

        let scheduler = report
            .findings
            .iter()
            .find(|finding| {
                finding.sunrise_equivalent == "GlobalRegionScheduler::run_at_fixed_rate"
            })
            .expect("scheduler finding");
        assert_eq!(scheduler.status, "recipe");
        assert!(scheduler.note.contains("multitick_scheduler"));

        let display = report
            .findings
            .iter()
            .find(|finding| finding.sunrise_equivalent == "DisplayHost")
            .expect("display finding");
        assert_eq!(display.status, "bridge-gap");

        let effects = report
            .findings
            .iter()
            .find(|finding| finding.sunrise_equivalent == "EffectHost")
            .expect("effect finding");
        assert_eq!(effects.status, "bridge-gap");
        assert_eq!(effects.occurrences, 2);

        let world = report
            .findings
            .iter()
            .find(|finding| finding.sunrise_equivalent == "WorldUuid")
            .expect("world finding");
        assert!(world.note.contains("world_uuid_guard"));

        let economy = report
            .findings
            .iter()
            .find(|finding| finding.java_api == "Economy / Vault")
            .expect("economy finding");
        assert_eq!(economy.status, "supported");
        assert_eq!(economy.occurrences, 1);

        assert_eq!(report.summary.supported, 3);
        assert_eq!(report.summary.bridge_gap, 3);
        assert_eq!(report.summary.recipe, 3);
        assert_eq!(report.summary.unsupported, 0);

        let json = serde_json::to_value(&report).expect("serialize report");
        assert_eq!(json["summary"]["bridge_gap"], 3);
        assert!(json["findings"][0]["locations"].is_array());
        assert!(json["migration_plan"]["phases"].as_array().is_some());
    }

    #[test]
    fn omits_unmatched_rules_and_missing_manifest() {
        let temp = TempDir::new("empty");
        let src = temp.path.join("src");
        fs::create_dir_all(&src).expect("create src");
        fs::write(src.join("Plain.java"), "class Plain {}").expect("write java");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.plugin_name, None);
        assert_eq!(report.java_files_scanned, 1);
        assert!(report.commands.is_empty());
        assert!(report.permissions.is_empty());
        assert!(report.findings.is_empty());
        assert_eq!(report.summary.supported, 0);
        assert_eq!(report.migration_plan.complexity, "small");
        assert_eq!(report.migration_plan.phases.len(), 5);
    }

    #[test]
    fn parses_paper_manifest_and_maven_modules() {
        let temp = TempDir::new("paper-manifest");
        let resources = temp.path.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(
            resources.join("paper-plugin.yml"),
            "name: 'FullPlugin'\n\
             version: 2.0.0\n\
             main: com.example.FullMain\n\
             api-version: '1.21'\n\
             folia-supported: true\n\
             depend: [Server]\n\
             softdepend:\n\
             \x20 - Vault\n\
             \x20 - PlaceholderAPI\n\
             libraries:\n\
             \x20 - com.zaxxer:HikariCP:5.1.0\n\
             \x20 - \"org.xerial:sqlite-jdbc:3.46.0\"\n\
             commands:\n\
             \x20 shop:\n\
             \x20   aliases:\n\
             \x20     - store\n\
             \x20     - market\n\
             \x20 auction:\n\
             \x20   aliases: [ah, bid]\n\
             permissions:\n\
             \x20 shop.use:\n\
             \x20   default: true\n\
             \x20 shop.admin:\n\
             \x20   default: op\n",
        )
        .expect("write paper-plugin.yml");
        fs::write(
            temp.path.join("pom.xml"),
            "<project>\n\
             <!-- <modules><module>ignored</module></modules> -->\n\
             <modules>\n\
               <module>core</module>\n\
               <module>plugin</module>\n\
             </modules>\n\
             </project>\n",
        )
        .expect("write pom.xml");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.plugin_name.as_deref(), Some("FullPlugin"));
        assert_eq!(report.main_class.as_deref(), Some("com.example.FullMain"));
        assert_eq!(report.api_version.as_deref(), Some("1.21"));
        assert!(report.folia_supported);
        assert_eq!(report.depend, vec!["Server"]);
        assert_eq!(report.softdepend, vec!["Vault", "PlaceholderAPI"]);
        assert_eq!(
            report.libraries,
            vec!["com.zaxxer:HikariCP:5.1.0", "org.xerial:sqlite-jdbc:3.46.0"]
        );
        assert_eq!(report.commands, vec!["shop", "auction"]);
        assert_eq!(report.permissions, vec!["shop.use", "shop.admin"]);
        assert_eq!(report.aliases, vec!["store", "market", "ah", "bid"]);
        assert_eq!(report.build_system.as_deref(), Some("maven"));
        assert_eq!(report.submodules, vec!["core", "plugin"]);
    }

    #[test]
    fn detects_gradle_multi_module_project() {
        let temp = TempDir::new("gradle");
        fs::write(temp.path.join("build.gradle.kts"), "plugins { java }\n")
            .expect("write build.gradle.kts");
        fs::write(
            temp.path.join("settings.gradle.kts"),
            "rootProject.name = \"demo\"\n\
             include(\":core\", \":platform:paper\")\n\
             // include(\":ignored\")\n",
        )
        .expect("write settings.gradle.kts");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.build_system.as_deref(), Some("gradle"));
        assert_eq!(report.submodules, vec!["core", "platform:paper"]);
    }

    #[test]
    fn strips_string_literals_and_caps_location_samples() {
        let temp = TempDir::new("locations");
        let src = temp.path.join("src/main/java/com/example");
        fs::create_dir_all(&src).expect("create java dir");
        let mut source = String::from("package com.example;\n");
        for _ in 0..25 {
            source.push_str("class X { void f() { Bukkit.getScheduler(); } }\n");
        }
        source.push_str(
            "class S { String s = \"@EventHandler ProtocolLib net.minecraft.server\"; }\n",
        );
        source.push_str("// ProtocolLib net.minecraft.server @EventHandler\n");
        fs::write(src.join("Many.java"), source).expect("write java");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        let scheduler = report
            .findings
            .iter()
            .find(|finding| {
                finding.sunrise_equivalent == "GlobalRegionScheduler::run_at_fixed_rate"
            })
            .expect("scheduler finding");
        assert_eq!(scheduler.total_occurrences, 25);
        assert_eq!(scheduler.occurrences, 25);
        assert_eq!(scheduler.locations.len(), MAX_LOCATIONS);
        assert_eq!(
            scheduler.locations[0],
            "src/main/java/com/example/Many.java:2"
        );
        assert_eq!(
            scheduler.locations[19],
            "src/main/java/com/example/Many.java:21"
        );

        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.status == "unsupported"),
            "string and comment content must not trigger unsupported APIs"
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.sunrise_equivalent == "EventBus::subscribe"),
            "string and comment content must not trigger event rules"
        );
    }

    #[test]
    fn blocks_ecosystem_patterns_and_builds_migration_plan() {
        let temp = TempDir::new("plan");
        let resources = temp.path.join("src/main/resources");
        fs::create_dir_all(&resources).expect("create resources");
        fs::write(
            resources.join("plugin.yml"),
            "name: RiskyPlugin\n\
             main: com.example.Risky\n\
             api-version: 1.21\n\
             folia-supported: false\n\
             commands:\n\
             \x20 risky:\n\
             permissions:\n\
             \x20 risky.use:\n",
        )
        .expect("write plugin.yml");
        let src = temp.path.join("src/main/java/com/example");
        fs::create_dir_all(&src).expect("create java dir");
        fs::write(
            src.join("Risky.java"),
            r#"package com.example;

import net.minecraft.server.MinecraftServer;
import com.comphenix.protocol.PacketEvent;
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;

public class Risky {
    String a = "PlayerJoinEvent"; // not an event use
    void tick() {
        Bukkit.getScheduler().runTaskTimer(null, null, 20L, 20L);
        getConfig().getString("key");
        player.sendPluginMessage(null, "BungeeCord", null);
        world.spawnParticle(null, null, null, 0, 0.0, 0.0, 0.0);
    }
}
"#,
        )
        .expect("write Risky.java");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        assert_eq!(report.migration_plan.complexity, "high-risk");
        assert!(!report.migration_plan.blockers.is_empty());
        assert!(
            report
                .migration_plan
                .blockers
                .iter()
                .any(|blocker| blocker.contains("NMS") || blocker.contains("net.minecraft"))
        );
        assert!(
            report
                .migration_plan
                .blockers
                .iter()
                .any(|blocker| blocker.contains("ProtocolLib"))
        );

        let capabilities = &report.migration_plan.recommended_capabilities;
        for expected in [
            "network",
            "multitick_scheduler",
            "crash_safe_persistence",
            "effect",
        ] {
            assert!(
                capabilities.iter().any(|id| id == expected),
                "missing expected capability {expected} in {capabilities:?}"
            );
        }
        for id in capabilities {
            assert!(
                CAPABILITY_ORDER.contains(&id.as_str()),
                "unexpected capability id {id}"
            );
        }

        let phases = &report.migration_plan.phases;
        assert_eq!(phases.len(), 5);
        let titles: Vec<&str> = phases.iter().map(|phase| phase.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Manifest & Scaffold",
                "Config / Storage",
                "Commands & Permissions",
                "Events & Schedulers",
                "Simulation & Launcher Verify",
            ]
        );
        assert!(
            phases
                .iter()
                .enumerate()
                .all(|(index, phase)| phase.order == index + 1)
        );

        let markdown = format_migration_plan_markdown(&report);
        assert!(markdown.starts_with("# Java → Sunrise Migration Plan"));
        assert!(markdown.contains("**Complexity:** high-risk"));
        assert!(markdown.contains("## Blockers"));
        assert!(markdown.contains("## Recommended capabilities"));
        assert!(markdown.contains("sunrise-plugin scaffold RiskyPlugin --capabilities"));
        assert!(markdown.contains("### 1. Manifest & Scaffold"));
        assert!(markdown.contains("### 5. Simulation & Launcher Verify"));
        assert!(markdown.contains("## Audit summary"));
    }

    #[test]
    fn handles_text_blocks_and_block_comments_without_line_drift() {
        let temp = TempDir::new("textblock");
        let src = temp.path.join("src");
        fs::create_dir_all(&src).expect("create src");
        fs::write(
            src.join("Text.java"),
            "class Text {\n\
             /* ProtocolLib\n\
                net.minecraft.server\n\
             */\n\
             String t = \"\"\"\n\
             ProtocolLib net.minecraft.server\n\
             \"\"\";\n\
             void f() { Bukkit.getScheduler(); }\n\
             }\n",
        )
        .expect("write java");

        let report = audit_java_plugin(&temp.path).expect("audit succeeds");
        let scheduler = report
            .findings
            .iter()
            .find(|finding| {
                finding.sunrise_equivalent == "GlobalRegionScheduler::run_at_fixed_rate"
            })
            .expect("scheduler finding");
        assert_eq!(scheduler.locations, vec!["src/Text.java:8"]);
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.status == "unsupported")
        );
    }
}
