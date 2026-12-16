#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");

const PLUGIN_YML: &str = "name: DemoPlugin\n\
version: 1.0.0\n\
main: com.example.Main\n\
commands:\n\
\x20 hello:\n\
\x20   description: Greet a player\n\
\x20   permission: demo.hello\n\
permissions:\n\
\x20 demo.hello:\n\
\x20   default: true\n";

const CONFIG_YML: &str = "limits:\n\
\x20 max-homes: 3\n\
messages:\n\
\x20 greeting: Hello there\n";

const MAIN_JAVA: &str = r#"package com.example;

import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;
import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;
import org.bukkit.event.player.PlayerJoinEvent;

public class Main implements Listener, CommandExecutor {
    @Override
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        if (command.getName().equalsIgnoreCase("hello")) {
            sender.sendMessage(getConfig().getString("messages.greeting"));
            return true;
        }
        return false;
    }

    @EventHandler
    public void onJoin(PlayerJoinEvent event) {
        int maxHomes = getConfig().getInt("limits.max-homes");
        event.getPlayer().sendMessage("Homes: " + maxHomes);
    }
}
"#;

const PURGE_TASK_JAVA: &str = r#"package com.example;

import org.bukkit.scheduler.BukkitRunnable;

public class PurgeTask extends BukkitRunnable {
    @Override
    public void run() {
        String ddl = "CREATE TABLE IF NOT EXISTS audit_log (id INTEGER PRIMARY KEY, message TEXT NOT NULL)";
        String cleanup = "DELETE FROM audit_log WHERE id < 0";
        System.out.println(ddl + cleanup);
    }
}
"#;

const ON_COMMAND_SOURCE: &str = r#"    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        if (command.getName().equalsIgnoreCase("hello")) {
            sender.sendMessage(getConfig().getString("messages.greeting"));
            return true;
        }
        return false;
    }"#;

const ON_JOIN_SOURCE: &str = r#"    public void onJoin(PlayerJoinEvent event) {
        int maxHomes = getConfig().getInt("limits.max-homes");
        event.getPlayer().sendMessage("Homes: " + maxHomes);
    }"#;

const PURGE_RUN_SOURCE: &str = r#"    public void run() {
        String ddl = "CREATE TABLE IF NOT EXISTS audit_log (id INTEGER PRIMARY KEY, message TEXT NOT NULL)";
        String cleanup = "DELETE FROM audit_log WHERE id < 0";
        System.out.println(ddl + cleanup);
    }"#;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-port-slice-e2e-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)
            .unwrap_or_else(|err| panic!("failed to create {}: {err}", path.display()));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_fixture(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|err| panic!("failed to create {}: {err}", parent.display()));
    }
    fs::write(&path, content)
        .unwrap_or_else(|err| panic!("failed to write {}: {err}", path.display()));
}

fn java_fixture(temp: &TempDir) -> PathBuf {
    let root = temp.path().join("java-plugin");
    write_fixture(&root, "src/main/resources/plugin.yml", PLUGIN_YML);
    write_fixture(&root, "src/main/resources/config.yml", CONFIG_YML);
    write_fixture(&root, "src/main/java/com/example/Main.java", MAIN_JAVA);
    write_fixture(
        &root,
        "src/main/java/com/example/PurgeTask.java",
        PURGE_TASK_JAVA,
    );
    root
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(CLI)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn {CLI} {args:?}: {err}"))
}

fn assert_success(output: &Output, label: &str) {
    assert!(
        output.status.success(),
        "{label} failed with status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON stdout {stdout:?}: {err}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn find_slice<'a>(report: &'a Value, kind: &str, name: &str) -> &'a Value {
    report["slices"]
        .as_array()
        .unwrap_or_else(|| panic!("slices must be an array: {report}"))
        .iter()
        .find(|slice| slice["kind"] == kind && slice["name"] == name)
        .unwrap_or_else(|| panic!("missing {kind} slice named {name}: {report}"))
}

#[test]
fn port_slice_json_markdown_and_out_dir_cover_realistic_java_plugin() {
    let temp = TempDir::new("json");
    let java_dir = java_fixture(&temp);
    let java_dir_str = java_dir.to_string_lossy().into_owned();

    let json_output = run_cli(&["port-slice", &java_dir_str]);
    assert_success(&json_output, "port-slice JSON");
    let report = stdout_json(&json_output);

    assert_eq!(report["schema_version"], Value::from(1));
    assert_eq!(report["plugin_name"], Value::from("DemoPlugin"));
    assert_eq!(report["main_class"], Value::from("com.example.Main"));
    let slices = report["slices"]
        .as_array()
        .unwrap_or_else(|| panic!("slices must be an array: {report}"));
    assert_eq!(report["total_slices"], Value::from(slices.len() as u64));
    assert_eq!(slices.len(), 3);

    let command = find_slice(&report, "command", "hello");
    assert_eq!(command["source"], Value::from(ON_COMMAND_SOURCE));
    assert_eq!(command["target_file"], Value::from("src/commands.rs"));
    assert_eq!(command["permissions"], Value::from(vec!["demo.hello"]));
    assert_eq!(
        command["config_keys"],
        Value::from(vec!["messages.greeting"])
    );

    let event = find_slice(&report, "event_handler", "onJoin");
    assert_eq!(event["source"], Value::from(ON_JOIN_SOURCE));
    assert_eq!(event["target_file"], Value::from("src/events.rs"));
    assert_eq!(event["config_keys"], Value::from(vec!["limits.max-homes"]));

    let task = find_slice(&report, "scheduled_task", "PurgeTask");
    assert_eq!(task["source"], Value::from(PURGE_RUN_SOURCE));
    assert_eq!(task["target_file"], Value::from("src/storage.rs"));
    assert_eq!(task["sql_tables"], Value::from(vec!["audit_log"]));

    let mut order_by_id = std::collections::BTreeMap::new();
    for slice in slices {
        let id = slice["id"]
            .as_str()
            .unwrap_or_else(|| panic!("slice id must be a string: {slice}"));
        let order = slice["order"]
            .as_u64()
            .unwrap_or_else(|| panic!("slice order must be a number: {slice}"));
        order_by_id.insert(id.to_owned(), order);
    }
    for slice in slices {
        let depends_on = slice["depends_on"]
            .as_array()
            .unwrap_or_else(|| panic!("depends_on must be an array: {slice}"));
        let order = slice["order"].as_u64().unwrap_or_default();
        for dep in depends_on {
            let dep_id = dep
                .as_str()
                .unwrap_or_else(|| panic!("depends_on entry must be a string: {slice}"));
            let dep_order = order_by_id.get(dep_id).unwrap_or_else(|| {
                panic!("depends_on references unknown slice id {dep_id}: {report}")
            });
            assert!(
                *dep_order < order,
                "slice {slice} depends on later slice {dep_id}"
            );
        }
    }

    let markdown_output = run_cli(&["port-slice", &java_dir_str, "--markdown"]);
    assert_success(&markdown_output, "port-slice --markdown");
    let markdown = String::from_utf8_lossy(&markdown_output.stdout);
    assert!(markdown.contains("# Java → Sunrise Port Slices\n"));
    assert!(markdown.contains("## Execution order\n"));
    assert!(markdown.contains("## 1. PurgeTask (ScheduledTask)"));
    assert!(markdown.contains("## 2. hello (Command)"));
    assert!(markdown.contains("## 3. onJoin (EventHandler)"));
    assert!(markdown.contains("```java\n"));
    assert!(markdown.contains(ON_COMMAND_SOURCE));
    assert!(markdown.contains(ON_JOIN_SOURCE));
    assert!(markdown.contains(PURGE_RUN_SOURCE));

    let out_dir = temp.path().join("out");
    let out_dir_str = out_dir.to_string_lossy().into_owned();
    let out_output = run_cli(&["port-slice", &java_dir_str, "--out-dir", &out_dir_str]);
    assert_success(&out_output, "port-slice --out-dir");
    let out_report = stdout_json(&out_output);
    assert!(out_dir.join("port-slices.json").is_file());
    assert!(out_dir.join("PORT_SLICES.md").is_file());

    let written = out_report["written_files"]
        .as_array()
        .unwrap_or_else(|| panic!("written_files must be an array: {out_report}"));
    let written_names: Vec<&str> = written
        .iter()
        .map(|entry| entry.as_str().expect("written file path must be a string"))
        .collect();
    assert!(written_names.contains(&"port-slices.json"));
    assert!(written_names.contains(&"PORT_SLICES.md"));
    let slice_files: Vec<&str> = written_names
        .iter()
        .copied()
        .filter(|name| name.starts_with("slices/") && name.ends_with(".md"))
        .collect();
    assert_eq!(slice_files.len(), 3);
    for relative in slice_files {
        assert!(
            out_dir.join(relative).is_file(),
            "missing slice markdown {relative}"
        );
    }
    let slices_on_disk = fs::read_dir(out_dir.join("slices"))
        .expect("read slices directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(slices_on_disk.len(), 3);
    let disk_json: Value = serde_json::from_str(
        &fs::read_to_string(out_dir.join("port-slices.json")).expect("read port-slices.json"),
    )
    .expect("port-slices.json parses");
    assert_eq!(
        disk_json["written_files"].as_array().map(Vec::len),
        Some(written.len())
    );
}

#[test]
fn scaffold_from_java_dir_emits_multi_case_oracle_sim_toml() {
    let temp = TempDir::new("oracle");
    let java_dir = java_fixture(&temp);
    let out_dir = temp.path().join("rust-plugin");
    let java_dir_str = java_dir.to_string_lossy().into_owned();
    let out_dir_str = out_dir.to_string_lossy().into_owned();

    let output = run_cli(&[
        "scaffold",
        "demo",
        "--java-dir",
        &java_dir_str,
        "--out",
        &out_dir_str,
    ]);
    assert_success(&output, "scaffold --java-dir");
    let scaffold = stdout_json(&output);
    assert_eq!(scaffold["name"], Value::from("demo"));

    let sim = fs::read_to_string(out_dir.join("sim.toml"))
        .unwrap_or_else(|err| panic!("failed to read generated sim.toml: {err}"));
    assert!(sim.contains("[[cases]]"), "sim.toml: {sim}");
    for needle in [
        "name = \"permission_denied\"",
        "name = \"permission_granted\"",
        "name = \"lifecycle_reload\"",
        "name = \"crash_persistence\"",
        "grant_perm TestPlayer demo.hello",
        "assert_perm TestPlayer demo.hello true",
        "assert_perm TestPlayer demo.hello undefined",
        "assert_msg",
        "assert_no_msg",
        "\"reload\"",
        "\"crash_restart\"",
    ] {
        assert!(sim.contains(needle), "sim.toml missing {needle:?}:\n{sim}");
    }
    let top_level = sim.split("[[cases]]").next().unwrap_or_default();
    assert!(
        !top_level
            .lines()
            .any(|line| line.starts_with("actions = [")),
        "sim.toml must not define top-level actions:\n{sim}"
    );

    let parsed: toml::Value = toml::from_str(&sim)
        .unwrap_or_else(|err| panic!("generated sim.toml should parse: {err}\n{sim}"));
    let table = parsed
        .as_table()
        .unwrap_or_else(|| panic!("sim.toml root should be a table: {sim}"));
    assert!(!table.contains_key("actions"), "sim.toml: {sim}");
    let cases = table
        .get("cases")
        .and_then(toml::Value::as_array)
        .unwrap_or_else(|| panic!("sim.toml should define [[cases]]: {sim}"));
    let names: Vec<&str> = cases
        .iter()
        .filter_map(|case| case.get("name").and_then(toml::Value::as_str))
        .collect();
    assert_eq!(
        names,
        vec![
            "permission_denied",
            "permission_granted",
            "lifecycle_reload",
            "crash_persistence"
        ]
    );
}
