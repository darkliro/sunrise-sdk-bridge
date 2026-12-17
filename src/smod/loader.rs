//! Source-build harness generation for `.smod` plugins.
//!
//! Prebuilt `cdylib` artifacts are never loaded here: a validated source tree is wired into a
//! standalone bridge harness that registers the plugin with [`BridgeMod`], boots it through
//! `mod_api::testing::FakeHost`, and tears it down cleanly.

use std::fs;
use std::path::{Path, PathBuf};

use super::package::{
    CargoPluginInfo, SmodDiagnostic, SmodManifest, cargo_dependency_fields,
    parse_cargo_plugin_info, validate_smod_directory,
};

/// Planned source-build harness for one `.smod` plugin source tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmodLoadPlan {
    pub manifest: SmodManifest,
    pub package_name: String,
    pub crate_ident: String,
    pub plugin_type: String,
    pub source_dir: PathBuf,
    pub out_dir: PathBuf,
    pub harness_manifest: PathBuf,
    pub harness_main: PathBuf,
    pub generated_files: Vec<PathBuf>,
}

/// Validate an `.smod` source directory and generate a bridge-runtime source-build harness.
///
/// Refuses invalid/missing manifests, path traversal/symlinks, invalid plugin type paths, and
/// `cdylib`-only crates that cannot be linked as a Rust library.
pub fn prepare_source_harness(
    smod_dir: &Path,
    plugin_type: &str,
    out_dir: &Path,
) -> Result<SmodLoadPlan, Vec<SmodDiagnostic>> {
    let report = validate_smod_directory(smod_dir);
    let manifest = report.into_result()?;

    let plugin_type = plugin_type.trim();
    validate_plugin_type(plugin_type)?;

    let cargo_path = smod_dir.join("Cargo.toml");
    let cargo_text = fs::read_to_string(&cargo_path).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_CARGO_TOML_READ",
            "Cargo.toml",
            format!("failed to read {}: {error}", cargo_path.display()),
        )]
    })?;
    let plugin = parse_cargo_plugin_info(&cargo_text)?;
    if !valid_rust_ident(&plugin.crate_ident) {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_CARGO_LIB_NAME",
            "Cargo.toml",
            format!(
                "plugin library crate identifier {:?} cannot be imported by the harness",
                plugin.crate_ident
            ),
        )]);
    }

    let source_dir = fs::canonicalize(smod_dir).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_SOURCE_DIR",
            smod_dir.display().to_string(),
            format!("failed to resolve smod source directory: {error}"),
        )]
    })?;

    let bridge_root = resolve_bridge_root()?;
    let (bridge_dep, mod_api_dep) = resolve_bridge_dependencies(&bridge_root)?;

    prepare_harness_dir(out_dir)?;

    let plugin_use_path = plugin_use_path(&plugin.crate_ident, plugin_type);
    let harness_manifest = out_dir.join("Cargo.toml");
    let harness_main = out_dir.join("src").join("main.rs");
    if let Some(parent) = harness_main.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_HARNESS_WRITE",
            parent.display().to_string(),
            format!("failed to create harness src directory: {error}"),
        )]);
    }

    let cargo_toml = render_harness_cargo_toml(&plugin, &source_dir, &bridge_dep, &mod_api_dep);
    let main_rs = render_harness_main(&manifest, &plugin, &plugin_use_path, plugin_type);

    write_harness_file(&harness_manifest, &cargo_toml)?;
    write_harness_file(&harness_main, &main_rs)?;

    Ok(SmodLoadPlan {
        manifest,
        package_name: plugin.package_name,
        crate_ident: plugin.crate_ident,
        plugin_type: plugin_type.to_owned(),
        source_dir,
        out_dir: out_dir.to_path_buf(),
        harness_manifest: harness_manifest.clone(),
        harness_main: harness_main.clone(),
        generated_files: vec![harness_manifest, harness_main],
    })
}

fn prepare_harness_dir(out_dir: &Path) -> Result<(), Vec<SmodDiagnostic>> {
    if let Ok(metadata) = fs::symlink_metadata(out_dir) {
        if metadata.file_type().is_symlink() {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                out_dir.display().to_string(),
                "harness output directory must not be a symbolic link",
            )]);
        }
        if !metadata.is_dir() {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_NOT_DIRECTORY",
                out_dir.display().to_string(),
                "harness output path is not a directory",
            )]);
        }
        return Ok(());
    }
    fs::create_dir_all(out_dir).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_HARNESS_CREATE_DIR",
            out_dir.display().to_string(),
            format!("failed to create harness output directory: {error}"),
        )]
    })
}

fn write_harness_file(path: &Path, content: &str) -> Result<(), Vec<SmodDiagnostic>> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_SYMLINK",
            path.display().to_string(),
            "refusing to overwrite a non-regular or symlinked harness file",
        )]);
    }
    fs::write(path, content).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_HARNESS_WRITE",
            path.display().to_string(),
            format!("failed to write harness file: {error}"),
        )]
    })
}

fn resolve_bridge_root() -> Result<PathBuf, Vec<SmodDiagnostic>> {
    let candidate = std::env::var_os("SUNRISE_SDK_BRIDGE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let root = fs::canonicalize(&candidate).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_BRIDGE_ROOT",
            candidate.display().to_string(),
            format!("unable to resolve sunrise-sdk-bridge root: {error}"),
        )]
    })?;
    Ok(root)
}

fn resolve_bridge_dependencies(
    bridge_root: &Path,
) -> Result<(PathBuf, String), Vec<SmodDiagnostic>> {
    let cargo_path = bridge_root.join("Cargo.toml");
    let text = fs::read_to_string(&cargo_path).map_err(|error| {
        vec![SmodDiagnostic::new(
            "E_SMOD_BRIDGE_CARGO",
            cargo_path.display().to_string(),
            format!("failed to read bridge Cargo.toml: {error}"),
        )]
    })?;
    let fields = cargo_dependency_fields(&text, "sunrise-mod-api").ok_or_else(|| {
        vec![SmodDiagnostic::new(
            "E_SMOD_BRIDGE_DEPENDENCY",
            cargo_path.display().to_string(),
            "bridge Cargo.toml does not declare a path or git dependency for sunrise-mod-api",
        )]
    })?;
    let bridge_dep = bridge_root.to_path_buf();
    if let Some((_, path)) = fields.iter().find(|(key, _)| key == "path") {
        let mod_api_dep = resolve_relative(bridge_root, path);
        let mod_api_dep = fs::canonicalize(&mod_api_dep).map_err(|error| {
            vec![SmodDiagnostic::new(
                "E_SMOD_BRIDGE_DEPENDENCY",
                mod_api_dep.display().to_string(),
                format!("unable to resolve sunrise-mod-api path dependency: {error}"),
            )]
        })?;
        return Ok((
            bridge_dep,
            format!(
                "path = \"{}\"",
                escape_toml_string(&mod_api_dep.display().to_string())
            ),
        ));
    }
    let git = fields
        .iter()
        .find(|(key, _)| key == "git")
        .map(|(_, value)| value)
        .ok_or_else(|| {
            vec![SmodDiagnostic::new(
                "E_SMOD_BRIDGE_DEPENDENCY",
                cargo_path.display().to_string(),
                "sunrise-mod-api dependency has neither path nor git",
            )]
        })?;
    let mut spec = format!("git = \"{}\"", escape_toml_string(git));
    for selector in ["rev", "tag", "branch"] {
        if let Some((_, value)) = fields.iter().find(|(key, _)| key == selector) {
            spec.push_str(&format!(", {selector} = \"{}\"", escape_toml_string(value)));
        }
    }
    Ok((bridge_dep, spec))
}

fn resolve_relative(base: &Path, path: &str) -> PathBuf {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    }
}

fn validate_plugin_type(plugin_type: &str) -> Result<(), Vec<SmodDiagnostic>> {
    if plugin_type.is_empty() {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_PLUGIN_TYPE",
            "plugin_type",
            "plugin_type must not be empty",
        )]);
    }
    for segment in plugin_type.split("::") {
        if segment.is_empty() || !valid_rust_ident(segment) {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_PLUGIN_TYPE",
                "plugin_type",
                format!(
                    "plugin_type {plugin_type:?} is not a valid Rust type path (bad segment {segment:?})"
                ),
            )]);
        }
    }
    Ok(())
}

fn valid_rust_ident(segment: &str) -> bool {
    let mut chars = segment.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return false;
    }
    !matches!(
        segment,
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
    )
}

fn plugin_use_path(crate_ident: &str, plugin_type: &str) -> String {
    if plugin_type
        .split("::")
        .next()
        .is_some_and(|first| first == crate_ident)
    {
        plugin_type.to_owned()
    } else {
        format!("{crate_ident}::{plugin_type}")
    }
}

fn render_harness_cargo_toml(
    plugin: &CargoPluginInfo,
    source_dir: &Path,
    bridge_dep: &Path,
    mod_api_dep: &str,
) -> String {
    let package = escape_toml_string(&plugin.package_name);
    let plugin_path = escape_toml_string(&source_dir.display().to_string());
    let bridge_path = escape_toml_string(&bridge_dep.display().to_string());
    let mod_api_spec = mod_api_dep;
    format!(
        "[package]\n\
name = \"sunrise-sdk-bridge-source-harness\"\n\
version = \"0.1.0\"\n\
edition = \"2024\"\n\
publish = false\n\
\n\
[[bin]]\n\
name = \"smod-source-harness\"\n\
path = \"src/main.rs\"\n\
\n\
[workspace]\n\
\n\
[dependencies]\n\
{crate_ident} = {{ package = \"{package}\", path = \"{plugin_path}\" }}\n\
sunrise-sdk-bridge = {{ path = \"{bridge_path}\" }}\n\
sunrise-mod-api = {{ {mod_api_spec}, features = [\"testing\"] }}\n",
        crate_ident = plugin.crate_ident,
    )
}

fn render_harness_main(
    manifest: &SmodManifest,
    plugin: &CargoPluginInfo,
    plugin_use_path: &str,
    plugin_type: &str,
) -> String {
    let plugin_id = rust_string_literal(&manifest.id);
    let plugin_type_display = rust_string_literal(plugin_type);
    let package_name = rust_string_literal(&plugin.package_name);
    let plugin_version = rust_string_literal(&plugin.version);
    format!(
        r##"#![forbid(unsafe_code)]

use mod_api::testing::{{FakeHost, with_mods}};
use sunrise_sdk_bridge::BridgeMod;
use {plugin_use_path} as PluginType;

const PLUGIN_ID: &str = {plugin_id};
const PLUGIN_TYPE: &str = {plugin_type_display};
const PACKAGE_NAME: &str = {package_name};
const PACKAGE_VERSION: &str = {plugin_version};

fn lifecycle() -> mod_api::LifecycleContext {{
    mod_api::__private::built::LifecycleContext {{
        authority: mod_api::Authority::IntegratedServer,
        epoch: mod_api::WorldEpoch::new(1),
        tick: mod_api::TickId::new(1),
    }}
    .into()
}}

fn main() {{
    let data_dir = std::env::temp_dir().join(format!(
        "sunrise-sdk-bridge-source-harness-{{}}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&data_dir);
    if let Err(error) = std::fs::create_dir_all(&data_dir) {{
        eprintln!("failed to create harness data dir: {{error}}");
        std::process::exit(1);
    }}

    let bridge = BridgeMod::with_data_dir(&data_dir);
    let plugin = PluginType::new();
    {{
        let mut state = bridge.state();
        if state.plugins.register(Box::new(plugin)).is_err() {{
            eprintln!("plugin registration failed for {{PLUGIN_ID}}");
            let _ = std::fs::remove_dir_all(&data_dir);
            std::process::exit(1);
        }}
    }}

    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(PLUGIN_ID, Box::new(bridge))].into();
    let lifecycle = lifecycle();
    let mut booted = false;
    with_mods(mods, || {{
        let mut host = FakeHost::new();
        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {{
                world_running: true,
            }},
        );
        {{
            let state = handle.state();
            booted = state.booted;
        }}
        if booted {{
            mod_api::dispatch_server_stopping(&mut host, true);
        }}
    }});

    let _ = std::fs::remove_dir_all(&data_dir);
    if !booted {{
        eprintln!(
            "bridge did not boot {{PLUGIN_ID}} ({{PACKAGE_NAME}} {{PACKAGE_VERSION}}, {{PLUGIN_TYPE}})"
        );
        std::process::exit(1);
    }}
    println!(
        "smod source harness ok: {{PLUGIN_ID}} ({{PACKAGE_NAME}} {{PACKAGE_VERSION}}, {{PLUGIN_TYPE}})"
    );
}}
"##
    )
}

fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn rust_string_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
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
