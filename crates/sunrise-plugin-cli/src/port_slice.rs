//! Atomic Java port-slice extraction for migration planning.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::capabilities;
use crate::contracts::{
    CommandDecl, ConfigField, EventHandlerSpec, JavaAuditReport, JavaFileModel, JavaMethodModel,
    JavaTypeModel, PortSlice, PortSliceKind, PortSliceReport, PortTarget,
};
use crate::java_audit::audit_java_plugin;
use crate::java_syntax::parse_java_source;

const SKIP_DIRS: &[&str] = &["target", "build", ".git"];

struct JavaFile {
    relative: String,
    source: String,
    model: JavaFileModel,
}

pub fn extract_port_slices(java_dir: &Path) -> Result<PortSliceReport, String> {
    let audit = audit_java_plugin(java_dir)?;
    let files = load_java_files(java_dir)?;
    let mut slices = Vec::new();

    for java in &files {
        for ty in &java.model.types {
            let is_runnable = ty.extends.iter().chain(ty.implements.iter()).any(|raw| {
                matches!(
                    simple_type_id(raw).to_lowercase().as_str(),
                    "bukkitrunnable" | "runnable" | "timertask"
                )
            });
            if is_runnable {
                let method = ty
                    .methods
                    .iter()
                    .find(|method| method.name == "run" && method.body_start_line > 0)
                    .or_else(|| ty.methods.iter().find(|method| method.body_start_line > 0))
                    .or_else(|| ty.methods.first());
                slices.push(build_slice(SliceRequest {
                    kind: PortSliceKind::ScheduledTask,
                    name: ty.name.clone(),
                    java,
                    ty,
                    method,
                    command: None,
                    handler: None,
                    audit: &audit,
                }));
                continue;
            }
            for method in &ty.methods {
                if method.body_start_line == 0 || method.body_end_line < method.body_start_line {
                    continue;
                }
                let body =
                    source_lines_range(&java.source, method.body_start_line, method.body_end_line);
                if body.contains("runTask") || body.contains("scheduleSync") {
                    slices.push(build_slice(SliceRequest {
                        kind: PortSliceKind::ScheduledTask,
                        name: method.name.clone(),
                        java,
                        ty,
                        method: Some(method),
                        command: None,
                        handler: None,
                        audit: &audit,
                    }));
                }
            }
        }
    }

    for command in &audit.command_details {
        let found = find_command_method(&files, command);
        match found {
            Some((java, ty, method)) => slices.push(build_slice(SliceRequest {
                kind: PortSliceKind::Command,
                name: command.name.clone(),
                java,
                ty,
                method: Some(method),
                command: Some(command),
                handler: None,
                audit: &audit,
            })),
            None => {
                let fallback = files.first().and_then(|java| {
                    let ty = java.model.types.first()?;
                    let method = ty.methods.iter().find(|method| method.body_start_line > 0);
                    Some((java, ty, method))
                });
                if let Some((java, ty, method)) = fallback {
                    slices.push(build_slice(SliceRequest {
                        kind: PortSliceKind::Command,
                        name: command.name.clone(),
                        java,
                        ty,
                        method,
                        command: Some(command),
                        handler: None,
                        audit: &audit,
                    }));
                } else {
                    let (method_signature, body_start_line, body_end_line, source) =
                        (None, 0, 0, String::new());
                    slices.push(PortSlice {
                        id: String::new(),
                        order: 0,
                        kind: PortSliceKind::Command,
                        name: command.name.clone(),
                        source_file: String::new(),
                        source_class: None,
                        method_signature,
                        body_start_line,
                        body_end_line,
                        source,
                        imports: Vec::new(),
                        config_keys: Vec::new(),
                        sql_tables: Vec::new(),
                        permissions: command
                            .permission
                            .as_deref()
                            .map(str::trim)
                            .filter(|permission| !permission.is_empty())
                            .map(|permission| vec![permission.to_owned()])
                            .unwrap_or_default(),
                        sdk_targets: vec![command_target(&audit)],
                        depends_on: Vec::new(),
                        target_file: "src/commands.rs".to_owned(),
                    });
                }
            }
        }
    }

    for handler in &audit.structure.event_handlers {
        if let Some((java, ty, method)) = find_event_method(&files, handler) {
            slices.push(build_slice(SliceRequest {
                kind: PortSliceKind::EventHandler,
                name: handler.method_name.clone(),
                java,
                ty,
                method: Some(method),
                command: None,
                handler: Some(handler),
                audit: &audit,
            }));
        } else {
            let Some(java) = files.iter().find(|java| {
                java.relative == handler.file || java.relative.ends_with(handler.file.as_str())
            }) else {
                continue;
            };
            let Some(ty) = java.model.types.first() else {
                continue;
            };
            slices.push(build_slice(SliceRequest {
                kind: PortSliceKind::EventHandler,
                name: handler.method_name.clone(),
                java,
                ty,
                method: None,
                command: None,
                handler: Some(handler),
                audit: &audit,
            }));
        }
    }

    slices.sort_by(|left, right| {
        (
            kind_rank(left.kind),
            left.source_file.as_str(),
            left.body_start_line,
            left.name.as_str(),
        )
            .cmp(&(
                kind_rank(right.kind),
                right.source_file.as_str(),
                right.body_start_line,
                right.name.as_str(),
            ))
    });

    let mut used_ids = BTreeSet::new();
    for (index, slice) in slices.iter_mut().enumerate() {
        slice.order = index + 1;
        let base = format!("{}-{}", kind_slug(slice.kind), slugify(&slice.name));
        let mut candidate = base.clone();
        let mut suffix = 2usize;
        while !used_ids.insert(candidate.clone()) {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        slice.id = candidate;
    }

    let ids_and_tables: Vec<(String, PortSliceKind, Vec<String>)> = slices
        .iter()
        .map(|slice| (slice.id.clone(), slice.kind, slice.sql_tables.clone()))
        .collect();
    for (index, slice) in slices.iter_mut().enumerate() {
        if slice.kind != PortSliceKind::ScheduledTask || slice.sql_tables.is_empty() {
            continue;
        }
        let mut depends_on = Vec::new();
        for (earlier_id, earlier_kind, earlier_tables) in &ids_and_tables[..index] {
            if *earlier_kind != PortSliceKind::ScheduledTask || earlier_tables.is_empty() {
                continue;
            }
            if earlier_tables
                .iter()
                .any(|table| slice.sql_tables.contains(table))
            {
                depends_on.push(earlier_id.clone());
            }
        }
        slice.depends_on = depends_on;
    }

    let total_slices = slices.len();
    Ok(PortSliceReport {
        schema_version: 1,
        plugin_name: audit.plugin_name.clone(),
        main_class: audit.main_class.clone(),
        java_dir: java_dir.to_string_lossy().to_string(),
        total_slices,
        slices,
        diagnostics: audit.parse_diagnostics.clone(),
        written_files: Vec::new(),
    })
}

pub fn format_port_slices_markdown(report: &PortSliceReport) -> String {
    let mut out = String::new();
    out.push_str("# Java → Sunrise Port Slices\n\n");
    out.push_str(&format!(
        "- **Plugin:** {}\n",
        report.plugin_name.as_deref().unwrap_or("<plugin>")
    ));
    if let Some(main_class) = &report.main_class {
        out.push_str(&format!("- **Main class:** `{main_class}`\n"));
    }
    out.push_str(&format!("- **Java dir:** `{}`\n", report.java_dir));
    out.push_str(&format!("- **Total slices:** {}\n", report.total_slices));
    out.push('\n');

    if report.slices.is_empty() {
        out.push_str("No port slices were extracted.\n");
    } else {
        out.push_str("## Execution order\n\n");
        for slice in &report.slices {
            out.push_str(&format!(
                "{}. `{}` `{}` → `{}`\n",
                slice.order,
                kind_slug(slice.kind),
                slice.name,
                slice.target_file
            ));
        }
        out.push('\n');
        for slice in &report.slices {
            out.push_str(&render_slice_markdown(slice, 2));
            out.push('\n');
        }
    }

    if !report.diagnostics.is_empty() {
        out.push_str("## Diagnostics\n\n");
        for diagnostic in &report.diagnostics {
            let location = match (&diagnostic.file, diagnostic.line) {
                (Some(file), Some(line)) => format!("`{file}:{line}`"),
                (Some(file), None) => format!("`{file}`"),
                _ => "unknown".to_owned(),
            };
            out.push_str(&format!(
                "- **{}** {location}: {}\n",
                diagnostic.level, diagnostic.message
            ));
        }
    }
    out
}

fn render_slice_markdown(slice: &PortSlice, heading_level: usize) -> String {
    let hashes = "#".repeat(heading_level);
    let mut out = String::new();
    out.push_str(&format!(
        "{hashes} {}. {} ({:?})\n\n",
        slice.order, slice.name, slice.kind
    ));
    out.push_str(&format!("- **ID:** `{}`\n", slice.id));
    out.push_str(&format!("- **Kind:** {:?}\n", slice.kind));
    out.push_str(&format!("- **Target file:** `{}`\n", slice.target_file));
    if let Some(class) = &slice.source_class {
        out.push_str(&format!("- **Source class:** `{class}`\n"));
    }
    out.push_str(&format!(
        "- **Source:** `{}:{}-{}`\n",
        slice.source_file, slice.body_start_line, slice.body_end_line
    ));
    if let Some(signature) = &slice.method_signature {
        out.push_str(&format!("- **Method signature:** `{signature}`\n"));
    }
    out.push_str(&format!(
        "- **Imports:** {}\n",
        list_or_none(&slice.imports)
    ));
    out.push_str(&format!(
        "- **Config keys:** {}\n",
        list_or_none(&slice.config_keys)
    ));
    out.push_str(&format!(
        "- **SQL tables:** {}\n",
        list_or_none(&slice.sql_tables)
    ));
    out.push_str(&format!(
        "- **Permissions:** {}\n",
        list_or_none(&slice.permissions)
    ));
    if slice.sdk_targets.is_empty() {
        out.push_str("- **SDK targets:** none\n");
    } else {
        out.push_str("- **SDK targets:**\n");
        for target in &slice.sdk_targets {
            out.push_str(&format!(
                "  - `{}` → `{}`",
                target.java_api, target.sunrise_target
            ));
            if let Some(capability) = &target.capability {
                out.push_str(&format!(" (capability `{capability}`)"));
            }
            if let Some(host_trait) = &target.host_trait {
                out.push_str(&format!(" host_trait `{host_trait}`"));
            }
            if let Some(owner_method) = &target.owner_method {
                out.push_str(&format!(" owner_method `{owner_method}`"));
            }
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "- **Depends on:** {}\n\n",
        list_or_none(&slice.depends_on)
    ));
    if !slice.source.is_empty() {
        out.push_str("```java\n");
        out.push_str(&slice.source);
        if !slice.source.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
    }
    out
}

pub fn write_port_slice_files(
    report: &PortSliceReport,
    out_dir: &Path,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(out_dir)
        .map_err(|err| format!("failed to create {}: {err}", out_dir.display()))?;

    let mut slice_files = Vec::new();
    for slice in &report.slices {
        let slug = {
            let name_slug = slugify(&slice.name);
            if name_slug == "slice" {
                slugify(&slice.id)
            } else {
                name_slug
            }
        };
        let relative = format!("slices/{:02}-{slug}.md", slice.order);
        let content = render_slice_markdown(slice, 1);
        slice_files.push((relative, content));
    }

    let mut written = Vec::new();
    written.push("port-slices.json".to_owned());
    written.push("PORT_SLICES.md".to_owned());
    for (relative, _) in &slice_files {
        written.push(relative.clone());
    }

    let mut report_for_json = report.clone();
    report_for_json.written_files = written.clone();
    let json = serde_json::to_string_pretty(&report_for_json)
        .map_err(|err| format!("failed to serialize port slices: {err}"))?;
    write_output(out_dir, "port-slices.json", &(json + "\n"))?;
    write_output(
        out_dir,
        "PORT_SLICES.md",
        &format_port_slices_markdown(report),
    )?;
    for (relative, content) in &slice_files {
        write_output(out_dir, relative, content)?;
    }
    Ok(written)
}

fn write_output(out_dir: &Path, relative: &str, content: &str) -> Result<(), String> {
    let path = safe_join(out_dir, relative)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    fs::write(&path, content).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn safe_join(out_dir: &Path, relative: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(relative);
    if rel_path.is_absolute() {
        return Err(format!("invalid output path: {relative}"));
    }
    let mut target = out_dir.to_path_buf();
    for component in rel_path.components() {
        match component {
            Component::Normal(part) => target.push(part),
            _ => return Err(format!("invalid output path: {relative}")),
        }
    }
    Ok(target)
}

fn load_java_files(java_dir: &Path) -> Result<Vec<JavaFile>, String> {
    let mut paths = Vec::new();
    collect_java_paths(java_dir, &mut paths)?;
    paths.sort();
    let mut files = Vec::new();
    for path in paths {
        let source = fs::read_to_string(&path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let relative = relative_path(java_dir, &path);
        let Ok(model) = parse_java_source(&relative, &source) else {
            continue;
        };
        files.push(JavaFile {
            relative,
            source,
            model,
        });
    }
    Ok(files)
}

fn collect_java_paths(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries = fs::read_dir(dir)
        .map_err(|err| format!("failed to read directory {}: {err}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read directory entry: {err}"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            if SKIP_DIRS.iter().any(|skip| *skip == name.to_string_lossy()) {
                continue;
            }
            collect_java_paths(&path, out)?;
        } else if file_type.is_file() && path.extension().is_some_and(|ext| ext == "java") {
            out.push(path);
        }
    }
    Ok(())
}

fn relative_path(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

struct SliceRequest<'a> {
    kind: PortSliceKind,
    name: String,
    java: &'a JavaFile,
    ty: &'a JavaTypeModel,
    method: Option<&'a JavaMethodModel>,
    command: Option<&'a CommandDecl>,
    handler: Option<&'a EventHandlerSpec>,
    audit: &'a JavaAuditReport,
}

fn build_slice(request: SliceRequest<'_>) -> PortSlice {
    let SliceRequest {
        kind,
        name,
        java,
        ty,
        method,
        command,
        handler,
        audit,
    } = request;
    let (method_signature, body_start_line, body_end_line, source, method_line) = match method {
        Some(method) => {
            let signature = extract_method_signature(&java.source, method);
            if method.body_start_line > 0 && method.body_end_line >= method.body_start_line {
                let source =
                    source_lines_range(&java.source, method.body_start_line, method.body_end_line);
                (
                    signature,
                    method.body_start_line,
                    method.body_end_line,
                    source,
                    method.line,
                )
            } else {
                (signature, 0, 0, String::new(), method.line)
            }
        }
        None => (None, 0, 0, String::new(), 0),
    };

    let hint_line = handler.map(|handler| handler.line).unwrap_or(0);
    let line_start = if method_line > 0 && hint_line > 0 {
        method_line.min(hint_line)
    } else {
        method_line.max(hint_line)
    };
    let line_end = if body_end_line >= line_start && body_end_line > 0 {
        body_end_line
    } else {
        line_start
    };

    let mut context = String::new();
    context.push_str(&source);
    context.push(' ');
    if let Some(signature) = &method_signature {
        context.push_str(signature);
        context.push(' ');
    }
    context.push_str(&ty.name);
    context.push(' ');
    for parent in ty.extends.iter().chain(ty.implements.iter()) {
        context.push_str(parent);
        context.push(' ');
    }
    if let Some(method) = method {
        for annotation in &method.annotations {
            context.push_str(&annotation.name);
            context.push(' ');
            for arg in &annotation.arguments {
                if let Some(arg_name) = &arg.name {
                    context.push_str(arg_name);
                    context.push(' ');
                }
                context.push_str(&arg.value);
                context.push(' ');
            }
        }
        for param in &method.params {
            context.push_str(&param.ty);
            context.push(' ');
        }
    }
    if let Some(command) = command {
        context.push_str(&command.name);
        context.push(' ');
        for alias in &command.aliases {
            context.push_str(alias);
            context.push(' ');
        }
    }
    if let Some(handler) = handler {
        context.push_str(&handler.event_type);
        context.push(' ');
        if let Some(sdk_event) = &handler.sdk_event {
            context.push_str(sdk_event);
            context.push(' ');
        }
    }

    let imports = relevant_imports(&java.model, &context);
    let config_keys = match_config_keys(&source, audit);
    let sql_tables = match_sql_tables(&source, audit);
    let mut permissions = BTreeSet::new();
    if let Some(command) = command {
        if let Some(permission) = command
            .permission
            .as_deref()
            .map(str::trim)
            .filter(|permission| !permission.is_empty())
        {
            permissions.insert(permission.to_owned());
        }
    }
    for permission in source_permissions(&source, audit) {
        permissions.insert(permission);
    }
    let permissions: Vec<String> = permissions.into_iter().collect();

    let target_file = match kind {
        PortSliceKind::Command => "src/commands.rs".to_owned(),
        PortSliceKind::EventHandler => "src/events.rs".to_owned(),
        PortSliceKind::ScheduledTask => {
            if sql_tables.is_empty() {
                "src/lib.rs".to_owned()
            } else {
                "src/storage.rs".to_owned()
            }
        }
    };

    let mut sdk_targets = Vec::new();
    match kind {
        PortSliceKind::Command => push_target(&mut sdk_targets, command_target(audit)),
        PortSliceKind::EventHandler => push_target(&mut sdk_targets, event_target(handler, audit)),
        PortSliceKind::ScheduledTask => push_target(&mut sdk_targets, scheduled_target(audit)),
    }
    for capability_id in collect_capabilities(audit, &java.relative, line_start, line_end, kind) {
        if let Some(capability) = capabilities::find(&capability_id) {
            let finding = audit
                .findings
                .iter()
                .find(|finding| finding.capabilities.iter().any(|id| id == &capability_id));
            push_target(
                &mut sdk_targets,
                PortTarget {
                    java_api: finding
                        .map(|finding| finding.java_api.clone())
                        .unwrap_or_else(|| capability.title.to_owned()),
                    sunrise_target: finding
                        .map(|finding| finding.sunrise_equivalent.clone())
                        .unwrap_or_else(|| capability.host_trait.to_owned()),
                    capability: Some(capability.id.to_owned()),
                    host_trait: Some(capability.host_trait.to_owned()),
                    owner_method: Some(capability.owner_method.to_owned()),
                },
            );
        }
    }

    PortSlice {
        id: String::new(),
        order: 0,
        kind,
        name,
        source_file: java.relative.clone(),
        source_class: Some(ty.name.clone()),
        method_signature,
        body_start_line,
        body_end_line,
        source,
        imports,
        config_keys,
        sql_tables,
        permissions,
        sdk_targets,
        depends_on: Vec::new(),
        target_file,
    }
}

fn command_target(audit: &JavaAuditReport) -> PortTarget {
    let sunrise_target = audit
        .findings
        .iter()
        .find(|finding| finding.java_api == "CommandExecutor / TabCompleter")
        .map(|finding| finding.sunrise_equivalent.clone())
        .unwrap_or_else(|| "CommandHost / CommandSpec".to_owned());
    PortTarget {
        java_api: "CommandExecutor / TabCompleter".to_owned(),
        sunrise_target,
        capability: None,
        host_trait: Some("CommandHost".to_owned()),
        owner_method: None,
    }
}

fn event_target(handler: Option<&EventHandlerSpec>, audit: &JavaAuditReport) -> PortTarget {
    let java_api = handler
        .map(|handler| handler.event_type.trim())
        .filter(|event_type| !event_type.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "@EventHandler / Listener".to_owned());
    let sunrise_target = handler
        .and_then(|handler| handler.sdk_event.clone())
        .or_else(|| {
            audit
                .findings
                .iter()
                .find(|finding| finding.java_api == "@EventHandler / Listener")
                .map(|finding| finding.sunrise_equivalent.clone())
        })
        .unwrap_or_else(|| "EventBus::subscribe".to_owned());
    PortTarget {
        java_api,
        sunrise_target,
        capability: None,
        host_trait: Some("EventBus".to_owned()),
        owner_method: None,
    }
}

fn scheduled_target(audit: &JavaAuditReport) -> PortTarget {
    let finding = audit
        .findings
        .iter()
        .find(|finding| finding.java_api.contains("BukkitScheduler"));
    let capability = capabilities::find("multitick_scheduler");
    PortTarget {
        java_api: finding
            .map(|finding| finding.java_api.clone())
            .unwrap_or_else(|| {
                "BukkitScheduler / BukkitRunnable / Folia region schedulers".to_owned()
            }),
        sunrise_target: finding
            .map(|finding| finding.sunrise_equivalent.clone())
            .unwrap_or_else(|| "GlobalRegionScheduler::run_at_fixed_rate".to_owned()),
        capability: Some("multitick_scheduler".to_owned()),
        host_trait: capability.map(|capability| capability.host_trait.to_owned()),
        owner_method: capability.map(|capability| capability.owner_method.to_owned()),
    }
}

fn collect_capabilities(
    audit: &JavaAuditReport,
    file: &str,
    line_start: u32,
    line_end: u32,
    kind: PortSliceKind,
) -> Vec<String> {
    let mut capabilities = Vec::new();
    if line_start > 0 {
        for finding in &audit.findings {
            if finding.capabilities.is_empty() {
                continue;
            }
            let overlaps = finding.locations.iter().any(|location| {
                location.file == file && location.line >= line_start && location.line <= line_end
            });
            if !overlaps {
                continue;
            }
            for capability in &finding.capabilities {
                if !capabilities.contains(capability) {
                    capabilities.push(capability.clone());
                }
            }
        }
    }
    if kind == PortSliceKind::ScheduledTask
        && !capabilities.iter().any(|id| id == "multitick_scheduler")
    {
        capabilities.push("multitick_scheduler".to_owned());
    }
    capabilities
}

fn push_target(targets: &mut Vec<PortTarget>, target: PortTarget) {
    if !targets.contains(&target) {
        targets.push(target);
    }
}

fn find_command_method<'a>(
    files: &'a [JavaFile],
    command: &CommandDecl,
) -> Option<(&'a JavaFile, &'a JavaTypeModel, &'a JavaMethodModel)> {
    let needles: Vec<String> = std::iter::once(command.name.to_lowercase())
        .chain(command.aliases.iter().map(|alias| alias.to_lowercase()))
        .map(|needle| needle.trim().to_owned())
        .filter(|needle| !needle.is_empty())
        .collect();
    let mut best: Option<(i32, &JavaFile, &JavaTypeModel, &JavaMethodModel)> = None;
    for java in files {
        for ty in &java.model.types {
            for method in &ty.methods {
                if method.body_start_line == 0 || method.body_end_line < method.body_start_line {
                    continue;
                }
                let source =
                    source_lines_range(&java.source, method.body_start_line, method.body_end_line);
                let literals: Vec<String> = java_string_literals(&source)
                    .into_iter()
                    .map(|literal| literal.to_lowercase())
                    .collect();
                let method_name = method.name.to_lowercase();
                let mut score = 0i32;
                for needle in &needles {
                    if literals.iter().any(|literal| literal == needle) {
                        score += 100;
                    }
                    if method_name.contains(needle.as_str()) {
                        score += 60;
                    }
                }
                if method.name == "onCommand" || method.name == "onTabComplete" {
                    score += 15;
                }
                if score > 0
                    && best
                        .as_ref()
                        .is_none_or(|(best_score, ..)| score > *best_score)
                {
                    best = Some((score, java, ty, method));
                }
            }
        }
    }
    if let Some((_, java, ty, method)) = best {
        return Some((java, ty, method));
    }
    for java in files {
        for ty in &java.model.types {
            for method in &ty.methods {
                if method.body_start_line == 0 {
                    continue;
                }
                let method_name = method.name.to_lowercase();
                if method.name == "onCommand"
                    || needles
                        .iter()
                        .any(|needle| method_name.contains(needle.as_str()))
                {
                    return Some((java, ty, method));
                }
            }
        }
    }
    None
}

fn find_event_method<'a>(
    files: &'a [JavaFile],
    handler: &EventHandlerSpec,
) -> Option<(&'a JavaFile, &'a JavaTypeModel, &'a JavaMethodModel)> {
    let mut best: Option<(u32, &JavaFile, &JavaTypeModel, &JavaMethodModel)> = None;
    for java in files {
        if java.relative != handler.file && !java.relative.ends_with(handler.file.as_str()) {
            continue;
        }
        for ty in &java.model.types {
            for method in &ty.methods {
                if method.name != handler.method_name {
                    continue;
                }
                let distance = method.line.abs_diff(handler.line);
                if best
                    .as_ref()
                    .is_none_or(|(best_distance, ..)| distance < *best_distance)
                {
                    best = Some((distance, java, ty, method));
                }
            }
        }
    }
    best.map(|(_, java, ty, method)| (java, ty, method))
}

fn extract_method_signature(source: &str, method: &JavaMethodModel) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let decl_line = method.line.max(1) as usize;
    if decl_line > lines.len() {
        return None;
    }
    let mut start = decl_line;
    while start > 1 {
        let previous = lines[start - 2].trim();
        if previous.is_empty()
            || previous.ends_with(';')
            || previous.ends_with('{')
            || previous.ends_with('}')
        {
            break;
        }
        if is_modifier_only(previous) {
            start -= 1;
        } else {
            break;
        }
    }
    let end_line = if method.body_start_line >= method.line && method.body_start_line > 0 {
        method.body_start_line as usize
    } else {
        decl_line
    };
    let end = end_line.min(lines.len());
    if start > end {
        return None;
    }
    let mut header = String::new();
    for line in &lines[start - 1..end] {
        if !header.is_empty() {
            header.push(' ');
        }
        header.push_str(line.trim());
    }
    if let Some(position) = header.find('{') {
        header.truncate(position);
    }
    if let Some(position) = header.find(';') {
        header.truncate(position);
    }
    let normalized = header.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = normalized.trim().trim_end_matches('{').trim();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized.to_owned())
    }
}

fn is_modifier_only(line: &str) -> bool {
    const MODIFIERS: &[&str] = &[
        "public",
        "private",
        "protected",
        "static",
        "final",
        "abstract",
        "default",
        "synchronized",
        "native",
        "strictfp",
    ];
    let mut saw_any = false;
    for token in line.split_whitespace() {
        if MODIFIERS.contains(&token) {
            saw_any = true;
        } else {
            return false;
        }
    }
    saw_any
}

fn source_lines_range(source: &str, start: u32, end: u32) -> String {
    if start == 0 || end == 0 || end < start {
        return String::new();
    }
    let lines: Vec<&str> = source.lines().collect();
    let start_index = start as usize;
    if start_index > lines.len() {
        return String::new();
    }
    let end_index = (end as usize).min(lines.len());
    lines[start_index - 1..end_index].join("\n")
}

fn relevant_imports(model: &JavaFileModel, context: &str) -> Vec<String> {
    let mut imports = Vec::new();
    for import in &model.imports {
        let include = if import.path.ends_with(".*") {
            true
        } else {
            let simple = import
                .path
                .rsplit('.')
                .next()
                .unwrap_or(import.path.as_str());
            contains_word(context, simple)
        };
        if !include {
            continue;
        }
        let rendered = if import.is_static {
            format!("static {}", import.path)
        } else {
            import.path.clone()
        };
        if !imports.contains(&rendered) {
            imports.push(rendered);
        }
    }
    imports.sort();
    imports
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0usize;
    while let Some(position) = haystack[from..].find(needle) {
        let start = from + position;
        let end = start + needle.len();
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_ident_char(ch));
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_ident_char(ch));
        if before_ok && after_ok {
            return true;
        }
        from = start + needle.len().max(1);
        if from >= haystack.len() {
            break;
        }
    }
    false
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn match_config_keys(source: &str, audit: &JavaAuditReport) -> Vec<String> {
    let Some(config) = &audit.structure.config else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    flatten_config_fields(&config.fields, &mut fields);
    let literals = java_string_literals(source);
    let mut matched = BTreeSet::new();
    for (path, key) in fields {
        if path.is_empty() && key.is_empty() {
            continue;
        }
        let hit = literals
            .iter()
            .any(|literal| literal == &path || literal == &key)
            || (!path.is_empty() && source.contains(&format!("\"{path}\"")))
            || (!key.is_empty() && source.contains(&format!("\"{key}\"")));
        if hit {
            let value = if path.is_empty() { key } else { path };
            matched.insert(value);
        }
    }
    matched.into_iter().collect()
}

fn flatten_config_fields(fields: &[ConfigField], out: &mut Vec<(String, String)>) {
    for field in fields {
        out.push((field.path.clone(), field.key.clone()));
        flatten_config_fields(&field.children, out);
    }
}

fn match_sql_tables(source: &str, audit: &JavaAuditReport) -> Vec<String> {
    let Some(sql) = &audit.structure.sql else {
        return Vec::new();
    };
    let lower_source = source.to_lowercase();
    let mut matched = BTreeSet::new();
    for table in &sql.tables {
        if contains_word(&lower_source, &table.name.to_lowercase()) {
            matched.insert(table.name.clone());
        }
    }
    matched.into_iter().collect()
}

fn source_permissions(source: &str, audit: &JavaAuditReport) -> Vec<String> {
    let mut permissions = BTreeSet::new();
    for literal in permission_literals(source) {
        if !literal.is_empty() {
            permissions.insert(literal);
        }
    }
    let literals = java_string_literals(source);
    for permission in &audit.permission_details {
        if literals.iter().any(|literal| literal == &permission.node) {
            permissions.insert(permission.node.clone());
        }
    }
    permissions.into_iter().collect()
}

fn permission_literals(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = source;
    while let Some(position) = rest.find("hasPermission") {
        let after = &rest[position + "hasPermission".len()..];
        if let Some(literal) = first_string_literal(after) {
            out.push(literal);
        }
        rest = after;
    }
    out
}

fn first_string_literal(source: &str) -> Option<String> {
    let start = source.find('"')?;
    let rest = &source[start + 1..];
    let mut value = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            value.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(value);
        } else {
            value.push(ch);
        }
    }
    None
}

fn java_string_literals(source: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let chars: Vec<char> = source.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] != '"' {
            index += 1;
            continue;
        }
        if index + 2 < chars.len() && chars[index + 1] == '"' && chars[index + 2] == '"' {
            index += 3;
            let mut value = String::new();
            while index < chars.len() {
                if chars[index] == '"'
                    && index + 2 < chars.len()
                    && chars[index + 1] == '"'
                    && chars[index + 2] == '"'
                {
                    index += 3;
                    break;
                }
                if chars[index] == '\\' && index + 1 < chars.len() {
                    index += 1;
                }
                value.push(chars[index]);
                index += 1;
            }
            literals.push(value);
            continue;
        }
        index += 1;
        let mut value = String::new();
        while index < chars.len() {
            let ch = chars[index];
            if ch == '\\' && index + 1 < chars.len() {
                value.push(chars[index + 1]);
                index += 2;
                continue;
            }
            if ch == '"' {
                index += 1;
                break;
            }
            value.push(ch);
            index += 1;
        }
        literals.push(value);
    }
    literals
}

fn simple_type_id(raw: &str) -> String {
    let base = raw.trim().split('<').next().unwrap_or(raw).trim();
    base.rsplit('.').next().unwrap_or(base).trim().to_owned()
}

fn kind_rank(kind: PortSliceKind) -> u8 {
    match kind {
        PortSliceKind::ScheduledTask => 0,
        PortSliceKind::Command => 1,
        PortSliceKind::EventHandler => 2,
    }
}

fn kind_slug(kind: PortSliceKind) -> &'static str {
    match kind {
        PortSliceKind::ScheduledTask => "scheduled-task",
        PortSliceKind::Command => "command",
        PortSliceKind::EventHandler => "event-handler",
    }
}

fn slugify(raw: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        "slice".to_owned()
    } else {
        slug
    }
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items
            .iter()
            .map(|item| format!("`{item}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock before epoch")
                .as_nanos();
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-port-slice-{label}-{}-{nonce}-{unique}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, content).expect("write fixture file");
    }

    fn sample_plugin(root: &Path) {
        write_file(
            root,
            "src/main/resources/plugin.yml",
            "name: DemoPlugin\n\
             version: 1.0.0\n\
             main: com.example.DemoPlugin\n\
             commands:\n\
             \x20 hello:\n\
             \x20   description: Greet a player\n\
             \x20   aliases: [hi]\n\
             \x20   permission: demo.hello\n\
             permissions:\n\
             \x20 demo.hello:\n\
             \x20   default: true\n\
             \x20 demo.admin:\n\
             \x20   default: op\n",
        );
        write_file(
            root,
            "src/main/resources/config.yml",
            "motd: Welcome\n\
             database:\n\
             \x20 host: localhost\n",
        );
        write_file(
            root,
            "src/main/java/com/example/DemoPlugin.java",
            r#"package com.example;

import org.bukkit.Bukkit;
import org.bukkit.command.Command;
import org.bukkit.command.CommandExecutor;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Player;
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.event.player.PlayerJoinEvent;

public class DemoPlugin implements Listener, CommandExecutor {
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        if (command.getName().equalsIgnoreCase("hello")) {
            String motd = getConfig().getString("motd");
            sender.sendMessage(motd);
            return true;
        }
        return false;
    }

    @EventHandler(priority = EventPriority.HIGH, ignoreCancelled = true)
    public void onJoin(PlayerJoinEvent event) {
        Player player = event.getPlayer();
        if (player.hasPermission("demo.admin")) {
            player.sendMessage(getConfig().getString("database.host"));
        }
    }
}
"#,
        );
        write_file(
            root,
            "src/main/java/com/example/SessionSyncTask.java",
            r#"package com.example;

import org.bukkit.scheduler.BukkitRunnable;

public class SessionSyncTask extends BukkitRunnable {
    @Override
    public void run() {
        String sql = "CREATE TABLE sessions (id INTEGER PRIMARY KEY, owner TEXT)";
        String query = "SELECT * FROM sessions";
        System.out.println(sql + query);
    }
}
"#,
        );
        write_file(
            root,
            "src/main/java/com/example/CleanupTask.java",
            r#"package com.example;

import org.bukkit.scheduler.BukkitRunnable;

public class CleanupTask extends BukkitRunnable {
    @Override
    public void run() {
        String query = "DELETE FROM sessions WHERE owner = ?";
        System.out.println(query);
    }
}
"#,
        );
        write_file(
            root,
            "src/main/java/com/example/Ticker.java",
            r#"package com.example;

public class Ticker implements Runnable {
    @Override
    public void run() {
        Bukkit.getScheduler().runTaskTimer(null, null, 20L, 20L);
    }
}
"#,
        );
        write_file(
            root,
            "target/generated/Ignored.java",
            r#"package com.example;
public class Ignored implements Runnable { public void run() {} }
"#,
        );
    }

    #[test]
    fn extracts_commands_events_and_scheduled_tasks_with_metadata() {
        let temp = TempDir::new("full");
        sample_plugin(&temp.path);

        let report = extract_port_slices(&temp.path).expect("extract succeeds");
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.plugin_name.as_deref(), Some("DemoPlugin"));
        assert_eq!(report.main_class.as_deref(), Some("com.example.DemoPlugin"));
        assert_eq!(report.total_slices, report.slices.len());
        assert!(report.diagnostics.is_empty());

        let orders: Vec<usize> = report.slices.iter().map(|slice| slice.order).collect();
        assert_eq!(orders, (1..=report.slices.len()).collect::<Vec<_>>());
        let ranks: Vec<u8> = report
            .slices
            .iter()
            .map(|slice| kind_rank(slice.kind))
            .collect();
        assert!(ranks.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(
            report
                .slices
                .iter()
                .all(|slice| !slice.source_file.contains("target/"))
        );

        let command_slice = report
            .slices
            .iter()
            .find(|slice| slice.kind == PortSliceKind::Command && slice.name == "hello")
            .expect("command slice");
        assert_eq!(command_slice.target_file, "src/commands.rs");
        assert_eq!(command_slice.source_class.as_deref(), Some("DemoPlugin"));
        assert!(
            command_slice
                .method_signature
                .as_deref()
                .is_some_and(|signature| signature.contains("onCommand(CommandSender sender"))
        );
        assert!(
            command_slice
                .source
                .contains("command.getName().equalsIgnoreCase(\"hello\")")
        );
        assert_eq!(command_slice.config_keys, vec!["motd"]);
        assert_eq!(command_slice.permissions, vec!["demo.hello"]);
        assert!(
            command_slice
                .imports
                .contains(&"org.bukkit.command.CommandSender".to_owned())
        );
        assert!(command_slice.body_start_line > 0);
        assert!(command_slice.body_end_line >= command_slice.body_start_line);

        let event_slice = report
            .slices
            .iter()
            .find(|slice| slice.kind == PortSliceKind::EventHandler && slice.name == "onJoin")
            .expect("event slice");
        assert_eq!(event_slice.target_file, "src/events.rs");
        assert!(
            event_slice
                .source
                .contains("player.hasPermission(\"demo.admin\")")
        );
        assert_eq!(event_slice.config_keys, vec!["database.host"]);
        assert_eq!(event_slice.permissions, vec!["demo.admin"]);
        assert!(
            event_slice
                .imports
                .contains(&"org.bukkit.event.EventHandler".to_owned())
        );
        assert!(
            event_slice
                .imports
                .contains(&"org.bukkit.event.player.PlayerJoinEvent".to_owned())
        );
        assert!(
            event_slice.method_signature.as_deref().is_some_and(
                |signature| signature.contains("public void onJoin(PlayerJoinEvent event)")
            )
        );
        assert!(
            event_slice
                .sdk_targets
                .iter()
                .any(|target| target.java_api == "PlayerJoinEvent")
        );

        let cleanup = report
            .slices
            .iter()
            .find(|slice| slice.kind == PortSliceKind::ScheduledTask && slice.name == "CleanupTask")
            .expect("cleanup task");
        let session_sync = report
            .slices
            .iter()
            .find(|slice| {
                slice.kind == PortSliceKind::ScheduledTask && slice.name == "SessionSyncTask"
            })
            .expect("session task");
        assert_eq!(cleanup.target_file, "src/storage.rs");
        assert_eq!(session_sync.target_file, "src/storage.rs");
        assert_eq!(cleanup.sql_tables, vec!["sessions"]);
        assert!(
            cleanup
                .sdk_targets
                .iter()
                .any(|target| target.capability.as_deref() == Some("multitick_scheduler"))
        );
        let (earlier, later) = if session_sync.order < cleanup.order {
            (session_sync, cleanup)
        } else {
            (cleanup, session_sync)
        };
        assert!(later.depends_on.contains(&earlier.id));

        let ticker = report
            .slices
            .iter()
            .find(|slice| slice.kind == PortSliceKind::ScheduledTask && slice.name == "Ticker")
            .expect("ticker task");
        assert_eq!(ticker.target_file, "src/lib.rs");
        assert!(ticker.sql_tables.is_empty());
        assert!(
            ticker
                .sdk_targets
                .iter()
                .any(|target| target.capability.as_deref() == Some("multitick_scheduler"))
        );
        assert!(
            ticker
                .method_signature
                .as_deref()
                .is_some_and(|signature| signature.contains("void run()"))
        );
    }

    #[test]
    fn formats_markdown_deterministically() {
        let temp = TempDir::new("markdown");
        sample_plugin(&temp.path);
        let report = extract_port_slices(&temp.path).expect("extract succeeds");

        let markdown = format_port_slices_markdown(&report);
        assert_eq!(markdown, format_port_slices_markdown(&report));
        assert!(markdown.starts_with("# Java → Sunrise Port Slices"));
        assert!(markdown.contains("- **Plugin:** DemoPlugin"));
        assert!(markdown.contains("- **Total slices:**"));
        assert!(markdown.contains("## 1. "));
        assert!(markdown.contains("DemoPlugin.java"));
        assert!(markdown.contains("Command"));
        assert!(markdown.contains("EventHandler"));
        assert!(markdown.contains("ScheduledTask"));
        assert!(markdown.contains("```java"));
        assert!(markdown.contains("org.bukkit.event.player.PlayerJoinEvent"));
        assert!(markdown.contains("src/storage.rs"));
    }

    #[test]
    fn writes_json_markdown_and_slice_files() {
        let temp = TempDir::new("write");
        let plugin = temp.path.join("plugin");
        sample_plugin(&plugin);
        let report = extract_port_slices(&plugin).expect("extract succeeds");

        let out_dir = temp.path.join("out");
        let written = write_port_slice_files(&report, &out_dir).expect("write succeeds");
        assert_eq!(written[0], "port-slices.json");
        assert_eq!(written[1], "PORT_SLICES.md");
        assert_eq!(written.len(), 2 + report.slices.len());

        for relative in &written {
            assert!(!relative.contains(".."));
            let path = out_dir.join(relative);
            assert!(path.is_file(), "missing {}", path.display());
        }
        let json_text = fs::read_to_string(out_dir.join("port-slices.json")).expect("read json");
        let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid json");
        assert_eq!(parsed["schema_version"], 1);
        assert_eq!(parsed["plugin_name"], "DemoPlugin");
        assert_eq!(
            parsed["written_files"].as_array().map(Vec::len),
            Some(written.len())
        );
        assert_eq!(
            parsed["slices"].as_array().map(Vec::len),
            Some(report.slices.len())
        );

        let markdown = fs::read_to_string(out_dir.join("PORT_SLICES.md")).expect("read md");
        assert_eq!(markdown, format_port_slices_markdown(&report));
        let first_slice_file = &written[2];
        assert!(first_slice_file.starts_with("slices/01-"));
        assert!(first_slice_file.ends_with(".md"));
        let slice_markdown =
            fs::read_to_string(out_dir.join(first_slice_file)).expect("read slice md");
        assert!(slice_markdown.starts_with("# 1. "));
    }

    #[test]
    fn sanitizes_slice_names_without_path_traversal() {
        let temp = TempDir::new("traversal");
        sample_plugin(&temp.path);
        let mut report = extract_port_slices(&temp.path).expect("extract succeeds");
        let out_dir = temp.path.join("out");
        report.slices[0].name = "../../escape".to_owned();
        let written = write_port_slice_files(&report, &out_dir).expect("write succeeds");
        let slice_file = &written[2];
        assert!(slice_file.starts_with("slices/01-"));
        assert!(!slice_file.contains(".."));
        assert!(!temp.path.join("escape").exists());
        assert!(
            !out_dir
                .parent()
                .unwrap_or(&temp.path)
                .join("escape")
                .exists()
        );
        assert!(out_dir.join(slice_file).is_file());
    }

    #[test]
    fn extracts_command_declaration_without_java_implementation() {
        let temp = TempDir::new("decl-only");
        write_file(
            &temp.path,
            "plugin.yml",
            "name: DeclOnly\n\
             commands:\n\
             \x20 status:\n\
             \x20   permission: declonly.status\n",
        );
        let report = extract_port_slices(&temp.path).expect("extract succeeds");
        assert_eq!(report.slices.len(), 1);
        let slice = &report.slices[0];
        assert_eq!(slice.kind, PortSliceKind::Command);
        assert_eq!(slice.name, "status");
        assert_eq!(slice.target_file, "src/commands.rs");
        assert_eq!(slice.permissions, vec!["declonly.status"]);
        assert_eq!(slice.body_start_line, 0);
        assert!(slice.source.is_empty());
        assert_eq!(slice.order, 1);
        assert!(!slice.id.is_empty());
    }

    #[test]
    fn rejects_missing_java_directory() {
        let temp = TempDir::new("missing");
        let missing = temp.path.join("does-not-exist");
        assert!(extract_port_slices(&missing).is_err());
    }
}
