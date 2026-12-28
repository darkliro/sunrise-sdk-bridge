use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct CatalogEntry {
    pub sunrise_plugin: &'static str,
    pub suite: &'static str,
    pub paper_equivalents: &'static [&'static str],
    pub coverage: &'static str,
    pub note: &'static str,
    pub importer: Option<&'static str>,
}

pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        sunrise_plugin: "sunrise-perms",
        suite: "SMP Core",
        paper_equivalents: &[
            "LuckPerms",
            "PermissionsEx",
            "UltraPermissions",
            "GroupManager",
        ],
        coverage: "certified",
        note: "Certified importer covers LuckPerms YAML/JSON/SQLite/MySQL/MariaDB; other permission plugins need port-slice.",
        importer: Some("luckperms"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-essentials",
        suite: "SMP Core",
        paper_equivalents: &["Essentials", "EssentialsX", "CMI"],
        coverage: "certified",
        note: "Certified importer covers EssentialsX userdata/homes/warps/kits/balances plus Vault economy check; CMI needs port-slice.",
        importer: Some("essentialsx"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-worldguard",
        suite: "SMP Core",
        paper_equivalents: &["WorldGuard", "WorldGuardExtraFlags"],
        coverage: "certified",
        note: "Certified importer covers WorldGuard 7.x regions.yml; custom flags fail loud without a flag map.",
        importer: Some("worldguard"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-claims",
        suite: "SMP Core",
        paper_equivalents: &["GriefPrevention", "Lands", "Towny"],
        coverage: "certified",
        note: "Certified importer covers GriefPrevention flat-file/SQLite claims; Lands and Towny need port-slice.",
        importer: Some("griefprevention"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-moderation",
        suite: "SMP Core",
        paper_equivalents: &["LiteBans", "AdvancedBan", "BanManager"],
        coverage: "certified",
        note: "Certified importer covers LiteBans MySQL/MariaDB or certified SQLite; AdvancedBan and BanManager need port-slice.",
        importer: Some("litebans"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-vault",
        suite: "SMP Core",
        paper_equivalents: &["Vault"],
        coverage: "config",
        note: "Native service bridge; no file importer, verify the economy provider through the EssentialsX check.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-papi",
        suite: "SMP Core",
        paper_equivalents: &["PlaceholderAPI"],
        coverage: "config/port",
        note: "Native placeholder registry; Java expansion jars must be ported with port-slice.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-worldedit",
        suite: "SMP Core",
        paper_equivalents: &["WorldEdit", "FastAsyncWorldEdit"],
        coverage: "config",
        note: "Native editing; schematic and config conversion is not auto-imported.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-multiverse",
        suite: "SMP Core",
        paper_equivalents: &["Multiverse-Core", "Multiverse"],
        coverage: "config",
        note: "Worlds are copied directly; portal and anchor data require manual re-authoring.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-chunkloaders",
        suite: "SMP Core",
        paper_equivalents: &["ChunkLoaders", "ChickenChunks", "ChunkLoader"],
        coverage: "config",
        note: "Native chunk tickets; recreate source loader entries manually.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-chunky",
        suite: "SMP Core",
        paper_equivalents: &["Chunky"],
        coverage: "config",
        note: "Pre-generation task configuration is re-created; there is no history to import.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-tab",
        suite: "SMP Core",
        paper_equivalents: &["TAB"],
        coverage: "config",
        note: "Tablist and scoreboard layout must be re-authored; group and placeholder data come from perms/papi.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-menus",
        suite: "SMP Core",
        paper_equivalents: &["DeluxeMenus", "ChestCommands"],
        coverage: "config/port",
        note: "Menus YAML is plugin-specific; custom menu behavior needs port-slice.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-spark",
        suite: "Ops",
        paper_equivalents: &["spark"],
        coverage: "config",
        note: "Native profiler; no persistent dataset to import.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-backups",
        suite: "Ops",
        paper_equivalents: &["SimpleBackups", "Backup", "ServerBackup"],
        coverage: "config",
        note: "Native tar.gz backups; existing backup archives are copied untouched, not converted.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-banitem",
        suite: "Ops",
        paper_equivalents: &["BanItem"],
        coverage: "config/port",
        note: "Rules must be re-authored; no certified data importer.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-clearlag",
        suite: "Ops",
        paper_equivalents: &["ClearLag"],
        coverage: "config/port",
        note: "Schedule must be re-authored; no certified data importer.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-coreprotect",
        suite: "Ops",
        paper_equivalents: &["CoreProtect"],
        coverage: "certified",
        note: "Certified importer covers CoreProtect SQLite/MySQL; unknown schemas fail loud.",
        importer: Some("coreprotect"),
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-chat",
        suite: "New P0",
        paper_equivalents: &["EssentialsXChat", "EssentialsChat"],
        coverage: "config/port",
        note: "Chat format must be re-authored; no certified data importer.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-watchtower",
        suite: "New P0",
        paper_equivalents: &["WatchTower"],
        coverage: "port",
        note: "No certified equivalent; scanner maps only by behavior audit.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-market",
        suite: "New P0",
        paper_equivalents: &["AuctionHouse", "ShopGUIPlus", "ChestShop"],
        coverage: "config/port",
        note: "Economy balances are handled by the Vault check; shop and auction data are not certified.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-combatlog",
        suite: "New P0",
        paper_equivalents: &["CombatLog", "CombatLogX"],
        coverage: "config/port",
        note: "Combat-log rules must be re-authored; no certified data importer.",
        importer: None,
    },
    CatalogEntry {
        sunrise_plugin: "sunrise-miningworlds",
        suite: "New P0",
        paper_equivalents: &["MineResetLite", "Multiverse"],
        coverage: "config/port",
        note: "World folders are copied; mine definitions must be re-authored.",
        importer: None,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogMatch {
    pub index: usize,
    pub certified_importer: Option<&'static str>,
    pub expected_major: Option<&'static [u32]>,
    pub classification: &'static str,
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn plugin_slug_from_smod(file_name: &str) -> Option<usize> {
    let lower = file_name.to_ascii_lowercase();
    CATALOG
        .iter()
        .position(|entry| lower.starts_with(entry.sunrise_plugin))
}

pub fn match_plugin(name: &str) -> Option<CatalogMatch> {
    let normalized = normalize(name);
    let (index, certified, expected_major) = match normalized.as_str() {
        "luckperms" => (0, Some("luckperms"), Some(&[5u32][..])),
        "permissionsex" | "pex" | "ultrapermissions" | "groupmanager" => (0, None, None),
        "essentials" | "essentialsx" => (1, Some("essentialsx"), Some(&[2u32][..])),
        "cmi" => (1, None, None),
        "worldguard" => (2, Some("worldguard"), Some(&[7u32][..])),
        "worldguardextraflags" => (2, None, None),
        "griefprevention" => (3, Some("griefprevention"), Some(&[16u32][..])),
        "lands" | "towny" => (3, None, None),
        "litebans" => (4, Some("litebans"), Some(&[2u32][..])),
        "advancedban" | "banmanager" => (4, None, None),
        "vault" => (5, None, None),
        "placeholderapi" => (6, None, None),
        "worldedit" | "fastasyncworldedit" => (7, None, None),
        "multiversecore" => (8, None, None),
        "chunkloaders" | "chickenchunks" | "chunkloader" => (9, None, None),
        "chunky" => (10, None, None),
        "tab" => (11, None, None),
        "deluxemenus" | "chestcommands" => (12, None, None),
        "spark" => (13, None, None),
        "simplebackups" | "backup" | "serverbackup" | "essentialsbackup" => (14, None, None),
        "banitem" => (15, None, None),
        "clearlag" => (16, None, None),
        "coreprotect" => (17, Some("coreprotect"), Some(&[21u32, 22, 23][..])),
        "essentialsxchat" | "essentialschat" => (18, None, None),
        "watchtower" => (19, None, None),
        "auctionhouse" | "shopguiplus" | "chestshop" => (20, None, None),
        "combatlog" | "combatlogx" => (21, None, None),
        "mineresetlite" => (22, None, None),
        _ => return None,
    };
    let classification = if certified.is_some() {
        "mapped-certified"
    } else {
        "mapped-config-only"
    };
    Some(CatalogMatch {
        index,
        certified_importer: certified,
        expected_major,
        classification,
    })
}

pub fn major_version(version: &str) -> Option<u32> {
    let trimmed = version.trim_start_matches(|ch: char| !ch.is_ascii_digit());
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

pub fn data_dir_aliases(index: usize) -> &'static [&'static str] {
    match index {
        0 => &["LuckPerms"],
        1 => &["Essentials"],
        2 => &["WorldGuard"],
        3 => &["GriefPreventionData", "GriefPrevention"],
        4 => &["LiteBans"],
        5 => &["Vault"],
        6 => &["PlaceholderAPI"],
        7 => &["WorldEdit", "FastAsyncWorldEdit"],
        8 => &["Multiverse-Core", "Multiverse"],
        9 => &["ChunkLoaders", "ChickenChunks"],
        10 => &["Chunky"],
        11 => &["TAB"],
        12 => &["DeluxeMenus", "ChestCommands"],
        13 => &["spark"],
        14 => &["SimpleBackups", "Backups"],
        15 => &["BanItem"],
        16 => &["ClearLag"],
        17 => &["CoreProtect"],
        18 => &["Essentials", "EssentialsXChat"],
        19 => &["WatchTower"],
        20 => &["AuctionHouse", "ShopGUIPlus", "ChestShop"],
        21 => &["CombatLog", "CombatLogX"],
        22 => &["MineResetLite"],
        _ => &[],
    }
}
