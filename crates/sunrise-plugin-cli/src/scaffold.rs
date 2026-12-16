//! Generates a standalone Sunrise SDK 8.1.2 plugin crate ready for `cargo test` and `.smod` packing.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::capabilities::{self, Capability};

const SDK_DEPENDENCY: &str = "sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }";
const NATIVE_GAME_VERSION: &str = "26.3";
const NATIVE_SUNRISE_REVISION: &str = "72f9a5b6c515ff687ef9df646bb2b897d59b4f8c";

const MIT_LICENSE: &str = "MIT License\n\nCopyright (c) 2026 Sunrise SDK Bridge contributors\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\"), to deal\nin the Software without restriction, including without limitation the rights\nto use, copy, modify, merge, publish, distribute, sublicense, and/or sell\ncopies of the Software, and to permit persons to whom the Software is\nfurnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all\ncopies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\nIMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\nFITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\nAUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\nLIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,\nOUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE\nSOFTWARE.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScaffoldVariant {
    Minimal,
    #[default]
    Standard,
    Storage,
}

impl ScaffoldVariant {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Standard => "standard",
            Self::Storage => "storage",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Ok(Self::Minimal),
            "standard" => Ok(Self::Standard),
            "storage" => Ok(Self::Storage),
            other => Err(format!(
                "unknown scaffold variant '{other}'; valid variants: minimal, standard, storage"
            )),
        }
    }
}

impl std::str::FromStr for ScaffoldVariant {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl std::fmt::Display for ScaffoldVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScaffoldResult {
    pub name: String,
    pub directory: String,
    pub capabilities: Vec<String>,
    pub variant: ScaffoldVariant,
    pub files: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AuditReport {
    #[serde(default)]
    plugin_name: Option<String>,
    #[serde(default)]
    java_files_scanned: usize,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    findings: Vec<AuditFinding>,
}

#[derive(Debug, Default, Deserialize)]
struct AuditFinding {
    #[serde(default)]
    java_api: String,
    #[serde(default)]
    sunrise_equivalent: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    occurrences: usize,
    #[serde(default)]
    note: String,
}

pub fn validate_plugin_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("plugin name must not be empty".to_owned());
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
    scaffold_plugin_inner(name, out_dir, selected, variant, None)
}

#[cfg(test)]
pub fn scaffold_from_audit(
    output_dir: &Path,
    audit_json_path: &Path,
) -> Result<ScaffoldResult, String> {
    scaffold_from_audit_with_variant(output_dir, audit_json_path, None)
}

pub fn scaffold_from_audit_with_variant(
    output_dir: &Path,
    audit_json_path: &Path,
    variant: Option<ScaffoldVariant>,
) -> Result<ScaffoldResult, String> {
    let raw = fs::read_to_string(audit_json_path)
        .map_err(|err| format!("failed to read {}: {err}", audit_json_path.display()))?;
    let report: AuditReport = serde_json::from_str(&raw)
        .map_err(|err| format!("invalid audit JSON in {}: {err}", audit_json_path.display()))?;
    let name = audit_plugin_name(&report, output_dir)?;
    let selected = audit_capabilities(&report);
    let variant = variant.unwrap_or_else(|| audit_variant(&report));
    let notes = render_audit_notes(&report);
    scaffold_plugin_inner(&name, Some(output_dir), &selected, variant, Some(&notes))
}

fn scaffold_plugin_inner(
    name: &str,
    out_dir: Option<&Path>,
    selected: &[String],
    variant: ScaffoldVariant,
    audit_notes: Option<&str>,
) -> Result<ScaffoldResult, String> {
    validate_plugin_name(name)?;
    let selected = normalize_capabilities(selected)?;
    let capabilities: Vec<&'static Capability> = selected
        .iter()
        .filter_map(|id| capabilities::find(id))
        .collect();

    let target = out_dir
        .filter(|path| !path.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(name));
    prepare_output_dir(&target)?;

    let struct_name = plugin_struct_name(name);
    let files = vec![
        "Cargo.toml".to_owned(),
        "sunrise-mod.toml".to_owned(),
        "src/lib.rs".to_owned(),
        "LICENSE".to_owned(),
        "README.md".to_owned(),
        "sim.toml".to_owned(),
    ];

    write_file(&target.join("Cargo.toml"), &render_cargo_toml(name))?;
    write_file(
        &target.join("sunrise-mod.toml"),
        &render_manifest(name, &selected),
    )?;
    write_file(
        &target.join("src/lib.rs"),
        &render_lib_rs(name, &struct_name, &capabilities, variant),
    )?;
    write_file(&target.join("LICENSE"), MIT_LICENSE)?;
    write_file(
        &target.join("README.md"),
        &render_readme(name, variant, audit_notes),
    )?;
    write_file(
        &target.join("sim.toml"),
        &render_sim_toml(name, &struct_name),
    )?;

    Ok(ScaffoldResult {
        name: name.to_owned(),
        directory: target.display().to_string(),
        capabilities: selected,
        variant,
        files,
    })
}

fn normalize_capabilities(selected: &[String]) -> Result<Vec<String>, String> {
    let mut normalized: Vec<String> = Vec::new();
    for raw in selected {
        let id = raw.trim();
        if id.is_empty() {
            return Err("empty capability id in capability list".to_owned());
        }
        if capabilities::find(id).is_none() {
            return Err(format!(
                "unknown capability '{id}'; valid capabilities: {}",
                capabilities::ids().join(", ")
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

fn render_cargo_toml(name: &str) -> String {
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
{SDK_DEPENDENCY}\n\
\n\
[lints.clippy]\n\
unwrap_used = \"deny\"\n\
expect_used = \"deny\"\n"
    )
}

fn render_manifest(name: &str, selected: &[String]) -> String {
    let id = name.replace('-', "_").to_ascii_lowercase();
    let caps = if selected.is_empty() {
        "[]".to_owned()
    } else {
        let items: Vec<String> = selected.iter().map(|id| format!("\"{id}\"")).collect();
        format!("[{}]", items.join(", "))
    };
    format!(
        "id = \"{id}\"\n\
name = \"{name}\"\n\
version = \"0.1.0\"\n\
description = \"A Sunrise Minecraft server plugin generated by sunrise-plugin\"\n\
license = \"MIT\"\n\
api = \"0.2\"\n\
side = \"server\"\n\
capabilities = {caps}\n\
\n\
[native]\n\
game = \"{NATIVE_GAME_VERSION}\"\n\
sunrise = \"{NATIVE_SUNRISE_REVISION}\"\n"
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

fn render_sim_toml(name: &str, struct_name: &str) -> String {
    let command = plugin_command_name(name);
    format!(
        "plugin_type = \"{struct_name}\"\n\
\n\
actions = [\n\
    \"join TestPlayer\",\n\
    \"cmd TestPlayer /{command}\",\n\
    \"assert_msg Hello, TestPlayer!\",\n\
    \"tick 5\",\n\
    \"quit TestPlayer\",\n\
]\n"
    )
}

fn render_lib_rs(
    name: &str,
    struct_name: &str,
    selected: &[&Capability],
    variant: ScaffoldVariant,
) -> String {
    let command_name = plugin_command_name(name);
    let has_storage = variant == ScaffoldVariant::Storage;
    let has_join_listener = variant != ScaffoldVariant::Minimal;
    let mut lines: Vec<String> = Vec::new();
    lines.push("#![forbid(unsafe_code)]".to_owned());
    lines.push(format!(
        "//! {name} - a Sunrise SDK 8.1.2 plugin generated by sunrise-plugin."
    ));
    lines.push(String::new());
    if has_storage {
        lines.push("use std::fs::File;".to_owned());
        lines.push("use std::io::Write;".to_owned());
        lines.push("use std::path::PathBuf;".to_owned());
        lines.push("use std::sync::{Arc, Mutex};".to_owned());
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
    if has_storage {
        lines.push("struct StateStore {".to_owned());
        lines.push("    path: PathBuf,".to_owned());
        lines.push("    dirty: bool,".to_owned());
        lines.push("    value: u64,".to_owned());
        lines.push("    error: Option<SdkError>,".to_owned());
        lines.push("}".to_owned());
        lines.push(String::new());
        lines.push("impl StateStore {".to_owned());
        lines.push("    fn new() -> Self {".to_owned());
        lines.push("        Self {".to_owned());
        lines.push("            path: PathBuf::new(),".to_owned());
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
        lines.push("    fn flush(&mut self) -> SdkResult<()> {".to_owned());
        lines.push("        if !self.dirty {".to_owned());
        lines.push("            return Ok(());".to_owned());
        lines.push("        }".to_owned());
        lines.push("        if let Some(parent) = self.path.parent() {".to_owned());
        lines.push(
            "            std::fs::create_dir_all(parent).map_err(|err| SdkError::PluginError(err.to_string()))?;"
                .to_owned(),
        );
        lines.push("        }".to_owned());
        lines.push("        let tmp = self.path.with_extension(\"tmp\");".to_owned());
        lines.push(
            "        let payload = format!(\"{{\\\"value\\\":{}}}\", self.value);".to_owned(),
        );
        lines.push(
            "        let mut file = File::create(&tmp).map_err(|err| SdkError::PluginError(err.to_string()))?;"
                .to_owned(),
        );
        lines.push(
            "        file.write_all(payload.as_bytes()).and_then(|()| file.sync_all()).map_err(|err| SdkError::PluginError(err.to_string()))?;"
                .to_owned(),
        );
        lines.push(
            "        std::fs::rename(&tmp, &self.path).map_err(|err| SdkError::PluginError(err.to_string()))?;"
                .to_owned(),
        );
        lines.push("        self.dirty = false;".to_owned());
        lines.push("        Ok(())".to_owned());
        lines.push("    }".to_owned());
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
    if has_storage {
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
    if has_storage {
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
    if has_storage {
        lines.push("        {".to_owned());
        lines.push("            let mut store = self".to_owned());
        lines.push("                .store".to_owned());
        lines.push("                .lock()".to_owned());
        lines.push(
            "                .map_err(|_| SdkError::PluginError(\"state store lock poisoned\".to_owned()))?;"
                .to_owned(),
        );
        lines.push("            store.path = ctx.data_dir().join(\"state.json\");".to_owned());
        lines.push("        }".to_owned());
        lines.push("        let store = Arc::clone(&self.store);".to_owned());
        lines.push(
            "        ctx.subscribe::<PlayerQuitEvent>(EventPriority::Normal, move |_event, _server| {"
                .to_owned(),
        );
        lines.push("            if let Ok(mut store) = store.lock() {".to_owned());
        lines.push("                store.mark_dirty();".to_owned());
        lines.push("                if let Err(err) = store.flush() {".to_owned());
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
    lines.push("        ctx.register_command(".to_owned());
    lines.push(format!(
        "            CommandSpec::new(COMMAND_NAME).description(\"Greets the command sender\").usage(\"/{command_name}\"),"
    ));
    lines.push("            Box::new(|ctx, _server, sink| {".to_owned());
    lines.push(
        "                sink.send_message(&format!(\"Hello, {}!\", ctx.actor.name()));".to_owned(),
    );
    lines.push("                CommandResult::Ok(Some(\"ok\".to_owned()))".to_owned());
    lines.push("            }),".to_owned());
    lines.push("        )?;".to_owned());
    lines.push("        ctx.logger().info(PLUGIN_NAME, \"enabled\");".to_owned());
    lines.push("        Ok(())".to_owned());
    lines.push("    }".to_owned());
    lines.push(String::new());
    lines.push(
        "    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {".to_owned(),
    );
    if selected.is_empty() && !has_storage {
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
    if has_storage {
        lines.push("        let flush_error = match self.store.lock() {".to_owned());
        lines.push("            Ok(mut store) => {".to_owned());
        lines.push("                if let Err(err) = store.flush() {".to_owned());
        lines.push("                    store.error = Some(err);".to_owned());
        lines.push("                }".to_owned());
        lines.push("                store.error.take()".to_owned());
        lines.push("            }".to_owned());
        lines.push(
            "            Err(_) => Some(SdkError::PluginError(\"state store lock poisoned\".to_owned())),"
                .to_owned(),
        );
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

fn audit_plugin_name(report: &AuditReport, output_dir: &Path) -> Result<String, String> {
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

fn audit_capabilities(report: &AuditReport) -> Vec<String> {
    let mappings: [(&str, &str); 15] = [
        ("displayhost", "display"),
        ("scoreboard", "display"),
        ("bossbar", "display"),
        ("effecthost", "effect"),
        ("spawnparticle", "effect"),
        ("playsound", "effect"),
        ("inventorytxhost", "inventory_tx"),
        ("networkhost", "network"),
        ("hologramhost", "hologram"),
        ("textdisplay", "hologram"),
        ("customentityhost", "custom_entity"),
        ("advancementhost", "advancement"),
        ("loothost", "loot"),
        ("enchantmenthost", "enchantment"),
        ("worlduuid", "chunk_world"),
    ];
    let mut selected: Vec<String> = Vec::new();
    for finding in &report.findings {
        let haystack = format!(
            "{} {} {}",
            finding.java_api, finding.sunrise_equivalent, finding.note
        )
        .to_ascii_lowercase();
        for (needle, id) in mappings {
            if haystack.contains(needle)
                && capabilities::find(id).is_some()
                && !selected.iter().any(|existing| existing == id)
            {
                selected.push(id.to_owned());
            }
        }
        if (haystack.contains("batchhost") || haystack.contains("atomic block"))
            && !selected.iter().any(|existing| existing == "batch")
        {
            selected.push("batch".to_owned());
        }
        if (haystack.contains("chunkworldhost")
            || haystack.contains("chunk ticket")
            || haystack.contains("world lifecycle"))
            && !selected.iter().any(|existing| existing == "chunk_world")
        {
            selected.push("chunk_world".to_owned());
        }
    }
    selected
}

fn audit_variant(report: &AuditReport) -> ScaffoldVariant {
    let has_persistence = report.findings.iter().any(|finding| {
        let haystack = format!(
            "{} {} {}",
            finding.java_api, finding.sunrise_equivalent, finding.note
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

fn render_audit_notes(report: &AuditReport) -> String {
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
                finding.status,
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
        assert_eq!(
            result.files,
            vec![
                "Cargo.toml",
                "sunrise-mod.toml",
                "src/lib.rs",
                "LICENSE",
                "README.md",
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
        assert!(manifest.contains("capabilities = [\"display\", \"effect\"]"));
        assert!(manifest.contains("license = \"MIT\""));
        assert!(manifest.contains("[native]"));
        assert!(manifest.contains("game = \"26.3\""));
        assert!(manifest.contains(NATIVE_SUNRISE_REVISION));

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
        assert!(readme.contains("Clean-room notice"));

        let sim = fs::read_to_string(target.join("sim.toml")).unwrap_or_default();
        assert!(sim.contains("join TestPlayer"));
        assert!(sim.contains("cmd TestPlayer /test_plugin"));
        assert!(sim.contains("assert_msg Hello, TestPlayer!"));
        assert!(sim.contains("quit TestPlayer"));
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
        assert!(manifest.contains("capabilities = []"));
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
            if expected_storage {
                assert!(lib.contains("PlayerQuitEvent"));
                assert!(lib.contains("sync_all()"));
                assert!(lib.contains("rename("));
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
        let report = r#"{
  "plugin_name": "My Plugin",
  "java_files_scanned": 4,
  "commands": ["hello"],
  "permissions": ["my.plugin.use"],
  "findings": [
    {"java_api": "Scoreboard / BossBar", "sunrise_equivalent": "DisplayHost", "status": "bridge-gap", "occurrences": 2, "note": "Use DisplayHost."},
    {"java_api": "PersistentDataContainer / NBT", "sunrise_equivalent": "NbtCompound / crash_safe_persistence", "status": "recipe", "occurrences": 1, "note": "Use crash_safe_persistence."}
  ]
}"#;
        fs::write(&report_path, report).unwrap_or_default();
        let target = temp.path().join("my-plugin");
        let result = scaffold_from_audit(&target, &report_path)
            .unwrap_or_else(|err| panic!("audit scaffold failed: {err}"));
        assert_eq!(result.name, "My-Plugin");
        assert_eq!(result.variant, ScaffoldVariant::Storage);
        assert!(result.capabilities.contains(&"display".to_owned()));
        let readme = fs::read_to_string(target.join("README.md")).unwrap_or_default();
        assert!(readme.contains("Audit migration notes"));
        assert!(readme.contains("java_files_scanned") || readme.contains("Java files scanned: 4"));
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(lib.contains("StateStore"));
        assert!(lib.contains("use sunrise_plugin_sdk::display::DisplayOwner;"));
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

        let occupied = temp.path().join("occupied");
        fs::create_dir_all(&occupied).unwrap_or_default();
        fs::write(occupied.join("existing.txt"), "keep").unwrap_or_default();
        let error = scaffold_plugin("occupied", Some(&occupied), &[])
            .err()
            .unwrap_or_default();
        assert!(error.contains("already exists and is not empty"));
    }
}
