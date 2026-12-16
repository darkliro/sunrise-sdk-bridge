#![forbid(unsafe_code)]

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct JavaAuditReport {
    pub plugin_name: Option<String>,
    pub java_files_scanned: usize,
    pub commands: Vec<String>,
    pub permissions: Vec<String>,
    pub findings: Vec<JavaApiFinding>,
    pub summary: JavaAuditSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct JavaApiFinding {
    pub java_api: String,
    pub sunrise_equivalent: String,
    pub status: String,
    pub occurrences: usize,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JavaAuditSummary {
    pub supported: usize,
    pub bridge_gap: usize,
    pub recipe: usize,
    pub unsupported: usize,
}

struct Rule {
    java_api: &'static str,
    sunrise_equivalent: &'static str,
    status: &'static str,
    note: &'static str,
    patterns: &'static [&'static str],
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
    },
    Rule {
        java_api: "CommandExecutor / TabCompleter",
        sunrise_equivalent: "CommandHost / CommandSpec",
        status: "supported",
        note: "Declare commands with CommandSpec and handle dispatch through CommandHost.",
        patterns: &["CommandExecutor", "TabCompleter"],
    },
    Rule {
        java_api: "Bukkit.getScheduler / BukkitRunnable / GlobalRegionScheduler",
        sunrise_equivalent: "GlobalRegionScheduler::run_at_fixed_rate",
        status: "recipe",
        note: "multitick_scheduler: replace Bukkit wall-clock timers with GlobalRegionScheduler::run_at_fixed_rate.",
        patterns: &[
            "Bukkit.getScheduler",
            "BukkitRunnable",
            "GlobalRegionScheduler",
            "getScheduler()",
        ],
    },
    Rule {
        java_api: "Scoreboard / BossBar",
        sunrise_equivalent: "DisplayHost",
        status: "bridge-gap",
        note: "DisplayHost bridge coverage for scoreboards and boss bars is not complete yet.",
        patterns: &["Scoreboard", "BossBar"],
    },
    Rule {
        java_api: "Inventory / InventoryClickEvent",
        sunrise_equivalent: "InventoryTxHost",
        status: "bridge-gap",
        note: "Inventory transaction bridge coverage in InventoryTxHost is still incomplete.",
        patterns: &["Inventory", "InventoryClickEvent"],
    },
    Rule {
        java_api: "spawnParticle / playSound",
        sunrise_equivalent: "EffectHost",
        status: "bridge-gap",
        note: "EffectHost particle and sound bridging still has gaps.",
        patterns: &["spawnParticle", "playSound"],
    },
    Rule {
        java_api: "PersistentDataContainer / NBT",
        sunrise_equivalent: "NbtCompound / crash_safe_persistence",
        status: "recipe",
        note: "crash_safe_persistence: use NbtCompound with crash-safe persistence instead of raw NBT containers.",
        patterns: &["PersistentDataContainer", "NBT"],
    },
    Rule {
        java_api: "World#getUID / Bukkit.getWorld",
        sunrise_equivalent: "WorldUuid",
        status: "recipe",
        note: "world_uuid_guard: resolve worlds with WorldUuid and guard Bukkit.getWorld lookups.",
        patterns: &["getUID()", "Bukkit.getWorld"],
    },
    Rule {
        java_api: "Economy / Vault",
        sunrise_equivalent: "ServiceRegistry (sunrise-vault)",
        status: "supported",
        note: "Use ServiceRegistry to obtain the sunrise-vault economy service.",
        patterns: &["Economy", "Vault"],
    },
    Rule {
        java_api: "ProtocolLib / PacketEvent / NMS (net.minecraft.server)",
        sunrise_equivalent: "NetworkHost / unsupported NMS",
        status: "unsupported",
        note: "Use NetworkHost for packet hooks; direct NMS and ProtocolLib access is unsupported.",
        patterns: &[
            "ProtocolLib",
            "PacketEvent",
            "net.minecraft.server",
            "NMS",
            "craftbukkit",
        ],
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

    let mut java_files: Vec<PathBuf> = Vec::new();
    collect_java_files(dir, &mut java_files)?;
    java_files.sort();

    let mut occurrences = vec![0usize; RULES.len()];
    for path in &java_files {
        let source = fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let cleaned = strip_java_comments(&source);
        for (index, rule) in RULES.iter().enumerate() {
            for line in cleaned.lines() {
                if rule.patterns.iter().any(|pattern| line.contains(pattern)) {
                    occurrences[index] += 1;
                }
            }
        }
    }

    let findings: Vec<JavaApiFinding> = RULES
        .iter()
        .zip(occurrences)
        .filter(|(_, count)| *count > 0)
        .map(|(rule, count)| JavaApiFinding {
            java_api: rule.java_api.to_owned(),
            sunrise_equivalent: rule.sunrise_equivalent.to_owned(),
            status: rule.status.to_owned(),
            occurrences: count,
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

    Ok(JavaAuditReport {
        plugin_name: manifest.name,
        java_files_scanned: java_files.len(),
        commands: manifest.commands,
        permissions: manifest.permissions,
        findings,
        summary,
    })
}

#[derive(Default)]
struct PluginManifest {
    name: Option<String>,
    commands: Vec<String>,
    permissions: Vec<String>,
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
    let mut item_indent: Option<usize> = None;

    for raw in content.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();

        if indent == 0 {
            item_indent = None;
            let (key, value) = split_key_value(trimmed);
            let next_section = match key {
                "commands" => Some("commands"),
                "permissions" => Some("permissions"),
                _ => None,
            };
            if key == "name" {
                if let Some(value) = value {
                    let parsed = unquote(strip_inline_comment(value).trim());
                    if !parsed.is_empty() {
                        manifest.name = Some(parsed.to_owned());
                    }
                }
            }
            section = next_section;
            if let Some(sec) = section {
                if let Some(value) = value {
                    if let Some(items) = parse_inline_list(value) {
                        push_items(&mut manifest, sec, items);
                    }
                }
            }
            continue;
        }

        let Some(sec) = section else {
            continue;
        };
        if item_indent.is_some_and(|expected| expected != indent) {
            continue;
        }
        item_indent = Some(indent);

        if let Some(rest) = trimmed.strip_prefix('-') {
            let item = unquote(strip_inline_comment(rest).trim());
            if !item.is_empty() {
                push_item(&mut manifest, sec, item);
            }
            continue;
        }
        let (key, _) = split_key_value(trimmed);
        let key = unquote(key);
        if !key.is_empty() {
            push_item(&mut manifest, sec, key);
        }
    }

    manifest
}

fn push_items(manifest: &mut PluginManifest, section: &str, items: Vec<String>) {
    for item in items {
        push_item(manifest, section, &item);
    }
}

fn push_item(manifest: &mut PluginManifest, section: &str, item: &str) {
    match section {
        "commands" => manifest.commands.push(item.to_owned()),
        "permissions" => manifest.permissions.push(item.to_owned()),
        _ => {}
    }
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

fn strip_java_comments(source: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        LineComment,
        BlockComment,
        StringLit,
        CharLit,
    }

    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut state = State::Normal;

    while let Some(ch) = chars.next() {
        match state {
            State::Normal => {
                if ch == '/' && chars.peek() == Some(&'/') {
                    chars.next();
                    state = State::LineComment;
                } else if ch == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    state = State::BlockComment;
                } else {
                    if ch == '"' {
                        state = State::StringLit;
                    } else if ch == '\'' {
                        state = State::CharLit;
                    }
                    out.push(ch);
                }
            }
            State::LineComment => {
                if ch == '\n' {
                    out.push('\n');
                    state = State::Normal;
                }
            }
            State::BlockComment => {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    state = State::Normal;
                } else if ch == '\n' {
                    out.push('\n');
                }
            }
            State::StringLit => {
                out.push(ch);
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                } else if ch == '"' {
                    state = State::Normal;
                }
            }
            State::CharLit => {
                out.push(ch);
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                } else if ch == '\'' {
                    state = State::Normal;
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
        assert_eq!(report.java_files_scanned, 1);
        assert_eq!(report.commands, vec!["hello", "balance"]);
        assert_eq!(report.permissions, vec!["demo.use", "demo.admin"]);

        let event = report
            .findings
            .iter()
            .find(|finding| finding.sunrise_equivalent == "EventBus::subscribe")
            .expect("event finding");
        assert_eq!(event.status, "supported");
        assert_eq!(event.occurrences, 2);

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
    }
}
