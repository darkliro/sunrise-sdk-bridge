//! Watch-rebuild dev loop for plugin crates.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use crate::check;
use crate::contracts::{DevCommandReport, DevCycleReport, DevReport, StructuredDiagnostic};
use crate::service_graph;
use crate::sim::{self, SimHostMode};

const MAX_COMMAND_OUTPUT_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct DevOptions {
    pub path: PathBuf,
    pub once: bool,
    pub debounce_ms: u64,
    pub reload: bool,
    pub host_mode: SimHostMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified_nanos: u128,
    len: u64,
}

type Snapshot = BTreeMap<String, FileStamp>;

pub fn run_dev(options: &DevOptions) -> Result<DevReport, String> {
    if !options.path.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            options.path.display()
        ));
    }
    let root = fs::canonicalize(&options.path)
        .map_err(|err| format!("failed to resolve {}: {err}", options.path.display()))?;
    let debounce = Duration::from_millis(options.debounce_ms.max(1));
    let poll = Duration::from_millis(50);
    let mut snapshot = take_snapshot(&root);
    let mut cycles = Vec::new();
    let mut cycle_number = 1usize;
    let first_changed: Vec<String> = snapshot.keys().cloned().collect();
    let first = run_cycle(&root, options, cycle_number, first_changed);
    cycles.push(first.clone());
    if options.once {
        let ok = cycles.iter().all(|cycle| cycle.ok);
        return Ok(DevReport {
            path: root.display().to_string(),
            once: true,
            ok,
            cycles,
        });
    }
    emit_cycle(&first, false)?;

    loop {
        std::thread::sleep(poll);
        let latest = take_snapshot(&root);
        if latest == snapshot {
            continue;
        }
        let mut stable = latest;
        loop {
            std::thread::sleep(debounce);
            let next = take_snapshot(&root);
            if next == stable {
                break;
            }
            stable = next;
        }
        let changed = diff_snapshots(&snapshot, &stable);
        snapshot = stable;
        cycle_number += 1;
        let cycle = run_cycle(&root, options, cycle_number, changed);
        emit_cycle(&cycle, false)?;
        cycles.push(cycle);
    }
}

fn emit_cycle(cycle: &DevCycleReport, pretty: bool) -> Result<(), String> {
    if pretty {
        let text = serde_json::to_string_pretty(cycle)
            .map_err(|err| format!("failed to serialize dev cycle: {err}"))?;
        println!("{text}");
    } else {
        let text = serde_json::to_string(cycle)
            .map_err(|err| format!("failed to serialize dev cycle: {err}"))?;
        println!("{text}");
    }
    Ok(())
}

fn run_cycle(
    root: &Path,
    options: &DevOptions,
    cycle: usize,
    changed_files: Vec<String>,
) -> DevCycleReport {
    let cargo_output = Command::new("cargo")
        .args(["check", "--message-format=json", "--quiet"])
        .current_dir(root)
        .output();
    let (cargo, mut diagnostics) = match cargo_output {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let diagnostics = check::parse_compiler_diagnostics(&stdout);
            let report = DevCommandReport {
                command: "cargo check --message-format=json".to_owned(),
                success: output.status.success(),
                exit_code: output.status.code(),
                stdout: check::truncate_output(&stdout, MAX_COMMAND_OUTPUT_BYTES),
                stderr: check::truncate_output(&stderr, MAX_COMMAND_OUTPUT_BYTES),
            };
            (report, diagnostics)
        }
        Err(err) => (
            DevCommandReport {
                command: "cargo check --message-format=json".to_owned(),
                success: false,
                exit_code: None,
                stdout: String::new(),
                stderr: format!("failed to run cargo check: {err}"),
            },
            Vec::new(),
        ),
    };

    let (graph_ok, diagnostics) = match service_graph::check_service_graph(root) {
        Ok(graph) => {
            let graph_ok = graph.ok;
            diagnostics.extend(graph.diagnostics);
            (graph_ok, diagnostics)
        }
        Err(error) => {
            diagnostics.push(StructuredDiagnostic {
                level: "error".to_owned(),
                code: Some("E_DEV_SERVICE_GRAPH".to_owned()),
                file: Some("sunrise-mod.toml".to_owned()),
                line: None,
                column: None,
                message: error,
                hint: Some("Add a valid sunrise-mod.toml to the plugin root.".to_owned()),
            });
            (false, diagnostics)
        }
    };

    let mut ok = cargo.success && graph_ok && diagnostics.iter().all(|d| d.level != "error");
    let mut reload = None;
    if options.reload && ok {
        match sim::sim_plugin_with_host(
            root,
            None,
            "join DevProbe; tick 1; reload; tick 1; quit DevProbe",
            options.host_mode,
        ) {
            Ok(result) => {
                if !result.errors.is_empty() {
                    ok = false;
                }
                reload = serde_json::to_value(&result).ok();
            }
            Err(err) => {
                ok = false;
                reload = Some(serde_json::json!({ "errors": [format!("reload failed: {err}")] }));
            }
        }
    }
    DevCycleReport {
        cycle,
        changed_files,
        ok,
        cargo,
        graph_ok,
        diagnostics,
        reload,
    }
}

fn take_snapshot(root: &Path) -> Snapshot {
    let mut paths = Vec::new();
    collect_watched(root, root, &mut paths);
    paths.sort();
    let mut snapshot = Snapshot::new();
    for path in paths {
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let len = metadata.len();
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        snapshot.insert(
            relative,
            FileStamp {
                modified_nanos,
                len,
            },
        );
    }
    snapshot
}

fn collect_watched(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    if dir == root {
        for file in ["Cargo.toml", "sunrise-mod.toml"] {
            let path = root.join(file);
            if path.is_file() {
                out.push(path);
            }
        }
        let src = root.join("src");
        if src.is_dir() {
            collect_dir(&src, out);
        }
    }
}

fn collect_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dir(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn diff_snapshots(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut changed = Vec::new();
    for (path, stamp) in after {
        if before.get(path) != Some(stamp) {
            changed.push(path.clone());
        }
    }
    for path in before.keys() {
        if !after.contains_key(path) {
            changed.push(path.clone());
        }
    }
    changed.sort();
    changed.dedup();
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_snapshots_reports_added_modified_and_removed_files() {
        let stamp = |_path: &str, nanos: u128| FileStamp {
            modified_nanos: nanos,
            len: 1,
        };
        let mut before = Snapshot::new();
        before.insert("src/a.rs".to_owned(), stamp("src/a.rs", 1));
        before.insert("src/old.rs".to_owned(), stamp("src/old.rs", 1));
        let mut after = Snapshot::new();
        after.insert("src/a.rs".to_owned(), stamp("src/a.rs", 2));
        after.insert("src/new.rs".to_owned(), stamp("src/new.rs", 1));
        assert_eq!(
            diff_snapshots(&before, &after),
            vec!["src/a.rs", "src/new.rs", "src/old.rs"]
        );
    }

    #[test]
    fn snapshot_includes_src_and_manifest_but_not_target_or_tests() {
        let root = std::env::temp_dir().join(format!(
            "sunrise-plugin-dev-snapshot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let _ = fs::create_dir_all(root.join("src"));
        let _ = fs::create_dir_all(root.join("tests"));
        let _ = fs::write(root.join("Cargo.toml"), "[package]\n");
        let _ = fs::write(root.join("src/lib.rs"), "pub fn x() {}\n");
        let _ = fs::write(root.join("tests/it.rs"), "fn t() {}\n");
        let snapshot = take_snapshot(&root);
        assert!(snapshot.contains_key("Cargo.toml"));
        assert!(snapshot.contains_key("src/lib.rs"));
        assert!(!snapshot.contains_key("tests/it.rs"));
        let _ = fs::remove_dir_all(&root);
    }
}
