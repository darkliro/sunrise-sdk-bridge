//! Fault governance, active-call tracking, tick budgets, heartbeat, and drain phases.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sunrise_plugin_sdk::ops::{DrainPhase, FaultGovernor, FaultKind, PluginHealth};
use sunrise_plugin_sdk::scheduler::TickBudget;

pub const DEFAULT_FAULT_WINDOW: Duration = Duration::from_secs(60);
pub const DEFAULT_DEGRADED_THRESHOLD: usize = 3;
pub const DEFAULT_QUARANTINE_THRESHOLD: usize = 5;
pub const DEFAULT_MAX_FAULT_ENTRIES: usize = 128;

/// Health thresholds and rolling-window limits for `BridgeFaultGovernor`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FaultPolicy {
    pub window: Duration,
    pub degraded_threshold: usize,
    pub quarantine_threshold: usize,
    pub max_entries: usize,
}

impl Default for FaultPolicy {
    fn default() -> Self {
        Self {
            window: DEFAULT_FAULT_WINDOW,
            degraded_threshold: DEFAULT_DEGRADED_THRESHOLD,
            quarantine_threshold: DEFAULT_QUARANTINE_THRESHOLD,
            max_entries: DEFAULT_MAX_FAULT_ENTRIES,
        }
    }
}

#[derive(Clone, Debug)]
struct FaultEntry {
    at: Instant,
    kind: FaultKind,
    detail: String,
}

/// Result of charging elapsed work against a plugin's cross-entry tick budget.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TickBudgetStatus {
    Within,
    SoftExceeded,
    HardExceeded,
}

#[derive(Clone, Debug)]
struct PluginBudgetState {
    tick: u64,
    spent: Duration,
    soft_flagged: bool,
    hard_flagged: bool,
    budget: Option<TickBudget>,
    soft_overruns: u64,
    hard_overruns: u64,
    max_tick_nanos: u64,
}

impl PluginBudgetState {
    fn new(tick: u64) -> Self {
        Self {
            tick,
            spent: Duration::ZERO,
            soft_flagged: false,
            hard_flagged: false,
            budget: None,
            soft_overruns: 0,
            hard_overruns: 0,
            max_tick_nanos: 0,
        }
    }
}

/// Lock-free heartbeat signal readable from any thread.
#[derive(Debug, Default)]
pub struct HeartbeatBeacon {
    tick: AtomicU64,
    timestamp_millis: AtomicU64,
    sequence: AtomicU64,
}

impl HeartbeatBeacon {
    pub const fn new() -> Self {
        Self {
            tick: AtomicU64::new(0),
            timestamp_millis: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
        }
    }

    pub fn beat(&self, tick: u64, timestamp_millis: u64) {
        self.timestamp_millis
            .store(timestamp_millis, Ordering::Release);
        self.tick.store(tick, Ordering::Release);
        self.sequence.fetch_add(1, Ordering::AcqRel);
    }

    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub fn is_fresh(&self) -> bool {
        self.sequence() > 0
    }

    pub fn last_tick(&self) -> Option<u64> {
        self.is_fresh().then(|| self.tick.load(Ordering::Acquire))
    }

    pub fn last_timestamp_millis(&self) -> Option<u64> {
        self.is_fresh()
            .then(|| self.timestamp_millis.load(Ordering::Acquire))
    }

    pub fn is_stale(&self, now_millis: u64, max_age_millis: u64) -> bool {
        match self.last_timestamp_millis() {
            Some(last) => now_millis.saturating_sub(last) > max_age_millis,
            None => true,
        }
    }
}

/// Bridge fault governor with rolling-window health, deferred unload, budgets, and drain state.
#[derive(Debug)]
pub struct BridgeFaultGovernor {
    policy: FaultPolicy,
    faults: BTreeMap<String, VecDeque<FaultEntry>>,
    health: BTreeMap<String, PluginHealth>,
    active_calls: BTreeMap<String, usize>,
    deferred_unloads: BTreeSet<String>,
    default_budget: TickBudget,
    budgets: BTreeMap<String, PluginBudgetState>,
    current_tick: u64,
    heartbeat: HeartbeatBeacon,
    drain_phase: DrainPhase,
    total_faults: u64,
    dropped_faults: u64,
    deferred_unloads_completed: u64,
}

impl Default for BridgeFaultGovernor {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeFaultGovernor {
    pub fn new() -> Self {
        Self::with_policy(FaultPolicy::default())
    }

    pub fn with_policy(policy: FaultPolicy) -> Self {
        Self {
            policy,
            faults: BTreeMap::new(),
            health: BTreeMap::new(),
            active_calls: BTreeMap::new(),
            deferred_unloads: BTreeSet::new(),
            default_budget: TickBudget::default(),
            budgets: BTreeMap::new(),
            current_tick: 0,
            heartbeat: HeartbeatBeacon::new(),
            drain_phase: DrainPhase::Running,
            total_faults: 0,
            dropped_faults: 0,
            deferred_unloads_completed: 0,
        }
    }

    pub fn policy(&self) -> FaultPolicy {
        self.policy
    }

    pub fn heartbeat(&self) -> &HeartbeatBeacon {
        &self.heartbeat
    }

    pub fn touch_heartbeat(&self, tick: u64, timestamp_millis: u64) {
        self.heartbeat.beat(tick, timestamp_millis);
    }

    pub fn total_faults(&self) -> u64 {
        self.total_faults
    }

    pub fn dropped_faults(&self) -> u64 {
        self.dropped_faults
    }

    pub fn record_fault(&mut self, plugin: &str, kind: FaultKind, detail: &str) {
        self.record_fault_at(plugin, kind, detail, Instant::now());
    }

    pub fn record_fault_at(&mut self, plugin: &str, kind: FaultKind, detail: &str, now: Instant) {
        let entry = FaultEntry {
            at: now,
            kind,
            detail: detail.to_owned(),
        };
        let window = self.policy.window;
        let max_entries = self.policy.max_entries.max(1);
        let log = self.faults.entry(plugin.to_owned()).or_default();
        log.push_back(entry);
        let mut dropped = 0u64;
        while log
            .front()
            .is_some_and(|front| now.saturating_duration_since(front.at) > window)
        {
            log.pop_front();
            dropped += 1;
        }
        while log.len() > max_entries {
            log.pop_front();
            dropped += 1;
        }
        let count = log.len();
        self.total_faults = self.total_faults.saturating_add(1);
        self.dropped_faults = self.dropped_faults.saturating_add(dropped);

        let current = self
            .health
            .get(plugin)
            .copied()
            .unwrap_or(PluginHealth::Healthy);
        let next = if current == PluginHealth::Quarantined
            || count >= self.policy.quarantine_threshold.max(1)
        {
            PluginHealth::Quarantined
        } else if count >= self.policy.degraded_threshold.max(1) {
            PluginHealth::Degraded
        } else {
            PluginHealth::Healthy
        };
        self.health.insert(plugin.to_owned(), next);
        if next == PluginHealth::Quarantined {
            self.deferred_unloads.insert(plugin.to_owned());
        }
    }

    /// Prunes expired faults and lowers non-quarantined health back to its rolling-window class.
    pub fn refresh_faults(&mut self, now: Instant) {
        let window = self.policy.window;
        let degraded = self.policy.degraded_threshold.max(1);
        let quarantine = self.policy.quarantine_threshold.max(1);
        let plugins: Vec<String> = self.faults.keys().cloned().collect();
        for plugin in plugins {
            let count = {
                let Some(log) = self.faults.get_mut(&plugin) else {
                    continue;
                };
                while log
                    .front()
                    .is_some_and(|front| now.saturating_duration_since(front.at) > window)
                {
                    log.pop_front();
                }
                log.len()
            };
            if self
                .health
                .get(&plugin)
                .copied()
                .unwrap_or(PluginHealth::Healthy)
                != PluginHealth::Quarantined
            {
                let next = if count >= quarantine {
                    PluginHealth::Quarantined
                } else if count >= degraded {
                    PluginHealth::Degraded
                } else {
                    PluginHealth::Healthy
                };
                self.health.insert(plugin.clone(), next);
                if next == PluginHealth::Quarantined {
                    self.deferred_unloads.insert(plugin);
                }
            }
        }
    }

    pub fn plugin_health(&self, plugin: &str) -> PluginHealth {
        self.health
            .get(plugin)
            .copied()
            .unwrap_or(PluginHealth::Healthy)
    }

    pub fn fault_history(&self, plugin: &str, limit: usize) -> Vec<FaultKind> {
        if limit == 0 {
            return Vec::new();
        }
        let Some(log) = self.faults.get(plugin) else {
            return Vec::new();
        };
        let now = Instant::now();
        let window = self.policy.window;
        let active: Vec<FaultKind> = log
            .iter()
            .filter(|entry| now.saturating_duration_since(entry.at) <= window)
            .map(|entry| entry.kind)
            .collect();
        let skip = active.len().saturating_sub(limit);
        active.into_iter().skip(skip).collect()
    }

    pub fn fault_detail_history(&self, plugin: &str, limit: usize) -> Vec<(FaultKind, String)> {
        if limit == 0 {
            return Vec::new();
        }
        let Some(log) = self.faults.get(plugin) else {
            return Vec::new();
        };
        let now = Instant::now();
        let window = self.policy.window;
        let active: Vec<(FaultKind, String)> = log
            .iter()
            .filter(|entry| now.saturating_duration_since(entry.at) <= window)
            .map(|entry| (entry.kind, entry.detail.clone()))
            .collect();
        let skip = active.len().saturating_sub(limit);
        active.into_iter().skip(skip).collect()
    }

    pub fn reset_plugin(&mut self, plugin: &str) {
        self.faults.remove(plugin);
        self.health.remove(plugin);
        self.deferred_unloads.remove(plugin);
        self.budgets.remove(plugin);
    }

    pub fn begin_call(&mut self, plugin: &str) {
        let count = self.active_calls.entry(plugin.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
    }

    pub fn end_call(&mut self, plugin: &str) -> bool {
        let remaining = match self.active_calls.get_mut(plugin) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count
            }
            None => 0,
        };
        if remaining == 0 {
            self.active_calls.remove(plugin);
            return self.deferred_unloads.contains(plugin);
        }
        false
    }

    pub fn with_active_call<R>(&mut self, plugin: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        struct ActiveCallGuard<'a> {
            governor: &'a mut BridgeFaultGovernor,
            plugin: &'a str,
        }

        impl Drop for ActiveCallGuard<'_> {
            fn drop(&mut self) {
                let _ = self.governor.end_call(self.plugin);
            }
        }

        self.begin_call(plugin);
        let guard = ActiveCallGuard {
            governor: self,
            plugin,
        };
        f(&mut *guard.governor)
    }

    pub fn active_call_count(&self, plugin: &str) -> usize {
        self.active_calls.get(plugin).copied().unwrap_or(0)
    }

    pub fn deferred_unload_pending(&self, plugin: &str) -> bool {
        self.deferred_unloads.contains(plugin) && self.active_call_count(plugin) == 0
    }

    pub fn is_unload_deferred(&self, plugin: &str) -> bool {
        self.deferred_unloads.contains(plugin)
    }

    /// Returns plugins ready to unload now; quarantined plugins with active calls stay deferred.
    pub fn take_deferred_unloads(&mut self) -> Vec<String> {
        let ready: Vec<String> = self
            .deferred_unloads
            .iter()
            .filter(|plugin| self.active_call_count(plugin) == 0)
            .cloned()
            .collect();
        for plugin in &ready {
            self.deferred_unloads.remove(plugin);
            self.deferred_unloads_completed = self.deferred_unloads_completed.saturating_add(1);
        }
        ready
    }

    pub fn deferred_unload_count(&self) -> usize {
        self.deferred_unloads.len()
    }

    pub fn deferred_unloads_completed(&self) -> u64 {
        self.deferred_unloads_completed
    }

    pub fn set_default_tick_budget(&mut self, budget: TickBudget) {
        self.default_budget = budget;
    }

    pub fn set_plugin_tick_budget(&mut self, plugin: &str, budget: TickBudget) {
        let tick = self.current_tick;
        let state = self
            .budgets
            .entry(plugin.to_owned())
            .or_insert_with(|| PluginBudgetState::new(tick));
        state.budget = Some(budget);
    }

    pub fn plugin_tick_budget(&self, plugin: &str) -> TickBudget {
        self.budgets
            .get(plugin)
            .and_then(|state| state.budget)
            .unwrap_or(self.default_budget)
    }

    /// Starts a new tick for cross-entry budget accounting.
    pub fn begin_tick(&mut self, tick: u64) {
        self.current_tick = tick;
        for state in self.budgets.values_mut() {
            if state.tick != tick {
                state.tick = tick;
                state.spent = Duration::ZERO;
                state.soft_flagged = false;
                state.hard_flagged = false;
            }
        }
    }

    /// Charges work elapsed across one or more entries of the same tick.
    pub fn charge_tick_budget(&mut self, plugin: &str, elapsed: Duration) -> TickBudgetStatus {
        let tick = self.current_tick;
        let default_budget = self.default_budget;
        let state = self
            .budgets
            .entry(plugin.to_owned())
            .or_insert_with(|| PluginBudgetState::new(tick));
        if state.tick != tick {
            state.tick = tick;
            state.spent = Duration::ZERO;
            state.soft_flagged = false;
            state.hard_flagged = false;
        }
        state.spent = state.spent.saturating_add(elapsed);
        let spent_nanos = u64::try_from(state.spent.as_nanos()).unwrap_or(u64::MAX);
        state.max_tick_nanos = state.max_tick_nanos.max(spent_nanos);
        let budget = state.budget.unwrap_or(default_budget);
        let mut first_hard_exceeded = false;
        let status = if state.spent >= budget.hard() {
            if !state.hard_flagged {
                state.hard_flagged = true;
                state.hard_overruns = state.hard_overruns.saturating_add(1);
                state.soft_flagged = true;
                first_hard_exceeded = true;
            }
            TickBudgetStatus::HardExceeded
        } else if state.spent >= budget.soft() {
            if !state.soft_flagged {
                state.soft_flagged = true;
                state.soft_overruns = state.soft_overruns.saturating_add(1);
            }
            TickBudgetStatus::SoftExceeded
        } else {
            TickBudgetStatus::Within
        };
        if first_hard_exceeded {
            self.record_fault(plugin, FaultKind::TickOverrun, "hard tick budget exceeded");
        }
        status
    }

    pub fn spent_in_tick(&self, plugin: &str) -> Duration {
        self.budgets
            .get(plugin)
            .filter(|state| state.tick == self.current_tick)
            .map(|state| state.spent)
            .unwrap_or(Duration::ZERO)
    }

    pub fn remaining_tick_budget(&self, plugin: &str) -> Duration {
        let budget = self.plugin_tick_budget(plugin);
        budget.hard().saturating_sub(self.spent_in_tick(plugin))
    }

    pub fn drain_phase(&self) -> DrainPhase {
        self.drain_phase
    }

    /// Monotonic drain state machine: Running -> Draining -> Drained -> Stopped.
    pub fn transition_drain(&mut self, next: DrainPhase) -> bool {
        let current = drain_rank(self.drain_phase);
        let target = drain_rank(next);
        if target > current {
            self.drain_phase = next;
            true
        } else {
            false
        }
    }

    pub fn begin_drain(&mut self) -> bool {
        self.transition_drain(DrainPhase::Draining)
    }

    pub fn complete_drain(&mut self) -> bool {
        self.transition_drain(DrainPhase::Drained)
    }

    pub fn stop(&mut self) -> bool {
        self.transition_drain(DrainPhase::Stopped)
    }
}

fn drain_rank(phase: DrainPhase) -> u8 {
    match phase {
        DrainPhase::Running => 0,
        DrainPhase::Draining => 1,
        DrainPhase::Drained => 2,
        DrainPhase::Stopped => 3,
        _ => 0,
    }
}

impl FaultGovernor for BridgeFaultGovernor {
    fn record_fault(&mut self, plugin: &str, kind: FaultKind, detail: &str) {
        BridgeFaultGovernor::record_fault(self, plugin, kind, detail);
    }

    fn plugin_health(&self, plugin: &str) -> PluginHealth {
        BridgeFaultGovernor::plugin_health(self, plugin)
    }

    fn fault_history(&self, plugin: &str, limit: usize) -> Vec<FaultKind> {
        BridgeFaultGovernor::fault_history(self, plugin, limit)
    }

    fn reset_plugin(&mut self, plugin: &str) {
        BridgeFaultGovernor::reset_plugin(self, plugin);
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;

    #[test]
    fn with_active_call_releases_call_on_panic() {
        let mut governor = BridgeFaultGovernor::new();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            governor.with_active_call("demo", |_| -> () { panic!("boom") });
        }));
        assert!(outcome.is_err());
        assert_eq!(governor.active_call_count("demo"), 0);
    }

    #[test]
    fn faults_degrade_then_quarantine_and_defer_unload() {
        let mut governor = BridgeFaultGovernor::new();
        for _ in 0..DEFAULT_DEGRADED_THRESHOLD {
            governor.record_fault("demo", FaultKind::Panic, "panic");
        }
        assert_eq!(governor.plugin_health("demo"), PluginHealth::Degraded);
        for _ in DEFAULT_DEGRADED_THRESHOLD..DEFAULT_QUARANTINE_THRESHOLD {
            governor.record_fault("demo", FaultKind::Panic, "panic");
        }
        assert_eq!(governor.plugin_health("demo"), PluginHealth::Quarantined);
        assert!(governor.is_unload_deferred("demo"));
        governor.begin_call("demo");
        assert!(governor.take_deferred_unloads().is_empty());
        let _ = governor.end_call("demo");
        assert_eq!(governor.take_deferred_unloads(), vec!["demo".to_owned()]);
        assert_eq!(governor.deferred_unloads_completed(), 1);
    }
}
