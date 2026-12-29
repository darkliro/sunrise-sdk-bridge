//! Strict `sunrise-server.toml` manifest validation and `server-build` command.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_PLUGINS: usize = 64;
const SUPPORTED_MINECRAFT: &str = "26.3";
const SUPPORTED_TARGETS: [&str; 2] = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"];
const GENERATOR: &str = concat!("sunrise-plugin ", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerBuildManifest {
    pub schema: u32,
    pub server: ServerSection,
    pub bridge: BridgeSection,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
    pub panel: PanelSection,
    pub security: SecuritySection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerSection {
    pub version: String,
    pub channel: String,
    #[serde(default)]
    pub commit: String,
    pub minecraft: String,
    pub target: String,
    pub profile: String,
    pub game_files: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeSection {
    pub version: String,
    pub sdk: String,
    pub source: String,
    #[serde(default)]
    pub commit: String,
    pub sha256: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEntry {
    pub id: String,
    pub version: String,
    pub source: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub commit: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelSection {
    pub include: bool,
    pub version: String,
    pub profile: String,
    pub bind: String,
    pub tls: String,
    #[serde(default)]
    pub allow_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecuritySection {
    pub require_signatures: bool,
    pub require_sha256: bool,
    pub allow_wasm: bool,
    pub provenance: String,
    pub sbom: bool,
    pub signers: Vec<String>,
    #[serde(default)]
    pub offline: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
    pub code: String,
    pub message: String,
}

impl Issue {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct LockSummary {
    status: String,
    expected_manifest_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Plan {
    ok: bool,
    generator: String,
    schema: u32,
    manifest_sha256: String,
    server: ServerSection,
    bridge: BridgeSection,
    plugins: Vec<PluginEntry>,
    selected_plugins: Vec<String>,
    disabled_plugins: Vec<String>,
    panel: PanelSection,
    security: SecuritySection,
    lock: LockSummary,
    checksums: serde_json::Value,
    warnings: Vec<Issue>,
}

#[derive(Debug, Default)]
struct CliOptions {
    manifest: Option<String>,
    validate_only: bool,
    plan: bool,
    emit_project: Option<String>,
    no_compile: bool,
    release: bool,
    relock: bool,
    lock: Option<String>,
    artifacts: Option<String>,
    json: bool,
}

struct Failure {
    code: String,
    message: String,
    exit_code: u8,
    warnings: Vec<Issue>,
}

impl Failure {
    fn policy(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            exit_code: 2,
            warnings: Vec::new(),
        }
    }

    fn wasm(message: impl Into<String>) -> Self {
        Self {
            code: "E_WASM_FORBIDDEN".to_owned(),
            message: message.into(),
            exit_code: 5,
            warnings: Vec::new(),
        }
    }

    fn io(message: impl Into<String>) -> Self {
        Self {
            code: "E_IO".to_owned(),
            message: message.into(),
            exit_code: 3,
            warnings: Vec::new(),
        }
    }
}

pub fn run_cli(args: &[String]) -> Result<ExitCode, String> {
    let options = match parse_args(args)? {
        Some(options) => options,
        None => {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        }
    };
    let emit_machine_error =
        options.json || options.plan || options.validate_only || options.emit_project.is_some();
    match run(&options) {
        Ok(plan) => {
            print_json(&plan)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => {
            let exit = ExitCode::from(failure.exit_code);
            for warning in &failure.warnings {
                eprintln!(
                    "sunrise-plugin: warning {}: {}",
                    warning.code, warning.message
                );
            }
            let report = json!({
                "ok": false,
                "errors": [{"code": failure.code, "message": failure.message}],
                "warnings": failure.warnings,
            });
            if emit_machine_error {
                print_json(&report)?;
            }
            eprintln!("sunrise-plugin: {}: {}", failure.code, failure.message);
            Ok(exit)
        }
    }
}

fn parse_args(args: &[String]) -> Result<Option<CliOptions>, String> {
    let mut options = CliOptions::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--validate-only" => options.validate_only = true,
            "--plan" => options.plan = true,
            "--no-compile" => options.no_compile = true,
            "--release" => options.release = true,
            "--relock" => options.relock = true,
            "--json" => options.json = true,
            "--manifest" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--manifest requires a path".to_owned())?;
                options.manifest = Some(value.clone());
            }
            "--emit-project" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--emit-project requires a directory".to_owned())?;
                options.emit_project = Some(value.clone());
            }
            "--lock" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--lock requires a path".to_owned())?;
                options.lock = Some(value.clone());
            }
            "--artifacts" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--artifacts requires a directory".to_owned())?;
                options.artifacts = Some(value.clone());
            }
            other => {
                if let Some(value) = other.strip_prefix("--manifest=") {
                    options.manifest = Some(value.to_owned());
                } else if let Some(value) = other.strip_prefix("--emit-project=") {
                    options.emit_project = Some(value.to_owned());
                } else if let Some(value) = other.strip_prefix("--lock=") {
                    options.lock = Some(value.to_owned());
                } else if let Some(value) = other.strip_prefix("--artifacts=") {
                    options.artifacts = Some(value.to_owned());
                } else if other.starts_with('-') {
                    return Err(format!("unknown option '{other}'"));
                } else if options.manifest.is_none() {
                    options.manifest = Some(other.to_owned());
                } else {
                    return Err(format!("unexpected argument '{other}'"));
                }
            }
        }
        index += 1;
    }
    if options.manifest.is_none() {
        return Err("server-build requires <manifest>".to_owned());
    }
    Ok(Some(options))
}

fn print_usage() {
    println!(
        "sunrise-plugin server-build <manifest> [--validate-only|--plan] [--emit-project <dir>] [--no-compile]"
    );
}

fn run(options: &CliOptions) -> Result<serde_json::Value, Failure> {
    let manifest_path = PathBuf::from(options.manifest.as_deref().unwrap_or_default());
    let bytes = fs::read(&manifest_path).map_err(|err| {
        Failure::io(format!(
            "failed to read manifest {}: {err}",
            manifest_path.display()
        ))
    })?;
    let manifest_sha256 = sha256_hex(&bytes);
    let text = String::from_utf8(bytes).map_err(|err| {
        Failure::policy("E_MANIFEST_SCHEMA", format!("manifest is not UTF-8: {err}"))
    })?;
    let issues = validate_manifest_text(&text, options.release);
    let mut warnings = Vec::new();
    let mut fatal_wasm = false;
    let mut fatal_policy = false;
    for issue in &issues {
        if issue.code == "E_WASM_FORBIDDEN" {
            fatal_wasm = true;
        } else if issue.code == "W_PANEL_PUBLIC" {
            warnings.push(issue.clone());
        } else {
            fatal_policy = true;
        }
    }
    if fatal_wasm {
        let mut failure = Failure::wasm(
            issues
                .iter()
                .find(|issue| issue.code == "E_WASM_FORBIDDEN")
                .map(|issue| issue.message.clone())
                .unwrap_or_else(|| "WASM is forbidden".to_owned()),
        );
        failure.warnings = warnings;
        return Err(failure);
    }
    if fatal_policy {
        let first = issues
            .iter()
            .find(|issue| issue.code != "W_PANEL_PUBLIC")
            .expect("fatal_policy implies an error");
        let mut failure = Failure::policy(&first.code, first.message.clone());
        failure.warnings = warnings;
        return Err(failure);
    }
    let manifest: ServerBuildManifest = toml::from_str(&text).map_err(|err| {
        let mut failure = Failure::policy("E_MANIFEST_SCHEMA", format!("invalid manifest: {err}"));
        failure.warnings = warnings.clone();
        failure
    })?;

    let lock_path = options
        .lock
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("sunrise-server.lock")
        });
    let lock = check_lock(
        &lock_path,
        &manifest_sha256,
        options.release,
        options.relock,
    )
    .map_err(|mut failure| {
        failure.warnings = warnings.clone();
        failure
    })?;

    if let Some(artifacts_dir) = options.artifacts.as_deref() {
        verify_artifacts(Path::new(artifacts_dir), &manifest).map_err(|mut failure| {
            failure.warnings = warnings.clone();
            failure
        })?;
    }

    let plan = build_plan(&manifest, manifest_sha256, lock, warnings.clone());
    let plan_value = serde_json::to_value(&plan)
        .map_err(|err| Failure::io(format!("failed to serialize build plan: {err}")))?;
    if let Some(dir) = options.emit_project.as_deref() {
        let emitted = emit_project(Path::new(dir), &manifest, &plan, options.no_compile).map_err(
            |mut failure| {
                failure.warnings = warnings;
                failure
            },
        )?;
        let mut value = plan_value;
        value["emitted"] = emitted;
        return Ok(value);
    }
    Ok(plan_value)
}

#[cfg(test)]
pub fn parse_manifest(text: &str) -> Result<ServerBuildManifest, Issue> {
    let issues = validate_manifest_text(text, false);
    if let Some(issue) = issues
        .into_iter()
        .find(|issue| issue.code != "W_PANEL_PUBLIC")
    {
        return Err(issue);
    }
    toml::from_str(text).map_err(|err| {
        Issue::new(
            "E_MANIFEST_SCHEMA",
            format!("invalid manifest near line/column: {err}"),
        )
    })
}

pub fn validate_manifest_text(text: &str, release: bool) -> Vec<Issue> {
    let mut issues = Vec::new();
    if text.contains("wasm32-")
        || text.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("[wasm") || trimmed.starts_with("[[wasm")
        })
    {
        issues.push(Issue::new(
            "E_WASM_FORBIDDEN",
            "WASM targets and [wasm] tables are not allowed in a Sunrise server build manifest",
        ));
    }
    let manifest: ServerBuildManifest = match toml::from_str(text) {
        Ok(manifest) => manifest,
        Err(err) => {
            issues.push(Issue::new(
                "E_MANIFEST_SCHEMA",
                format!("invalid manifest: {err}"),
            ));
            return issues;
        }
    };
    if manifest.schema != 1 {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            format!("schema must be 1, got {}", manifest.schema),
        ));
    }
    validate_server(&manifest.server, &mut issues);
    validate_bridge(&manifest.bridge, &mut issues);
    validate_plugins(&manifest.plugins, release, &mut issues);
    validate_panel(&manifest.panel, &mut issues);
    validate_security(&manifest.security, &mut issues);
    if manifest.panel.allow_public {
        issues.push(Issue::new(
            "W_PANEL_PUBLIC",
            "panel.allow_public is enabled; build emits a public panel warning",
        ));
    }
    issues
}

fn validate_server(server: &ServerSection, issues: &mut Vec<Issue>) {
    if !matches!(server.channel.as_str(), "stable" | "pinned" | "nightly") {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            format!(
                "server.channel '{}' is not stable|pinned|nightly",
                server.channel
            ),
        ));
    }
    let version_ok = if server.channel == "pinned" && is_commit_hex(&server.version) {
        true
    } else {
        server
            .version
            .strip_prefix('v')
            .is_some_and(is_exact_semver)
    };
    if !version_ok || server.version.eq_ignore_ascii_case("latest") {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            "server.version must be an exact release tag (vX.Y.Z) or a 40-char commit when pinned",
        ));
    }
    if server.channel == "pinned" {
        if !is_commit_hex(&server.commit) {
            issues.push(Issue::new(
                "E_MANIFEST_SCHEMA",
                "server.commit must be a 40-char lowercase hex commit when channel is pinned",
            ));
        }
    } else if !server.commit.is_empty() && !is_commit_hex(&server.commit) {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            "server.commit must be empty or a 40-char lowercase hex commit",
        ));
    }
    if server.minecraft != SUPPORTED_MINECRAFT {
        issues.push(Issue::new(
            "E_MANIFEST_UNSUPPORTED_TARGET",
            format!(
                "server.minecraft must be {SUPPORTED_MINECRAFT}, got '{}'",
                server.minecraft
            ),
        ));
    }
    if !SUPPORTED_TARGETS.contains(&server.target.as_str()) {
        issues.push(Issue::new(
            "E_MANIFEST_UNSUPPORTED_TARGET",
            format!("server.target '{}' is not supported", server.target),
        ));
    }
    if server.profile != "server" {
        issues.push(Issue::new(
            "E_MANIFEST_UNSUPPORTED_TARGET",
            format!("server.profile must be 'server', got '{}'", server.profile),
        ));
    }
    if server.game_files != "owner-supplied" {
        issues.push(Issue::new(
            "E_MANIFEST_MOJANG_POLICY",
            "server.game_files must be 'owner-supplied'",
        ));
    }
}

fn validate_bridge(bridge: &BridgeSection, issues: &mut Vec<Issue>) {
    if !is_exact_semver(&bridge.version) || !is_exact_semver(&bridge.sdk) {
        issues.push(Issue::new(
            "E_SDK_MISMATCH",
            "bridge.version and bridge.sdk must be exact semver strings",
        ));
    }
    if !matches!(bridge.source.as_str(), "release" | "git") {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            format!("bridge.source '{}' is not release|git", bridge.source),
        ));
    }
    if bridge.source == "git" {
        if !is_commit_hex(&bridge.commit) {
            issues.push(Issue::new(
                "E_MANIFEST_SCHEMA",
                "bridge.commit must be a 40-char lowercase hex commit when source is git",
            ));
        }
    } else if !bridge.commit.is_empty() && !is_commit_hex(&bridge.commit) {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            "bridge.commit must be empty or a 40-char lowercase hex commit",
        ));
    }
    if !is_sha256_hex(&bridge.sha256) {
        issues.push(Issue::new(
            "E_SHA256_MISMATCH",
            "bridge.sha256 must be 64 lowercase hex characters",
        ));
    }
}

fn validate_plugins(plugins: &[PluginEntry], release: bool, issues: &mut Vec<Issue>) {
    if plugins.len() > MAX_PLUGINS {
        issues.push(Issue::new(
            "E_PLUGIN_DUPLICATE",
            format!(
                "at most {MAX_PLUGINS} plugins may be declared, got {}",
                plugins.len()
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    for plugin in plugins {
        if !is_plugin_id(&plugin.id) {
            issues.push(Issue::new(
                "E_PLUGIN_INVALID_ID",
                format!("plugin id '{}' must match [a-z0-9-]{{1,64}}", plugin.id),
            ));
        }
        if !seen.insert(plugin.id.as_str()) {
            issues.push(Issue::new(
                "E_PLUGIN_DUPLICATE",
                format!("duplicate plugin id '{}'", plugin.id),
            ));
        }
        if !is_exact_semver(&plugin.version) {
            issues.push(Issue::new(
                "E_SDK_MISMATCH",
                format!(
                    "plugin '{}' version '{}' must be exact semver",
                    plugin.id, plugin.version
                ),
            ));
        }
        if !matches!(plugin.source.as_str(), "catalog" | "git" | "local") {
            issues.push(Issue::new(
                "E_MANIFEST_SCHEMA",
                format!(
                    "plugin '{}' source '{}' is not catalog|git|local",
                    plugin.id, plugin.source
                ),
            ));
        }
        if plugin.source == "local" && release {
            issues.push(Issue::new(
                "E_PLUGIN_LOCAL_IN_RELEASE",
                format!(
                    "plugin '{}' uses source = local in a release build",
                    plugin.id
                ),
            ));
        }
        if plugin.source == "git" {
            if !is_commit_hex(&plugin.commit) {
                issues.push(Issue::new(
                    "E_MANIFEST_SCHEMA",
                    format!(
                        "plugin '{}' commit must be a 40-char lowercase hex commit when source is git",
                        plugin.id
                    ),
                ));
            }
        } else if !plugin.commit.is_empty() && !is_commit_hex(&plugin.commit) {
            issues.push(Issue::new(
                "E_MANIFEST_SCHEMA",
                format!(
                    "plugin '{}' commit must be empty or a 40-char lowercase hex commit",
                    plugin.id
                ),
            ));
        }
        if plugin.sha256.is_empty() {
            if plugin.source != "local" {
                issues.push(Issue::new(
                    "E_SHA256_MISMATCH",
                    format!(
                        "plugin '{}' is missing required sha256 digest for source = {}",
                        plugin.id, plugin.source
                    ),
                ));
            }
        } else if !is_sha256_hex(&plugin.sha256) {
            issues.push(Issue::new(
                "E_SHA256_MISMATCH",
                format!(
                    "plugin '{}' sha256 must be 64 lowercase hex characters",
                    plugin.id
                ),
            ));
        }
    }
}

fn validate_panel(panel: &PanelSection, issues: &mut Vec<Issue>) {
    if !is_exact_semver(&panel.version) {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            "panel.version must be an exact semver string",
        ));
    }
    if !matches!(panel.profile.as_str(), "web" | "tui" | "web+pwa") {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            format!("panel.profile '{}' is not web|tui|web+pwa", panel.profile),
        ));
    }
    if !matches!(panel.tls.as_str(), "tailscale" | "manual" | "off") {
        issues.push(Issue::new(
            "E_MANIFEST_SCHEMA",
            format!("panel.tls '{}' is not tailscale|manual|off", panel.tls),
        ));
    }
    if !bind_allowed(&panel.bind, panel.allow_public) {
        issues.push(Issue::new(
            "E_SECURITY_POLICY",
            format!(
                "panel.bind '{}' must be loopback or tailnet unless panel.allow_public = true",
                panel.bind
            ),
        ));
    }
}

fn validate_security(security: &SecuritySection, issues: &mut Vec<Issue>) {
    if security.allow_wasm {
        issues.push(Issue::new(
            "E_WASM_FORBIDDEN",
            "security.allow_wasm must be false; Sunrise builds are 100% native",
        ));
    }
    if !security.require_signatures || !security.require_sha256 {
        issues.push(Issue::new(
            "E_SECURITY_POLICY",
            "security.require_signatures and security.require_sha256 must be true",
        ));
    }
    if !matches!(
        security.provenance.as_str(),
        "github-oidc" | "minisign" | "cosign-keyless"
    ) {
        issues.push(Issue::new(
            "E_SECURITY_POLICY",
            format!(
                "security.provenance '{}' must be github-oidc|minisign|cosign-keyless",
                security.provenance
            ),
        ));
    }
    if security.signers.is_empty() || security.signers.iter().any(|s| s.trim().is_empty()) {
        issues.push(Issue::new(
            "E_SECURITY_POLICY",
            "security.signers must be a non-empty allowlist",
        ));
    }
}

fn bind_allowed(bind: &str, allow_public: bool) -> bool {
    let Some((host, port)) = bind.rsplit_once(':') else {
        return false;
    };
    let port_ok = port.parse::<u16>().is_ok_and(|port| port != 0);
    if !port_ok {
        return false;
    }
    let host = host.trim_matches(['[', ']']);
    let loopback = host == "localhost" || host == "::1" || host.starts_with("127.");
    let tailnet = host.parse::<std::net::Ipv4Addr>().ok().is_some_and(|ip| {
        let octets = ip.octets();
        octets[0] == 100 && (64..=127).contains(&octets[1])
    });
    loopback || tailnet || allow_public
}

fn is_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn is_commit_hex(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_exact_semver(value: &str) -> bool {
    let without_build = value.split('+').next().unwrap_or(value);
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|part| !is_semver_number(part)) {
        return false;
    }
    if let Some(pre) = pre {
        if pre.is_empty() {
            return false;
        }
        return pre.split('.').all(|ident| {
            !ident.is_empty()
                && ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    }
    true
}

fn is_semver_number(part: &str) -> bool {
    !part.is_empty()
        && part.bytes().all(|byte| byte.is_ascii_digit())
        && (part == "0" || !part.starts_with('0'))
}

fn check_lock(
    path: &Path,
    manifest_sha256: &str,
    release: bool,
    relock: bool,
) -> Result<LockSummary, Failure> {
    if !path.exists() {
        if release {
            return Err(Failure::policy(
                "E_LOCK_STALE",
                format!("release build requires lockfile {}", path.display()),
            ));
        }
        return Ok(LockSummary {
            status: "missing".to_owned(),
            expected_manifest_sha256: None,
        });
    }
    if relock {
        return Ok(LockSummary {
            status: "relocked".to_owned(),
            expected_manifest_sha256: Some(manifest_sha256.to_owned()),
        });
    }
    let text = fs::read_to_string(path)
        .map_err(|err| Failure::io(format!("failed to read lockfile {}: {err}", path.display())))?;
    let value: toml::Value = toml::from_str(&text).map_err(|err| {
        Failure::policy(
            "E_LOCK_STALE",
            format!("invalid lockfile {}: {err}", path.display()),
        )
    })?;
    let locked = value
        .get("manifest_sha256")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| {
            Failure::policy(
                "E_LOCK_STALE",
                format!("lockfile {} is missing manifest_sha256", path.display()),
            )
        })?;
    if locked != manifest_sha256 {
        return Err(Failure::policy(
            "E_LOCK_STALE",
            format!("lockfile manifest_sha256 {locked} does not match manifest {manifest_sha256}"),
        ));
    }
    Ok(LockSummary {
        status: "valid".to_owned(),
        expected_manifest_sha256: Some(locked.to_owned()),
    })
}

fn verify_artifacts(dir: &Path, manifest: &ServerBuildManifest) -> Result<(), Failure> {
    let bridge_candidates = [
        format!("sunrise-sdk-bridge-{}.tar.gz", manifest.bridge.version),
        format!("sunrise-sdk-bridge-{}.smod", manifest.bridge.version),
        format!("sunrise-sdk-bridge-{}.crate", manifest.bridge.version),
    ];
    verify_one_artifact(dir, &bridge_candidates, &manifest.bridge.sha256, "bridge")?;
    for plugin in manifest.plugins.iter().filter(|plugin| plugin.enabled) {
        if plugin.source == "local" || plugin.sha256.is_empty() {
            continue;
        }
        let candidates = [
            format!("{}-{}.smod", plugin.id, plugin.version),
            format!("{}.smod", plugin.id),
        ];
        verify_one_artifact(dir, &candidates, &plugin.sha256, &plugin.id)?;
    }
    Ok(())
}

fn verify_one_artifact(
    dir: &Path,
    candidates: &[String],
    expected: &str,
    label: &str,
) -> Result<(), Failure> {
    let Some(path) = candidates
        .iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.is_file())
    else {
        return Err(Failure::policy(
            "E_SHA256_MISMATCH",
            format!("missing artifact for {label} in {}", dir.display()),
        ));
    };
    if path.extension().is_some_and(|ext| ext == "wasm") {
        return Err(Failure::wasm(format!(
            "WASM artifact {} is forbidden",
            path.display()
        )));
    }
    let data = fs::read(&path)
        .map_err(|err| Failure::io(format!("failed to read artifact {}: {err}", path.display())))?;
    let actual = sha256_hex(&data);
    if actual != expected {
        return Err(Failure::policy(
            "E_SHA256_MISMATCH",
            format!(
                "SHA-256 mismatch for {label}: expected {expected}, got {actual} ({})",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn build_plan(
    manifest: &ServerBuildManifest,
    manifest_sha256: String,
    lock: LockSummary,
    warnings: Vec<Issue>,
) -> Plan {
    let mut plugins = manifest.plugins.clone();
    plugins.sort_by(|a, b| a.id.cmp(&b.id));
    let selected_plugins: Vec<String> = plugins
        .iter()
        .filter(|plugin| plugin.enabled)
        .map(|plugin| plugin.id.clone())
        .collect();
    let disabled_plugins: Vec<String> = plugins
        .iter()
        .filter(|plugin| !plugin.enabled)
        .map(|plugin| plugin.id.clone())
        .collect();
    let mut signers = manifest.security.signers.clone();
    signers.sort();
    let security = SecuritySection {
        signers,
        ..manifest.security.clone()
    };
    let mut plugin_checksums = serde_json::Map::new();
    for plugin in &plugins {
        plugin_checksums.insert(plugin.id.clone(), json!(plugin.sha256));
    }
    let checksums = json!({
        "manifest_sha256": manifest_sha256,
        "server_version": manifest.server.version,
        "bridge_sha256": manifest.bridge.sha256,
        "plugins": plugin_checksums,
        "panel": {"include": manifest.panel.include, "version": manifest.panel.version},
    });
    Plan {
        ok: true,
        generator: GENERATOR.to_owned(),
        schema: manifest.schema,
        manifest_sha256: manifest_sha256.to_owned(),
        server: manifest.server.clone(),
        bridge: manifest.bridge.clone(),
        plugins,
        selected_plugins,
        disabled_plugins,
        panel: manifest.panel.clone(),
        security,
        lock,
        checksums,
        warnings,
    }
}

fn emit_project(
    dir: &Path,
    manifest: &ServerBuildManifest,
    plan: &Plan,
    no_compile: bool,
) -> Result<serde_json::Value, Failure> {
    fs::create_dir_all(dir.join("src")).map_err(|err| {
        Failure::io(format!(
            "failed to create project dir {}: {err}",
            dir.display()
        ))
    })?;
    let cargo_toml = emit_cargo_toml(manifest);
    let main_rs = emit_main_rs(manifest, plan);
    let server_toml = emit_server_toml(manifest);
    let mods_txt = emit_sunrise_mods_txt(plan);
    let manifest_sha = format!("{}  sunrise-server.toml\n", plan.manifest_sha256);
    fs::write(dir.join("Cargo.toml"), cargo_toml)
        .map_err(|err| Failure::io(format!("failed to write Cargo.toml: {err}")))?;
    fs::write(dir.join("src/main.rs"), main_rs)
        .map_err(|err| Failure::io(format!("failed to write src/main.rs: {err}")))?;
    fs::write(dir.join("server.toml"), server_toml)
        .map_err(|err| Failure::io(format!("failed to write server.toml: {err}")))?;
    fs::create_dir_all(dir.join("sunrise-mods"))
        .map_err(|err| Failure::io(format!("failed to create sunrise-mods dir: {err}")))?;
    fs::write(dir.join("sunrise-mods.txt"), mods_txt)
        .map_err(|err| Failure::io(format!("failed to write sunrise-mods.txt: {err}")))?;
    fs::write(dir.join("manifest.sha256"), manifest_sha)
        .map_err(|err| Failure::io(format!("failed to write manifest.sha256: {err}")))?;
    let mut compiled = false;
    if !no_compile {
        let output = Command::new("cargo")
            .arg("build")
            .arg("--release")
            .arg("--offline")
            .arg("--manifest-path")
            .arg(dir.join("Cargo.toml"))
            .output()
            .map_err(|err| Failure::io(format!("failed to invoke cargo: {err}")))?;
        if !output.status.success() {
            return Err(Failure::io(format!(
                "cargo build failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        compiled = true;
    }
    Ok(json!({
        "dir": dir.display().to_string(),
        "files": [
            "Cargo.toml",
            "src/main.rs",
            "manifest.sha256",
            "server.toml",
            "sunrise-mods/",
            "sunrise-mods.txt",
        ],
        "compiled": compiled,
    }))
}

fn emit_server_toml(manifest: &ServerBuildManifest) -> String {
    format!(
        "# sunrise-server settings generated by {GENERATOR} for server {version} (minecraft {minecraft}, target {target}).\n\
# Edit this file rather than server.properties; sunrise-server writes server.properties before every start.\n\
\n\
[server]\n\
motd = \"A Minecraft Server\"\n\
port = 25565\n\
bind = \"\"\n\
max_players = 20\n\
online_mode = true\n\
whitelist = true\n\
enforce_whitelist = false\n\
view_distance = 10\n\
simulation_distance = 10\n\
admin_feedback_to_ops = true\n\
\n\
[world]\n\
name = \"world\"\n\
seed = \"\"\n\
game_mode = \"survival\"\n\
difficulty = \"easy\"\n\
hardcore = false\n\
\n\
[properties]\n\
\n\
[engine]\n\
path = \"\"\n\
resources = \"\"\n\
restart_on_crash = true\n\
low_memory = false\n\
parallel_tick = false\n\
droppable_clientbound = 262144\n\
droppable_serverbound = 16384\n",
        version = manifest.server.version,
        minecraft = manifest.server.minecraft,
        target = manifest.server.target,
    )
}

fn emit_sunrise_mods_txt(plan: &Plan) -> String {
    let mut out = String::from(
        "# Generated by sunrise-plugin server-build; one mod.<id>:true line enables a mod in sunrise-mods/.\n",
    );
    for plugin in plan.plugins.iter().filter(|plugin| plugin.enabled) {
        out.push_str(&format!("mod.{}:true\n", plugin.id));
    }
    out
}

fn emit_cargo_toml(manifest: &ServerBuildManifest) -> String {
    let package_version = manifest
        .server
        .version
        .strip_prefix('v')
        .filter(|version| is_exact_semver(version))
        .unwrap_or("0.0.0");
    format!(
        "# Generated by {GENERATOR}; do not edit.\n\
[package]\n\
name = \"sunrise-server-bundle\"\n\
version = {package_version:?}\n\
edition = \"2024\"\n\
rust-version = \"1.88\"\n\
publish = false\n\
\n\
[[bin]]\n\
name = \"sunrise-server\"\n\
path = \"src/main.rs\"\n\
\n\
[workspace]\n"
    )
}

fn emit_main_rs(manifest: &ServerBuildManifest, plan: &Plan) -> String {
    let mut out = String::new();
    out.push_str("#![forbid(unsafe_code)]\n");
    out.push_str(&format!("// Generated by {GENERATOR}; do not edit.\n\n"));
    out.push_str(&format!(
        "const SERVER_VERSION: &str = {:?};\n",
        plan.server.version
    ));
    out.push_str(&format!("const TARGET: &str = {:?};\n", plan.server.target));
    out.push_str(&format!(
        "const BRIDGE_VERSION: &str = {:?};\n",
        manifest.bridge.version
    ));
    out.push_str(&format!(
        "const BRIDGE_SHA256: &str = {:?};\n",
        manifest.bridge.sha256
    ));
    out.push_str(&format!(
        "const SDK_VERSION: &str = {:?};\n",
        manifest.bridge.sdk
    ));
    out.push_str(&format!(
        "const PANEL_INCLUDED: bool = {};\n\n",
        manifest.panel.include
    ));
    out.push_str(
        "struct PluginBinding {\n\
    id: &'static str,\n\
    version: &'static str,\n\
    source: &'static str,\n\
    sha256: &'static str,\n\
}\n\n\
const PLUGINS: &[PluginBinding] = &[\n",
    );
    for plugin in plan.plugins.iter().filter(|plugin| plugin.enabled) {
        out.push_str(&format!(
            "    PluginBinding {{ id: {:?}, version: {:?}, source: {:?}, sha256: {:?} }},\n",
            plugin.id, plugin.version, plugin.source, plugin.sha256
        ));
    }
    out.push_str("];\n\n");
    out.push_str(
        "fn main() {\n\
    let names: Vec<&str> = PLUGINS.iter().map(|plugin| plugin.id).collect();\n\
    println!(\n\
        \"sunrise-server {} native bundle (target {}, bridge {}, sdk {}, sha256 {}, panel {}) plugins={}\",\n\
        SERVER_VERSION,\n\
        TARGET,\n\
        BRIDGE_VERSION,\n\
        SDK_VERSION,\n\
        BRIDGE_SHA256,\n\
        if PANEL_INCLUDED { \"included\" } else { \"excluded\" },\n\
        names.join(\",\")\n\
    );\n\
}\n",
    );
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let word = &chunk[i * 4..i * 4 + 4];
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize output: {err}"))?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> String {
        let sha = "a".repeat(64);
        let commit = "b".repeat(40);
        format!(
            "schema = 1\n\
\n\
[server]\n\
version = \"v0.9.0\"\n\
channel = \"pinned\"\n\
commit = \"{commit}\"\n\
minecraft = \"26.3\"\n\
target = \"x86_64-unknown-linux-gnu\"\n\
profile = \"server\"\n\
game_files = \"owner-supplied\"\n\
\n\
[bridge]\n\
version = \"0.9.0\"\n\
sdk = \"8.2.0\"\n\
source = \"release\"\n\
commit = \"\"\n\
sha256 = \"{sha}\"\n\
enabled = true\n\
\n\
[[plugins]]\n\
id = \"sunrise-perms\"\n\
version = \"0.2.0\"\n\
source = \"catalog\"\n\
sha256 = \"{sha}\"\n\
commit = \"\"\n\
enabled = true\n\
\n\
[panel]\n\
include = true\n\
version = \"0.1.0\"\n\
profile = \"web+pwa\"\n\
bind = \"127.0.0.1:8130\"\n\
tls = \"tailscale\"\n\
allow_public = false\n\
\n\
[security]\n\
require_signatures = true\n\
require_sha256 = true\n\
allow_wasm = false\n\
provenance = \"github-oidc\"\n\
sbom = true\n\
signers = [\"ed25519:abc123\"]\n\
offline = false\n"
        )
    }

    fn codes(text: &str) -> Vec<String> {
        validate_manifest_text(text, false)
            .into_iter()
            .map(|issue| issue.code)
            .collect()
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn valid_manifest_parses() {
        let manifest = parse_manifest(&sample_manifest()).expect("valid manifest");
        assert_eq!(manifest.schema, 1);
        assert_eq!(manifest.plugins.len(), 1);
        assert!(validate_manifest_text(&sample_manifest(), true).is_empty());
    }

    #[test]
    fn unknown_field_is_rejected() {
        let mut text = sample_manifest();
        text.push_str("mystery = true\n");
        assert!(codes(&text).contains(&"E_MANIFEST_SCHEMA".to_owned()));
    }

    #[test]
    fn allow_wasm_is_rejected() {
        let text = sample_manifest().replace("allow_wasm = false", "allow_wasm = true");
        assert!(codes(&text).contains(&"E_WASM_FORBIDDEN".to_owned()));
    }

    #[test]
    fn duplicate_and_invalid_plugins_rejected() {
        let text = sample_manifest()
            + "\n[[plugins]]\nid = \"sunrise-perms\"\nversion = \"0.2.0\"\nsource = \"catalog\"\nsha256 = \""
            + &"a".repeat(64)
            + "\"\n";
        let found = codes(&text);
        assert!(found.contains(&"E_PLUGIN_DUPLICATE".to_owned()));
    }

    #[test]
    fn local_plugin_rejected_only_in_release() {
        let text = sample_manifest().replace("source = \"catalog\"", "source = \"local\"");
        assert!(!codes(&text).contains(&"E_PLUGIN_LOCAL_IN_RELEASE".to_owned()));
        let release_codes: Vec<String> = validate_manifest_text(&text, true)
            .into_iter()
            .map(|i| i.code)
            .collect();
        assert!(release_codes.contains(&"E_PLUGIN_LOCAL_IN_RELEASE".to_owned()));
    }

    #[test]
    fn bad_hashes_and_unsupported_targets_rejected() {
        let text = sample_manifest()
            .replace("minecraft = \"26.3\"", "minecraft = \"1.20.4\"")
            .replace("a.sh", "x");
        assert!(codes(&text).contains(&"E_MANIFEST_UNSUPPORTED_TARGET".to_owned()));
        let bad_sha = sample_manifest().replacen(&"a".repeat(64), &"A".repeat(64), 1);
        assert!(codes(&bad_sha).contains(&"E_SHA256_MISMATCH".to_owned()));
        let missing_sha = sample_manifest().replace(
            &format!(
                "sha256 = \"{}\"\ncommit = \"\"\nenabled = true\n\n[panel]",
                "a".repeat(64)
            ),
            "sha256 = \"\"\ncommit = \"\"\nenabled = true\n\n[panel]",
        );
        assert!(codes(&missing_sha).contains(&"E_SHA256_MISMATCH".to_owned()));
    }

    #[test]
    fn security_policy_rejections() {
        let text = sample_manifest()
            .replace("require_signatures = true", "require_signatures = false")
            .replace("signers = [\"ed25519:abc123\"]", "signers = []");
        let found = codes(&text);
        assert!(found.contains(&"E_SECURITY_POLICY".to_owned()));
    }

    #[test]
    fn panel_bind_rules() {
        assert!(bind_allowed("127.0.0.1:8130", false));
        assert!(bind_allowed("100.64.1.5:8130", false));
        assert!(!bind_allowed("0.0.0.0:8130", false));
        assert!(bind_allowed("0.0.0.0:8130", true));
    }

    #[test]
    fn semver_checks() {
        assert!(is_exact_semver("0.9.0"));
        assert!(is_exact_semver("8.2.0"));
        assert!(!is_exact_semver("^0.9.0"));
        assert!(!is_exact_semver("0.9"));
        assert!(!is_exact_semver("01.2.3"));
    }
}
