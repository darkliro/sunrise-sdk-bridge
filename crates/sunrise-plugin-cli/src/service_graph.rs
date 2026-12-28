//! Static validation of plugin dependencies and declared service contracts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::contracts::{
    ServiceContractDecl, ServiceGraphCheck, ServiceGraphNode, ServiceGraphReport,
    StructuredDiagnostic,
};
use crate::launcher::parse_launcher_manifest;

const MANIFEST_FILE: &str = "sunrise-mod.toml";

pub fn check_service_graph(path: &Path) -> Result<ServiceGraphReport, String> {
    if !path.exists() {
        return Err(format!("path {} does not exist", path.display()));
    }
    let roots = discover_plugin_roots(path)?;
    let mut nodes = Vec::with_capacity(roots.len());
    let mut diagnostics = Vec::new();
    for root in &roots {
        let manifest_path = root.join(MANIFEST_FILE);
        let text = fs::read_to_string(&manifest_path)
            .map_err(|err| format!("failed to read {}: {err}", manifest_path.display()))?;
        match parse_launcher_manifest(&text) {
            Ok(manifest) => nodes.push(ServiceGraphNode {
                id: manifest.id,
                directory: root.display().to_string(),
                depends: manifest.depends,
                soft_depends: manifest.soft_depends,
                provides: manifest.provides,
                requires: manifest.requires,
            }),
            Err(parse_diags) => {
                for mut diagnostic in parse_diags {
                    diagnostic.file = Some(
                        manifest_path
                            .strip_prefix(root)
                            .unwrap_or(&manifest_path)
                            .display()
                            .to_string(),
                    );
                    diagnostics.push(diagnostic);
                }
            }
        }
    }
    nodes.sort_by(|left, right| left.id.cmp(&right.id));

    let node_ids: BTreeMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.clone(), index))
        .collect();

    let mut duplicate_ids = BTreeSet::new();
    let mut seen_ids = BTreeSet::new();
    for node in &nodes {
        if !seen_ids.insert(node.id.clone()) {
            duplicate_ids.insert(node.id.clone());
        }
    }

    let mut missing_depends = Vec::new();
    let mut missing_soft = Vec::new();
    for node in &nodes {
        for dep in &node.depends {
            if !node_ids.contains_key(dep) {
                missing_depends.push(format!("{} -> {}", node.id, dep));
                diagnostics.push(diag(
                    "E_GRAPH_MISSING_DEPENDS",
                    "error",
                    format!(
                        "plugin '{}' has required dependency '{}' but no plugin with that id exists in the graph",
                        node.id, dep
                    ),
                    "Add the provider plugin to the workspace or remove the dependency from depends.",
                ));
            }
        }
        for dep in &node.soft_depends {
            if !node_ids.contains_key(dep) {
                missing_soft.push(format!("{} -> {}", node.id, dep));
                diagnostics.push(diag(
                    "E_GRAPH_MISSING_SOFT_DEPENDS",
                    "warning",
                    format!(
                        "plugin '{}' declares soft dependency '{}' which is not present in the graph",
                        node.id, dep
                    ),
                    "This is allowed: soft_depends influence load order only when present.",
                ));
            }
            if dep == &node.id {
                missing_soft.push(format!("{} -> {}", node.id, dep));
            }
        }
    }

    let cycles = find_cycles(&nodes);
    for cycle in &cycles {
        diagnostics.push(diag(
            "E_GRAPH_CYCLE",
            "error",
            format!("dependency cycle detected: {}", cycle.join(" -> ")),
            "Remove or reverse one of the depends/soft_depends edges so the graph is acyclic.",
        ));
    }

    let mut service_mismatches = Vec::new();
    let providers = collect_providers(&nodes);
    for node in &nodes {
        for require in &node.requires {
            if let Some(failure) = validate_requires(node, require, &providers) {
                service_mismatches.push(failure.clone());
                diagnostics.push(diag(
                    if failure.contains("version mismatch")
                        || failure.contains("invalid requirement version")
                    {
                        "E_GRAPH_SERVICE_VERSION"
                    } else {
                        "E_GRAPH_SERVICE_MISSING"
                    },
                    "error",
                    failure,
                    "Align the required service version with a provider's contract version (same major, provider minor >= required minor).",
                ));
            }
        }
        for provide in &node.provides {
            if provide.name.trim().is_empty() {
                diagnostics.push(diag(
                    "E_GRAPH_SERVICE_CONTRACT",
                    "error",
                    format!(
                        "plugin '{}' declares a provided service with an empty name",
                        node.id
                    ),
                    "Give every [[provides]] entry a non-empty name and major.minor version.",
                ));
            }
            if let Some(version) = &provide.version
                && parse_version(version).is_none()
            {
                diagnostics.push(diag(
                    "E_GRAPH_SERVICE_CONTRACT",
                    "error",
                    format!(
                        "plugin '{}' provides service '{}' with invalid version {:?}",
                        node.id, provide.name, version
                    ),
                    "Use a major.minor or major.minor.patch contract version such as \"1.0\".",
                ));
            }
        }
        for require in &node.requires {
            if require.name.trim().is_empty() {
                diagnostics.push(diag(
                    "E_GRAPH_SERVICE_CONTRACT",
                    "error",
                    format!(
                        "plugin '{}' declares a required service with an empty name",
                        node.id
                    ),
                    "Give every [[requires]] entry a non-empty name and major.minor version.",
                ));
            }
            if let Some(version) = &require.version
                && parse_version(version).is_none()
            {
                diagnostics.push(diag(
                    "E_GRAPH_SERVICE_CONTRACT",
                    "error",
                    format!(
                        "plugin '{}' requires service '{}' with invalid version {:?}",
                        node.id, require.name, version
                    ),
                    "Use a major.minor or major.minor.patch contract version such as \"1.0\".",
                ));
            }
        }
    }
    for id in &duplicate_ids {
        diagnostics.push(diag(
            "E_GRAPH_DUPLICATE_ID",
            "error",
            format!("duplicate plugin id '{id}' appears in multiple manifests"),
            "Give each plugin a unique id in sunrise-mod.toml.",
        ));
    }

    let discovery_ok = !roots.is_empty()
        && !nodes.is_empty()
        && !diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E_LAUNCHER_MANIFEST_SCHEMA"));
    let required_ok = missing_depends.is_empty() && duplicate_ids.is_empty();
    let cycles_ok = cycles.is_empty();
    let services_ok = service_mismatches.is_empty()
        && !diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("E_GRAPH_SERVICE_CONTRACT"));

    let checks = vec![
        ServiceGraphCheck {
            name: "manifest_discovery".to_owned(),
            passed: discovery_ok,
            detail: format!("discovered {} plugin manifest(s)", nodes.len()),
        },
        ServiceGraphCheck {
            name: "required_depends".to_owned(),
            passed: required_ok,
            detail: if required_ok {
                "all required depends resolve to plugins in the graph".to_owned()
            } else {
                format!("missing required depends: {}", missing_depends.join(", "))
            },
        },
        ServiceGraphCheck {
            name: "dependency_cycles".to_owned(),
            passed: cycles_ok,
            detail: if cycles_ok {
                "depends/soft_depends graph is acyclic".to_owned()
            } else {
                format!(
                    "dependency cycles: {}",
                    cycles
                        .iter()
                        .map(|cycle| cycle.join(" -> "))
                        .collect::<Vec<_>>()
                        .join("; ")
                )
            },
        },
        ServiceGraphCheck {
            name: "service_contracts".to_owned(),
            passed: services_ok,
            detail: if services_ok {
                "service contract providers satisfy every required contract version".to_owned()
            } else {
                format!(
                    "service contract failures: {}",
                    service_mismatches.join("; ")
                )
            },
        },
    ];
    let ok = checks.iter().all(|check| check.passed)
        && !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.level == "error");
    let load_order = if cycles.is_empty() && missing_depends.is_empty() {
        Some(topological_order(&nodes))
    } else {
        None
    };

    Ok(ServiceGraphReport {
        path: path.display().to_string(),
        ok,
        plugins: nodes,
        checks,
        load_order,
        diagnostics,
    })
}

fn discover_plugin_roots(path: &Path) -> Result<Vec<PathBuf>, String> {
    let path = if path.is_file() {
        path.parent().unwrap_or(path).to_path_buf()
    } else {
        path.to_path_buf()
    };
    if path.join(MANIFEST_FILE).is_file() {
        return Ok(vec![path]);
    }
    if !path.is_dir() {
        return Err(format!("no {} found at {}", MANIFEST_FILE, path.display()));
    }
    let entries =
        fs::read_dir(&path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let mut roots = Vec::new();
    for entry in entries.flatten() {
        let candidate = entry.path();
        if candidate.is_dir() && candidate.join(MANIFEST_FILE).is_file() {
            roots.push(candidate);
        }
    }
    roots.sort();
    if roots.is_empty() {
        return Err(format!(
            "no {} found at {} or its immediate subdirectories",
            MANIFEST_FILE,
            path.display()
        ));
    }
    Ok(roots)
}

fn collect_providers(nodes: &[ServiceGraphNode]) -> BTreeMap<&str, Vec<(&str, Option<&str>)>> {
    let mut providers: BTreeMap<&str, Vec<(&str, Option<&str>)>> = BTreeMap::new();
    for node in nodes {
        for provide in &node.provides {
            providers
                .entry(provide.name.as_str())
                .or_default()
                .push((node.id.as_str(), provide.version.as_deref()));
        }
    }
    providers
}

fn validate_requires(
    node: &ServiceGraphNode,
    require: &ServiceContractDecl,
    providers: &BTreeMap<&str, Vec<(&str, Option<&str>)>>,
) -> Option<String> {
    let required = require.required.unwrap_or(true);
    let candidates = providers
        .get(require.name.as_str())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let filtered: Vec<(&str, Option<&str>)> = candidates
        .iter()
        .copied()
        .filter(|(provider, _)| {
            require
                .provider
                .as_deref()
                .is_none_or(|expected| expected == *provider)
        })
        .collect();
    if filtered.is_empty() {
        if required {
            return Some(format!(
                "plugin '{}' requires service '{}' but no matching provider exists in the graph",
                node.id, require.name
            ));
        }
        return None;
    }
    let required_version = require.version.as_deref()?;
    let Some((req_major, req_minor)) = parse_version(required_version) else {
        return Some(format!(
            "plugin '{}' requires service '{}' with invalid requirement version {:?}",
            node.id, require.name, required_version
        ));
    };
    let mut offered = Vec::new();
    for &(provider, version) in &filtered {
        let Some(version) = version else {
            offered.push(format!("{provider}@<unversioned>"));
            continue;
        };
        offered.push(format!("{provider}@{version}"));
        if let Some((major, minor)) = parse_version(version)
            && major == req_major
            && minor >= req_minor
        {
            return None;
        }
    }
    Some(format!(
        "plugin '{}' requires service '{}' contract {} but provider version mismatch (available: {})",
        node.id,
        require.name,
        required_version,
        offered.join(", ")
    ))
}

pub fn parse_version(raw: &str) -> Option<(u16, u16)> {
    let core = raw.trim().split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    let major = parts[0].parse::<u16>().ok()?;
    let minor = parts[1].parse::<u16>().ok()?;
    if parts.len() == 3 {
        parts[2].parse::<u16>().ok()?;
    }
    Some((major, minor))
}

fn adjacency(nodes: &[ServiceGraphNode]) -> BTreeMap<String, Vec<String>> {
    let ids: BTreeSet<String> = nodes.iter().map(|node| node.id.clone()).collect();
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in nodes {
        let mut edges = Vec::new();
        for dep in node.depends.iter().chain(node.soft_depends.iter()) {
            if ids.contains(dep) {
                edges.push(dep.clone());
            }
        }
        edges.sort();
        edges.dedup();
        graph.insert(node.id.clone(), edges);
    }
    graph
}

fn find_cycles(nodes: &[ServiceGraphNode]) -> Vec<Vec<String>> {
    let graph = adjacency(nodes);
    let mut state: BTreeMap<String, u8> = BTreeMap::new();
    let mut stack = Vec::new();
    let mut cycles = BTreeSet::new();
    for node in nodes {
        if state.get(&node.id).copied().unwrap_or(0) == 0 {
            dfs_cycle(&node.id, &graph, &mut state, &mut stack, &mut cycles);
        }
    }
    cycles.into_iter().collect()
}

fn dfs_cycle(
    current: &str,
    graph: &BTreeMap<String, Vec<String>>,
    state: &mut BTreeMap<String, u8>,
    stack: &mut Vec<String>,
    cycles: &mut BTreeSet<Vec<String>>,
) {
    state.insert(current.to_owned(), 1);
    stack.push(current.to_owned());
    if let Some(neighbors) = graph.get(current) {
        for next in neighbors {
            match state.get(next).copied().unwrap_or(0) {
                0 => dfs_cycle(next, graph, state, stack, cycles),
                1 => {
                    if let Some(position) = stack.iter().position(|name| name == next) {
                        let mut cycle = stack[position..].to_vec();
                        cycle.push(next.clone());
                        cycles.insert(cycle);
                    }
                }
                _ => {}
            }
        }
    }
    stack.pop();
    state.insert(current.to_owned(), 2);
}

fn topological_order(nodes: &[ServiceGraphNode]) -> Vec<String> {
    let graph = adjacency(nodes);
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in nodes {
        let deps = graph.get(&node.id).cloned().unwrap_or_default();
        in_degree.insert(node.id.clone(), deps.len());
        for dep in deps {
            dependents.entry(dep).or_default().push(node.id.clone());
        }
    }
    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter_map(|(id, degree)| (*degree == 0).then_some(id.clone()))
        .collect();
    let mut order = Vec::new();
    while let Some(current) = ready.pop_first() {
        order.push(current.clone());
        if let Some(children) = dependents.get(&current) {
            for child in children {
                if let Some(degree) = in_degree.get_mut(child) {
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }
    order
}

fn diag(code: &str, level: &str, message: String, hint: &str) -> StructuredDiagnostic {
    StructuredDiagnostic {
        level: level.to_owned(),
        code: Some(code.to_owned()),
        file: Some(MANIFEST_FILE.to_owned()),
        line: None,
        column: None,
        message,
        hint: Some(hint.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, requires: Vec<ServiceContractDecl>) -> ServiceGraphNode {
        ServiceGraphNode {
            id: id.to_owned(),
            directory: id.to_owned(),
            depends: Vec::new(),
            soft_depends: Vec::new(),
            provides: Vec::new(),
            requires,
        }
    }

    fn require(name: &str, version: Option<&str>) -> ServiceContractDecl {
        ServiceContractDecl {
            name: name.to_owned(),
            version: version.map(str::to_owned),
            provider: None,
            required: Some(true),
            description: None,
        }
    }

    #[test]
    fn versioned_requirement_is_not_satisfied_by_unversioned_provider() {
        let consumer = node("consumer", vec![require("economy", Some("1.0"))]);
        let mut providers: BTreeMap<&str, Vec<(&str, Option<&str>)>> = BTreeMap::new();
        providers.insert("economy", vec![("unversioned", None)]);
        let failure = validate_requires(&consumer, &consumer.requires[0], &providers)
            .expect("unversioned provider must not satisfy a versioned requirement");
        assert!(failure.contains("version mismatch"), "failure={failure}");
        assert!(
            failure.contains("unversioned@<unversioned>"),
            "failure={failure}"
        );
    }

    #[test]
    fn versioned_requirement_keeps_scanning_after_unversioned_provider() {
        let consumer = node("consumer", vec![require("economy", Some("1.2"))]);
        let mut providers: BTreeMap<&str, Vec<(&str, Option<&str>)>> = BTreeMap::new();
        providers.insert(
            "economy",
            vec![("unversioned", None), ("versioned", Some("1.3"))],
        );
        assert!(validate_requires(&consumer, &consumer.requires[0], &providers).is_none());
    }

    #[test]
    fn malformed_requirement_version_is_rejected_explicitly() {
        let consumer = node("consumer", vec![require("economy", Some("not-a-version"))]);
        let mut providers: BTreeMap<&str, Vec<(&str, Option<&str>)>> = BTreeMap::new();
        providers.insert("economy", vec![("versioned", Some("1.0"))]);
        let failure = validate_requires(&consumer, &consumer.requires[0], &providers)
            .expect("malformed requirement version must fail");
        assert!(
            failure.contains("invalid requirement version"),
            "failure={failure}"
        );
    }

    #[test]
    fn version_parsing_accepts_two_or_three_components() {
        assert_eq!(parse_version("1.0"), Some((1, 0)));
        assert_eq!(parse_version("2.3.4"), Some((2, 3)));
        assert_eq!(parse_version("2.3.4-beta"), Some((2, 3)));
        assert_eq!(parse_version("2"), None);
        assert_eq!(parse_version("2.3.4.5"), None);
        assert_eq!(parse_version("x.y"), None);
    }
}
