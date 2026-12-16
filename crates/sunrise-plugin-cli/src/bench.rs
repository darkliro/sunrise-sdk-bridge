//! Generates and runs a temporary 20 TPS benchmark harness for a plugin.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

use crate::bench_harness::{
    BENCH_OUTPUT_MARKER, BenchHarnessSpec, render_bench_cargo_toml, render_bench_main,
};
use crate::contracts::{BENCH_TARGET_TPS, BENCH_TICK_CADENCE_MS, BenchOptions, BenchReport};
use crate::sim::{
    crate_name_from_cargo_toml, detect_plugin_struct, sdk_dependency_from_cargo_toml,
};

const BENCH_TIMEOUT_SECS: u64 = 300;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Deserialize)]
struct BenchHarnessOutput {
    #[serde(default)]
    plugin_name: String,
    mspt_p50_ms: f64,
    mspt_p95_ms: f64,
    mspt_p99_ms: f64,
    mspt_max_ms: f64,
    #[serde(default)]
    vm_hwm_mib: Option<f64>,
    #[serde(default)]
    events_dispatched: u64,
    #[serde(default)]
    commands_dispatched: u64,
    #[serde(default)]
    dropped: u64,
    #[serde(default)]
    errors: Vec<String>,
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, String> {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-bench-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|err| format!("failed to create {}: {err}", path.display()))?;
        Ok(Self { path })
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

pub fn bench_plugin(plugin_dir: &Path, options: &BenchOptions) -> Result<BenchReport, String> {
    options.validate()?;
    if !plugin_dir.is_dir() {
        return Err(format!(
            "plugin directory {} does not exist",
            plugin_dir.display()
        ));
    }
    let plugin_dir = fs::canonicalize(plugin_dir)
        .map_err(|err| format!("failed to resolve {}: {err}", plugin_dir.display()))?;
    let cargo_path = plugin_dir.join("Cargo.toml");
    let cargo_toml = fs::read_to_string(&cargo_path)
        .map_err(|err| format!("failed to read {}: {err}", cargo_path.display()))?;
    let crate_name = crate_name_from_cargo_toml(&cargo_toml)?;
    let crate_ident = crate_name.replace('-', "_");
    let sdk_dependency = sdk_dependency_from_cargo_toml(&cargo_toml, &plugin_dir)?;
    let struct_name = detect_plugin_struct(&plugin_dir)?;

    let harness = TempDir::new()?;
    fs::create_dir_all(harness.path().join("src"))
        .map_err(|err| format!("failed to create harness src: {err}"))?;
    let cargo = render_bench_cargo_toml(&crate_name, &crate_ident, &plugin_dir, &sdk_dependency);
    let main_rs = render_bench_main(&BenchHarnessSpec {
        crate_ident: &crate_ident,
        struct_name: &struct_name,
        ticks: options.ticks,
        events_per_tick: options.events_per_tick,
    });
    fs::write(harness.path().join("Cargo.toml"), cargo)
        .map_err(|err| format!("failed to write harness Cargo.toml: {err}"))?;
    fs::write(harness.path().join("src").join("main.rs"), main_rs)
        .map_err(|err| format!("failed to write harness main.rs: {err}"))?;

    let output = run_harness(harness.path(), &plugin_dir, options.release)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let parsed = parse_marker_output(&stdout, &stderr)?;
    let plugin_dir_label = plugin_dir.display().to_string();
    Ok(build_report(&plugin_dir_label, options, parsed))
}

fn parse_marker_output(stdout: &str, stderr: &str) -> Result<BenchHarnessOutput, String> {
    let json_line = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(BENCH_OUTPUT_MARKER))
        .ok_or_else(|| {
            format!(
                "bench harness produced no summary (stderr: {})",
                stderr.trim()
            )
        })?;
    serde_json::from_str::<BenchHarnessOutput>(json_line)
        .map_err(|err| format!("failed to parse bench harness output: {err}"))
}

fn build_report(
    plugin_dir: &str,
    options: &BenchOptions,
    output: BenchHarnessOutput,
) -> BenchReport {
    let mut slo_violations = Vec::new();
    if output.mspt_p99_ms.partial_cmp(&options.slo_p99_ms) != Some(std::cmp::Ordering::Less) {
        slo_violations.push(format!(
            "mspt_p99_ms {:.3} ms is not below SLO {:.3} ms",
            output.mspt_p99_ms, options.slo_p99_ms
        ));
    }
    if output.mspt_max_ms.partial_cmp(&options.slo_max_ms) != Some(std::cmp::Ordering::Less) {
        slo_violations.push(format!(
            "mspt_max_ms {:.3} ms is not below SLO {:.3} ms",
            output.mspt_max_ms, options.slo_max_ms
        ));
    }
    if output.dropped != 0 {
        slo_violations.push(format!(
            "{} tick(s) exceeded the {:.0} ms cadence",
            output.dropped, BENCH_TICK_CADENCE_MS
        ));
    }
    if !output.errors.is_empty() {
        slo_violations.push(format!("harness reported {} error(s)", output.errors.len()));
    }
    let ok = slo_violations.is_empty() && output.errors.is_empty();
    BenchReport {
        ok,
        plugin_dir: plugin_dir.to_owned(),
        plugin_name: output.plugin_name,
        ticks: options.ticks,
        events_per_tick: options.events_per_tick,
        target_tps: BENCH_TARGET_TPS,
        cadence_ms: BENCH_TICK_CADENCE_MS,
        release: options.release,
        mspt_p50_ms: output.mspt_p50_ms,
        mspt_p95_ms: output.mspt_p95_ms,
        mspt_p99_ms: output.mspt_p99_ms,
        mspt_max_ms: output.mspt_max_ms,
        vm_hwm_mib: output.vm_hwm_mib,
        events_dispatched: output.events_dispatched,
        commands_dispatched: output.commands_dispatched,
        dropped: output.dropped,
        errors: output.errors,
        slo_p99_ms: options.slo_p99_ms,
        slo_max_ms: options.slo_max_ms,
        slo_violations,
    }
}

fn run_harness(
    harness_dir: &Path,
    plugin_dir: &Path,
    release: bool,
) -> Result<std::process::Output, String> {
    let stdout_path = harness_dir.join("harness.stdout");
    let stderr_path = harness_dir.join("harness.stderr");
    let stdout_file = fs::File::create(&stdout_path)
        .map_err(|err| format!("failed to create {}: {err}", stdout_path.display()))?;
    let stderr_file = fs::File::create(&stderr_path)
        .map_err(|err| format!("failed to create {}: {err}", stderr_path.display()))?;
    let mut command = Command::new("cargo");
    command.current_dir(harness_dir).arg("run").arg("--quiet");
    if release {
        command.arg("--release");
    }
    command
        .arg("--manifest-path")
        .arg(harness_dir.join("Cargo.toml"))
        .stdout(std::process::Stdio::from(stdout_file))
        .stderr(std::process::Stdio::from(stderr_file));
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        command.env("CARGO_TARGET_DIR", plugin_dir.join("target"));
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to run cargo for bench harness: {err}"))?;
    let timeout = std::time::Duration::from_secs(BENCH_TIMEOUT_SECS);
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "bench harness timed out after {BENCH_TIMEOUT_SECS}s"
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                return Err(format!("failed to wait for bench harness: {err}"));
            }
        }
    };
    let stdout = fs::read(&stdout_path).unwrap_or_default();
    let stderr = fs::read(&stderr_path).unwrap_or_default();
    let output = std::process::Output {
        status,
        stdout,
        stderr,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "bench harness build/run failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_output() -> BenchHarnessOutput {
        BenchHarnessOutput {
            plugin_name: "demo-plugin".to_owned(),
            mspt_p50_ms: 1.0,
            mspt_p95_ms: 2.0,
            mspt_p99_ms: 3.0,
            mspt_max_ms: 4.0,
            vm_hwm_mib: Some(64.5),
            events_dispatched: 3200,
            commands_dispatched: 200,
            dropped: 0,
            errors: Vec::new(),
        }
    }

    #[test]
    fn parses_last_marker_json_line() {
        let stdout = "cargo noise\n__SUNRISE_BENCH__{\"plugin_name\":\"demo\",\"mspt_p50_ms\":1.5,\"mspt_p95_ms\":2.5,\"mspt_p99_ms\":3.5,\"mspt_max_ms\":4.5,\"vm_hwm_mib\":null,\"events_dispatched\":12,\"commands_dispatched\":3,\"dropped\":0,\"errors\":[]}\ntrailing\n";
        let parsed = parse_marker_output(stdout, "").unwrap();
        assert_eq!(parsed.plugin_name, "demo");
        assert_eq!(parsed.mspt_p50_ms, 1.5);
        assert_eq!(parsed.mspt_p95_ms, 2.5);
        assert_eq!(parsed.mspt_p99_ms, 3.5);
        assert_eq!(parsed.mspt_max_ms, 4.5);
        assert_eq!(parsed.vm_hwm_mib, None);
        assert_eq!(parsed.events_dispatched, 12);
        assert_eq!(parsed.commands_dispatched, 3);
        assert_eq!(parsed.dropped, 0);
        assert!(parsed.errors.is_empty());
    }

    #[test]
    fn parse_marker_output_reports_missing_marker_with_stderr() {
        let err = parse_marker_output("no marker here\n", "build exploded\n").unwrap_err();
        assert!(err.contains("produced no summary"));
        assert!(err.contains("build exploded"));
    }

    #[test]
    fn parse_marker_output_rejects_invalid_json() {
        let err = parse_marker_output("__SUNRISE_BENCH__{not json}\n", "").unwrap_err();
        assert!(err.contains("failed to parse bench harness output"));
    }

    #[test]
    fn build_report_maps_fields_and_marks_passing_run_ok() {
        let options = BenchOptions::default();
        let report = build_report("/tmp/plugin", &options, sample_output());
        assert!(report.ok);
        assert_eq!(report.plugin_dir, "/tmp/plugin");
        assert_eq!(report.plugin_name, "demo-plugin");
        assert_eq!(report.ticks, options.ticks);
        assert_eq!(report.events_per_tick, options.events_per_tick);
        assert_eq!(report.target_tps, 20);
        assert_eq!(report.cadence_ms, 50.0);
        assert_eq!(report.release, options.release);
        assert_eq!(report.mspt_p50_ms, 1.0);
        assert_eq!(report.mspt_p95_ms, 2.0);
        assert_eq!(report.mspt_p99_ms, 3.0);
        assert_eq!(report.mspt_max_ms, 4.0);
        assert_eq!(report.vm_hwm_mib, Some(64.5));
        assert_eq!(report.events_dispatched, 3200);
        assert_eq!(report.commands_dispatched, 200);
        assert_eq!(report.dropped, 0);
        assert!(report.errors.is_empty());
        assert!(report.slo_violations.is_empty());
        assert_eq!(report.slo_p99_ms, options.slo_p99_ms);
        assert_eq!(report.slo_max_ms, options.slo_max_ms);
    }

    #[test]
    fn slo_checks_are_strict_less_than_on_p99_and_max() {
        let options = BenchOptions::default();

        let mut at_p99_boundary = sample_output();
        at_p99_boundary.mspt_p99_ms = options.slo_p99_ms;
        let report = build_report("/tmp/plugin", &options, at_p99_boundary);
        assert!(!report.ok);
        assert_eq!(report.slo_violations.len(), 1);
        assert!(report.slo_violations[0].contains("mspt_p99_ms"));

        let mut below_p99 = sample_output();
        below_p99.mspt_p99_ms = 44.999;
        assert!(build_report("/tmp/plugin", &options, below_p99).ok);

        let mut at_max_boundary = sample_output();
        at_max_boundary.mspt_max_ms = options.slo_max_ms;
        let report = build_report("/tmp/plugin", &options, at_max_boundary);
        assert!(!report.ok);
        assert_eq!(report.slo_violations.len(), 1);
        assert!(report.slo_violations[0].contains("mspt_max_ms"));

        let mut below_max = sample_output();
        below_max.mspt_max_ms = 49.999;
        assert!(build_report("/tmp/plugin", &options, below_max).ok);
    }

    #[test]
    fn dropped_ticks_violate_slo() {
        let options = BenchOptions::default();
        let mut output = sample_output();
        output.dropped = 2;
        let report = build_report("/tmp/plugin", &options, output);
        assert!(!report.ok);
        assert_eq!(report.dropped, 2);
        assert_eq!(report.slo_violations.len(), 1);
        assert!(report.slo_violations[0].contains("2 tick(s)"));
        assert!(report.slo_violations[0].contains("50 ms"));
    }

    #[test]
    fn harness_errors_fail_report_even_when_metrics_pass() {
        let options = BenchOptions::default();
        let mut output = sample_output();
        output.errors = vec!["event dispatch failed".to_owned()];
        let report = build_report("/tmp/plugin", &options, output);
        assert!(!report.ok);
        assert_eq!(report.errors, vec!["event dispatch failed".to_owned()]);
        assert_eq!(report.slo_violations.len(), 1);
        assert!(report.slo_violations[0].contains("1 error"));
    }

    #[test]
    fn reports_all_violations_together() {
        let options = BenchOptions::default();
        let mut output = sample_output();
        output.mspt_p99_ms = 60.0;
        output.mspt_max_ms = 80.0;
        output.dropped = 1;
        output.errors = vec!["boom".to_owned()];
        let report = build_report("/tmp/plugin", &options, output);
        assert!(!report.ok);
        assert_eq!(report.slo_violations.len(), 4);
    }

    #[test]
    fn bench_plugin_validates_options_before_touching_disk() {
        let options = BenchOptions {
            ticks: 0,
            ..Default::default()
        };
        let err = bench_plugin(Path::new("/does/not/exist"), &options).unwrap_err();
        assert!(err.contains("ticks must be greater than 0"));

        let options = BenchOptions {
            events_per_tick: 0,
            ..Default::default()
        };
        let err = bench_plugin(Path::new("/does/not/exist"), &options).unwrap_err();
        assert!(err.contains("events_per_tick must be greater than 0"));

        let options = BenchOptions {
            slo_p99_ms: f64::NAN,
            ..Default::default()
        };
        let err = bench_plugin(Path::new("/does/not/exist"), &options).unwrap_err();
        assert!(err.contains("slo_p99_ms"));

        let options = BenchOptions {
            slo_max_ms: f64::INFINITY,
            ..Default::default()
        };
        let err = bench_plugin(Path::new("/does/not/exist"), &options).unwrap_err();
        assert!(err.contains("slo_max_ms"));
    }

    #[test]
    fn bench_plugin_rejects_missing_plugin_directory() {
        let options = BenchOptions::default();
        let err = bench_plugin(Path::new("/definitely/not/a/plugin/dir"), &options).unwrap_err();
        assert!(err.contains("plugin directory"));
        assert!(err.contains("does not exist"));
    }
}
