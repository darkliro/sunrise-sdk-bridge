//! Benchmark contracts for the Sunrise Agent Toolkit.

use serde::{Deserialize, Serialize};

pub const BENCH_TARGET_TPS: u32 = 20;
pub const BENCH_TICK_CADENCE_MS: f64 = 50.0;
pub const DEFAULT_BENCH_TICKS: u64 = 200;
pub const DEFAULT_BENCH_EVENTS_PER_TICK: u32 = 16;
pub const DEFAULT_BENCH_SLO_P99_MS: f64 = 45.0;
pub const DEFAULT_BENCH_SLO_MAX_MS: f64 = 50.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchOptions {
    pub ticks: u64,
    pub events_per_tick: u32,
    pub slo_p99_ms: f64,
    pub slo_max_ms: f64,
    pub release: bool,
}

impl Default for BenchOptions {
    fn default() -> Self {
        Self {
            ticks: DEFAULT_BENCH_TICKS,
            events_per_tick: DEFAULT_BENCH_EVENTS_PER_TICK,
            slo_p99_ms: DEFAULT_BENCH_SLO_P99_MS,
            slo_max_ms: DEFAULT_BENCH_SLO_MAX_MS,
            release: false,
        }
    }
}

impl BenchOptions {
    pub fn validate(&self) -> Result<(), String> {
        if self.ticks == 0 {
            return Err("bench ticks must be greater than 0".to_string());
        }
        if self.events_per_tick == 0 {
            return Err("bench events_per_tick must be greater than 0".to_string());
        }
        if !self.slo_p99_ms.is_finite() || self.slo_p99_ms <= 0.0 {
            return Err("bench slo_p99_ms must be a finite positive number".to_string());
        }
        if !self.slo_max_ms.is_finite() || self.slo_max_ms <= 0.0 {
            return Err("bench slo_max_ms must be a finite positive number".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    pub ok: bool,
    pub plugin_dir: String,
    pub plugin_name: String,
    pub ticks: u64,
    pub events_per_tick: u32,
    pub target_tps: u32,
    pub cadence_ms: f64,
    pub release: bool,
    pub mspt_p50_ms: f64,
    pub mspt_p95_ms: f64,
    pub mspt_p99_ms: f64,
    pub mspt_max_ms: f64,
    pub vm_hwm_mib: Option<f64>,
    pub events_dispatched: u64,
    pub commands_dispatched: u64,
    pub dropped: u64,
    pub errors: Vec<String>,
    pub slo_p99_ms: f64,
    pub slo_max_ms: f64,
    pub slo_violations: Vec<String>,
}
