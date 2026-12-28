//! Bounded JSONL audit sink, rotation, and metric snapshot collection.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::ops::{AuditRecord, AuditSink, MetricSnapshot};

pub const DEFAULT_MAX_QUEUE: usize = 4096;
pub const DEFAULT_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVES: usize = 5;
pub const DEFAULT_MAX_METRICS: usize = 256;

/// Configuration for `BridgeAuditSink`.
#[derive(Clone, Debug)]
pub struct AuditConfig {
    pub path: PathBuf,
    pub max_queue: usize,
    pub max_bytes: u64,
    pub max_archives: usize,
    pub auto_flush: bool,
}

impl AuditConfig {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_queue: DEFAULT_MAX_QUEUE,
            max_bytes: DEFAULT_MAX_FILE_BYTES,
            max_archives: DEFAULT_MAX_ARCHIVES,
            auto_flush: true,
        }
    }

    pub fn under(data_dir: impl AsRef<Path>) -> Self {
        Self::new(data_dir.as_ref().join("audit.jsonl"))
    }

    pub fn with_max_queue(mut self, max_queue: usize) -> Self {
        self.max_queue = max_queue.max(1);
        self
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes.max(1);
        self
    }

    pub fn with_max_archives(mut self, max_archives: usize) -> Self {
        self.max_archives = max_archives;
        self
    }

    pub fn with_auto_flush(mut self, auto_flush: bool) -> Self {
        self.auto_flush = auto_flush;
        self
    }
}

/// File-backed JSONL audit sink with a bounded retry queue and size rotation.
#[derive(Debug)]
pub struct BridgeAuditSink {
    config: AuditConfig,
    queue: VecDeque<AuditRecord>,
    total_written: u64,
    dropped: u64,
    records_persisted: u64,
}

impl BridgeAuditSink {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self::with_config(AuditConfig::under(data_dir))
    }

    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self::with_config(AuditConfig::new(path))
    }

    pub fn with_config(config: AuditConfig) -> Self {
        Self {
            config,
            queue: VecDeque::new(),
            total_written: 0,
            dropped: 0,
            records_persisted: 0,
        }
    }

    pub fn config(&self) -> &AuditConfig {
        &self.config
    }

    pub fn path(&self) -> &Path {
        &self.config.path
    }

    pub fn pending_len(&self) -> usize {
        self.queue.len()
    }

    pub fn total_written(&self) -> u64 {
        self.total_written
    }

    pub fn records_persisted(&self) -> u64 {
        self.records_persisted
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn record_event(&mut self, record: AuditRecord) -> SdkResult<()> {
        if self.queue.len() >= self.config.max_queue.max(1) {
            self.dropped = self.dropped.saturating_add(1);
            return Err(SdkError::PluginError("audit queue is full".to_owned()));
        }
        self.queue.push_back(record);
        self.total_written = self.total_written.saturating_add(1);
        if self.config.auto_flush {
            self.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> SdkResult<()> {
        if self.queue.is_empty() {
            return Ok(());
        }
        ensure_parent(&self.config.path)?;
        let mut current_size = fs::metadata(&self.config.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let mut file = open_private_append(&self.config.path)?;
        while let Some(record) = self.queue.front() {
            let mut line = audit_record_json(record);
            line.push('\n');
            let bytes = line.as_bytes();
            if current_size > 0
                && current_size.saturating_add(bytes.len() as u64) > self.config.max_bytes
            {
                drop(file);
                rotate_file(&self.config.path, self.config.max_archives)?;
                file = open_private_append(&self.config.path)?;
                current_size = 0;
            }
            file.write_all(bytes).map_err(io_error)?;
            current_size = current_size.saturating_add(bytes.len() as u64);
            let _ = self.queue.pop_front();
            self.records_persisted = self.records_persisted.saturating_add(1);
        }
        file.flush().map_err(io_error)?;
        Ok(())
    }

    pub fn rotate_now(&mut self) -> SdkResult<()> {
        ensure_parent(&self.config.path)?;
        rotate_file(&self.config.path, self.config.max_archives)
    }

    /// Appends a metric snapshot as one JSONL line on the audit stream.
    pub fn record_metric_snapshot(&mut self, snapshot: &MetricSnapshot) -> SdkResult<()> {
        ensure_parent(&self.config.path)?;
        let mut line = metric_snapshot_json(snapshot);
        line.push('\n');
        let bytes = line.as_bytes();
        let current_size = fs::metadata(&self.config.path)
            .map(|m| m.len())
            .unwrap_or(0);
        if current_size > 0
            && current_size.saturating_add(bytes.len() as u64) > self.config.max_bytes
        {
            rotate_file(&self.config.path, self.config.max_archives)?;
        }
        let mut file = open_private_append(&self.config.path)?;
        file.write_all(bytes).map_err(io_error)?;
        file.flush().map_err(io_error)?;
        self.total_written = self.total_written.saturating_add(1);
        self.records_persisted = self.records_persisted.saturating_add(1);
        Ok(())
    }
}

impl AuditSink for BridgeAuditSink {
    fn record(&mut self, record: AuditRecord) -> SdkResult<()> {
        self.record_event(record)
    }

    fn flush(&mut self) -> SdkResult<()> {
        BridgeAuditSink::flush(self)
    }
}

impl Drop for BridgeAuditSink {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// Bounded collector that builds `MetricSnapshot` values from named numeric metrics.
#[derive(Clone, Debug)]
pub struct MetricSnapshotCollector {
    max_metrics: usize,
    tick: u64,
    timestamp_millis: u64,
    metrics: BTreeMap<String, f64>,
}

impl Default for MetricSnapshotCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricSnapshotCollector {
    pub fn new() -> Self {
        Self {
            max_metrics: DEFAULT_MAX_METRICS,
            tick: 0,
            timestamp_millis: 0,
            metrics: BTreeMap::new(),
        }
    }

    pub fn with_max_metrics(max_metrics: usize) -> Self {
        let mut collector = Self::new();
        collector.max_metrics = max_metrics.max(1);
        collector
    }

    pub fn max_metrics(&self) -> usize {
        self.max_metrics
    }

    pub fn set_tick(&mut self, tick: u64) {
        self.tick = tick;
    }

    pub fn set_timestamp_millis(&mut self, timestamp_millis: u64) {
        self.timestamp_millis = timestamp_millis;
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Inserts or replaces a metric; new names are refused when the collector is full.
    pub fn record(&mut self, name: impl Into<String>, value: f64) -> bool {
        let name = name.into();
        if !self.metrics.contains_key(&name) && self.metrics.len() >= self.max_metrics {
            return false;
        }
        self.metrics.insert(name, value);
        true
    }

    pub fn remove(&mut self, name: &str) -> Option<f64> {
        self.metrics.remove(name)
    }

    pub fn clear(&mut self) {
        self.metrics.clear();
    }

    pub fn len(&self) -> usize {
        self.metrics.len()
    }

    pub fn is_empty(&self) -> bool {
        self.metrics.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<f64> {
        self.metrics.get(name).copied()
    }

    pub fn snapshot(&self) -> MetricSnapshot {
        let timestamp = if self.timestamp_millis == 0 {
            unix_millis()
        } else {
            self.timestamp_millis
        };
        let mut snapshot = MetricSnapshot::new(self.tick).with_timestamp_millis(timestamp);
        for (name, value) in &self.metrics {
            if value.is_finite() {
                snapshot = snapshot.with_metric(name.clone(), *value);
            }
        }
        snapshot
    }

    pub fn snapshot_at(&self, tick: u64, timestamp_millis: u64) -> MetricSnapshot {
        let mut snapshot = MetricSnapshot::new(tick).with_timestamp_millis(timestamp_millis);
        for (name, value) in &self.metrics {
            if value.is_finite() {
                snapshot = snapshot.with_metric(name.clone(), *value);
            }
        }
        snapshot
    }
}

pub fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn io_error(error: std::io::Error) -> SdkError {
    SdkError::PluginError(format!("audit sink I/O error: {error}"))
}

fn ensure_parent(path: &Path) -> SdkResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(io_error)?;
    }
    Ok(())
}

#[cfg(unix)]
fn open_private_append(path: &Path) -> SdkResult<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(io_error)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(io_error)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_private_append(path: &Path) -> SdkResult<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_error)
}

fn archive_path(path: &Path, index: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

fn rotate_file(path: &Path, max_archives: usize) -> SdkResult<()> {
    if max_archives == 0 {
        if path.exists() {
            fs::remove_file(path).map_err(io_error)?;
        }
        return Ok(());
    }
    let oldest = archive_path(path, max_archives);
    if oldest.exists() {
        fs::remove_file(oldest).map_err(io_error)?;
    }
    for index in (1..max_archives).rev() {
        let from = archive_path(path, index);
        if from.exists() {
            fs::rename(&from, archive_path(path, index + 1)).map_err(io_error)?;
        }
    }
    if path.exists() {
        fs::rename(path, archive_path(path, 1)).map_err(io_error)?;
    }
    Ok(())
}

fn audit_record_json(record: &AuditRecord) -> String {
    let mut out = String::with_capacity(160);
    out.push_str("{\"timestamp_millis\":");
    out.push_str(&record.timestamp_millis.to_string());
    out.push_str(",\"plugin\":");
    push_json_string(&mut out, &record.plugin);
    out.push_str(",\"actor\":");
    push_json_string(&mut out, &record.actor);
    out.push_str(",\"action\":");
    push_json_string(&mut out, &record.action);
    out.push_str(",\"target\":");
    push_json_opt(&mut out, record.target.as_deref());
    out.push_str(",\"detail\":");
    push_json_opt(&mut out, record.detail.as_deref());
    out.push_str(",\"success\":");
    out.push_str(if record.success { "true" } else { "false" });
    out.push('}');
    out
}

fn metric_snapshot_json(snapshot: &MetricSnapshot) -> String {
    let mut out = String::with_capacity(160);
    out.push_str("{\"kind\":\"metric_snapshot\",\"tick\":");
    out.push_str(&snapshot.tick.to_string());
    out.push_str(",\"timestamp_millis\":");
    out.push_str(&snapshot.timestamp_millis.to_string());
    out.push_str(",\"metrics\":{");
    for (index, (name, value)) in snapshot.metrics.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        push_json_string(&mut out, name);
        out.push(':');
        if value.is_finite() {
            out.push_str(&value.to_string());
        } else {
            out.push_str("null");
        }
    }
    out.push_str("}}");
    out
}

fn push_json_opt(out: &mut String, value: Option<&str>) {
    match value {
        Some(value) => push_json_string(out, value),
        None => out.push_str("null"),
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}
