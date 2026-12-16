#![forbid(unsafe_code)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-mcp-e2e-{label}-{}-{unique}",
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

struct McpSession {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: BufReader<ChildStdout>,
}

impl McpSession {
    fn spawn() -> Self {
        let mut child = Command::new(CLI)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|err| panic!("failed to spawn {CLI} mcp: {err}"));
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        Self {
            child,
            stdin: Some(stdin),
            reader: BufReader::new(stdout),
        }
    }

    fn send(&mut self, value: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin must be open");
        let line = serde_json::to_string(value).expect("serialize request");
        writeln!(stdin, "{line}").expect("write request");
        stdin.flush().expect("flush request");
    }

    fn request(&mut self, value: Value) -> Value {
        self.send(&value);
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).expect("read response");
        assert!(
            read > 0,
            "MCP server closed stdout before responding to {value}"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|err| panic!("invalid JSON response {line:?}: {err}"))
    }

    fn initialize(&mut self) -> Value {
        self.request(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "sunrise-e2e", "version": "1.0.0"}
            }
        }))
    }

    fn notify_initialized(&mut self) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
    }
}

impl Drop for McpSession {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_java_plugin(root: &Path) {
    let resources = root.join("src/main/resources");
    let java = root.join("src/main/java/com/example");
    fs::create_dir_all(&resources)
        .unwrap_or_else(|err| panic!("failed to create {}: {err}", resources.display()));
    fs::create_dir_all(&java)
        .unwrap_or_else(|err| panic!("failed to create {}: {err}", java.display()));
    fs::write(
        resources.join("plugin.yml"),
        r#"name: DemoPlugin
version: 1.2.3
main: com.example.Main
commands:
  hello:
    description: Greet a player
    permission: demo.use
"#,
    )
    .unwrap_or_else(|err| panic!("failed to write plugin.yml: {err}"));
    fs::write(
        resources.join("config.yml"),
        r#"enabled: true
limits:
  max-homes: 5
  motd: Welcome
messages:
  - hello
"#,
    )
    .unwrap_or_else(|err| panic!("failed to write config.yml: {err}"));
    fs::write(
        java.join("Main.java"),
        r#"package com.example;

import org.bukkit.NamespacedKey;
import org.bukkit.entity.Entity;
import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;
import org.bukkit.event.player.PlayerJoinEvent;
import org.bukkit.persistence.PersistentDataContainer;
import org.bukkit.persistence.PersistentDataType;

public class Main implements Listener {
    @EventHandler
    public void onJoin(PlayerJoinEvent event) {
    }

    public void save(Entity entity, NamespacedKey key) {
        PersistentDataContainer container = entity.getPersistentDataContainer();
        container.set(key, PersistentDataType.STRING, "value");
    }
}
"#,
    )
    .unwrap_or_else(|err| panic!("failed to write Main.java: {err}"));
}

#[test]
fn mcp_initialize_tools_resources_and_prompts_surface_v2_contract() {
    let mut session = McpSession::spawn();

    let init = session.initialize();
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "sunrise-plugin");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    session.notify_initialized();

    let tools_response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    }));
    let tools = tools_response["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools/list must return tools array: {tools_response}"));
    assert_eq!(tools.len(), 12, "tools: {tools_response}");
    let mut names: Vec<String> = Vec::new();
    for tool in tools {
        let name = tool["name"]
            .as_str()
            .unwrap_or_else(|| panic!("tool missing name: {tool}"));
        names.push(name.to_owned());
        assert_eq!(tool["inputSchema"]["type"], "object", "tool {name}: {tool}");
        assert_eq!(
            tool["outputSchema"]["type"], "object",
            "tool {name}: {tool}"
        );
        assert!(
            tool["outputSchema"]["properties"].is_object(),
            "tool {name} missing outputSchema properties: {tool}"
        );
        assert!(
            tool["annotations"]["readOnlyHint"].is_boolean(),
            "tool {name} missing readOnlyHint: {tool}"
        );
        assert!(
            tool["annotations"]["destructiveHint"].is_boolean(),
            "tool {name} missing destructiveHint: {tool}"
        );
        assert!(
            tool["annotations"]["idempotentHint"].is_boolean(),
            "tool {name} missing idempotentHint: {tool}"
        );
    }
    let mut expected: Vec<String> = vec![
        "scaffold_plugin",
        "port_java_to_scaffold",
        "lookup_capability",
        "check_plugin",
        "pack_smod",
        "sim_plugin",
        "doctor_plugin",
        "verify_plugin",
        "audit_java_plugin",
        "compat_matrix",
        "bench_plugin",
        "extract_port_slices",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    expected.sort_unstable();
    names.sort();
    assert_eq!(names, expected);

    let templates_response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "resources/templates/list"
    }));
    let templates = templates_response["result"]["resourceTemplates"]
        .as_array()
        .unwrap_or_else(|| panic!("missing resourceTemplates: {templates_response}"));
    assert!(!templates.is_empty());
    assert!(
        templates
            .iter()
            .any(|template| template["uriTemplate"] == "sunrise://capability/{id}"),
        "templates: {templates:?}"
    );

    let prompts_response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "prompts/list"
    }));
    let prompts = prompts_response["result"]["prompts"]
        .as_array()
        .unwrap_or_else(|| panic!("missing prompts: {prompts_response}"));
    assert_eq!(prompts.len(), 4, "prompts: {prompts:?}");
    let prompt_names: Vec<&str> = prompts
        .iter()
        .filter_map(|prompt| prompt["name"].as_str())
        .collect();
    for expected_prompt in [
        "build-plugin",
        "port-java-plugin",
        "fix-diagnostics",
        "port-business-logic",
    ] {
        assert!(
            prompt_names.contains(&expected_prompt),
            "missing prompt {expected_prompt}: {prompt_names:?}"
        );
    }
}

#[test]
fn port_java_to_scaffold_generates_clean_room_crate_and_concise_summary() {
    let temp = TempDir::new("port");
    let java_dir = temp.path().join("java-plugin");
    write_java_plugin(&java_dir);
    let out_dir = temp.path().join("rust-plugin");
    let java_dir_str = java_dir.to_string_lossy().into_owned();
    let out_dir_str = out_dir.to_string_lossy().into_owned();

    let mut session = McpSession::spawn();
    let init = session.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    session.notify_initialized();

    let response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "port_java_to_scaffold",
            "arguments": {
                "java_dir": java_dir_str,
                "out_dir": out_dir_str
            }
        }
    }));
    assert_eq!(response["id"], 2);
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        Value::Bool(false),
        "tool error: {response}"
    );
    let structured = result["structuredContent"]
        .as_object()
        .unwrap_or_else(|| panic!("missing structuredContent: {response}"));
    assert_eq!(
        structured.get("name").and_then(Value::as_str),
        Some("DemoPlugin")
    );

    for path in [
        "src/config.rs",
        "src/commands.rs",
        "src/events.rs",
        "LICENSE",
        "README.md",
        "sunrise-mod.toml",
    ] {
        assert!(
            out_dir.join(path).is_file(),
            "missing scaffolded file {path}: {response}"
        );
    }
    let license = fs::read_to_string(out_dir.join("LICENSE"))
        .unwrap_or_else(|err| panic!("failed to read LICENSE: {err}"));
    assert!(!license.trim().is_empty());
    let readme = fs::read_to_string(out_dir.join("README.md"))
        .unwrap_or_else(|err| panic!("failed to read README.md: {err}"));
    let readme_lower = readme.to_lowercase();
    assert!(
        readme_lower.contains("clean-room") || readme_lower.contains("clean room"),
        "README missing clean-room wording: {readme}"
    );
    assert!(
        readme_lower.contains("zero upstream java code"),
        "README missing zero upstream Java code wording: {readme}"
    );
    let manifest = fs::read_to_string(out_dir.join("sunrise-mod.toml"))
        .unwrap_or_else(|err| panic!("failed to read sunrise-mod.toml: {err}"));
    assert!(
        manifest.contains("capabilities = [\"registries\"]"),
        "manifest missing registries capability: {manifest}"
    );
    let sim_toml = fs::read_to_string(out_dir.join("sim.toml"))
        .unwrap_or_else(|err| panic!("failed to read sim.toml: {err}"));
    assert!(
        sim_toml.contains("[[cases]]"),
        "sim.toml missing cases: {sim_toml}"
    );
    assert!(
        sim_toml.contains("name = \"permission_denied\""),
        "sim.toml missing permission_denied case: {sim_toml}"
    );
    assert!(
        sim_toml.contains("name = \"permission_granted\""),
        "sim.toml missing permission_granted case: {sim_toml}"
    );

    let content = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("missing content array: {response}"));
    assert!(!content.is_empty());
    assert_eq!(content[0]["type"], "text");
    let summary = content[0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("content[0].text must be a string: {response}"));
    assert!(
        summary.starts_with("port_java_to_scaffold: ok"),
        "unexpected summary: {summary}"
    );
    assert!(
        !summary.trim_start().starts_with('{'),
        "summary duplicates full JSON: {summary}"
    );
    assert!(
        !summary.contains("\"files\"") && !summary.contains("\"diagnostics\""),
        "summary duplicates structured JSON fields: {summary}"
    );
    assert!(
        summary.contains("Full structured result is in structuredContent."),
        "summary missing pointer to structuredContent: {summary}"
    );
    let structured_len = serde_json::to_string(&result["structuredContent"])
        .expect("serialize structuredContent")
        .len();
    assert!(
        summary.len() < structured_len,
        "summary should be concise ({} bytes) vs structuredContent ({structured_len} bytes): {summary}",
        summary.len()
    );
}

#[test]
fn extract_port_slices_and_port_business_logic_prompt_v2_contract() {
    let temp = TempDir::new("slices");
    let java_dir = temp.path().join("java-plugin");
    write_java_plugin(&java_dir);
    let slices_out = temp.path().join("slices-out");
    let java_dir_str = java_dir.to_string_lossy().into_owned();
    let slices_out_str = slices_out.to_string_lossy().into_owned();

    let mut session = McpSession::spawn();
    let init = session.initialize();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    session.notify_initialized();

    let slices_response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "extract_port_slices",
            "arguments": {
                "java_dir": java_dir_str,
                "out_dir": slices_out_str
            }
        }
    }));
    let result = &slices_response["result"];
    assert_eq!(
        result["isError"],
        Value::Bool(false),
        "tool error: {slices_response}"
    );
    let structured = &result["structuredContent"];
    let total = structured["total_slices"].as_u64().unwrap_or(0);
    assert!(total >= 1, "expected slices: {slices_response}");
    let slices = structured["slices"]
        .as_array()
        .unwrap_or_else(|| panic!("missing slices array: {slices_response}"));
    assert!(!slices.is_empty(), "slices: {slices_response}");
    assert!(slices_out.join("port-slices.json").is_file());
    assert!(slices_out.join("PORT_SLICES.md").is_file());

    let prompt_response = session.request(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "prompts/get",
        "params": {
            "name": "port-business-logic",
            "arguments": {
                "java_dir": java_dir_str,
                "plugin_dir": "/tmp/ported-plugin"
            }
        }
    }));
    let text = prompt_response["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing prompt text: {prompt_response}"));
    assert!(text.contains(&java_dir_str), "missing java dir: {text}");
    assert!(
        text.contains("/tmp/ported-plugin"),
        "missing plugin dir: {text}"
    );
    for tool in [
        "extract_port_slices",
        "sim_plugin",
        "bench_plugin",
        "verify_plugin",
    ] {
        assert!(text.contains(tool), "missing {tool} in prompt: {text}");
    }
    assert!(text.contains("20 TPS"), "missing 20 TPS wording: {text}");
}
