//! Host telemetry bridge: tick timings, memory RSS, and world census snapshots.

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use mod_api::{LevelRef, ServerHost};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::server_metrics::{
    ChunkCensus, MemoryStats, ServerMetricsHost, ServerTickSample, TickPhaseKind, TickPhaseSample,
    TickStats, WorldCensus, WorldCensusEntry,
};

use crate::host::worlds::world_id_for;

/// Maximum tick samples retained in the rolling timing window.
pub const MAX_TICK_SAMPLES: usize = 1200;

fn nanos_u64(duration: std::time::Duration) -> u64 {
    duration.as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Rolling host metrics state sampled from native tick hooks.
#[derive(Debug)]
pub struct BridgeMetricsState {
    samples: VecDeque<ServerTickSample>,
    max_samples: usize,
    current_tick: u64,
    tick_started: Option<Instant>,
    first_level_pre: Option<Instant>,
    level_pre_started: Option<Instant>,
    tick_phase_nanos: u64,
    census: BTreeMap<WorldId, ChunkCensus>,
}

impl Default for BridgeMetricsState {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeMetricsState {
    pub fn new() -> Self {
        Self::with_capacity(MAX_TICK_SAMPLES)
    }

    pub fn with_capacity(max_samples: usize) -> Self {
        Self {
            samples: VecDeque::new(),
            max_samples: max_samples.max(1),
            current_tick: 0,
            tick_started: None,
            first_level_pre: None,
            level_pre_started: None,
            tick_phase_nanos: 0,
            census: BTreeMap::new(),
        }
    }

    pub fn max_samples(&self) -> usize {
        self.max_samples
    }

    pub fn set_max_samples(&mut self, max_samples: usize) {
        self.max_samples = max_samples.max(1);
        while self.samples.len() > self.max_samples {
            self.samples.pop_front();
        }
    }

    pub fn current_tick(&self) -> u64 {
        self.current_tick
    }

    /// Starts timing the tick identified by `tick`.
    pub fn on_server_tick_start(&mut self, tick: u64) {
        let now = Instant::now();
        self.current_tick = tick;
        self.tick_started = Some(now);
        self.first_level_pre = None;
        self.level_pre_started = None;
        self.tick_phase_nanos = 0;
    }

    pub fn server_tick_start(&mut self, tick: u64) {
        self.on_server_tick_start(tick);
    }

    pub fn begin_tick(&mut self, tick: u64) {
        self.on_server_tick_start(tick);
    }

    /// Finishes the current tick and records its sample.
    pub fn on_server_tick_end(&mut self) {
        let Some(started) = self.tick_started.take() else {
            return;
        };
        let now = Instant::now();
        let total = nanos_u64(now.saturating_duration_since(started));
        let pre = self
            .first_level_pre
            .map(|at| nanos_u64(at.saturating_duration_since(started)))
            .unwrap_or(total)
            .min(total);
        let tick = self.tick_phase_nanos.min(total.saturating_sub(pre));
        let post = total.saturating_sub(pre).saturating_sub(tick);
        self.first_level_pre = None;
        self.level_pre_started = None;
        self.tick_phase_nanos = 0;
        let phases = vec![
            TickPhaseSample::new(TickPhaseKind::PreTick, pre),
            TickPhaseSample::new(TickPhaseKind::Tick, tick),
            TickPhaseSample::new(TickPhaseKind::PostTick, post),
        ];
        let sample = ServerTickSample::new(self.current_tick, total, phases);
        if self.samples.len() >= self.max_samples {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn server_tick_end(&mut self) {
        self.on_server_tick_end();
    }

    pub fn end_tick(&mut self) {
        self.on_server_tick_end();
    }

    /// Marks the beginning of a level's tick pass (`level_tick_pre`).
    pub fn on_level_tick_pre(&mut self, _level: LevelRef) {
        if self.tick_started.is_none() {
            return;
        }
        let now = Instant::now();
        if self.first_level_pre.is_none() {
            self.first_level_pre = Some(now);
        }
        if self.level_pre_started.is_none() {
            self.level_pre_started = Some(now);
        }
    }

    pub fn level_tick_pre(&mut self, level: LevelRef) {
        self.on_level_tick_pre(level);
    }

    /// Marks the end of a level's tick pass and samples its census while it is in place.
    pub fn on_level_tick_post(&mut self, host: &dyn ServerHost, level: LevelRef) {
        if let Some(started) = self.level_pre_started.take() {
            self.tick_phase_nanos = self
                .tick_phase_nanos
                .saturating_add(nanos_u64(Instant::now().saturating_duration_since(started)));
        }
        let _ = self.sample_level_census(host, level);
    }

    pub fn level_tick_post(&mut self, host: &dyn ServerHost, level: LevelRef) {
        self.on_level_tick_post(host, level);
    }

    /// Samples one level's census when that level is currently in place.
    pub fn sample_level_census(
        &mut self,
        host: &dyn ServerHost,
        level: LevelRef,
    ) -> Option<WorldCensusEntry> {
        let entry = sample_level_census(host, level)?;
        self.census
            .insert(entry.world.clone(), entry.census.clone());
        Some(entry)
    }

    pub fn record_level_census(&mut self, world: WorldId, census: ChunkCensus) {
        self.census.insert(world, census);
    }

    pub fn clear_census(&mut self) {
        self.census.clear();
    }

    /// Visits the newest tick samples first, capped to `limit`.
    pub fn visit_tick_times(&self, limit: usize, mut visitor: impl FnMut(&ServerTickSample)) {
        for sample in self.samples.iter().rev().take(limit) {
            visitor(sample);
        }
    }

    pub fn tick_times_nanos(&self, limit: usize) -> Vec<ServerTickSample> {
        let mut out = Vec::with_capacity(limit.min(self.samples.len()));
        self.visit_tick_times(limit, |sample| out.push(sample.clone()));
        out
    }

    pub fn latest_tick(&self) -> Option<ServerTickSample> {
        self.samples.back().cloned()
    }

    pub fn tick_stats(&self) -> TickStats {
        if self.samples.is_empty() {
            return TickStats::default();
        }
        let mut durations: Vec<u64> = self
            .samples
            .iter()
            .map(|sample| sample.duration_nanos)
            .collect();
        durations.sort_unstable();
        let count = durations.len() as u64;
        let total: u64 = durations.iter().copied().fold(0u64, u64::saturating_add);
        let average = total / count;
        let min = durations[0];
        let max = durations[durations.len() - 1];
        let mut stats = TickStats::new(
            count,
            average,
            min,
            max,
            percentile(&durations, 50),
            percentile(&durations, 95),
            percentile(&durations, 99),
        );
        stats.total_nanos = total;
        stats
    }

    pub fn world_census(&self) -> WorldCensus {
        let entries = self
            .census
            .iter()
            .map(|(world, census)| WorldCensusEntry::new(world.clone(), census.clone()))
            .collect();
        WorldCensus::new(entries)
    }

    pub fn memory_stats(&self) -> Option<MemoryStats> {
        read_memory_stats()
    }
}

fn percentile(sorted: &[u64], p: u8) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (usize::from(p) * sorted.len()).div_ceil(100).max(1);
    sorted[rank.min(sorted.len()) - 1]
}

/// Samples one level into a `WorldCensusEntry` when its level reads are available.
pub fn sample_level_census(host: &dyn ServerHost, level: LevelRef) -> Option<WorldCensusEntry> {
    let world = world_id_for(level.dimension_id());
    let mut loaded_chunks = 0u64;
    let _ = level
        .visit_loaded_chunks(host, &mut |_| {
            loaded_chunks = loaded_chunks.saturating_add(1);
            std::ops::ControlFlow::Continue(())
        })
        .ok()?;
    let mut ticket_chunks = 0u64;
    let _ = level.visit_forced_chunks(host, &mut |_| {
        ticket_chunks = ticket_chunks.saturating_add(1);
        std::ops::ControlFlow::Continue(())
    });
    let mut entity_count = 0u64;
    let _ = level.visit_all_entities(host, &mut |_| {
        entity_count = entity_count.saturating_add(1);
        std::ops::ControlFlow::Continue(())
    });
    let census = ChunkCensus::new(loaded_chunks, ticket_chunks, entity_count, 0);
    Some(WorldCensusEntry::new(world, census))
}

impl ServerMetricsHost for BridgeMetricsState {
    fn tick_stats(&self) -> TickStats {
        BridgeMetricsState::tick_stats(self)
    }

    fn tick_times_nanos(&self, limit: usize) -> Vec<ServerTickSample> {
        BridgeMetricsState::tick_times_nanos(self, limit)
    }

    fn latest_tick(&self) -> Option<ServerTickSample> {
        BridgeMetricsState::latest_tick(self)
    }

    fn memory_stats(&self) -> Option<MemoryStats> {
        read_memory_stats()
    }

    fn world_census(&self) -> WorldCensus {
        BridgeMetricsState::world_census(self)
    }
}

/// Reads Linux `/proc/self/status` RSS plus `/proc/meminfo` totals.
pub fn read_memory_stats() -> Option<MemoryStats> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let rss_kb = proc_kb(&status, "VmRSS");
    let hwm_kb = proc_kb(&status, "VmHWM");
    let size_kb = proc_kb(&status, "VmSize");
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total_kb = proc_kb(&meminfo, "MemTotal");
    let available_kb = proc_kb(&meminfo, "MemAvailable");
    let used = rss_kb.or_else(|| {
        total_kb
            .zip(available_kb)
            .map(|(total, available)| total.saturating_sub(available))
    })?;
    let committed = size_kb.unwrap_or(used);
    let max = total_kb.or(hwm_kb).unwrap_or(committed);
    let non_heap = committed.saturating_sub(used);
    Some(MemoryStats::new(
        used.saturating_mul(1024),
        committed.saturating_mul(1024),
        max.saturating_mul(1024),
        non_heap.saturating_mul(1024),
        0,
        0,
    ))
}

fn proc_kb(contents: &str, key: &str) -> Option<u64> {
    for line in contents.lines() {
        let Some(rest) = line.strip_prefix(key) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix(':') else {
            continue;
        };
        let value = rest.split_whitespace().next()?;
        return value.parse::<u64>().ok();
    }
    None
}
