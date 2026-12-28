pub mod catalog;
pub mod coreprotect;
pub mod essentials;
pub mod griefprevention;
pub mod importer;
pub mod ledger;
pub mod litebans;
pub mod luckperms;
pub mod scan;
pub mod worldguard;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;

use crate::migrate::coreprotect::CoreProtectImporter;
use crate::migrate::essentials::EssentialsImporter;
use crate::migrate::griefprevention::GriefPreventionImporter;
use crate::migrate::importer::{
    BUILT_IN_IMPORTER_IDS, ImportFailure, ImporterContext, ImporterRegistry, PlannedFile,
};
use crate::migrate::ledger::{
    FileDigest, Ledger, LedgerImporter, LedgerRun, LedgerSource, ledger_path, load_ledger,
    new_run_id, now_rfc3339, sha256_file, write_json_atomic, write_ledger,
};
use crate::migrate::litebans::LiteBansImporter;
use crate::migrate::luckperms::LuckPermsImporter;
use crate::migrate::scan::{
    Diagnostic, ScanOptions, ScanReport, collect_files, fingerprint_files, scan_source,
};
use crate::migrate::worldguard::WorldGuardImporter;

const DIFF_SCHEMA: &str = "migrate.diff/v1";
const APPLY_SCHEMA: &str = "migrate.apply/v1";
const ROLLBACK_SCHEMA: &str = "migrate.rollback/v1";
const STAGE_MANIFEST_SCHEMA: &str = "migrate.stage-manifest/v1";
const STAGE_META_DIR: &str = ".sunrise-migrate";

pub fn run_cli(args: &[String]) -> Result<ExitCode, String> {
    let parsed = match parse_args(args)? {
        Some(parsed) => parsed,
        None => {
            print_usage();
            return Ok(ExitCode::SUCCESS);
        }
    };
    match parsed.command {
        CommandKind::Scan => run_scan_command(parsed),
        CommandKind::Plan => run_plan_command(parsed),
        CommandKind::Apply => run_apply_command(parsed),
        CommandKind::Rollback => run_rollback_command(parsed),
        CommandKind::Ledger => run_ledger_command(parsed),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandKind {
    Scan,
    Plan,
    Apply,
    Rollback,
    Ledger,
}

#[derive(Debug, Clone)]
struct ParsedArgs {
    command: CommandKind,
    source: Option<PathBuf>,
    out: Option<PathBuf>,
    stage: Option<PathBuf>,
    report: Option<PathBuf>,
    json: bool,
    dry_run: bool,
    accept_unmapped_plugins: bool,
    acknowledgements: Vec<String>,
    flag_map: Option<PathBuf>,
    db_url_env: Option<String>,
    economy_provider: Option<String>,
    currency_scale: Option<i64>,
    since_days: Option<i64>,
    resolve_legacy_userdata: bool,
    resume: bool,
    replace: bool,
    no_world_copy: bool,
    quiet: bool,
    force: bool,
    positional: Vec<String>,
}

fn parse_args(args: &[String]) -> Result<Option<ParsedArgs>, String> {
    if args.is_empty() {
        return Ok(None);
    }
    if args.len() == 1 && matches!(args[0].as_str(), "-h" | "--help" | "help") {
        return Ok(None);
    }
    let mut command: Option<CommandKind> = None;
    let mut index = 0;
    if let Some(first) = args.first() {
        command = match first.as_str() {
            "scan" => Some(CommandKind::Scan),
            "plan" => Some(CommandKind::Plan),
            "apply" => Some(CommandKind::Apply),
            "rollback" => Some(CommandKind::Rollback),
            "ledger" => Some(CommandKind::Ledger),
            _ => None,
        };
        if command.is_some() {
            index = 1;
        }
    }
    let mut parsed = ParsedArgs {
        command: CommandKind::Apply,
        source: None,
        out: None,
        stage: None,
        report: None,
        json: false,
        dry_run: false,
        accept_unmapped_plugins: false,
        acknowledgements: Vec::new(),
        flag_map: None,
        db_url_env: None,
        economy_provider: None,
        currency_scale: None,
        since_days: None,
        resolve_legacy_userdata: false,
        resume: false,
        replace: false,
        no_world_copy: false,
        quiet: false,
        force: false,
        positional: Vec::new(),
    };
    let mut saw_dry_run = false;
    while index < args.len() {
        let arg = &args[index];
        let (flag, inline_value) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut take_value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline_value.clone() {
                Ok(value)
            } else {
                index += 1;
                args.get(index)
                    .cloned()
                    .ok_or_else(|| format!("{name} requires a value"))
            }
        };
        match flag {
            "-h" | "--help" => return Ok(None),
            "--json" => parsed.json = true,
            "--dry-run" => {
                parsed.dry_run = true;
                saw_dry_run = true;
            }
            "--accept-unmapped-plugins" => parsed.accept_unmapped_plugins = true,
            "--resolve-legacy-userdata" => parsed.resolve_legacy_userdata = true,
            "--resume" => parsed.resume = true,
            "--replace" => parsed.replace = true,
            "--no-world-copy" => parsed.no_world_copy = true,
            "--quiet" => parsed.quiet = true,
            "--force" => parsed.force = true,
            "--out" => parsed.out = Some(PathBuf::from(take_value("--out")?)),
            "--stage" => parsed.stage = Some(PathBuf::from(take_value("--stage")?)),
            "--report" => parsed.report = Some(PathBuf::from(take_value("--report")?)),
            "--acknowledge" => parsed.acknowledgements.push(take_value("--acknowledge")?),
            "--flag-map" => parsed.flag_map = Some(PathBuf::from(take_value("--flag-map")?)),
            "--db-url-env" => parsed.db_url_env = Some(take_value("--db-url-env")?),
            "--economy-provider" => {
                parsed.economy_provider = Some(take_value("--economy-provider")?);
            }
            "--currency-scale" => {
                let raw = take_value("--currency-scale")?;
                parsed.currency_scale = Some(
                    raw.parse::<i64>()
                        .map_err(|err| format!("invalid --currency-scale '{raw}': {err}"))?,
                );
            }
            "--since" => {
                let raw = take_value("--since")?;
                let days = raw
                    .parse::<i64>()
                    .map_err(|err| format!("invalid --since '{raw}': {err}"))?;
                if days < 0 {
                    return Err(format!("invalid --since '{raw}': must be non-negative"));
                }
                parsed.since_days = Some(days);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'"));
            }
            _ => parsed.positional.push(arg.clone()),
        }
        index += 1;
    }
    let command = command.unwrap_or(if saw_dry_run {
        CommandKind::Plan
    } else {
        CommandKind::Apply
    });
    parsed.command = command;
    match command {
        CommandKind::Rollback => {
            if parsed.positional.is_empty() {
                return Err("migrate rollback requires <ledger> or <run-id>".to_owned());
            }
            parsed.positional.truncate(1);
        }
        CommandKind::Ledger => {
            if parsed.out.is_none() {
                return Err("migrate ledger requires --out <sunrise-dir>".to_owned());
            }
        }
        CommandKind::Scan | CommandKind::Plan | CommandKind::Apply => {
            if parsed.positional.is_empty() {
                return Err("migrate requires a <paper-dir>".to_owned());
            }
            if parsed.positional.len() > 1 {
                return Err(format!(
                    "unexpected extra argument '{}'",
                    parsed.positional[1]
                ));
            }
            parsed.source = Some(PathBuf::from(&parsed.positional[0]));
            if command == CommandKind::Apply && !parsed.dry_run && parsed.out.is_none() {
                return Err("migrate apply requires --out <sunrise-dir>".to_owned());
            }
        }
    }
    if let (Some(source), Some(report)) = (parsed.source.as_ref(), parsed.report.as_ref())
        && report.starts_with(source)
    {
        return Err(format!(
            "refusing to write --report {} inside the read-only source {}",
            report.display(),
            source.display()
        ));
    }
    Ok(Some(parsed))
}

fn scan_options_from(parsed: &ParsedArgs) -> ScanOptions {
    ScanOptions {
        accept_unmapped_plugins: parsed.accept_unmapped_plugins,
        acknowledged: parsed.acknowledgements.clone(),
    }
}

fn exit_code_for_blockers(blockers: &[Diagnostic]) -> u8 {
    if blockers.is_empty() {
        return 0;
    }
    if blockers.iter().any(|b| b.code == "E_SOURCE_MODIFIED") {
        return 4;
    }
    if blockers
        .iter()
        .any(|b| b.code == "offline_uuid_guard" || b.code.starts_with("E_IDENTITY"))
    {
        return 5;
    }
    2
}

fn write_report_if_requested(parsed: &ParsedArgs, value: &impl Serialize) -> Result<(), String> {
    let Some(report) = parsed.report.as_ref() else {
        return Ok(());
    };
    if let Some(source) = parsed.source.as_ref()
        && report.starts_with(source)
    {
        return Err(format!(
            "refusing to write report inside read-only source {}",
            source.display()
        ));
    }
    if let Some(parent) = report.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize report: {err}"))?;
    fs::write(report, text).map_err(|err| format!("failed to write {}: {err}", report.display()))
}

fn run_scan_command(parsed: ParsedArgs) -> Result<ExitCode, String> {
    let source = parsed.source.as_ref().expect("validated source");
    let options = scan_options_from(&parsed);
    let report = match scan_source(source, &options) {
        Ok(report) => report,
        Err((code, message)) => {
            print_runtime_error(&parsed, code, "E_SCAN_FAILED", &message)?;
            return Ok(ExitCode::from(code));
        }
    };
    write_report_if_requested(&parsed, &report)?;
    if parsed.json {
        print_json(&report)?;
    } else if !parsed.quiet {
        println!("{}", format_scan_human(&report));
    }
    let human_code = exit_code_for_blockers(&report.blockers);
    Ok(ExitCode::from(human_code))
}

fn importer_registry() -> ImporterRegistry {
    let mut registry = ImporterRegistry::new();
    registry
        .register(Box::new(LuckPermsImporter))
        .expect("built-in importer ids are unique");
    registry
        .register(Box::new(EssentialsImporter))
        .expect("built-in importer ids are unique");
    registry
        .register(Box::new(WorldGuardImporter))
        .expect("built-in importer ids are unique");
    registry
        .register(Box::new(GriefPreventionImporter))
        .expect("built-in importer ids are unique");
    registry
        .register(Box::new(CoreProtectImporter))
        .expect("built-in importer ids are unique");
    registry
        .register(Box::new(LiteBansImporter))
        .expect("built-in importer ids are unique");
    registry
}

fn run_plan_command(parsed: ParsedArgs) -> Result<ExitCode, String> {
    let source = parsed.source.as_ref().expect("validated source");
    let options = scan_options_from(&parsed);
    let report = match scan_source(source, &options) {
        Ok(report) => report,
        Err((code, message)) => {
            print_runtime_error(&parsed, code, "E_SCAN_FAILED", &message)?;
            return Ok(ExitCode::from(code));
        }
    };
    let registry = importer_registry();
    let diff = build_plan(&parsed, &report, &registry);
    write_report_if_requested(&parsed, &diff)?;
    if parsed.json {
        print_json(&diff)?;
    } else if !parsed.quiet {
        println!("{}", format_plan_human(&diff));
    }
    Ok(ExitCode::from(diff.exit_code))
}

fn run_apply_command(parsed: ParsedArgs) -> Result<ExitCode, String> {
    let source = parsed.source.as_ref().expect("validated source");
    let options = scan_options_from(&parsed);
    let report = match scan_source(source, &options) {
        Ok(report) => report,
        Err((code, message)) => {
            print_runtime_error(&parsed, code, "E_SCAN_FAILED", &message)?;
            return Ok(ExitCode::from(code));
        }
    };
    let registry = importer_registry();
    let diff = build_plan(&parsed, &report, &registry);
    if parsed.dry_run {
        write_report_if_requested(&parsed, &diff)?;
        if parsed.json {
            print_json(&diff)?;
        } else if !parsed.quiet {
            println!("{}", format_plan_human(&diff));
        }
        return Ok(ExitCode::from(diff.exit_code));
    }
    let out = parsed
        .out
        .as_ref()
        .expect("validated --out for apply")
        .clone();
    if !diff.blockers.is_empty() {
        let result = ApplyReport::blocked(&parsed, &report, &diff, &out);
        write_report_if_requested(&parsed, &result)?;
        if parsed.json {
            print_json(&result)?;
        } else if !parsed.quiet {
            println!("{}", format_apply_human(&result));
        }
        return Ok(ExitCode::from(result.exit_code));
    }
    match apply_migration(&parsed, &report, &diff, &registry, &out) {
        Ok(result) => {
            write_report_if_requested(&parsed, &result)?;
            if parsed.json {
                print_json(&result)?;
            } else if !parsed.quiet {
                println!("{}", format_apply_human(&result));
            }
            Ok(ExitCode::from(result.exit_code))
        }
        Err(failure) => {
            let result = ApplyReport::failed(&parsed, &report, &diff, &out, &failure);
            write_report_if_requested(&parsed, &result)?;
            if parsed.json {
                print_json(&result)?;
            } else if !parsed.quiet {
                println!("{}", format_apply_human(&result));
            }
            Ok(ExitCode::from(result.exit_code))
        }
    }
}

fn run_rollback_command(parsed: ParsedArgs) -> Result<ExitCode, String> {
    let target = &parsed.positional[0];
    let (ledger_file, run_id, out_override) = if Path::new(target).is_file() {
        (PathBuf::from(target), None, parsed.out.clone())
    } else {
        let out = parsed
            .out
            .as_ref()
            .ok_or_else(|| {
                "migrate rollback requires a ledger file path or --out <sunrise-dir> <run-id>"
                    .to_owned()
            })?
            .clone();
        (ledger_path(&out), Some(target.clone()), Some(out))
    };
    match rollback_from_ledger(
        &ledger_file,
        run_id.as_deref(),
        parsed.force,
        out_override.as_deref(),
    ) {
        Ok(result) => {
            if let Some(report) = parsed.report.as_ref() {
                let _ = fs::write(
                    report,
                    serde_json::to_string_pretty(&result).unwrap_or_default(),
                );
            }
            if parsed.json {
                print_json(&result)?;
            } else if !parsed.quiet {
                println!("{}", format_rollback_human(&result));
            }
            Ok(ExitCode::from(result.exit_code))
        }
        Err(failure) => {
            let result = RollbackReport::failed(&failure);
            if parsed.json {
                print_json(&result)?;
            } else if !parsed.quiet {
                println!("{}", format_rollback_human(&result));
            }
            Ok(ExitCode::from(result.exit_code))
        }
    }
}

fn run_ledger_command(parsed: ParsedArgs) -> Result<ExitCode, String> {
    let out = parsed.out.as_ref().expect("validated --out");
    match load_ledger(out) {
        Ok(Some(ledger)) => {
            if parsed.json {
                print_json(&ledger)?;
            } else {
                println!("{}", format_ledger_human(&ledger, out));
            }
            Ok(ExitCode::SUCCESS)
        }
        Ok(None) => {
            let message = format!("no migration ledger at {}", ledger_path(out).display());
            print_runtime_error(&parsed, 3, "E_LEDGER_MISSING", &message)?;
            Ok(ExitCode::from(3))
        }
        Err(message) => {
            print_runtime_error(&parsed, 3, "E_LEDGER_INVALID", &message)?;
            Ok(ExitCode::from(3))
        }
    }
}

fn print_runtime_error(
    parsed: &ParsedArgs,
    exit_code: u8,
    code: &str,
    message: &str,
) -> Result<(), String> {
    let payload = serde_json::json!({
        "ok": false,
        "status": "failed",
        "exit_code": exit_code,
        "errors": [{"code": code, "message": message}],
    });
    if parsed.json {
        print_json(&payload)?;
    } else {
        eprintln!("sunrise-plugin: {code}: {message}");
    }
    Ok(())
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| format!("failed to serialize output: {err}"))?;
    println!("{text}");
    Ok(())
}

pub fn server_build_manifest(plugin_ids: &[String]) -> String {
    let zero_sha = "0".repeat(64);
    let mut out = String::new();
    out.push_str("# Suggested sunrise-server.toml generated by sunrise-plugin migrate.\n");
    out.push_str(
        "# Replace placeholder sha256 values with catalog digests via server-build lock.\n\n",
    );
    out.push_str("schema = 1\n\n[server]\n");
    out.push_str("version = \"v0.9.0\"\n");
    out.push_str("channel = \"pinned\"\n");
    out.push_str("commit = \"608da278572b173ce8ad16035da8e1691347cd08\"\n");
    out.push_str("minecraft = \"26.3\"\n");
    out.push_str("target = \"x86_64-unknown-linux-gnu\"\n");
    out.push_str("profile = \"server\"\n");
    out.push_str("game_files = \"owner-supplied\"\n\n");
    out.push_str(
        "[bridge]\nversion = \"0.9.0\"\nsdk = \"8.2.0\"\nsource = \"release\"\ncommit = \"\"\n",
    );
    out.push_str(&format!("sha256 = \"{zero_sha}\"\nenabled = true\n"));
    for id in plugin_ids {
        out.push_str("\n[[plugins]]\n");
        out.push_str(&format!(
            "id = \"{id}\"\nversion = \"0.1.0\"\nsource = \"catalog\"\n"
        ));
        out.push_str(&format!(
            "sha256 = \"{zero_sha}\"\ncommit = \"\"\nenabled = true\n"
        ));
    }
    out.push_str("\n[panel]\ninclude = true\nversion = \"0.1.0\"\nprofile = \"web+pwa\"\n");
    out.push_str("bind = \"127.0.0.1:8130\"\ntls = \"tailscale\"\nallow_public = false\n\n");
    out.push_str(
        "[security]\nrequire_signatures = true\nrequire_sha256 = true\nallow_wasm = false\n",
    );
    out.push_str("provenance = \"github-oidc\"\nsbom = true\n");
    out.push_str(&format!(
        "signers = [\"ed25519:{zero_sha}\"]\noffline = false\n"
    ));
    out
}

#[derive(Debug, Clone, Serialize)]
struct DiffItem {
    kind: String,
    path: String,
    detail: String,
}

#[derive(Debug, Clone, Serialize)]
struct ImporterPlanEntry {
    importer_id: String,
    version: String,
    registered: bool,
    schema: Option<String>,
    status: String,
    counts: BTreeMap<String, u64>,
    target_files: Vec<PlannedFile>,
    blockers: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unsupported_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct PlanReport {
    schema: String,
    generator: String,
    ok: bool,
    status: String,
    exit_code: u8,
    run_id: String,
    dry_run: bool,
    source_path: String,
    source_fingerprint: String,
    source_unchanged: bool,
    out_path: Option<String>,
    options: RecordedOptions,
    coverage: crate::migrate::scan::CoverageSummary,
    additions: Vec<DiffItem>,
    changes: Vec<DiffItem>,
    not_imported: Vec<DiffItem>,
    target_files: Vec<PlannedFile>,
    importers: Vec<ImporterPlanEntry>,
    blockers: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    acknowledgements: Vec<String>,
    suggested_sunrise_server_toml: String,
    suggested_server_toml: String,
    report: ScanReport,
}

#[derive(Debug, Clone, Serialize)]
struct RecordedOptions {
    accept_unmapped_plugins: bool,
    dry_run: bool,
    no_world_copy: bool,
    replace: bool,
    resume: bool,
    flag_map: Option<String>,
    db_url_env: Option<String>,
    economy_provider: Option<String>,
    currency_scale: Option<i64>,
    registered_importers: Vec<String>,
    built_in_importers: Vec<String>,
}

fn build_plan(parsed: &ParsedArgs, report: &ScanReport, registry: &ImporterRegistry) -> PlanReport {
    let run_id = new_run_id();
    let mut blockers = report.blockers.clone();
    let mut warnings = report.warnings.clone();
    let mut additions = Vec::new();
    let mut changes = Vec::new();
    let mut not_imported = Vec::new();
    let mut target_files = Vec::new();

    for plugin in &report.plugins {
        if plugin.classification.starts_with("mapped") {
            let slug = plugin
                .sunrise_plugin
                .clone()
                .unwrap_or_else(|| "unknown".to_owned());
            additions.push(DiffItem {
                kind: "add".to_owned(),
                path: format!("plugins/{slug}/"),
                detail: format!(
                    "map {} ({}) to {} [{}]",
                    plugin.file,
                    plugin.metadata.name.as_deref().unwrap_or("unknown-name"),
                    slug,
                    plugin.coverage.as_deref().unwrap_or("config")
                ),
            });
            if plugin.classification != "mapped-certified" {
                not_imported.push(DiffItem {
                    kind: "not-imported".to_owned(),
                    path: plugin.file.clone(),
                    detail: "no certified auto-import; configuration must be re-authored or ported"
                        .to_owned(),
                });
            }
        }
    }
    for world in &report.minecraft.worlds {
        if parsed.no_world_copy {
            warnings.push(Diagnostic::new(
                "W_WORLDS_SKIPPED",
                format!("world '{world}' would be skipped because --no-world-copy was supplied"),
            ));
        } else {
            additions.push(DiffItem {
                kind: "add".to_owned(),
                path: format!("{world}/"),
                detail: "copy world files with SHA-256 manifest, excluding transient lock files"
                    .to_owned(),
            });
        }
    }
    for list in [
        "ops.json",
        "whitelist.json",
        "usercache.json",
        "banned-players.json",
        "banned-ips.json",
    ] {
        if report.config_files.iter().any(|file| file == list) {
            additions.push(DiffItem {
                kind: "add".to_owned(),
                path: list.to_owned(),
                detail: "copy vanilla JSON list without dropping entries".to_owned(),
            });
        }
    }
    additions.push(DiffItem {
        kind: "add".to_owned(),
        path: "sunrise-server.toml".to_owned(),
        detail: "suggested build manifest for mapped Sunrise plugins".to_owned(),
    });
    changes.push(DiffItem {
        kind: "change".to_owned(),
        path: "server.toml".to_owned(),
        detail: format!(
            "derive runtime config from server.properties (online-mode={}, level-name={})",
            report.server.online_mode, report.server.level_name
        ),
    });
    target_files.push(PlannedFile {
        path: "sunrise-server.toml".to_owned(),
        estimated_bytes: report.suggested_sunrise_server_toml.len() as u64,
        schema_version: Some("1".to_owned()),
    });
    target_files.push(PlannedFile {
        path: "server.toml".to_owned(),
        estimated_bytes: report.suggested_server_toml.len() as u64,
        schema_version: Some("server.toml".to_owned()),
    });

    let mut importer_entries = Vec::new();
    for detection in &report.certified_detections {
        if !detection.detected {
            continue;
        }
        let registered = registry.get(&detection.importer);
        let entry = if let Some(importer) = registered {
            let ctx = ImporterContext {
                run_id: &run_id,
                source_root: Path::new(&report.source_path),
                stage_root: Path::new(""),
                scan: report,
                db_url_env: parsed.db_url_env.as_deref(),
                economy_provider: parsed.economy_provider.as_deref(),
                currency_scale: parsed.currency_scale,
                since_days: parsed.since_days,
                resolve_legacy_userdata: parsed.resolve_legacy_userdata,
                flag_map: parsed.flag_map.as_deref(),
            };
            match importer.analyze(&ctx) {
                Ok(analysis) => {
                    blockers.extend(analysis.blockers.clone());
                    warnings.extend(analysis.warnings.clone());
                    target_files.extend(analysis.target_files.clone());
                    ImporterPlanEntry {
                        importer_id: analysis.importer_id.clone(),
                        version: analysis.version.clone(),
                        registered: true,
                        schema: analysis.schema.clone(),
                        status: analysis.status.clone(),
                        counts: analysis.counts.clone(),
                        target_files: analysis.target_files.clone(),
                        blockers: analysis.blockers.clone(),
                        warnings: analysis.warnings.clone(),
                        unsupported_flags: analysis.unsupported_flags.clone(),
                    }
                }
                Err(failure) => {
                    let diag = failure.into_diagnostic();
                    blockers.push(diag.clone());
                    ImporterPlanEntry {
                        importer_id: detection.importer.clone(),
                        version: importer.version().to_owned(),
                        registered: true,
                        schema: detection.signature.clone(),
                        status: "blocked".to_owned(),
                        counts: BTreeMap::new(),
                        target_files: Vec::new(),
                        blockers: vec![diag],
                        warnings: Vec::new(),
                        unsupported_flags: Vec::new(),
                    }
                }
            }
        } else {
            let warning = Diagnostic::new(
                "W_IMPORTER_NOT_REGISTERED",
                format!(
                    "certified data detected for {} ({}) but no importer is registered in this build; data is recorded as pending, not imported",
                    detection.importer,
                    detection.signature.as_deref().unwrap_or("unknown-schema")
                ),
            )
            .with_location(
                detection
                    .data_dir
                    .clone()
                    .unwrap_or_else(|| "plugins".to_owned()),
            );
            warnings.push(warning.clone());
            not_imported.push(DiffItem {
                kind: "not-imported".to_owned(),
                path: detection
                    .data_dir
                    .as_deref()
                    .unwrap_or(&detection.sunrise_plugin)
                    .to_owned(),
                detail: format!(
                    "{} data detected but importer '{}' is not available in this build",
                    detection.importer, detection.importer
                ),
            });
            ImporterPlanEntry {
                importer_id: detection.importer.clone(),
                version: "unregistered".to_owned(),
                registered: false,
                schema: detection.signature.clone(),
                status: "pending-importer".to_owned(),
                counts: BTreeMap::new(),
                target_files: Vec::new(),
                blockers: Vec::new(),
                warnings: vec![warning],
                unsupported_flags: Vec::new(),
            }
        };
        importer_entries.push(entry);
    }

    blockers.sort_by(|a, b| (&a.code, &a.message).cmp(&(&b.code, &b.message)));
    blockers.dedup_by(|a, b| a.code == b.code && a.message == b.message);
    warnings.sort_by(|a, b| (&a.code, &a.message).cmp(&(&b.code, &b.message)));
    warnings.dedup_by(|a, b| a.code == b.code && a.message == b.message);

    let exit_code = exit_code_for_blockers(&blockers);
    let ok = blockers.is_empty();
    PlanReport {
        schema: DIFF_SCHEMA.to_owned(),
        generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
        ok,
        status: if ok {
            "clean".to_owned()
        } else {
            "blocked".to_owned()
        },
        exit_code,
        run_id,
        dry_run: true,
        source_path: report.source_path.clone(),
        source_fingerprint: report.source_fingerprint.clone(),
        source_unchanged: report.source_unchanged,
        out_path: parsed
            .out
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        options: RecordedOptions {
            accept_unmapped_plugins: parsed.accept_unmapped_plugins,
            dry_run: parsed.dry_run || matches!(parsed.command, CommandKind::Plan),
            no_world_copy: parsed.no_world_copy,
            replace: parsed.replace,
            resume: parsed.resume,
            flag_map: parsed
                .flag_map
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            db_url_env: parsed.db_url_env.clone(),
            economy_provider: parsed.economy_provider.clone(),
            currency_scale: parsed.currency_scale,
            registered_importers: registry.ids().into_iter().map(str::to_owned).collect(),
            built_in_importers: BUILT_IN_IMPORTER_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
        },
        coverage: report.coverage.clone(),
        additions,
        changes,
        not_imported,
        target_files,
        importers: importer_entries,
        blockers,
        warnings,
        acknowledgements: report.acknowledgements.clone(),
        suggested_sunrise_server_toml: report.suggested_sunrise_server_toml.clone(),
        suggested_server_toml: report.suggested_server_toml.clone(),
        report: report.clone(),
    }
}

#[derive(Debug, Clone, Serialize)]
struct StageFile {
    path: String,
    sha256: String,
    size: u64,
    source: String,
    promote: bool,
}

#[derive(Debug, Clone, Serialize)]
struct StageManifest {
    schema: String,
    run_id: String,
    generated_at: String,
    source_fingerprint: String,
    files: Vec<StageFile>,
    excluded_files: Vec<String>,
    importers: Vec<LedgerImporter>,
}

#[derive(Debug, Clone, Serialize)]
struct ApplyError {
    exit_code: u8,
    code: String,
    message: String,
    warnings: Vec<Diagnostic>,
}

impl ApplyError {
    fn new(exit_code: u8, code: &str, message: impl Into<String>) -> Self {
        Self {
            exit_code,
            code: code.to_owned(),
            message: message.into(),
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct ApplyReport {
    schema: String,
    generator: String,
    ok: bool,
    status: String,
    exit_code: u8,
    run_id: String,
    source_path: String,
    source_fingerprint: String,
    source_unchanged: bool,
    out_path: String,
    stage_dir: Option<String>,
    backup_dir: Option<String>,
    ledger_path: Option<String>,
    files: Vec<FileDigest>,
    created_files: Vec<String>,
    source_files: Vec<FileDigest>,
    importers: Vec<LedgerImporter>,
    excluded_files: Vec<String>,
    blockers: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    acknowledgements: Vec<String>,
    diff: PlanReport,
    report: ScanReport,
}

impl ApplyReport {
    fn blocked(parsed: &ParsedArgs, report: &ScanReport, diff: &PlanReport, out: &Path) -> Self {
        Self {
            schema: APPLY_SCHEMA.to_owned(),
            generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
            ok: false,
            status: "blocked".to_owned(),
            exit_code: diff.exit_code.max(2),
            run_id: diff.run_id.clone(),
            source_path: report.source_path.clone(),
            source_fingerprint: report.source_fingerprint.clone(),
            source_unchanged: report.source_unchanged,
            out_path: out.to_string_lossy().into_owned(),
            stage_dir: None,
            backup_dir: None,
            ledger_path: None,
            files: Vec::new(),
            created_files: Vec::new(),
            source_files: Vec::new(),
            importers: Vec::new(),
            excluded_files: Vec::new(),
            blockers: diff.blockers.clone(),
            warnings: diff.warnings.clone(),
            acknowledgements: parsed.acknowledgements.clone(),
            diff: diff.clone(),
            report: report.clone(),
        }
    }

    fn failed(
        parsed: &ParsedArgs,
        report: &ScanReport,
        diff: &PlanReport,
        out: &Path,
        failure: &ApplyError,
    ) -> Self {
        let mut blockers = diff.blockers.clone();
        blockers.push(Diagnostic::new(&failure.code, failure.message.clone()));
        let mut warnings = diff.warnings.clone();
        warnings.extend(failure.warnings.clone());
        Self {
            schema: APPLY_SCHEMA.to_owned(),
            generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
            ok: false,
            status: if failure.exit_code == 2 {
                "blocked".to_owned()
            } else {
                "failed".to_owned()
            },
            exit_code: failure.exit_code,
            run_id: diff.run_id.clone(),
            source_path: report.source_path.clone(),
            source_fingerprint: report.source_fingerprint.clone(),
            source_unchanged: report.source_unchanged,
            out_path: out.to_string_lossy().into_owned(),
            stage_dir: None,
            backup_dir: None,
            ledger_path: None,
            files: Vec::new(),
            created_files: Vec::new(),
            source_files: Vec::new(),
            importers: Vec::new(),
            excluded_files: Vec::new(),
            blockers,
            warnings,
            acknowledgements: parsed.acknowledgements.clone(),
            diff: diff.clone(),
            report: report.clone(),
        }
    }
}

fn stage_only(parsed: &ParsedArgs) -> bool {
    parsed.stage.is_some()
}

fn source_fingerprint_plain(fingerprint: &str) -> &str {
    fingerprint.strip_prefix("sha256:").unwrap_or(fingerprint)
}

fn verify_source_unchanged(source: &Path, expected_fingerprint: &str) -> Result<bool, ApplyError> {
    let files = collect_files(source).map_err(|err| ApplyError::new(3, "E_IO", err))?;
    let fingerprint =
        fingerprint_files(source, &files).map_err(|err| ApplyError::new(3, "E_IO", err))?;
    Ok(fingerprint == source_fingerprint_plain(expected_fingerprint))
}

type StageResult = (
    PathBuf,
    PathBuf,
    StageManifest,
    Vec<LedgerImporter>,
    Vec<String>,
);

fn stage_migration(
    parsed: &ParsedArgs,
    report: &ScanReport,
    diff: &PlanReport,
    registry: &ImporterRegistry,
    out: &Path,
) -> Result<StageResult, ApplyError> {
    let run_id = &diff.run_id;
    let custom_stage = parsed.stage.as_ref();
    let stage_dir = match custom_stage {
        Some(path) => path.clone(),
        None => out
            .join(".sunrise")
            .join("migrate")
            .join("runs")
            .join(run_id)
            .join("stage"),
    };
    if stage_dir.exists() {
        let non_empty = fs::read_dir(&stage_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        if non_empty {
            return Err(ApplyError::new(
                3,
                "E_STAGE_NOT_EMPTY",
                format!("staging directory {} is not empty", stage_dir.display()),
            ));
        }
    }
    fs::create_dir_all(&stage_dir).map_err(|err| {
        ApplyError::new(
            3,
            "E_IO",
            format!("failed to create stage {}: {err}", stage_dir.display()),
        )
    })?;
    let source = Path::new(&report.source_path);

    write_stage_text(
        &stage_dir,
        "sunrise-server.toml",
        &report.suggested_sunrise_server_toml,
    )?;
    write_stage_text(&stage_dir, "server.toml", &report.suggested_server_toml)?;
    write_stage_json(&stage_dir, &format!("{STAGE_META_DIR}/report.json"), report)?;
    write_stage_json(&stage_dir, &format!("{STAGE_META_DIR}/diff.json"), diff)?;

    for list in [
        "ops.json",
        "whitelist.json",
        "usercache.json",
        "banned-players.json",
        "banned-ips.json",
    ] {
        let src = source.join(list);
        if src.is_file() {
            fs::copy(&src, stage_dir.join(list)).map_err(|err| {
                ApplyError::new(
                    3,
                    "E_IO",
                    format!("failed to copy {list} into stage: {err}"),
                )
            })?;
        }
    }

    let mut excluded_files = Vec::new();
    if !parsed.no_world_copy {
        for world in &report.minecraft.worlds {
            copy_world_into_stage(source, &stage_dir, world, &mut excluded_files)?;
        }
    }

    let mut importers = Vec::new();
    for detection in &report.certified_detections {
        if !detection.detected {
            continue;
        }
        let Some(importer) = registry.get(&detection.importer) else {
            continue;
        };
        let ctx = ImporterContext {
            run_id,
            source_root: source,
            stage_root: &stage_dir,
            scan: report,
            db_url_env: parsed.db_url_env.as_deref(),
            economy_provider: parsed.economy_provider.as_deref(),
            currency_scale: parsed.currency_scale,
            since_days: parsed.since_days,
            resolve_legacy_userdata: parsed.resolve_legacy_userdata,
            flag_map: parsed.flag_map.as_deref(),
        };
        let stage_report = importer.stage(&ctx).map_err(|failure| {
            ApplyError::new(failure_exit_code(&failure), &failure.code, failure.message)
        })?;
        for output in &stage_report.outputs {
            verify_stage_output(&stage_dir, output)?;
        }
        importers.push(LedgerImporter {
            id: stage_report.importer_id.clone(),
            version: stage_report.version.clone(),
            source_schema: stage_report.schema.clone(),
            status: stage_report.status.clone(),
            counts: stage_report.counts.clone(),
            outputs: stage_report.outputs.clone(),
            acknowledgements: stage_report.acknowledgements.clone(),
            unsupported_flags: stage_report.unsupported_flags.clone(),
        });
    }

    let mut files = Vec::new();
    let stage_files = collect_files(&stage_dir).map_err(|err| ApplyError::new(3, "E_IO", err))?;
    for rel in stage_files {
        if rel == format!("{STAGE_META_DIR}/stage-manifest.json") {
            continue;
        }
        let full = stage_dir.join(&rel);
        let (hash, size) = sha256_file(&full)
            .map_err(|err| ApplyError::new(3, "E_IO", format!("hash stage file: {err}")))?;
        let meta = rel.starts_with(&format!("{STAGE_META_DIR}/"));
        let source_label = if meta || rel == "sunrise-server.toml" || rel == "server.toml" {
            "generated".to_owned()
        } else if rel.starts_with("plugins/") && !source.join(&rel).is_file() {
            "importer".to_owned()
        } else {
            format!("source:{}", rel)
        };
        files.push(StageFile {
            path: rel,
            sha256: format!("sha256:{hash}"),
            size,
            source: source_label,
            promote: !meta,
        });
    }
    let manifest = StageManifest {
        schema: STAGE_MANIFEST_SCHEMA.to_owned(),
        run_id: run_id.clone(),
        generated_at: now_rfc3339(),
        source_fingerprint: report.source_fingerprint.clone(),
        files,
        excluded_files: excluded_files.clone(),
        importers: importers.clone(),
    };
    write_stage_json(
        &stage_dir,
        &format!("{STAGE_META_DIR}/stage-manifest.json"),
        &manifest,
    )?;
    let manifest_path = stage_dir.join(STAGE_META_DIR).join("stage-manifest.json");
    let (manifest_hash, _) = sha256_file(&manifest_path)
        .map_err(|err| ApplyError::new(3, "E_IO", format!("hash stage manifest: {err}")))?;
    let _ = manifest_hash;
    Ok((
        stage_dir,
        manifest_path,
        manifest,
        importers,
        excluded_files,
    ))
}

fn failure_exit_code(failure: &ImportFailure) -> u8 {
    if failure.code.starts_with("E_IO") {
        3
    } else if failure.code.starts_with("E_IDENTITY") || failure.code.contains("identity") {
        5
    } else if failure.code.starts_with("E_VERIFY") {
        6
    } else {
        2
    }
}

fn write_stage_text(stage_dir: &Path, rel: &str, content: &str) -> Result<(), ApplyError> {
    let path = stage_dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| ApplyError::new(3, "E_IO", format!("mkdir stage: {err}")))?;
    }
    fs::write(&path, content)
        .map_err(|err| ApplyError::new(3, "E_IO", format!("write {}: {err}", path.display())))
}

fn write_stage_json<T: Serialize>(
    stage_dir: &Path,
    rel: &str,
    value: &T,
) -> Result<(), ApplyError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| ApplyError::new(3, "E_IO", format!("serialize {rel}: {err}")))?;
    write_stage_text(stage_dir, rel, &text)
}

fn copy_world_into_stage(
    source: &Path,
    stage_dir: &Path,
    world: &str,
    excluded: &mut Vec<String>,
) -> Result<(), ApplyError> {
    let src_root = source.join(world);
    let mut out = Vec::new();
    walk_all_files(&src_root, &src_root, &mut out)
        .map_err(|err| ApplyError::new(3, "E_IO", err))?;
    for rel in out {
        if is_transient_lock(&rel) {
            excluded.push(format!("{world}/{rel}"));
            continue;
        }
        let src = src_root.join(&rel);
        let dst = stage_dir.join(world).join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| ApplyError::new(3, "E_IO", format!("mkdir world: {err}")))?;
        }
        fs::copy(&src, &dst)
            .map_err(|err| ApplyError::new(3, "E_IO", format!("copy world file: {err}")))?;
    }
    Ok(())
}

fn walk_all_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read dir entry: {err}"))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| format!("failed to stat {}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_all_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|err| format!("strip prefix: {err}"))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    out.sort();
    Ok(())
}

fn is_transient_lock(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name == "session.lock"
}

fn verify_stage_output(stage_dir: &Path, output: &FileDigest) -> Result<(), ApplyError> {
    let path = stage_dir.join(&output.path);
    let (hash, size) = sha256_file(&path).map_err(|err| {
        ApplyError::new(
            6,
            "E_STAGE_VERIFY",
            format!("missing stage output {}: {err}", output.path),
        )
    })?;
    let expected = output
        .sha256
        .strip_prefix("sha256:")
        .unwrap_or(&output.sha256);
    if hash != expected {
        return Err(ApplyError::new(
            6,
            "E_STAGE_VERIFY",
            format!("stage output {} hash mismatch", output.path),
        ));
    }
    if output.size != 0 && output.size != size {
        return Err(ApplyError::new(
            6,
            "E_STAGE_VERIFY",
            format!("stage output {} size mismatch", output.path),
        ));
    }
    Ok(())
}

fn verify_stage_manifest(stage_dir: &Path, manifest: &StageManifest) -> Result<(), ApplyError> {
    for file in &manifest.files {
        let path = stage_dir.join(&file.path);
        if !path.is_file() {
            return Err(ApplyError::new(
                6,
                "E_STAGE_VERIFY",
                format!("staged file {} is missing", file.path),
            ));
        }
        let (hash, size) = sha256_file(&path).map_err(|err| {
            ApplyError::new(6, "E_STAGE_VERIFY", format!("hash {}: {err}", file.path))
        })?;
        let expected = file.sha256.strip_prefix("sha256:").unwrap_or(&file.sha256);
        if hash != expected || size != file.size {
            return Err(ApplyError::new(
                6,
                "E_STAGE_VERIFY",
                format!("staged file {} failed checksum verification", file.path),
            ));
        }
    }
    Ok(())
}

fn apply_migration(
    parsed: &ParsedArgs,
    report: &ScanReport,
    diff: &PlanReport,
    registry: &ImporterRegistry,
    out: &Path,
) -> Result<ApplyReport, ApplyError> {
    if !report.source_unchanged {
        return Err(ApplyError::new(
            4,
            "E_SOURCE_MODIFIED",
            "source tree changed during scan",
        ));
    }
    let existing_ledger = load_ledger(out).map_err(|err| ApplyError::new(3, "E_IO", err))?;
    if let Some(ledger) = existing_ledger.as_ref()
        && let Some(last) = ledger
            .runs
            .iter()
            .rev()
            .find(|run| run.status == "promoted")
        && last.source.fingerprint == report.source_fingerprint
        && last.source.path == report.source_path
        && target_matches_digests(out, &last.files).unwrap_or(false)
    {
        return Ok(ApplyReport {
            schema: APPLY_SCHEMA.to_owned(),
            generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
            ok: true,
            status: "already_migrated".to_owned(),
            exit_code: 0,
            run_id: last.run_id.clone(),
            source_path: report.source_path.clone(),
            source_fingerprint: report.source_fingerprint.clone(),
            source_unchanged: true,
            out_path: out.to_string_lossy().into_owned(),
            stage_dir: None,
            backup_dir: None,
            ledger_path: Some(ledger_path(out).to_string_lossy().into_owned()),
            files: last.files.clone(),
            created_files: Vec::new(),
            source_files: last.source_files.clone(),
            importers: last.importers.clone(),
            excluded_files: last.excluded_files.clone(),
            blockers: Vec::new(),
            warnings: vec![Diagnostic::new(
                "W_ALREADY_MIGRATED",
                "source fingerprint and target hashes match the last promoted run; no writes performed",
            )],
            acknowledgements: report.acknowledgements.clone(),
            diff: diff.clone(),
            report: report.clone(),
        });
    }

    let existing_target_files = if out.exists() {
        collect_target_files(out).map_err(|err| ApplyError::new(3, "E_IO", err))?
    } else {
        Vec::new()
    };
    let staged_only = stage_only(parsed);
    if !staged_only && !existing_target_files.is_empty() && !parsed.replace {
        let has_prior = existing_ledger
            .as_ref()
            .map(|ledger| ledger.runs.iter().any(|run| run.status == "promoted"))
            .unwrap_or(false);
        let code = if has_prior {
            "E_REPLACE_REQUIRED"
        } else {
            "E_TARGET_NOT_EMPTY"
        };
        return Err(ApplyError::new(
            2,
            code,
            format!(
                "target {} already contains {} file(s); pass --replace to back up and overwrite",
                out.display(),
                existing_target_files.len()
            ),
        ));
    }

    let (stage_dir, manifest_path, manifest, importers, excluded_files) =
        stage_migration(parsed, report, diff, registry, out)?;
    verify_stage_manifest(&stage_dir, &manifest)?;

    if !staged_only {
        let source_ok =
            verify_source_unchanged(Path::new(&report.source_path), &report.source_fingerprint)?;
        if !source_ok {
            return Err(ApplyError::new(
                4,
                "E_SOURCE_MODIFIED",
                "source tree changed before promotion; staging aborted",
            ));
        }
    }

    let source_files = scan::digest_files(
        Path::new(&report.source_path),
        &collect_files(Path::new(&report.source_path))
            .map_err(|err| ApplyError::new(3, "E_IO", err))?,
    )
    .map_err(|err| ApplyError::new(3, "E_IO", err))?;

    let mut ledger = existing_ledger.unwrap_or_else(|| Ledger::new(out));
    ledger.target_root = out.to_string_lossy().into_owned();
    let staged_at = now_rfc3339();
    let manifest_digest = sha256_file(&manifest_path)
        .map_err(|err| ApplyError::new(3, "E_IO", format!("hash manifest: {err}")))?;
    let mut run = LedgerRun {
        run_id: diff.run_id.clone(),
        started_at: staged_at.clone(),
        finished_at: staged_at.clone(),
        status: if staged_only {
            "staged".to_owned()
        } else {
            "staging".to_owned()
        },
        source: LedgerSource {
            path: report.source_path.clone(),
            fingerprint: report.source_fingerprint.clone(),
            minecraft: report.minecraft.version.clone(),
            data_version: report.minecraft.data_version,
            online_mode: report.server.online_mode,
            identity_modes: report.server.identity_modes.clone(),
        },
        manifest_sha256: format!("sha256:{}", manifest_digest.0),
        importers: importers.clone(),
        files: manifest
            .files
            .iter()
            .filter(|file| file.promote)
            .map(|file| FileDigest {
                path: file.path.clone(),
                sha256: file.sha256.clone(),
                size: file.size,
            })
            .collect(),
        source_files,
        backed_up_files: Vec::new(),
        created_files: Vec::new(),
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        backup_dir: String::new(),
        acknowledgements: report.acknowledgements.clone(),
        excluded_files: excluded_files.clone(),
        rolled_back_at: None,
    };

    if staged_only {
        let staged_files = run.files.clone();
        let staged_source_files = run.source_files.clone();
        ledger.runs.push(run);
        let ledger_file =
            write_ledger(out, &ledger).map_err(|err| ApplyError::new(3, "E_IO", err))?;
        let meta_target = out
            .join(".sunrise")
            .join("migrate")
            .join("runs")
            .join(&diff.run_id);
        if !stage_dir.starts_with(&meta_target) {
            let _ = fs::create_dir_all(&meta_target);
            let _ = fs::copy(
                stage_dir.join(STAGE_META_DIR).join("report.json"),
                meta_target.join("report.json"),
            );
            let _ = fs::copy(
                stage_dir.join(STAGE_META_DIR).join("diff.json"),
                meta_target.join("diff.json"),
            );
            let _ = fs::copy(&manifest_path, meta_target.join("stage-manifest.json"));
        }
        return Ok(ApplyReport {
            schema: APPLY_SCHEMA.to_owned(),
            generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
            ok: true,
            status: "staged".to_owned(),
            exit_code: 0,
            run_id: diff.run_id.clone(),
            source_path: report.source_path.clone(),
            source_fingerprint: report.source_fingerprint.clone(),
            source_unchanged: true,
            out_path: out.to_string_lossy().into_owned(),
            stage_dir: Some(stage_dir.to_string_lossy().into_owned()),
            backup_dir: None,
            ledger_path: Some(ledger_file.to_string_lossy().into_owned()),
            files: staged_files,
            created_files: Vec::new(),
            source_files: staged_source_files,
            importers,
            excluded_files,
            blockers: Vec::new(),
            warnings: diff.warnings.clone(),
            acknowledgements: report.acknowledgements.clone(),
            diff: diff.clone(),
            report: report.clone(),
        });
    }

    let backup_rel = format!(".sunrise/migrate/backups/{}", diff.run_id);
    let backup_dir = out.join(&backup_rel);
    let before_files = collect_target_files(out).map_err(|err| ApplyError::new(3, "E_IO", err))?;
    let mut backed_up_files = Vec::new();
    if !before_files.is_empty() {
        fs::create_dir_all(backup_dir.join("files"))
            .map_err(|err| ApplyError::new(3, "E_IO", format!("create backup dir: {err}")))?;
        for rel in &before_files {
            let src = out.join(rel);
            let (hash, size) = sha256_file(&src)
                .map_err(|err| ApplyError::new(3, "E_IO", format!("hash target: {err}")))?;
            let dst = backup_dir.join("files").join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| ApplyError::new(3, "E_IO", format!("mkdir backup: {err}")))?;
            }
            fs::copy(&src, &dst)
                .map_err(|err| ApplyError::new(3, "E_IO", format!("copy backup: {err}")))?;
            backed_up_files.push(FileDigest {
                path: rel.clone(),
                sha256: format!("sha256:{hash}"),
                size,
            });
        }
        let backup_manifest = serde_json::json!({
            "schema": "migrate.backup/v1",
            "run_id": diff.run_id,
            "source_fingerprint": report.source_fingerprint,
            "files": backed_up_files,
        });
        let text = serde_json::to_string_pretty(&backup_manifest).map_err(|err| {
            ApplyError::new(3, "E_IO", format!("serialize backup manifest: {err}"))
        })?;
        fs::write(backup_dir.join("backup-manifest.json"), text)
            .map_err(|err| ApplyError::new(3, "E_IO", format!("write backup manifest: {err}")))?;
    }
    run.finished_at = now_rfc3339();
    run.backed_up_files = backed_up_files.clone();
    run.backup_dir = if backed_up_files.is_empty() {
        String::new()
    } else {
        backup_rel.clone()
    };
    let before_set: BTreeSet<String> = before_files.iter().cloned().collect();
    run.created_files = manifest
        .files
        .iter()
        .filter(|file| file.promote && !before_set.contains(&file.path))
        .map(|file| file.path.clone())
        .collect();
    let run_index = ledger.runs.len();
    ledger.runs.push(run);

    for file in manifest.files.iter().filter(|file| file.promote) {
        let src = stage_dir.join(&file.path);
        let dst = out.join(&file.path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| ApplyError::new(3, "E_IO", format!("mkdir target: {err}")))?;
        }
        let tmp = dst.with_file_name(format!(
            ".{}.promote-{}",
            dst.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
            ledger::unique_suffix()
        ));
        fs::copy(&src, &tmp)
            .map_err(|err| ApplyError::new(3, "E_IO", format!("write target temp: {err}")))?;
        fs::rename(&tmp, &dst).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            ApplyError::new(3, "E_IO", format!("promote {}: {err}", file.path))
        })?;
    }

    let run_dir = out
        .join(".sunrise")
        .join("migrate")
        .join("runs")
        .join(&diff.run_id);
    let _ = fs::create_dir_all(&run_dir);
    if stage_dir != run_dir.join("stage") {
        let _ = fs::copy(
            stage_dir.join(STAGE_META_DIR).join("report.json"),
            run_dir.join("report.json"),
        );
        let _ = fs::copy(
            stage_dir.join(STAGE_META_DIR).join("diff.json"),
            run_dir.join("diff.json"),
        );
        let _ = fs::copy(&manifest_path, run_dir.join("stage-manifest.json"));
    }

    let source_ok_after =
        verify_source_unchanged(Path::new(&report.source_path), &report.source_fingerprint)?;
    if !source_ok_after {
        return Err(ApplyError::new(
            4,
            "E_SOURCE_MODIFIED",
            "source tree changed during promotion; target may need rollback",
        ));
    }

    let promoted_files = manifest
        .files
        .iter()
        .filter(|file| file.promote)
        .map(|file| FileDigest {
            path: file.path.clone(),
            sha256: file.sha256.clone(),
            size: file.size,
        })
        .collect::<Vec<_>>();
    ledger.runs[run_index].status = "promoted".to_owned();
    ledger.runs[run_index].finished_at = now_rfc3339();
    ledger.runs[run_index].files = promoted_files.clone();
    let ledger_file = write_ledger(out, &ledger).map_err(|err| ApplyError::new(3, "E_IO", err))?;

    Ok(ApplyReport {
        schema: APPLY_SCHEMA.to_owned(),
        generator: format!("sunrise-plugin {}", env!("CARGO_PKG_VERSION")),
        ok: true,
        status: "promoted".to_owned(),
        exit_code: 0,
        run_id: diff.run_id.clone(),
        source_path: report.source_path.clone(),
        source_fingerprint: report.source_fingerprint.clone(),
        source_unchanged: true,
        out_path: out.to_string_lossy().into_owned(),
        stage_dir: Some(stage_dir.to_string_lossy().into_owned()),
        backup_dir: if backed_up_files.is_empty() {
            None
        } else {
            Some(backup_dir.to_string_lossy().into_owned())
        },
        ledger_path: Some(ledger_file.to_string_lossy().into_owned()),
        files: promoted_files,
        created_files: ledger.runs[run_index].created_files.clone(),
        source_files: ledger.runs[run_index].source_files.clone(),
        importers,
        excluded_files,
        blockers: Vec::new(),
        warnings: diff.warnings.clone(),
        acknowledgements: report.acknowledgements.clone(),
        diff: diff.clone(),
        report: report.clone(),
    })
}

fn collect_target_files(out: &Path) -> Result<Vec<String>, String> {
    if !out.exists() {
        return Ok(Vec::new());
    }
    let all = collect_files(out)?;
    Ok(all
        .into_iter()
        .filter(|rel| !rel.starts_with(".sunrise/migrate/") && !rel.starts_with(".sunrise/migrate"))
        .collect())
}

fn target_matches_digests(out: &Path, files: &[FileDigest]) -> Result<bool, String> {
    for file in files {
        let path = out.join(&file.path);
        if !path.is_file() {
            return Ok(false);
        }
        let (hash, _) = match sha256_file(&path) {
            Ok(value) => value,
            Err(_) => return Ok(false),
        };
        let expected = file.sha256.strip_prefix("sha256:").unwrap_or(&file.sha256);
        if hash != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Debug, Clone, Serialize)]
struct RollbackReport {
    schema: String,
    ok: bool,
    status: String,
    exit_code: u8,
    run_id: Option<String>,
    out_path: Option<String>,
    ledger_path: String,
    restored_files: Vec<String>,
    removed_files: Vec<String>,
    modified_files: Vec<String>,
    pre_rollback_backup: Option<String>,
    blockers: Vec<Diagnostic>,
}

impl RollbackReport {
    fn failed(failure: &ApplyError) -> Self {
        Self {
            schema: ROLLBACK_SCHEMA.to_owned(),
            ok: false,
            status: if failure.exit_code == 2 {
                "blocked".to_owned()
            } else {
                "failed".to_owned()
            },
            exit_code: failure.exit_code,
            run_id: None,
            out_path: None,
            ledger_path: String::new(),
            restored_files: Vec::new(),
            removed_files: Vec::new(),
            modified_files: Vec::new(),
            pre_rollback_backup: None,
            blockers: vec![Diagnostic::new(&failure.code, failure.message.clone())],
        }
    }
}

fn rollback_from_ledger(
    ledger_file: &Path,
    run_id: Option<&str>,
    force: bool,
    out_override: Option<&Path>,
) -> Result<RollbackReport, ApplyError> {
    let raw = fs::read_to_string(ledger_file).map_err(|err| {
        ApplyError::new(
            3,
            "E_IO",
            format!("failed to read ledger {}: {err}", ledger_file.display()),
        )
    })?;
    let mut ledger: Ledger = serde_json::from_str(&raw).map_err(|err| {
        ApplyError::new(
            3,
            "E_LEDGER_INVALID",
            format!("invalid ledger {}: {err}", ledger_file.display()),
        )
    })?;
    if ledger.schema != ledger::LEDGER_SCHEMA {
        return Err(ApplyError::new(
            3,
            "E_LEDGER_INVALID",
            format!("unsupported ledger schema '{}'", ledger.schema),
        ));
    }
    let out = if let Some(out) = out_override {
        out.to_path_buf()
    } else if !ledger.target_root.is_empty() {
        PathBuf::from(&ledger.target_root)
    } else {
        let parent = ledger_file
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .ok_or_else(|| {
                ApplyError::new(3, "E_IO", "cannot derive target directory from ledger path")
            })?;
        parent.to_path_buf()
    };

    let index = match run_id {
        Some(id) => ledger
            .runs
            .iter()
            .position(|run| run.run_id == id)
            .or_else(|| {
                ledger
                    .runs
                    .iter()
                    .position(|run| run.run_id.starts_with(id))
            })
            .ok_or_else(|| {
                ApplyError::new(
                    2,
                    "E_RUN_NOT_FOUND",
                    format!("run '{id}' not found in ledger"),
                )
            })?,
        None => ledger
            .runs
            .iter()
            .rposition(|run| run.status == "promoted")
            .ok_or_else(|| {
                ApplyError::new(2, "E_NO_PROMOTED_RUN", "no promoted run to roll back")
            })?,
    };
    if ledger.runs[index].status != "promoted" {
        return Err(ApplyError::new(
            2,
            "E_RUN_NOT_PROMOTED",
            format!(
                "run {} has status {}; only promoted runs can be rolled back",
                ledger.runs[index].run_id, ledger.runs[index].status
            ),
        ));
    }
    let run = ledger.runs[index].clone();

    let mut modified = Vec::new();
    for file in &run.files {
        let path = out.join(&file.path);
        let expected = file.sha256.strip_prefix("sha256:").unwrap_or(&file.sha256);
        match sha256_file(&path) {
            Ok((hash, _)) if hash == expected => {}
            _ => modified.push(file.path.clone()),
        }
    }
    if !modified.is_empty() && !force {
        return Err(ApplyError {
            exit_code: 6,
            code: "E_TARGET_MODIFIED".to_owned(),
            message: format!(
                "target files were modified after promotion: {}; use --force to back up and restore anyway",
                modified.join(", ")
            ),
            warnings: Vec::new(),
        });
    }

    let backup_root = if run.backup_dir.is_empty() {
        None
    } else {
        Some(out.join(&run.backup_dir))
    };
    for file in &run.backed_up_files {
        let Some(root) = backup_root.as_ref() else {
            return Err(ApplyError::new(
                6,
                "E_BACKUP_VERIFY",
                format!(
                    "ledger lists backed up file {} but backup_dir is empty",
                    file.path
                ),
            ));
        };
        let backup_path = root.join("files").join(&file.path);
        let expected = file.sha256.strip_prefix("sha256:").unwrap_or(&file.sha256);
        let (hash, _) = sha256_file(&backup_path).map_err(|err| {
            ApplyError::new(
                6,
                "E_BACKUP_VERIFY",
                format!("missing backup file {}: {err}", file.path),
            )
        })?;
        if hash != expected {
            return Err(ApplyError::new(
                6,
                "E_BACKUP_VERIFY",
                format!("backup hash mismatch for {}", file.path),
            ));
        }
    }

    let mut pre_rollback_backup = None;
    if force && !modified.is_empty() {
        let backup_name = format!("{}-pre-rollback", run.run_id);
        let backup_dir = out.join(".sunrise/migrate/backups").join(&backup_name);
        fs::create_dir_all(backup_dir.join("files")).map_err(|err| {
            ApplyError::new(3, "E_IO", format!("create pre-rollback backup: {err}"))
        })?;
        for rel in &modified {
            let src = out.join(rel);
            if src.is_file() {
                let dst = backup_dir.join("files").join(rel);
                if let Some(parent) = dst.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(&src, dst);
            }
        }
        pre_rollback_backup = Some(backup_dir.to_string_lossy().into_owned());
    }

    let mut restored = Vec::new();
    if let Some(root) = backup_root.as_ref() {
        for file in &run.backed_up_files {
            let src = root.join("files").join(&file.path);
            let dst = out.join(&file.path);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| ApplyError::new(3, "E_IO", format!("mkdir restore: {err}")))?;
            }
            let tmp = dst.with_file_name(format!(
                ".{}.rollback-{}",
                dst.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                ledger::unique_suffix()
            ));
            fs::copy(&src, &tmp)
                .map_err(|err| ApplyError::new(3, "E_IO", format!("copy restore temp: {err}")))?;
            fs::rename(&tmp, &dst).map_err(|err| {
                ApplyError::new(3, "E_IO", format!("restore {}: {err}", file.path))
            })?;
            restored.push(file.path.clone());
        }
    }
    let backed_set: BTreeSet<&str> = run
        .backed_up_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let mut removed = Vec::new();
    for path in run
        .created_files
        .iter()
        .chain(run.files.iter().map(|file| &file.path))
    {
        if backed_set.contains(path.as_str()) || removed.contains(path) {
            continue;
        }
        let target = out.join(path);
        if target.is_file() {
            fs::remove_file(&target).map_err(|err| {
                ApplyError::new(3, "E_IO", format!("remove created file {path}: {err}"))
            })?;
            removed.push(path.clone());
            let mut parent = target.parent();
            while let Some(dir) = parent {
                if dir == out || !dir.starts_with(&out) {
                    break;
                }
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                parent = dir.parent();
            }
        }
    }
    let now = now_rfc3339();
    ledger.runs[index].status = "rolled_back".to_owned();
    ledger.runs[index].rolled_back_at = Some(now.clone());
    ledger.runs[index].finished_at = now;
    let ledger_digest_path = if ledger_file == ledger_path(&out) {
        ledger_path(&out)
    } else {
        ledger_file.to_path_buf()
    };
    write_json_atomic(&ledger_digest_path, &ledger)
        .map_err(|err| ApplyError::new(3, "E_IO", err))?;

    Ok(RollbackReport {
        schema: ROLLBACK_SCHEMA.to_owned(),
        ok: true,
        status: "rolled_back".to_owned(),
        exit_code: 0,
        run_id: Some(run.run_id.clone()),
        out_path: Some(out.to_string_lossy().into_owned()),
        ledger_path: ledger_digest_path.to_string_lossy().into_owned(),
        restored_files: restored,
        removed_files: removed,
        modified_files: Vec::new(),
        pre_rollback_backup,
        blockers: Vec::new(),
    })
}

fn format_scan_human(report: &ScanReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Migration scan {} (schema {})\n",
        report.source_path, report.schema
    ));
    out.push_str(&format!(
        "  source fingerprint: {} ({} files, unchanged={})\n",
        report.source_fingerprint, report.source_file_count, report.source_unchanged
    ));
    out.push_str(&format!(
        "  minecraft: version={} data_version={} level={} worlds=[{}]\n",
        report.minecraft.version.as_deref().unwrap_or("unknown"),
        report
            .minecraft
            .data_version
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".to_owned()),
        report.minecraft.configured_level_name,
        report.minecraft.worlds.join(", ")
    ));
    out.push_str(&format!(
        "  server: online_mode={} proxy_velocity={} proxy_bungee={} geyser={} floodgate={} identity=[{}]\n",
        report.server.online_mode,
        report.server.proxy.velocity_enabled,
        report.server.proxy.bungeecord_enabled,
        report.server.geyser,
        report.server.floodgate,
        report.server.identity_modes.join(", ")
    ));
    out.push_str(&format!(
        "  uuid guard: status={} offline_mode={} checked={}\n",
        report.identity_guard.status,
        report.identity_guard.offline_mode,
        report.identity_guard.checked_identities
    ));
    out.push_str(&format!(
        "  coverage: {}/{} plugins mapped; {}\n",
        report.coverage.mapped, report.coverage.total_source_plugins, report.coverage.summary
    ));
    out.push_str("\nPlugins:\n");
    if report.plugins.is_empty() {
        out.push_str("  (none detected)\n");
    }
    for plugin in &report.plugins {
        let name = plugin.metadata.name.as_deref().unwrap_or("unknown");
        let version = plugin.metadata.version.as_deref().unwrap_or("?");
        out.push_str(&format!(
            "  [{}] {} ({name} {version}) -> {}{}\n",
            plugin.classification,
            plugin.file,
            plugin.sunrise_plugin.as_deref().unwrap_or("none"),
            plugin
                .importer
                .as_ref()
                .map(|importer| format!(" importer={importer}"))
                .unwrap_or_default()
        ));
        if let Some(guidance) = plugin.port_guidance.as_ref() {
            out.push_str(&format!("    port guidance ({}):\n", guidance.jar_id));
            for command in &guidance.commands {
                out.push_str(&format!("      {command}\n"));
            }
        }
        for warning in &plugin.warnings {
            out.push_str(&format!(
                "    warning {}: {}\n",
                warning.code, warning.message
            ));
        }
        for blocker in &plugin.blockers {
            out.push_str(&format!(
                "    blocker {}: {}\n",
                blocker.code, blocker.message
            ));
        }
    }
    if !report.certified_detections.is_empty() {
        out.push_str("\nCertified data detections:\n");
        for detection in &report.certified_detections {
            out.push_str(&format!(
                "  {}: {} status={} signature={} files={}\n",
                detection.importer,
                detection.sunrise_plugin,
                detection.status,
                detection.signature.as_deref().unwrap_or("none"),
                detection.files.join(", ")
            ));
        }
    }
    if !report.blockers.is_empty() {
        out.push_str("\nBlockers:\n");
        for blocker in &report.blockers {
            out.push_str(&format!("  - {}: {}\n", blocker.code, blocker.message));
        }
    }
    if !report.warnings.is_empty() {
        out.push_str("\nWarnings:\n");
        for warning in &report.warnings {
            out.push_str(&format!("  ~ {}: {}\n", warning.code, warning.message));
        }
    }
    out.push_str("\nSuggested sunrise-server.toml:\n");
    out.push_str(&report.suggested_sunrise_server_toml);
    out
}

fn format_plan_human(plan: &PlanReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Migration plan {} (schema {}, status {})\n",
        plan.source_path, plan.schema, plan.status
    ));
    out.push_str(&format!(
        "  run_id={} exit_code={} fingerprint={}\n",
        plan.run_id, plan.exit_code, plan.source_fingerprint
    ));
    out.push_str(&format!("  coverage: {}\n", plan.coverage.summary));
    out.push_str("\n+ add:\n");
    for item in &plan.additions {
        out.push_str(&format!("  + {} — {}\n", item.path, item.detail));
    }
    out.push_str("\n~ change:\n");
    for item in &plan.changes {
        out.push_str(&format!("  ~ {} — {}\n", item.path, item.detail));
    }
    if !plan.not_imported.is_empty() {
        out.push_str("\n- not imported:\n");
        for item in &plan.not_imported {
            out.push_str(&format!("  - {} — {}\n", item.path, item.detail));
        }
    }
    if !plan.importers.is_empty() {
        out.push_str("\nImporters:\n");
        for importer in &plan.importers {
            out.push_str(&format!(
                "  {}: status={} schema={} registered={}\n",
                importer.importer_id,
                importer.status,
                importer.schema.as_deref().unwrap_or("none"),
                importer.registered
            ));
        }
    }
    if !plan.blockers.is_empty() {
        out.push_str("\nBlockers:\n");
        for blocker in &plan.blockers {
            out.push_str(&format!("  - {}: {}\n", blocker.code, blocker.message));
        }
    }
    if !plan.warnings.is_empty() {
        out.push_str("\nWarnings:\n");
        for warning in &plan.warnings {
            out.push_str(&format!("  ~ {}: {}\n", warning.code, warning.message));
        }
    }
    out
}

fn format_apply_human(report: &ApplyReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Migration apply status={} run_id={} exit_code={}\n",
        report.status, report.run_id, report.exit_code
    ));
    out.push_str(&format!("  source: {}\n", report.source_path));
    out.push_str(&format!("  target: {}\n", report.out_path));
    if let Some(stage) = report.stage_dir.as_ref() {
        out.push_str(&format!("  stage: {stage}\n"));
    }
    if let Some(ledger_file) = report.ledger_path.as_ref() {
        out.push_str(&format!("  ledger: {ledger_file}\n"));
    }
    if let Some(backup) = report.backup_dir.as_ref() {
        out.push_str(&format!("  backup: {backup}\n"));
    }
    out.push_str(&format!(
        "  files promoted: {} created: {} backup files: {}\n",
        report.files.len(),
        report.created_files.len(),
        report
            .files
            .iter()
            .filter(|file| !file.path.is_empty())
            .count()
            .saturating_sub(report.created_files.len())
    ));
    if !report.blockers.is_empty() {
        out.push_str("Blockers:\n");
        for blocker in &report.blockers {
            out.push_str(&format!("  - {}: {}\n", blocker.code, blocker.message));
        }
    }
    if !report.warnings.is_empty() {
        out.push_str("Warnings:\n");
        for warning in &report.warnings {
            out.push_str(&format!("  ~ {}: {}\n", warning.code, warning.message));
        }
    }
    out
}

fn format_rollback_human(report: &RollbackReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Migration rollback status={} run_id={} exit_code={}\n",
        report.status,
        report.run_id.as_deref().unwrap_or("none"),
        report.exit_code
    ));
    if let Some(out_path) = report.out_path.as_ref() {
        out.push_str(&format!("  target: {out_path}\n"));
    }
    out.push_str(&format!(
        "  restored: {} removed: {}\n",
        report.restored_files.len(),
        report.removed_files.len()
    ));
    if let Some(backup) = report.pre_rollback_backup.as_ref() {
        out.push_str(&format!("  pre-rollback backup: {backup}\n"));
    }
    for blocker in &report.blockers {
        out.push_str(&format!("  - {}: {}\n", blocker.code, blocker.message));
    }
    out
}

fn format_ledger_human(ledger: &Ledger, out: &Path) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "Migration ledger {} (schema {})\n",
        ledger::ledger_path(out).display(),
        ledger.schema
    ));
    if ledger.runs.is_empty() {
        text.push_str("  (no runs)\n");
    }
    for run in &ledger.runs {
        text.push_str(&format!(
            "  {} status={} source={} files={} importers={}\n",
            run.run_id,
            run.status,
            run.source.path,
            run.files.len(),
            run.importers.len()
        ));
    }
    text
}

pub fn print_usage() {
    println!(
        "sunrise-plugin migrate - read-only Paper scanner, dry-run planner, staged migration ledger\n\
\n\
USAGE:\n\
    sunrise-plugin migrate scan <paper-dir> [--json] [--report <file>] [--accept-unmapped-plugins] [--acknowledge <key>]...\n\
    sunrise-plugin migrate plan <paper-dir> [--out <sunrise-dir>] [--json] [--accept-unmapped-plugins] [--acknowledge <key>]...\n\
    sunrise-plugin migrate apply <paper-dir> --out <sunrise-dir> [--dry-run] [--stage <dir>] [--json] [--replace] [--accept-unmapped-plugins]\n\
    sunrise-plugin migrate rollback <ledger> [--force] [--json]\n\
    sunrise-plugin migrate rollback --out <sunrise-dir> <run-id> [--force] [--json]\n\
    sunrise-plugin migrate ledger --out <sunrise-dir> [--json]\n\
    sunrise-plugin migrate <paper-dir> --out <sunrise-dir> [--dry-run] [--json]\n\
\n\
COMMON OPTIONS:\n\
    --dry-run                     scan + plan + semantic diff; zero writes to source or target\n\
    --stage <dir>                 stage the target tree at <dir> without promoting\n\
    --accept-unmapped-plugins     record unmapped jars with port-slice guidance instead of blocking\n\
    --acknowledge <key>           explicitly acknowledge a blocker key (recorded in the ledger)\n\
    --economy-provider <name>     choose the authoritative economy source when ambiguous\n\
    --currency-scale <n>          explicit decimal scale for EssentialsX balances\n\
    --since <days>                only import CoreProtect history from the last <days> days\n\
    --resolve-legacy-userdata     resolve legacy EssentialsX name-keyed userdata via usercache.json\n\
    --no-world-copy               skip world copy (plugin data only)\n\
    --replace                     allow promoting over a non-empty target after taking a backup\n\
    --report <file>               write the JSON report/diff outside the source directory\n\
    --json                        machine-readable JSON output\n\
    --quiet                       suppress human-readable output\n\
\n\
EXIT CODES: 0 clean, 2 blocked, 3 I/O, 4 source modified, 5 identity conflict, 6 staging verification failure"
    );
}
