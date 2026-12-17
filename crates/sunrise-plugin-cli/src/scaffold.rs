//! Generates a standalone Sunrise SDK 8.1.2 plugin crate ready for `cargo test` and `.smod` packing.

use std::fs;
use std::path::{Path, PathBuf};

use crate::capabilities::{self, Capability};
use crate::codegen::{extra_cargo_deps, generate_plugin_files};
use crate::contracts::{
    JavaAuditReport, LAUNCHER_API, MigrationSpec, NATIVE_GAME, NATIVE_SUNRISE, SDK_TAG,
    StructuredDiagnostic,
};
pub use crate::contracts::{ScaffoldResult, ScaffoldVariant};
use crate::java_audit::audit_java_plugin;

const MIT_LICENSE: &str = "MIT License\n\nCopyright (c) 2026 Sunrise SDK Bridge contributors\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\"), to deal\nin the Software without restriction, including without limitation the rights\nto use, copy, modify, merge, publish, distribute, sublicense, and/or sell\ncopies of the Software, and to permit persons to whom the Software is\nfurnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all\ncopies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\nIMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\nFITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\nAUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\nLIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,\nOUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE\nSOFTWARE.\n";

#[derive(Debug, Clone, Copy, Default)]
struct GeneratedModules {
    config: bool,
    commands: bool,
    events: bool,
    storage: bool,
}

pub fn validate_plugin_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("plugin name must not be empty".to_owned());
    }
    if name.len() > 64 {
        return Err(format!(
            "invalid plugin name '{name}': names must be at most 64 characters"
        ));
    }
    if name == "." || name == ".." {
        return Err(format!(
            "invalid plugin name '{name}': names must not be '.' or '..'"
        ));
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(format!(
            "invalid plugin name '{name}': names must not contain '/', '\\', '..' or NUL"
        ));
    }
    if name.contains("..") {
        return Err(format!(
            "invalid plugin name '{name}': names must not contain '..'"
        ));
    }
    if name.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid plugin name '{name}': names must not contain whitespace"
        ));
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("plugin name must not be empty".to_owned());
    };
    if !first.is_ascii_alphabetic() {
        return Err(format!(
            "invalid plugin name '{name}': names must start with an ASCII letter"
        ));
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_') {
        return Err(format!(
            "invalid plugin name '{name}': use only ASCII letters, digits, '-' and '_'"
        ));
    }
    Ok(())
}

pub fn parse_capability_csv(raw: &str) -> Result<Vec<String>, String> {
    capabilities::parse_csv(raw)
}

#[cfg(test)]
pub fn scaffold_plugin(
    name: &str,
    out_dir: Option<&Path>,
    selected: &[String],
) -> Result<ScaffoldResult, String> {
    scaffold_plugin_with_variant(name, out_dir, selected, ScaffoldVariant::Standard)
}

pub fn scaffold_plugin_with_variant(
    name: &str,
    out_dir: Option<&Path>,
    selected: &[String],
    variant: ScaffoldVariant,
) -> Result<ScaffoldResult, String> {
    scaffold_plugin_inner(name, out_dir, selected, variant, None, None)
}

#[cfg(test)]
pub fn scaffold_from_audit(
    output_dir: &Path,
    audit_json_path: &Path,
) -> Result<ScaffoldResult, String> {
    scaffold_from_audit_with_variant(output_dir, audit_json_path, None)
}

#[cfg(test)]
pub fn scaffold_from_audit_with_variant(
    output_dir: &Path,
    audit_json_path: &Path,
    variant: Option<ScaffoldVariant>,
) -> Result<ScaffoldResult, String> {
    let raw = fs::read_to_string(audit_json_path)
        .map_err(|err| format!("failed to read {}: {err}", audit_json_path.display()))?;
    let report: JavaAuditReport = serde_json::from_str(&raw)
        .map_err(|err| format!("invalid audit JSON in {}: {err}", audit_json_path.display()))?;
    scaffold_from_report_with_variant(output_dir, &report, None, None, variant)
}

pub fn scaffold_from_report_with_variant(
    output_dir: &Path,
    report: &JavaAuditReport,
    name_override: Option<&str>,
    capabilities_override: Option<&[String]>,
    variant: Option<ScaffoldVariant>,
) -> Result<ScaffoldResult, String> {
    let name = match name_override {
        Some(raw) => {
            validate_plugin_name(raw)?;
            raw.to_owned()
        }
        None => audit_plugin_name(report, output_dir)?,
    };
    let selected = match capabilities_override {
        Some(raw) => normalize_capabilities(raw)?,
        None => report_capabilities(report),
    };
    let variant = variant.unwrap_or_else(|| audit_variant(report));
    let spec = MigrationSpec {
        plugin_name: name.clone(),
        main_class: report.main_class.clone(),
        commands: report.command_details.clone(),
        permissions: report.permission_details.clone(),
        event_handlers: report.structure.event_handlers.clone(),
        config: report.structure.config.clone(),
        sql: report.structure.sql.clone(),
        capabilities: selected.clone(),
        findings: report.findings.clone(),
    };
    let notes = render_audit_notes(report);
    scaffold_plugin_inner(
        &name,
        Some(output_dir),
        &selected,
        variant,
        Some(&notes),
        Some(&spec),
    )
}

pub fn scaffold_from_java_dir(
    output_dir: &Path,
    java_dir: &Path,
    name_override: Option<&str>,
    capabilities_override: Option<&[String]>,
    variant: Option<ScaffoldVariant>,
) -> Result<ScaffoldResult, String> {
    let report = audit_java_plugin(java_dir)?;
    scaffold_from_report_with_variant(
        output_dir,
        &report,
        name_override,
        capabilities_override,
        variant,
    )
}

fn scaffold_plugin_inner(
    name: &str,
    out_dir: Option<&Path>,
    selected: &[String],
    variant: ScaffoldVariant,
    audit_notes: Option<&str>,
    migration_spec: Option<&MigrationSpec>,
) -> Result<ScaffoldResult, String> {
    validate_plugin_name(name)?;
    let selected = normalize_capabilities(selected)?;
    let capabilities: Vec<&'static Capability> = selected
        .iter()
        .filter_map(|id| capabilities::find(id))
        .collect();

    let struct_name = plugin_struct_name(name);
    let mut modules = GeneratedModules::default();
    let mut generated_files = Vec::new();
    let mut diagnostics: Vec<StructuredDiagnostic> = Vec::new();
    let extra_deps = if let Some(spec) = migration_spec {
        let output = generate_plugin_files(spec, name, &struct_name, variant);
        for file in output.files {
            match file.path.as_str() {
                "src/config.rs" => modules.config = true,
                "src/commands.rs" => modules.commands = true,
                "src/events.rs" => modules.events = true,
                "src/storage.rs" => modules.storage = true,
                _ => {}
            }
            generated_files.push(file);
        }
        diagnostics = output.diagnostics;
        extra_cargo_deps(spec)
    } else {
        Vec::new()
    };

    let target = out_dir
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(name));
    prepare_output_dir(&target)?;

    let mut files = vec![
        "Cargo.toml".to_owned(),
        "sunrise-mod.toml".to_owned(),
        "src/lib.rs".to_owned(),
        "LICENSE".to_owned(),
        "README.md".to_owned(),
        "page.toml".to_owned(),
        ".github/workflows/sunrise-release.yml".to_owned(),
    ];

    write_file(
        &target.join("Cargo.toml"),
        &render_cargo_toml(name, &extra_deps),
    )?;
    write_file(&target.join("sunrise-mod.toml"), &render_manifest(name))?;
    write_file(
        &target.join("src/lib.rs"),
        &render_lib_rs(name, &struct_name, &capabilities, variant, modules),
    )?;
    write_file(&target.join("LICENSE"), MIT_LICENSE)?;
    write_file(
        &target.join("README.md"),
        &render_readme(name, variant, audit_notes),
    )?;
    write_file(&target.join("page.toml"), &render_page_toml(name))?;
    write_file(
        &target.join(".github/workflows/sunrise-release.yml"),
        RELEASE_WORKFLOW,
    )?;

    let codegen_has_sim = generated_files.iter().any(|file| file.path == "sim.toml");
    if !codegen_has_sim {
        write_file(
            &target.join("sim.toml"),
            &crate::oracle_gen::render_default_sim_toml(name, &struct_name),
        )?;
        files.push("sim.toml".to_owned());
    }
    for file in &generated_files {
        write_file(&target.join(&file.path), &file.content)?;
        files.push(file.path.clone());
    }

    Ok(ScaffoldResult {
        name: name.to_owned(),
        directory: target.display().to_string(),
        capabilities: selected,
        variant,
        files,
        diagnostics,
    })
}

fn normalize_capabilities(selected: &[String]) -> Result<Vec<String>, String> {
    let mut normalized: Vec<String> = Vec::new();
    for raw in selected {
        let id = raw.trim();
        if id.is_empty() {
            return Err("empty capability id in capability list".to_owned());
        }
        let Some(capability) = capabilities::find(id) else {
            return Err(format!(
                "unknown capability '{id}'; valid capabilities: {}",
                capabilities::ids().join(", ")
            ));
        };
        if capability.api_stability == "recipe" {
            return Err(format!(
                "recipe '{id}' is lookup-only and cannot be scaffolded; valid capabilities: {}",
                capabilities::host_ids().join(", ")
            ));
        }
        if !normalized.iter().any(|existing| existing == id) {
            normalized.push(id.to_owned());
        }
    }
    Ok(normalized)
}

fn prepare_output_dir(target: &Path) -> Result<(), String> {
    if target.exists() {
        if !target.is_dir() {
            return Err(format!(
                "output path {} exists and is not a directory",
                target.display()
            ));
        }
        let mut entries = fs::read_dir(target)
            .map_err(|err| format!("failed to read {}: {err}", target.display()))?;
        if entries.next().is_some() {
            return Err(format!(
                "output directory {} already exists and is not empty",
                target.display()
            ));
        }
    } else {
        fs::create_dir_all(target)
            .map_err(|err| format!("failed to create {}: {err}", target.display()))?;
    }
    let src_dir = target.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|err| format!("failed to create {}: {err}", src_dir.display()))?;
    Ok(())
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    fs::write(path, content).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn plugin_struct_name(name: &str) -> String {
    let mut pascal = String::new();
    for part in name.split(['-', '_']) {
        if let Some(first) = part.chars().next() {
            pascal.push(first.to_ascii_uppercase());
            pascal.extend(part.chars().skip(1));
        }
    }
    if pascal == "Plugin" || !pascal.ends_with("Plugin") {
        pascal.push_str("Plugin");
    }
    pascal
}

fn plugin_command_name(name: &str) -> String {
    name.replace('-', "_").to_ascii_lowercase()
}

fn render_cargo_toml(name: &str, extra_deps: &[String]) -> String {
    let mut deps = vec![format!(
        "sunrise-plugin-sdk = {{ git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"{SDK_TAG}\" }}"
    )];
    deps.extend(extra_deps.iter().cloned());
    let deps_block = deps.join("\n");
    format!(
        "[package]\n\
name = \"{name}\"\n\
version = \"0.1.0\"\n\
edition = \"2024\"\n\
rust-version = \"1.88\"\n\
license = \"MIT\"\n\
description = \"A Sunrise Minecraft server plugin\"\n\
publish = false\n\
\n\
[lib]\n\
crate-type = [\"cdylib\", \"rlib\"]\n\
\n\
[workspace]\n\
\n\
[dependencies]\n\
{deps_block}\n\
\n\
[lints.clippy]\n\
unwrap_used = \"deny\"\n\
expect_used = \"deny\"\n"
    )
}

fn render_manifest(name: &str) -> String {
    let id = plugin_command_name(name);
    format!(
        "id = \"{id}\"\n\
name = \"{name}\"\n\
version = \"0.1.0\"\n\
description = \"A Sunrise Minecraft server plugin generated by sunrise-plugin\"\n\
license = \"MIT\"\n\
api = \"{LAUNCHER_API}\"\n\
side = \"server\"\n\
capabilities = [\"registries\"]\n\
\n\
[native]\n\
game = \"{NATIVE_GAME}\"\n\
sunrise = \"{NATIVE_SUNRISE}\"\n"
    )
}

const RELEASE_WORKFLOW: &str = "name: Sunrise Release\n\non:\n  push:\n    tags:\n      - \"v*\"\n\npermissions: {}\n\njobs:\n  release:\n    uses: sunrise-org/sunrise-mods/.github/workflows/release.yml@release-v1\n    permissions:\n      contents: write\n      id-token: write\n      attestations: write\n    with:\n      path: \".\"\n";

fn render_page_toml(name: &str) -> String {
    format!(
        "name = \"{name}\"\n\
summary = \"{name} plugin for Sunrise servers\"\n\
description = \"{name} is a standalone Sunrise plugin built with the Sunrise SDK.\"\n\
authors = [\"Sunrise SDK Bridge contributors\"]\n\
license = \"MIT\"\n\
categories = [\"utility\"]\n\
\n\
# Optional: uncomment to provide a registry icon.\n\
# icon = \"assets/icon.png\"\n\
\n\
# Optional: uncomment to attach screenshots to the registry page.\n\
# [[screenshots]]\n\
# path = \"assets/screenshot.png\"\n\
# caption = \"Describe the screenshot\"\n"
    )
}

fn render_readme(name: &str, variant: ScaffoldVariant, audit_notes: Option<&str>) -> String {
    let command = plugin_command_name(name);
    let variant_note = match variant {
        ScaffoldVariant::Minimal => "Minimal variant: lifecycle hooks and one starter command.",
        ScaffoldVariant::Standard => {
            "Standard variant: lifecycle hooks, one starter command, and a PlayerJoinEvent listener."
        }
        ScaffoldVariant::Storage => {
            "Storage variant: lifecycle hooks, one starter command, a PlayerJoinEvent listener, and crash-safe atomic dirty-tracked persistence flushed on PlayerQuitEvent and on_disable."
        }
    };
    let mut readme = format!(
        "# {name}\n\
\n\
{name} is an independent Rust implementation for Sunrise SDK 8.1.2, with zero upstream Java code.\n\
\n\
## Clean-room notice\n\
\n\
This project is an independent Rust implementation targeting the Sunrise SDK 8.1.2 API. It contains zero upstream Java code and does not copy, link, or depend on any upstream Java plugin or Bukkit/Paper classes.\n\
\n\
## Variant\n\
\n\
{variant_note}\n\
\n\
## License\n\
\n\
MIT. See [LICENSE](LICENSE).\n\
\n\
## Quick start\n\
\n\
```sh\n\
cargo test\n\
sunrise-plugin check .\n\
sunrise-plugin sim . --scenario sim.toml\n\
sunrise-plugin pack . {name}.smod\n\
```\n\
\n\
The starter command is `/{command}`.\n"
    );
    if let Some(notes) = audit_notes.filter(|notes| !notes.trim().is_empty()) {
        readme.push_str("\n## Audit migration notes\n\n");
        readme.push_str(notes.trim());
        readme.push('\n');
    }
    readme
}

fn render_lib_rs(
    name: &str,
    struct_name: &str,
    selected: &[&Capability],
    variant: ScaffoldVariant,
    modules: GeneratedModules,
) -> String {
    let command_name = plugin_command_name(name);
    let has_state_store = variant == ScaffoldVariant::Storage;
    let has_join_listener = variant != ScaffoldVariant::Minimal;
    let mut lines: Vec<String> = Vec::new();
    lines.push("#![forbid(unsafe_code)]".to_owned());
    lines.push(format!(
        "//! {name} - a Sunrise SDK 8.1.2 plugin generated by sunrise-plugin."
    ));
    lines.push(String::new());
    if modules.storage {
        lines.push("#[allow(dead_code)]".to_owned());
        lines.push("mod storage;".to_owned());
    }
    if modules.config {
        lines.push("mod config;".to_owned());
    }
    if modules.commands {
        lines.push("mod commands;".to_owned());
    }
    if modules.events {
        lines.push("mod events;".to_owned());
    }
    if modules.storage || modules.config || modules.commands || modules.events {
        lines.push(String::new());
    }
    if has_state_store {
        lines.push("use std::sync::{Arc, Mutex};".to_owned());
        lines.push("use sunrise_plugin_sdk::config::{ConfigStore, ScopedConfigStore};".to_owned());
        lines.push(String::new());
    }
    lines.push("use sunrise_plugin_sdk::prelude::*;".to_owned());
    for capability in selected {
        lines.push(format!("use {};", capability.owner_path));
    }
    lines.push(String::new());
    lines.push(format!("pub const PLUGIN_NAME: &str = \"{name}\";"));
    lines.push(format!(
        "pub const COMMAND_NAME: &str = \"{command_name}\";"
    ));
    lines.push(String::new());
    lines.push("#[must_use]".to_owned());
    lines.push("pub fn plugin_meta() -> PluginMeta {".to_owned());
    lines.push("    PluginMeta::new(PLUGIN_NAME, env!(\"CARGO_PKG_VERSION\"))".to_owned());
    lines.push("        .with_api_version(ApiVersion::new(8, 0))".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    if has_state_store {
        lines.push("struct StateStore {".to_owned());
        lines.push("    path: String,".to_owned());
        lines.push("    dirty: bool,".to_owned());
        lines.push("    value: u64,".to_owned());
        lines.push("    error: Option<SdkError>,".to_owned());
        lines.push("}".to_owned());
        lines.push(String::new());
        lines.push("impl StateStore {".to_owned());
        lines.push("    fn new() -> Self {".to_owned());
        lines.push("        Self {".to_owned());
        lines.push("            path: \"state.json\".to_owned(),".to_owned());
        lines.push("            dirty: false,".to_owned());
        lines.push("            value: 0,".to_owned());
        lines.push("            error: None,".to_owned());
        lines.push("        }".to_owned());
        lines.push("    }".to_owned());
        lines.push(String::new());
        lines.push("    fn mark_dirty(&mut self) {".to_owned());
        lines.push("        self.dirty = true;".to_owned());
        lines.push("        self.value = self.value.wrapping_add(1);".to_owned());
        lines.push("    }".to_owned());
        lines.push(String::new());
        lines.push(
            "    fn flush(&mut self, config: &dyn ConfigStore) -> SdkResult<()> {".to_owned(),
        );
        lines.push("        if !self.dirty {".to_owned());
        lines.push("            return Ok(());".to_owned());
        lines.push("        }".to_owned());
        lines.push(r#"        let payload = format!("{{\"value\":{}}}", self.value);"#.to_owned());
        lines.push("        config.save_raw(&self.path, &payload)?;".to_owned());
        lines.push("        self.dirty = false;".to_owned());
        lines.push("        Ok(())".to_owned());
        lines.push("    }".to_owned());
        lines.push("}".to_owned());
        lines.push(String::new());
        lines.push("fn parse_state_value(raw: &str) -> Option<u64> {".to_owned());
        lines.push("    raw.trim()".to_owned());
        lines.push(r#"        .strip_prefix("{\"value\":")"#.to_owned());
        lines.push("        .and_then(|rest| rest.strip_suffix('}'))".to_owned());
        lines.push("        .and_then(|digits| digits.parse::<u64>().ok())".to_owned());
        lines.push("}".to_owned());
        lines.push(String::new());
    }
    lines.push(format!("pub struct {struct_name} {{"));
    lines.push("    meta: PluginMeta,".to_owned());
    for capability in selected {
        lines.push(format!(
            "    {}: Option<{}>,",
            owner_field(capability),
            capability.owner_type
        ));
    }
    if has_state_store {
        lines.push("    store: Arc<Mutex<StateStore>>,".to_owned());
    }
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.push(format!("impl {struct_name} {{"));
    lines.push("    #[must_use]".to_owned());
    lines.push("    pub fn new() -> Self {".to_owned());
    lines.push("        Self {".to_owned());
    lines.push("            meta: plugin_meta(),".to_owned());
    for capability in selected {
        lines.push(format!("            {}: None,", owner_field(capability)));
    }
    if has_state_store {
        lines.push("            store: Arc::new(Mutex::new(StateStore::new())),".to_owned());
    }
    lines.push("        }".to_owned());
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.push(format!("impl Default for {struct_name} {{"));
    lines.push("    fn default() -> Self {".to_owned());
    lines.push("        Self::new()".to_owned());
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.push(format!("impl Plugin for {struct_name} {{"));
    lines.push("    fn meta(&self) -> &PluginMeta {".to_owned());
    lines.push("        &self.meta".to_owned());
    lines.push("    }".to_owned());
    lines.push(String::new());
    lines.push(
        "    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {".to_owned(),
    );
    if has_state_store {
        lines.push("        {".to_owned());
        lines.push("            let config = ctx.config();".to_owned());
        lines.push("            let mut store = self".to_owned());
        lines.push("                .store".to_owned());
        lines.push("                .lock()".to_owned());
        lines.push(
            "                .map_err(|_| SdkError::PluginError(\"state store lock poisoned\".to_owned()))?;"
                .to_owned(),
        );
        lines.push("            if let Some(raw) = config.load_raw(&store.path)? {".to_owned());
        lines.push("                if let Some(value) = parse_state_value(&raw) {".to_owned());
        lines.push("                    store.value = value;".to_owned());
        lines.push("                }".to_owned());
        lines.push("            }".to_owned());
        lines.push("        }".to_owned());
        lines.push("        let plugin = ctx.plugin_name().to_owned();".to_owned());
        lines.push("        let store = Arc::clone(&self.store);".to_owned());
        lines.push(
            "        ctx.subscribe::<PlayerQuitEvent>(EventPriority::Normal, move |_event, server| {"
                .to_owned(),
        );
        lines.push("            if let Ok(mut store) = store.lock() {".to_owned());
        lines.push("                store.mark_dirty();".to_owned());
        lines.push(
            "                let config = ScopedConfigStore::new(server.config(), &plugin);"
                .to_owned(),
        );
        lines.push("                if let Err(err) = store.flush(&config) {".to_owned());
        lines.push("                    store.error = Some(err);".to_owned());
        lines.push("                }".to_owned());
        lines.push("            }".to_owned());
        lines.push("        });".to_owned());
    }
    if selected.is_empty() {
        lines.push("        // No optional capabilities selected yet.".to_owned());
    }
    for capability in selected {
        lines.push(format!(
            "        if ctx.server().{}().is_some() {{",
            accessor_name(capability)
        ));
        lines.push(format!(
            "            self.{} = Some(ctx.{}());",
            owner_field(capability),
            owner_method_name(capability)
        ));
        lines.push("        } else {".to_owned());
        lines.push(format!(
            "            ctx.logger().warn(PLUGIN_NAME, \"{} capability unavailable; skipping\");",
            capability.id
        ));
        lines.push("        }".to_owned());
    }
    if modules.config {
        lines.push(
            "        if let Some(raw) = ctx.config().load_raw(\"config.toml\")? {".to_owned(),
        );
        lines.push(
            "            let _ = config::load_config(&raw).map_err(SdkError::PluginError)?;"
                .to_owned(),
        );
        lines.push("        }".to_owned());
    }
    if modules.events {
        lines.push("        events::register_events(ctx);".to_owned());
    }
    if modules.commands {
        lines.push("        commands::register_commands(ctx)?;".to_owned());
    }
    if modules.storage {
        lines.push("        let _ = storage::schema_sql();".to_owned());
    }
    if has_join_listener {
        lines.push(
            "        ctx.subscribe::<PlayerJoinEvent>(EventPriority::Normal, |event, _server| {"
                .to_owned(),
        );
        lines.push(
            "            event.join_message = Some(Component::text(\"Welcome to the server!\"));"
                .to_owned(),
        );
        lines.push("        });".to_owned());
    }
    if !modules.commands {
        lines.push("        ctx.register_command(".to_owned());
        lines.push(format!(
            "            CommandSpec::new(COMMAND_NAME).description(\"Greets the command sender\").usage(\"/{command_name}\"),"
        ));
        lines.push("            Box::new(|ctx, _server, sink| {".to_owned());
        lines.push(
            "                sink.send_message(&format!(\"Hello, {}!\", ctx.actor.name()));"
                .to_owned(),
        );
        lines.push("                CommandResult::Ok(Some(\"ok\".to_owned()))".to_owned());
        lines.push("            }),".to_owned());
        lines.push("        )?;".to_owned());
    }
    lines.push("        ctx.logger().info(PLUGIN_NAME, \"enabled\");".to_owned());
    lines.push("        Ok(())".to_owned());
    lines.push("    }".to_owned());
    lines.push(String::new());
    lines.push(
        "    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {".to_owned(),
    );
    if selected.is_empty() && !has_state_store {
        lines.push("        // Nothing capability-specific to release.".to_owned());
    }
    for capability in selected {
        let field = owner_field(capability);
        if capability.id == "batch" {
            lines.push(format!(
                "        if let (Some(owner), Some(host)) = (self.{field}.take(), ctx.server().batch_host()) {{"
            ));
            lines.push("            host.revoke_batches(&owner);".to_owned());
            lines.push("        }".to_owned());
        } else {
            lines.push(format!(
                "        // {}: host teardown cleans owned state after on_disable.",
                capability.id
            ));
            lines.push(format!(
                "        let _cleared_{field} = self.{field}.take();"
            ));
        }
    }
    if has_state_store {
        lines.push("        let flush_error = {".to_owned());
        lines.push("            let config = ctx.config();".to_owned());
        lines.push("            match self.store.lock() {".to_owned());
        lines.push("                Ok(mut store) => {".to_owned());
        lines.push("                    if let Err(err) = store.flush(&config) {".to_owned());
        lines.push("                        store.error = Some(err);".to_owned());
        lines.push("                    }".to_owned());
        lines.push("                    store.error.take()".to_owned());
        lines.push("                }".to_owned());
        lines.push(
            "                Err(_) => Some(SdkError::PluginError(\"state store lock poisoned\".to_owned())),"
                .to_owned(),
        );
        lines.push("            }".to_owned());
        lines.push("        };".to_owned());
        lines.push("        ctx.logger().info(PLUGIN_NAME, \"disabled\");".to_owned());
        lines.push("        match flush_error {".to_owned());
        lines.push("            Some(err) => Err(err),".to_owned());
        lines.push("            None => Ok(()),".to_owned());
        lines.push("        }".to_owned());
    } else {
        lines.push("        ctx.logger().info(PLUGIN_NAME, \"disabled\");".to_owned());
        lines.push("        Ok(())".to_owned());
    }
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.push("#[cfg(test)]".to_owned());
    lines.push("mod tests {".to_owned());
    lines.push("    use super::*;".to_owned());
    lines.push(String::new());
    lines.push("    #[test]".to_owned());
    lines.push("    fn plugin_meta_negotiates_api_version() {".to_owned());
    lines.push("        let meta = plugin_meta();".to_owned());
    lines.push("        assert_eq!(meta.name, PLUGIN_NAME);".to_owned());
    lines.push("        assert_eq!(meta.version, env!(\"CARGO_PKG_VERSION\"));".to_owned());
    lines.push("        assert_eq!(meta.api_version, Some(ApiVersion::new(8, 0)));".to_owned());
    lines.push(
        "        assert!(ApiVersion::new(8, 0).is_compatible_with(CURRENT_API_VERSION));"
            .to_owned(),
    );
    lines.push("    }".to_owned());
    lines.push(String::new());
    lines.push("    #[test]".to_owned());
    lines.push("    fn enable_and_disable_round_trip() {".to_owned());
    lines.push("        let mut host = LiveServerHost::new();".to_owned());
    lines.push("        let mut manager = PluginManager::new();".to_owned());
    lines.push(format!(
        "        assert!(manager.register(Box::new({struct_name}::new())).is_ok());"
    ));
    lines
        .push("        assert!(manager.enable_plugin(PLUGIN_NAME, &mut host).is_ok());".to_owned());
    lines.push(
        "        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Enabled));".to_owned(),
    );
    lines.push(
        "        assert!(manager.disable_plugin(PLUGIN_NAME, &mut host).is_ok());".to_owned(),
    );
    lines.push(
        "        assert_eq!(manager.state(PLUGIN_NAME), Some(&PluginState::Disabled));".to_owned(),
    );
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.join("\n")
}

fn audit_plugin_name(report: &JavaAuditReport, output_dir: &Path) -> Result<String, String> {
    let raw = report
        .plugin_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            output_dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .ok_or_else(|| "audit report is missing plugin_name".to_owned())?;
    let mut sanitized = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            sanitized.push(ch);
        } else if (ch.is_ascii_whitespace() || ch == '.')
            && !sanitized.is_empty()
            && !sanitized.ends_with('-')
        {
            sanitized.push('-');
        }
    }
    let trimmed = sanitized.trim_matches('-');
    if trimmed.is_empty() {
        return Err(format!(
            "audit plugin_name '{raw}' cannot be converted into a valid plugin name"
        ));
    }
    let name = if trimmed
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
    {
        trimmed.to_owned()
    } else {
        format!("plugin-{trimmed}")
    };
    validate_plugin_name(&name)?;
    Ok(name)
}

fn report_capabilities(report: &JavaAuditReport) -> Vec<String> {
    let mut raw: Vec<String> = report.migration_plan.recommended_capabilities.clone();
    if raw.is_empty() {
        for finding in &report.findings {
            raw.extend(finding.capabilities.iter().cloned());
        }
    }
    let mut selected: Vec<String> = Vec::new();
    for candidate in raw {
        let id = candidate.trim();
        let Some(capability) = capabilities::find(id) else {
            continue;
        };
        if capability.api_stability == "recipe" {
            continue;
        }
        if !selected.iter().any(|existing| existing == id) {
            selected.push(id.to_owned());
        }
    }
    selected
}

fn audit_variant(report: &JavaAuditReport) -> ScaffoldVariant {
    let has_persistence = report.findings.iter().any(|finding| {
        let haystack = format!(
            "{} {} {} {}",
            finding.java_api,
            finding.sunrise_equivalent,
            finding.note,
            finding.capabilities.join(" ")
        )
        .to_ascii_lowercase();
        haystack.contains("persistentdatacontainer")
            || haystack.contains("nbt")
            || haystack.contains("crash_safe_persistence")
    });
    if has_persistence {
        ScaffoldVariant::Storage
    } else {
        ScaffoldVariant::Standard
    }
}

fn target_status_label(status: crate::contracts::TargetStatus) -> &'static str {
    use crate::contracts::TargetStatus;
    match status {
        TargetStatus::Supported => "supported",
        TargetStatus::Recipe => "recipe",
        TargetStatus::BridgeGap => "bridge-gap",
        TargetStatus::Unsupported => "unsupported",
    }
}

fn render_audit_notes(report: &JavaAuditReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "- Java files scanned: {}",
        report.java_files_scanned
    ));
    if !report.commands.is_empty() {
        lines.push(format!("- Source commands: {}", report.commands.join(", ")));
    }
    if !report.permissions.is_empty() {
        lines.push(format!(
            "- Source permissions: {}",
            report.permissions.join(", ")
        ));
    }
    if report.findings.is_empty() {
        lines.push("- No Java API findings were reported.".to_owned());
    } else {
        for finding in &report.findings {
            lines.push(format!(
                "- {} -> {} ({}, {} occurrence(s)): {}",
                finding.java_api,
                finding.sunrise_equivalent,
                target_status_label(finding.bridge_status),
                finding.occurrences,
                finding.note
            ));
        }
    }
    lines.join("\n")
}

fn owner_field(capability: &Capability) -> &str {
    capability.owner_method.trim_end_matches("()")
}

fn accessor_name(capability: &Capability) -> &str {
    capability.server_accessor.trim_end_matches("()")
}

fn owner_method_name(capability: &Capability) -> &str {
    capability.owner_method.trim_end_matches("()")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::contracts::{
        CommandDecl, ConfigField, ConfigSchema, ConfigValueKind, EventHandlerSpec, JavaApiFinding,
        JavaAuditSummary, JavaProjectStructure, MigrationPlan, PermissionDecl, SqlColumn,
        SqlSchema, SqlTable, TargetStatus,
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-plugin-scaffold-{label}-{}-{unique}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap_or_else(|err| {
                panic!("failed to create temp dir {}: {err}", path.display())
            });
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

    fn sample_report() -> JavaAuditReport {
        JavaAuditReport {
            schema_version: 3,
            plugin_name: Some("My Plugin".to_owned()),
            main_class: Some("com.example.MyPlugin".to_owned()),
            version: Some("1.0.0".to_owned()),
            api_version: Some("1.20".to_owned()),
            folia_supported: false,
            depend: Vec::new(),
            softdepend: Vec::new(),
            libraries: Vec::new(),
            commands: vec!["hello".to_owned()],
            permissions: vec!["my.plugin.use".to_owned()],
            aliases: Vec::new(),
            command_details: vec![CommandDecl {
                name: "hello".to_owned(),
                description: Some("Greet the sender".to_owned()),
                aliases: vec!["hi".to_owned()],
                permission: Some("my.plugin.use".to_owned()),
                permission_message: None,
                usage: Some("/hello".to_owned()),
            }],
            permission_details: vec![PermissionDecl {
                node: "my.plugin.use".to_owned(),
                description: Some("Use /hello".to_owned()),
                default: Some("op".to_owned()),
            }],
            structure: JavaProjectStructure {
                package: Some("com.example".to_owned()),
                imports: Vec::new(),
                types: Vec::new(),
                event_handlers: vec![
                    EventHandlerSpec {
                        event_type: "PlayerJoinEvent".to_owned(),
                        method_name: "onJoin".to_owned(),
                        priority: "HIGH".to_owned(),
                        ignore_cancelled: true,
                        file: "src/main/java/com/example/MyPlugin.java".to_owned(),
                        line: 10,
                        sdk_event: Some("PlayerJoinEvent".to_owned()),
                        supported: true,
                    },
                    EventHandlerSpec {
                        event_type: "FutureEvent".to_owned(),
                        method_name: "onFuture".to_owned(),
                        priority: "NORMAL".to_owned(),
                        ignore_cancelled: false,
                        file: "src/main/java/com/example/MyPlugin.java".to_owned(),
                        line: 20,
                        sdk_event: None,
                        supported: false,
                    },
                ],
                config: Some(ConfigSchema {
                    source_file: "config.yml".to_owned(),
                    fields: vec![ConfigField {
                        path: "greeting".to_owned(),
                        key: "greeting".to_owned(),
                        kind: ConfigValueKind::String,
                        default: Some("Hello".to_owned()),
                        children: Vec::new(),
                        required: false,
                    }],
                }),
                sql: Some(SqlSchema {
                    tables: vec![SqlTable {
                        name: "stats".to_owned(),
                        columns: vec![SqlColumn {
                            name: "player".to_owned(),
                            sql_type: "TEXT".to_owned(),
                            nullable: false,
                            primary_key: true,
                            default: None,
                        }],
                        create_sql: "CREATE TABLE IF NOT EXISTS stats (player TEXT PRIMARY KEY);"
                            .to_owned(),
                    }],
                }),
            },
            build_system: Some("maven".to_owned()),
            submodules: Vec::new(),
            java_files_scanned: 4,
            parse_diagnostics: Vec::new(),
            findings: vec![
                JavaApiFinding {
                    java_api: "Scoreboard / BossBar".to_owned(),
                    sunrise_equivalent: "DisplayHost".to_owned(),
                    live_status: TargetStatus::Supported,
                    bridge_status: TargetStatus::BridgeGap,
                    occurrences: 2,
                    total_occurrences: 2,
                    locations: Vec::new(),
                    location_limit: 20,
                    locations_truncated: false,
                    omitted_locations: 0,
                    note: "Use DisplayHost.".to_owned(),
                    capabilities: vec!["display".to_owned()],
                },
                JavaApiFinding {
                    java_api: "PersistentDataContainer / NBT".to_owned(),
                    sunrise_equivalent: "NbtCompound / crash_safe_persistence".to_owned(),
                    live_status: TargetStatus::Supported,
                    bridge_status: TargetStatus::Recipe,
                    occurrences: 1,
                    total_occurrences: 1,
                    locations: Vec::new(),
                    location_limit: 20,
                    locations_truncated: false,
                    omitted_locations: 0,
                    note: "Use crash_safe_persistence.".to_owned(),
                    capabilities: vec!["crash_safe_persistence".to_owned()],
                },
            ],
            summary: JavaAuditSummary::default(),
            migration_plan: MigrationPlan {
                complexity: "medium".to_owned(),
                blockers: Vec::new(),
                recommended_capabilities: vec![
                    "display".to_owned(),
                    "crash_safe_persistence".to_owned(),
                ],
                phases: Vec::new(),
            },
        }
    }

    #[test]
    fn plugin_name_validation_rejects_unsafe_names() {
        for valid in ["my-plugin", "Sunrise_Economy", "plug1"] {
            assert!(
                validate_plugin_name(valid).is_ok(),
                "{valid} should be valid"
            );
        }
        for invalid in [
            "", ".", "..", "a..b", "a/b", "a\\b", "a b", " a", "a\tb", "1plugin", "plug.in",
            "plug\n",
        ] {
            assert!(
                validate_plugin_name(invalid).is_err(),
                "{invalid:?} should be rejected"
            );
        }
        let too_long = format!("a{}", "b".repeat(64));
        assert!(validate_plugin_name(&too_long).is_err());
    }

    #[test]
    fn scaffold_writes_complete_compiling_plugin_layout() {
        let temp = TempDir::new("layout");
        let target = temp.path().join("test-plugin");
        let result = scaffold_plugin(
            "test-plugin",
            Some(&target),
            &["display".to_owned(), "effect".to_owned()],
        )
        .unwrap_or_else(|err| panic!("scaffold failed: {err}"));
        assert_eq!(result.name, "test-plugin");
        assert_eq!(result.capabilities, vec!["display", "effect"]);
        assert_eq!(result.variant, ScaffoldVariant::Standard);
        assert!(result.diagnostics.is_empty());
        assert_eq!(
            result.files,
            vec![
                "Cargo.toml",
                "sunrise-mod.toml",
                "src/lib.rs",
                "LICENSE",
                "README.md",
                "page.toml",
                ".github/workflows/sunrise-release.yml",
                "sim.toml"
            ]
        );

        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap_or_default();
        assert!(cargo.contains("name = \"test-plugin\""));
        assert!(cargo.contains("crate-type = [\"cdylib\", \"rlib\"]"));
        assert!(cargo.contains("[workspace]"));
        assert!(cargo.contains("tag = \"v8.1.2\""));
        assert!(cargo.contains("rust-version = \"1.88\""));
        assert!(cargo.contains("license = \"MIT\""));

        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("id = \"test_plugin\""));
        assert!(manifest.contains("side = \"server\""));
        assert!(manifest.contains("api = \"0.2\""));
        assert!(manifest.contains("capabilities = [\"registries\"]"));
        assert!(!manifest.contains("display"));
        assert!(!manifest.contains("effect"));
        assert!(manifest.contains("license = \"MIT\""));
        assert!(manifest.contains("[native]"));
        assert!(manifest.contains("game = \"26.3\""));
        assert!(manifest.contains(NATIVE_SUNRISE));

        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(lib.starts_with("#![forbid(unsafe_code)]"));
        assert!(lib.contains("ApiVersion::new(8, 0)"));
        assert!(lib.contains("fn on_disable"));
        assert!(lib.contains("display_owner: Option<DisplayOwner>"));
        assert!(lib.contains("effect_owner: Option<EffectOwner>"));
        assert!(lib.contains("ctx.server().display_host().is_some()"));
        assert!(lib.contains("ctx.display_owner()"));
        assert!(lib.contains("use sunrise_plugin_sdk::display::DisplayOwner;"));
        assert!(lib.contains("use sunrise_plugin_sdk::effect::EffectOwner;"));
        assert!(lib.contains("pub struct TestPlugin {"));
        assert!(lib.contains("fn enable_and_disable_round_trip"));
        assert!(lib.contains("ctx.register_command("));
        assert!(lib.contains("PlayerJoinEvent"));

        let license = fs::read_to_string(target.join("LICENSE")).unwrap_or_default();
        assert!(license.contains("MIT License"));
        assert!(license.contains("Permission is hereby granted"));

        let readme = fs::read_to_string(target.join("README.md")).unwrap_or_default();
        assert!(readme.contains("independent Rust implementation for Sunrise SDK 8.1.2"));
        assert!(readme.contains("zero upstream Java code"));
        assert!(readme.contains("Clean-room"));

        let sim = fs::read_to_string(target.join("sim.toml")).unwrap_or_default();
        assert_eq!(
            sim,
            crate::oracle_gen::render_default_sim_toml("test-plugin", "TestPlugin")
        );
        assert!(sim.contains("plugin_type = \"TestPlugin\""));
        assert!(sim.contains("join TestPlayer"));
        assert!(sim.contains("cmd TestPlayer /test_plugin"));
        assert!(sim.contains("assert_msg Hello, TestPlayer!"));
        assert!(sim.contains("quit TestPlayer"));
        assert!(!sim.contains("[[cases]]"));
    }

    #[test]
    fn scaffold_writes_registry_page_and_release_workflow() {
        let temp = TempDir::new("registry");
        let target = temp.path().join("registry-plugin");
        let result = scaffold_plugin("registry-plugin", Some(&target), &[])
            .unwrap_or_else(|err| panic!("scaffold failed: {err}"));
        assert!(result.files.contains(&"page.toml".to_owned()));
        assert!(
            result
                .files
                .contains(&".github/workflows/sunrise-release.yml".to_owned())
        );

        let page = fs::read_to_string(target.join("page.toml")).unwrap_or_default();
        let parsed: toml::Value =
            toml::from_str(&page).unwrap_or_else(|err| panic!("page.toml must parse: {err}"));
        assert_eq!(parsed["name"].as_str(), Some("registry-plugin"));
        assert!(
            parsed["summary"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
        assert!(
            parsed["description"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
        assert!(
            parsed["authors"]
                .as_array()
                .is_some_and(|value| !value.is_empty())
        );
        assert_eq!(parsed["license"].as_str(), Some("MIT"));
        assert_eq!(parsed["categories"].as_array().map(Vec::len), Some(1));
        assert_eq!(parsed["categories"][0].as_str(), Some("utility"));
        assert!(page.contains("# icon"));
        assert!(page.contains("# [[screenshots]]"));

        let workflow = fs::read_to_string(target.join(".github/workflows/sunrise-release.yml"))
            .unwrap_or_default();
        assert!(
            workflow.contains("sunrise-org/sunrise-mods/.github/workflows/release.yml@release-v1")
        );
        assert!(workflow.contains("tags:"));
        assert!(workflow.contains("- \"v*\""));
        assert!(workflow.contains("permissions: {}"));
        assert!(workflow.contains("contents: write"));
        assert!(workflow.contains("id-token: write"));
        assert!(workflow.contains("attestations: write"));
        assert!(workflow.contains("path: \".\""));
        let parsed_workflow: serde_yaml::Value = serde_yaml::from_str(&workflow)
            .unwrap_or_else(|err| panic!("release workflow must parse: {err}"));
        assert_eq!(
            parsed_workflow["jobs"]["release"]["uses"].as_str(),
            Some("sunrise-org/sunrise-mods/.github/workflows/release.yml@release-v1")
        );
    }

    #[test]
    fn scaffold_defaults_to_name_directory_and_allows_empty_capabilities() {
        let temp = TempDir::new("default");
        let target = temp.path().join("plain-plugin");
        let result = scaffold_plugin("plain-plugin", Some(&target), &[]).unwrap_or_else(|err| {
            panic!("scaffold failed: {err}");
        });
        assert!(result.capabilities.is_empty());
        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("capabilities = [\"registries\"]"));
        assert!(manifest.contains("[native]"));
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(!lib.contains("_owner: Option<"));
    }

    #[test]
    fn scaffold_variants_render_expected_starter_behavior() {
        assert_eq!(
            ScaffoldVariant::parse("minimal").unwrap_or_default(),
            ScaffoldVariant::Minimal
        );
        assert_eq!(
            "standard".parse::<ScaffoldVariant>().unwrap_or_default(),
            ScaffoldVariant::Standard
        );
        assert_eq!(
            "Storage".parse::<ScaffoldVariant>().unwrap_or_default(),
            ScaffoldVariant::Storage
        );
        assert!(ScaffoldVariant::parse("unknown").is_err());
        assert_eq!(ScaffoldVariant::default(), ScaffoldVariant::Standard);

        let temp = TempDir::new("variants");
        for (variant, expected_join, expected_storage) in [
            (ScaffoldVariant::Minimal, false, false),
            (ScaffoldVariant::Standard, true, false),
            (ScaffoldVariant::Storage, true, true),
        ] {
            let target = temp
                .path()
                .join(format!("variant-plugin-{}", variant.as_str()));
            let result =
                scaffold_plugin_with_variant("variant-plugin", Some(&target), &[], variant)
                    .unwrap_or_else(|err| panic!("scaffold failed: {err}"));
            assert_eq!(result.variant, variant);
            let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
            assert_eq!(lib.contains("PlayerJoinEvent"), expected_join);
            assert_eq!(lib.contains("StateStore"), expected_storage);
            assert!(lib.contains("ctx.register_command("));
            assert!(!lib.contains("std::fs"));
            assert!(!lib.contains(".unwrap()"));
            assert!(!lib.contains("expect("));
            assert!(!lib.contains("panic!"));
            if expected_storage {
                assert!(lib.contains("PlayerQuitEvent"));
                assert!(lib.contains("ConfigStore"));
                assert!(lib.contains("ScopedConfigStore"));
                assert!(lib.contains("load_raw"));
                assert!(lib.contains("save_raw"));
                assert!(lib.contains("fn on_disable"));
            }
            assert!(target.join("LICENSE").is_file());
            assert!(target.join("README.md").is_file());
            assert!(target.join("sim.toml").is_file());
        }
    }

    #[test]
    fn scaffold_from_audit_derives_name_variant_and_capabilities() {
        let temp = TempDir::new("audit");
        let report_path = temp.path().join("audit.json");
        let report = sample_report();
        let serialized = serde_json::to_string(&report).unwrap_or_default();
        fs::write(&report_path, serialized).unwrap_or_default();
        let target = temp.path().join("my-plugin");
        let result = scaffold_from_audit(&target, &report_path)
            .unwrap_or_else(|err| panic!("audit scaffold failed: {err}"));
        assert_eq!(result.name, "My-Plugin");
        assert_eq!(result.variant, ScaffoldVariant::Storage);
        assert_eq!(result.capabilities, vec!["display".to_owned()]);
        assert!(result.files.contains(&"src/config.rs".to_owned()));
        assert!(result.files.contains(&"resources/config.toml".to_owned()));
        assert!(result.files.contains(&"src/commands.rs".to_owned()));
        assert!(result.files.contains(&"src/events.rs".to_owned()));
        assert!(result.files.contains(&"src/storage.rs".to_owned()));
        assert!(result.files.contains(&"sim.toml".to_owned()));
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(
            result.diagnostics[0].code.as_deref(),
            Some("codegen.event_unsupported")
        );

        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("id = \"my_plugin\""));
        assert!(manifest.contains("capabilities = [\"registries\"]"));
        assert!(!manifest.contains("display"));

        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap_or_default();
        assert!(cargo.contains("serde ="));
        assert!(cargo.contains("toml ="));
        assert!(cargo.contains("rusqlite ="));
        assert!(cargo.contains("tag = \"v8.1.2\""));
        assert!(cargo.contains("rust-version = \"1.88\""));

        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(lib.contains("mod config;"));
        assert!(lib.contains("mod commands;"));
        assert!(lib.contains("mod events;"));
        assert!(lib.contains("mod storage;"));
        assert!(lib.contains("config::load_config(&raw)"));
        assert!(lib.contains("commands::register_commands(ctx)?;"));
        assert!(lib.contains("events::register_events(ctx);"));
        assert!(lib.contains("storage::schema_sql()"));
        assert!(!lib.contains("std::fs"));
        assert!(lib.contains("StateStore"));

        let readme = fs::read_to_string(target.join("README.md")).unwrap_or_default();
        assert!(readme.contains("Audit migration notes"));
        assert!(readme.contains("Clean-room"));
        assert!(readme.contains("zero upstream Java code"));
        assert!(readme.contains("Java files scanned: 4"));
        assert!(readme.contains("Scoreboard / BossBar -> DisplayHost"));

        let config = fs::read_to_string(target.join("resources/config.toml")).unwrap_or_default();
        assert!(config.contains("greeting"));
        let commands = fs::read_to_string(target.join("src/commands.rs")).unwrap_or_default();
        assert!(commands.contains("hello"));
        let storage = fs::read_to_string(target.join("src/storage.rs")).unwrap_or_default();
        assert!(storage.contains("CREATE TABLE IF NOT EXISTS stats"));
        let sim = fs::read_to_string(target.join("sim.toml")).unwrap_or_default();
        assert!(sim.contains("plugin_type = \"MyPlugin\""));
        assert_eq!(sim.matches("[[cases]]").count(), 4);
        assert!(sim.contains("name = \"permission_denied\""));
        assert!(sim.contains("name = \"permission_granted\""));
        assert!(sim.contains("name = \"lifecycle_reload\""));
        assert!(sim.contains("name = \"crash_persistence\""));
        assert!(sim.contains("cmd TestPlayer /hello"));
    }

    #[test]
    fn scaffold_from_report_with_variant_honors_overrides() {
        let temp = TempDir::new("override");
        let mut report = sample_report();
        report.plugin_name = None;
        let target = temp.path().join("chosen");
        let capabilities = vec!["effect".to_owned()];
        let result = scaffold_from_report_with_variant(
            &target,
            &report,
            Some("Chosen-Plugin"),
            Some(&capabilities),
            Some(ScaffoldVariant::Minimal),
        )
        .unwrap_or_else(|err| panic!("report scaffold failed: {err}"));
        assert_eq!(result.name, "Chosen-Plugin");
        assert_eq!(result.capabilities, vec!["effect".to_owned()]);
        assert_eq!(result.variant, ScaffoldVariant::Minimal);

        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("id = \"chosen_plugin\""));
        assert!(manifest.contains("capabilities = [\"registries\"]"));
        assert!(!manifest.contains("effect"));

        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap_or_default();
        assert!(cargo.contains("name = \"Chosen-Plugin\""));

        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(lib.contains("use sunrise_plugin_sdk::effect::EffectOwner;"));
        assert!(!lib.contains("StateStore"));
        assert!(!lib.contains("ctx.subscribe::<PlayerJoinEvent>"));

        let sim = fs::read_to_string(target.join("sim.toml")).unwrap_or_default();
        assert!(sim.contains("plugin_type = \"ChosenPlugin\""));
        assert!(sim.matches("[[cases]]").count() >= 3);
        assert!(sim.contains("name = \"permission_denied\""));
        assert!(sim.contains("name = \"permission_granted\""));
        assert!(sim.contains("name = \"lifecycle_reload\""));
        assert!(sim.contains("cmd TestPlayer /hello"));
    }

    #[test]
    fn scaffold_from_java_dir_audits_and_generates_crate() {
        let temp = TempDir::new("java-dir");
        let java_dir = temp.path().join("java-plugin");
        let resources = java_dir.join("src/main/resources");
        fs::create_dir_all(&resources).unwrap_or_default();
        fs::write(
            resources.join("plugin.yml"),
            "name: DemoPlugin\n\
             version: 1.0.0\n\
             main: com.example.Main\n\
             commands:\n\
             \x20 hello:\n\
             \x20   description: Greet a player\n",
        )
        .unwrap_or_default();
        let target = temp.path().join("out");
        let result = scaffold_from_java_dir(&target, &java_dir, None, None, None)
            .unwrap_or_else(|err| panic!("java dir scaffold failed: {err}"));
        assert_eq!(result.name, "DemoPlugin");
        assert_eq!(result.variant, ScaffoldVariant::Standard);
        assert!(result.files.contains(&"src/commands.rs".to_owned()));

        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("id = \"demoplugin\""));
        assert!(manifest.contains("capabilities = [\"registries\"]"));

        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(lib.contains("mod commands;"));
        assert!(lib.contains("commands::register_commands(ctx)?;"));

        let commands = fs::read_to_string(target.join("src/commands.rs")).unwrap_or_default();
        assert!(commands.contains("hello"));
    }

    #[test]
    fn scaffold_rejects_unknown_capabilities_and_non_empty_directories() {
        let temp = TempDir::new("reject");
        let target = temp.path().join("bad");
        let error = scaffold_plugin("bad-plugin", Some(&target), &["unknown".to_owned()])
            .err()
            .unwrap_or_default();
        assert!(error.contains("unknown capability 'unknown'"));
        assert!(!target.exists());

        let recipe_error = scaffold_plugin(
            "bad-plugin",
            Some(&target),
            &["crash_safe_persistence".to_owned()],
        )
        .err()
        .unwrap_or_default();
        assert!(recipe_error.contains("lookup-only"));

        let occupied = temp.path().join("occupied");
        fs::create_dir_all(&occupied).unwrap_or_default();
        fs::write(occupied.join("existing.txt"), "keep").unwrap_or_default();
        let error = scaffold_plugin("occupied", Some(&occupied), &[])
            .err()
            .unwrap_or_default();
        assert!(error.contains("already exists and is not empty"));
    }
}
