//! Generates a standalone Sunrise SDK 8.1.2 plugin crate ready for `cargo test` and `.smod` packing.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::capabilities::{self, Capability};

const SDK_DEPENDENCY: &str = "sunrise-plugin-sdk = { git = \"https://github.com/darkliro/sunrise-plugin-sdk\", tag = \"v8.1.2\" }";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScaffoldResult {
    pub name: String,
    pub directory: String,
    pub capabilities: Vec<String>,
    pub files: Vec<String>,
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

pub fn scaffold_plugin(
    name: &str,
    out_dir: Option<&Path>,
    selected: &[String],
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
    ];

    write_file(&target.join("Cargo.toml"), &render_cargo_toml(name))?;
    write_file(
        &target.join("sunrise-mod.toml"),
        &render_manifest(name, &selected),
    )?;
    write_file(
        &target.join("src/lib.rs"),
        &render_lib_rs(name, &struct_name, &capabilities),
    )?;

    Ok(ScaffoldResult {
        name: name.to_owned(),
        directory: target.display().to_string(),
        capabilities: selected,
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
api = \"0.2\"\n\
side = \"server\"\n\
capabilities = {caps}\n"
    )
}

fn render_lib_rs(name: &str, struct_name: &str, selected: &[&Capability]) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("#![forbid(unsafe_code)]".to_owned());
    lines.push(format!(
        "//! {name} - a Sunrise SDK 8.1.2 plugin generated by sunrise-plugin."
    ));
    lines.push(String::new());
    lines.push("use sunrise_plugin_sdk::prelude::*;".to_owned());
    for capability in selected {
        lines.push(format!("use {};", capability.owner_path));
    }
    lines.push(String::new());
    lines.push(format!("pub const PLUGIN_NAME: &str = \"{name}\";"));
    lines.push(String::new());
    lines.push("#[must_use]".to_owned());
    lines.push("pub fn plugin_meta() -> PluginMeta {".to_owned());
    lines.push("    PluginMeta::new(PLUGIN_NAME, env!(\"CARGO_PKG_VERSION\"))".to_owned());
    lines.push("        .with_api_version(ApiVersion::new(8, 0))".to_owned());
    lines.push("}".to_owned());
    lines.push(String::new());
    lines.push(format!("pub struct {struct_name} {{"));
    lines.push("    meta: PluginMeta,".to_owned());
    for capability in selected {
        lines.push(format!(
            "    {}: Option<{}>,",
            owner_field(capability),
            capability.owner_type
        ));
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
    lines.push("        ctx.logger().info(PLUGIN_NAME, \"enabled\");".to_owned());
    lines.push("        Ok(())".to_owned());
    lines.push("    }".to_owned());
    lines.push(String::new());
    lines.push(
        "    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {".to_owned(),
    );
    if selected.is_empty() {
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
    lines.push("        ctx.logger().info(PLUGIN_NAME, \"disabled\");".to_owned());
    lines.push("        Ok(())".to_owned());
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
        assert_eq!(
            result.files,
            vec!["Cargo.toml", "sunrise-mod.toml", "src/lib.rs"]
        );

        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap_or_default();
        assert!(cargo.contains("name = \"test-plugin\""));
        assert!(cargo.contains("crate-type = [\"cdylib\", \"rlib\"]"));
        assert!(cargo.contains("[workspace]"));
        assert!(cargo.contains("tag = \"v8.1.2\""));
        assert!(cargo.contains("rust-version = \"1.88\""));

        let manifest = fs::read_to_string(target.join("sunrise-mod.toml")).unwrap_or_default();
        assert!(manifest.contains("id = \"test_plugin\""));
        assert!(manifest.contains("side = \"server\""));
        assert!(manifest.contains("capabilities = [\"display\", \"effect\"]"));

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
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap_or_default();
        assert!(!lib.contains("_owner: Option<"));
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
