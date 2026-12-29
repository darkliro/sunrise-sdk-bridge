//! Bridge host adapter for asynchronous world snapshots and archive restore verification.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use mod_api::ServerHost;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::world_snapshot::{
    SnapshotArtifact, SnapshotError, SnapshotFormat, SnapshotJobId, SnapshotOutcome, SnapshotOwner,
    SnapshotRequest, SnapshotResult,
};

pub const SAVE_OVERLAPPED: &str = "save overlapped";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SaveEpoch(u64);

impl SaveEpoch {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(&self) -> u64 {
        self.0
    }

    pub fn bump(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(1);
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestoredSnapshot {
    pub entries: usize,
    pub files: usize,
    pub directories: usize,
    pub bytes_written: u64,
    pub checksum: String,
}

struct OwnedResult {
    job: SnapshotJobId,
    plugin: String,
    generation: u64,
    outcome: SnapshotOutcome,
}

struct SnapshotJob {
    plugin: String,
    generation: u64,
    request: SnapshotRequest,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    started: bool,
}

pub struct BridgeWorldSnapshotHost {
    root: PathBuf,
    epoch: Arc<Mutex<SaveEpoch>>,
    jobs: BTreeMap<SnapshotJobId, SnapshotJob>,
    next_job_id: u64,
    results: VecDeque<OwnedResult>,
    tx: Sender<OwnedResult>,
    rx: Receiver<OwnedResult>,
    artifacts: BTreeMap<SnapshotJobId, SnapshotArtifact>,
    artifact_owner: BTreeMap<SnapshotJobId, (String, u64)>,
    revoked_before: BTreeMap<String, u64>,
    waiting_for_save: bool,
    saved_ready: bool,
    saved_signal: Arc<AtomicBool>,
}

impl Default for BridgeWorldSnapshotHost {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for BridgeWorldSnapshotHost {
    fn drop(&mut self) {
        self.cancel_all_and_join();
    }
}

impl BridgeWorldSnapshotHost {
    pub fn new() -> Self {
        Self::with_root(default_snapshot_root())
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            root: root.into(),
            epoch: Arc::new(Mutex::new(SaveEpoch::default())),
            jobs: BTreeMap::new(),
            next_job_id: 1,
            results: VecDeque::new(),
            tx,
            rx,
            artifacts: BTreeMap::new(),
            artifact_owner: BTreeMap::new(),
            revoked_before: BTreeMap::new(),
            waiting_for_save: false,
            saved_ready: false,
            saved_signal: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn signal_world_saved(&self) {
        self.saved_signal.store(true, Ordering::SeqCst);
    }

    pub fn saved_signal_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.saved_signal)
    }

    fn take_saved_signal(&self) -> bool {
        self.saved_signal.swap(false, Ordering::SeqCst)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn current_save_epoch(&self) -> u64 {
        self.epoch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get()
    }

    pub fn bump_save_epoch(&self) -> u64 {
        self.epoch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .bump()
    }

    pub fn save_epoch_handle(&self) -> Arc<Mutex<SaveEpoch>> {
        Arc::clone(&self.epoch)
    }

    pub fn artifact(&self, job: SnapshotJobId) -> Option<&SnapshotArtifact> {
        self.artifacts.get(&job)
    }

    pub fn waiting_for_save(&self) -> bool {
        self.waiting_for_save
    }

    fn check_owner(&self, owner: &SnapshotOwner) -> SdkResult<()> {
        if self
            .revoked_before
            .get(owner.plugin_name())
            .is_some_and(|cutoff| owner.generation() <= *cutoff)
        {
            Err(SdkError::Schedule(ScheduleError::OwnerRevoked))
        } else {
            Ok(())
        }
    }

    fn drain_completed(&mut self) {
        while let Ok(result) = self.rx.try_recv() {
            if let Some(job) = self.jobs.remove(&result.job)
                && let Some(handle) = job.handle
            {
                let _ = handle.join();
            }
            if let SnapshotOutcome::Completed(artifact) = &result.outcome {
                self.artifacts.insert(result.job, artifact.clone());
                self.artifact_owner
                    .insert(result.job, (result.plugin.clone(), result.generation));
            }
            self.results.push_back(result);
        }
    }

    fn push_unstarted_failure(&mut self, error: SnapshotError) {
        let ids: Vec<SnapshotJobId> = self
            .jobs
            .iter()
            .filter(|(_, job)| !job.started)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(job) = self.jobs.remove(&id) {
                self.results.push_back(OwnedResult {
                    job: id,
                    plugin: job.plugin,
                    generation: job.generation,
                    outcome: SnapshotOutcome::Failed(error.clone()),
                });
            }
        }
    }

    fn start_ready_jobs(&mut self, source: Option<PathBuf>) {
        self.saved_ready = false;
        self.waiting_for_save = false;
        let Some(source_dir) = source else {
            self.push_unstarted_failure(SnapshotError::NotFound(
                "world directory is unavailable".to_owned(),
            ));
            return;
        };
        if let Err(error) = validate_source_root(&source_dir) {
            self.push_unstarted_failure(error);
            return;
        }
        let ids: Vec<SnapshotJobId> = self
            .jobs
            .iter()
            .filter(|(_, job)| !job.started)
            .map(|(id, _)| *id)
            .collect();
        let captured_epoch = self.current_save_epoch();
        for id in ids {
            let Some(job) = self.jobs.get_mut(&id) else {
                continue;
            };
            job.started = true;
            let tx = self.tx.clone();
            let root = self.root.clone();
            let plugin = job.plugin.clone();
            let generation = job.generation;
            let request = job.request.clone();
            let cancel = Arc::clone(&job.cancel);
            let epoch = Arc::clone(&self.epoch);
            let source = source_dir.clone();
            let spawned = thread::Builder::new()
                .name(format!("sunrise-snapshot-{}", id.0))
                .spawn(move || {
                    let outcome = run_snapshot_job(
                        id,
                        &root,
                        &source,
                        &request,
                        epoch,
                        captured_epoch,
                        cancel,
                    );
                    let _ = tx.send(OwnedResult {
                        job: id,
                        plugin,
                        generation,
                        outcome,
                    });
                });
            match spawned {
                Ok(handle) => {
                    if let Some(job) = self.jobs.get_mut(&id) {
                        job.handle = Some(handle);
                    }
                }
                Err(error) => {
                    if let Some(job) = self.jobs.remove(&id) {
                        self.results.push_back(OwnedResult {
                            job: id,
                            plugin: job.plugin,
                            generation: job.generation,
                            outcome: SnapshotOutcome::Failed(SnapshotError::Io(format!(
                                "failed to spawn snapshot worker: {error}"
                            ))),
                        });
                    }
                }
            }
        }
    }

    pub fn notify_world_saved(&mut self, wait: bool) {
        if wait {
            self.bump_save_epoch();
            if self.waiting_for_save {
                self.saved_ready = true;
            }
        }
    }

    pub fn on_world_saved(&mut self, host: &dyn ServerHost, wait: bool) {
        if !wait {
            return;
        }
        let _ = self.take_saved_signal();
        self.bump_save_epoch();
        if !self.waiting_for_save {
            return;
        }
        self.saved_ready = true;
        let source = host.world_dir();
        self.start_ready_jobs(source);
    }

    pub fn flush_to(&mut self, host: &mut dyn ServerHost) {
        self.drain_completed();
        let signaled = self.take_saved_signal();
        if signaled {
            self.bump_save_epoch();
        }
        if self.waiting_for_save && (self.saved_ready || signaled) {
            self.saved_ready = true;
            let source = host.world_dir();
            self.start_ready_jobs(source);
        }
        if self.jobs.values().any(|job| !job.started) && !self.waiting_for_save {
            self.bump_save_epoch();
            self.waiting_for_save = true;
            self.saved_ready = false;
            if !host.commands().run_command("save-all flush") {
                self.waiting_for_save = false;
                self.push_unstarted_failure(SnapshotError::Failed(
                    "save-all flush was not accepted".to_owned(),
                ));
            } else if self.waiting_for_save && self.take_saved_signal() {
                self.bump_save_epoch();
                self.saved_ready = true;
                let source = host.world_dir();
                self.start_ready_jobs(source);
            }
        }
    }

    pub fn flush(&mut self, host: &mut dyn ServerHost) {
        self.flush_to(host);
    }

    fn cancel_all_and_join(&mut self) {
        let ids: Vec<SnapshotJobId> = self.jobs.keys().copied().collect();
        for id in &ids {
            if let Some(job) = self.jobs.get(id) {
                job.cancel.store(true, Ordering::SeqCst);
            }
        }
        for id in ids {
            let Some(job) = self.jobs.remove(&id) else {
                continue;
            };
            if let Some(handle) = job.handle {
                let _ = handle.join();
            } else {
                self.results.push_back(OwnedResult {
                    job: id,
                    plugin: job.plugin,
                    generation: job.generation,
                    outcome: SnapshotOutcome::Cancelled,
                });
            }
        }
        self.drain_completed();
        self.waiting_for_save = false;
        self.saved_ready = false;
    }

    pub fn server_stopped(&mut self) {
        self.cancel_all_and_join();
    }

    pub fn on_server_stopped(&mut self) {
        self.server_stopped();
    }

    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        let mut removed = 0usize;
        let ids: Vec<SnapshotJobId> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.plugin == plugin)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            if let Some(job) = self.jobs.get(id) {
                job.cancel.store(true, Ordering::SeqCst);
            }
        }
        for id in ids {
            if let Some(job) = self.jobs.remove(&id) {
                if let Some(handle) = job.handle {
                    let _ = handle.join();
                    removed += 1;
                } else {
                    self.results.push_back(OwnedResult {
                        job: id,
                        plugin: job.plugin,
                        generation: job.generation,
                        outcome: SnapshotOutcome::Cancelled,
                    });
                    removed += 1;
                }
            }
        }
        self.drain_completed();
        let mut kept_results = VecDeque::new();
        while let Some(result) = self.results.pop_front() {
            if result.plugin == plugin {
                removed += 1;
            } else {
                kept_results.push_back(result);
            }
        }
        self.results = kept_results;
        let archived: Vec<SnapshotJobId> = self
            .artifact_owner
            .iter()
            .filter(|(_, (owner, _))| owner == plugin)
            .map(|(id, _)| *id)
            .collect();
        for id in archived {
            if let Some(artifact) = self.artifacts.remove(&id)
                && let Some(path) = safe_relative_path(&artifact.path)
                && let Some(target) = join_under_root(&self.root, &path)
            {
                let _ = fs::remove_file(target);
                removed += 1;
            }
            self.artifact_owner.remove(&id);
        }
        self.revoked_before
            .insert(plugin.to_owned(), owner_generation_ceiling());
        removed
    }

    pub fn restore_snapshot_archive(
        &self,
        job: SnapshotJobId,
        destination: &Path,
    ) -> SdkResult<RestoredSnapshot> {
        let artifact = self
            .artifacts
            .get(&job)
            .ok_or_else(|| SdkError::InvalidArgument(format!("unknown snapshot job {}", job.0)))?;
        let relative = safe_relative_path(&artifact.path).ok_or_else(|| {
            SdkError::InvalidArgument("invalid snapshot artifact path".to_owned())
        })?;
        let archive = join_under_root(&self.root, &relative).ok_or_else(|| {
            SdkError::InvalidArgument("snapshot artifact path escapes snapshot root".to_owned())
        })?;
        restore_snapshot_archive_verified(&archive, destination, artifact.checksum.as_deref())
    }
}

fn default_snapshot_root() -> PathBuf {
    crate::host::config::default_data_dir().join("snapshots")
}

impl sunrise_plugin_sdk::world_snapshot::WorldSnapshotHost for BridgeWorldSnapshotHost {
    fn snapshot_world(
        &mut self,
        owner: &SnapshotOwner,
        mut request: SnapshotRequest,
    ) -> SdkResult<SnapshotJobId> {
        self.check_owner(owner)?;
        if request.format != SnapshotFormat::TarGz {
            return Err(SdkError::InvalidArgument(format!(
                "snapshot format {:?} is not supported; only tar.gz is available",
                request.format
            )));
        }
        let relative = safe_relative_path(&request.path).ok_or_else(|| {
            SdkError::InvalidArgument(format!(
                "snapshot path escapes snapshot root: {}",
                request.path.display()
            ))
        })?;
        let plugin = owner.plugin_name();
        if plugin.is_empty()
            || plugin == "."
            || plugin == ".."
            || plugin
                .chars()
                .any(|ch| ch == '/' || ch == '\\' || ch == '\0')
        {
            return Err(SdkError::InvalidArgument(
                "invalid plugin snapshot namespace".to_owned(),
            ));
        }
        let mut namespaced = PathBuf::from(plugin);
        namespaced.push(&relative);
        if join_under_root(&self.root, &namespaced).is_none() {
            return Err(SdkError::InvalidArgument(
                "snapshot path escapes snapshot root".to_owned(),
            ));
        }
        request.path = namespaced;
        if request.world.as_str().trim().is_empty() {
            return Err(SdkError::InvalidArgument(
                "snapshot world id is empty".to_owned(),
            ));
        }
        let id = SnapshotJobId(self.next_job_id);
        self.next_job_id = self.next_job_id.saturating_add(1);
        self.jobs.insert(
            id,
            SnapshotJob {
                plugin: owner.plugin_name().to_owned(),
                generation: owner.generation(),
                request,
                cancel: Arc::new(AtomicBool::new(false)),
                handle: None,
                started: false,
            },
        );
        Ok(id)
    }

    fn take_snapshot_results(&mut self, owner: &SnapshotOwner) -> Vec<SnapshotResult> {
        self.drain_completed();
        let mut taken = Vec::new();
        let mut remaining = VecDeque::new();
        while let Some(result) = self.results.pop_front() {
            if result.plugin == owner.plugin_name() && result.generation == owner.generation() {
                taken.push(SnapshotResult::new(result.job, result.outcome));
            } else {
                remaining.push_back(result);
            }
        }
        self.results = remaining;
        taken
    }

    fn cancel_snapshot(&mut self, owner: &SnapshotOwner, job: SnapshotJobId) -> SdkResult<bool> {
        self.check_owner(owner)?;
        self.drain_completed();
        let Some(entry) = self.jobs.get(&job) else {
            return Ok(false);
        };
        if entry.plugin != owner.plugin_name() || entry.generation != owner.generation() {
            return Err(SdkError::PermissionDenied {
                node: format!("snapshot job {}", job.0),
            });
        }
        if entry.cancel.swap(true, Ordering::SeqCst) {
            return Ok(true);
        }
        if !entry.started
            && let Some(entry) = self.jobs.remove(&job)
        {
            self.results.push_back(OwnedResult {
                job,
                plugin: entry.plugin,
                generation: entry.generation,
                outcome: SnapshotOutcome::Cancelled,
            });
        }
        Ok(true)
    }

    fn remove_snapshot_archive(
        &mut self,
        owner: &SnapshotOwner,
        job: SnapshotJobId,
    ) -> SdkResult<bool> {
        self.check_owner(owner)?;
        self.drain_completed();
        match self.artifact_owner.get(&job) {
            Some((plugin, generation))
                if plugin != owner.plugin_name() || *generation != owner.generation() =>
            {
                return Err(SdkError::PermissionDenied {
                    node: format!("snapshot job {}", job.0),
                });
            }
            Some(_) => {}
            None => return Ok(false),
        }
        let Some(artifact) = self.artifacts.remove(&job) else {
            return Ok(false);
        };
        self.artifact_owner.remove(&job);
        let Some(relative) = safe_relative_path(&artifact.path) else {
            return Err(SdkError::InvalidArgument(
                "invalid snapshot artifact path".to_owned(),
            ));
        };
        let Some(target) = join_under_root(&self.root, &relative) else {
            return Err(SdkError::InvalidArgument(
                "snapshot artifact path escapes snapshot root".to_owned(),
            ));
        };
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => Err(SdkError::InvalidArgument(
                "refusing to remove a symlinked snapshot archive".to_owned(),
            )),
            Ok(meta) if !meta.file_type().is_file() => Err(SdkError::InvalidArgument(
                "snapshot archive is not a regular file".to_owned(),
            )),
            Ok(_) => {
                fs::remove_file(&target).map_err(|error| {
                    SdkError::PluginError(format!(
                        "failed to remove snapshot archive {}: {error}",
                        target.display()
                    ))
                })?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(SdkError::PluginError(format!(
                "failed to inspect snapshot archive {}: {error}",
                target.display()
            ))),
        }
    }
}

fn run_snapshot_job(
    job: SnapshotJobId,
    root: &Path,
    source: &Path,
    request: &SnapshotRequest,
    epoch: Arc<Mutex<SaveEpoch>>,
    captured_epoch: u64,
    cancel: Arc<AtomicBool>,
) -> SnapshotOutcome {
    match run_snapshot_worker(job, root, source, request, epoch, captured_epoch, &cancel) {
        Ok(artifact) => SnapshotOutcome::Completed(artifact),
        Err(SnapshotError::Cancelled) => SnapshotOutcome::Cancelled,
        Err(error) => SnapshotOutcome::Failed(error),
    }
}

fn run_snapshot_worker(
    job: SnapshotJobId,
    root: &Path,
    source: &Path,
    request: &SnapshotRequest,
    epoch: Arc<Mutex<SaveEpoch>>,
    captured_epoch: u64,
    cancel: &AtomicBool,
) -> Result<SnapshotArtifact, SnapshotError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(SnapshotError::Cancelled);
    }
    let relative = safe_relative_path(&request.path).ok_or_else(|| {
        SnapshotError::InvalidRequest(format!(
            "snapshot path escapes snapshot root: {}",
            request.path.display()
        ))
    })?;
    let target = join_under_root(root, &relative).ok_or_else(|| {
        SnapshotError::InvalidRequest("snapshot path escapes snapshot root".to_owned())
    })?;
    let parent = target
        .parent()
        .ok_or_else(|| SnapshotError::InvalidRequest("snapshot path has no parent".to_owned()))?
        .to_path_buf();
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| SnapshotError::InvalidRequest("invalid snapshot file name".to_owned()))?
        .to_owned();
    ensure_parent_under_root(root, &relative)?;
    let temp_name = format!(
        ".{file_name}.sunrise-snapshot-{}-{}.tmp",
        std::process::id(),
        job.0
    );
    let temp_path = parent.join(temp_name);
    let temp_file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp_path)
        .map_err(|error| {
            SnapshotError::Io(format!(
                "failed to create snapshot temp file {}: {error}",
                temp_path.display()
            ))
        })?;
    let build_result = write_snapshot_archive(source, temp_file, request.include_entities, cancel);
    let (size_bytes, checksum) = match build_result {
        Ok(value) => value,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
    };
    if cancel.load(Ordering::SeqCst) {
        let _ = fs::remove_file(&temp_path);
        return Err(SnapshotError::Cancelled);
    }
    let guard = epoch.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.get() != captured_epoch {
        drop(guard);
        let _ = fs::remove_file(&temp_path);
        return Err(SnapshotError::Busy(format!(
            "{SAVE_OVERLAPPED}: save epoch changed before snapshot commit"
        )));
    }
    if let Err(error) = fs::rename(&temp_path, &target) {
        drop(guard);
        let _ = fs::remove_file(&temp_path);
        return Err(SnapshotError::Io(format!(
            "failed to commit snapshot {}: {error}",
            target.display()
        )));
    }
    drop(guard);
    if let Ok(dir) = File::open(&parent) {
        let _ = dir.sync_all();
    }
    Ok(SnapshotArtifact::new(
        job,
        request.world.clone(),
        request.path.clone(),
        request.format,
        size_bytes,
    )
    .with_checksum(checksum))
}

fn validate_source_root(source: &Path) -> Result<(), SnapshotError> {
    let meta = fs::symlink_metadata(source).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            SnapshotError::NotFound(format!(
                "world directory {} does not exist",
                source.display()
            ))
        } else {
            SnapshotError::Io(format!(
                "failed to inspect world directory {}: {error}",
                source.display()
            ))
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(SnapshotError::InvalidRequest(format!(
            "world directory {} is a symlink",
            source.display()
        )));
    }
    if !meta.is_dir() {
        return Err(SnapshotError::InvalidRequest(format!(
            "world directory {} is not a directory",
            source.display()
        )));
    }
    Ok(())
}

fn safe_relative_path(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn join_under_root(root: &Path, relative: &Path) -> Option<PathBuf> {
    let relative = safe_relative_path(relative)?;
    Some(root.join(relative))
}

fn ensure_parent_under_root(root: &Path, relative: &Path) -> Result<(), SnapshotError> {
    if let Ok(meta) = fs::symlink_metadata(root) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(SnapshotError::InvalidRequest(format!(
                "snapshot root {} is not a directory",
                root.display()
            )));
        }
    } else {
        fs::create_dir_all(root).map_err(|error| {
            SnapshotError::Io(format!(
                "failed to create snapshot root {}: {error}",
                root.display()
            ))
        })?;
    }
    let Some(parent) = relative.parent() else {
        return Ok(());
    };
    let mut current = root.to_path_buf();
    for component in parent.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(SnapshotError::InvalidRequest(format!(
                    "snapshot path {} crosses a symlink",
                    current.display()
                )));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(SnapshotError::InvalidRequest(format!(
                    "snapshot path ancestor {} is not a directory",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|error| {
                    SnapshotError::Io(format!(
                        "failed to create snapshot directory {}: {error}",
                        current.display()
                    ))
                })?;
            }
            Err(error) => {
                return Err(SnapshotError::Io(format!(
                    "failed to inspect snapshot directory {}: {error}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

enum TarEntryKind {
    Directory,
    File(u64),
}

struct TarEntry {
    relative: PathBuf,
    kind: TarEntryKind,
}

fn collect_entries(
    root: &Path,
    relative: &Path,
    include_entities: bool,
    entries: &mut Vec<TarEntry>,
    cancel: &AtomicBool,
) -> Result<(), SnapshotError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(SnapshotError::Cancelled);
    }
    let dir_path = if relative.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    let mut children = Vec::new();
    let read_dir = fs::read_dir(&dir_path).map_err(|error| {
        SnapshotError::Io(format!(
            "failed to read snapshot source {}: {error}",
            dir_path.display()
        ))
    })?;
    for child in read_dir {
        let child = child.map_err(|error| {
            SnapshotError::Io(format!(
                "failed to read snapshot source {}: {error}",
                dir_path.display()
            ))
        })?;
        children.push(child.file_name());
    }
    children.sort();
    for name in children {
        if cancel.load(Ordering::SeqCst) {
            return Err(SnapshotError::Cancelled);
        }
        let Some(name_str) = name.to_str() else {
            return Err(SnapshotError::InvalidRequest(
                "snapshot source contains a non-UTF-8 name".to_owned(),
            ));
        };
        let child_relative = relative.join(&name);
        if !include_entities
            && child_relative
                .components()
                .any(|component| component.as_os_str() == "entities")
        {
            continue;
        }
        let child_path = root.join(&child_relative);
        let meta = fs::symlink_metadata(&child_path).map_err(|error| {
            SnapshotError::Io(format!(
                "failed to inspect snapshot source {}: {error}",
                child_path.display()
            ))
        })?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            return Err(SnapshotError::InvalidRequest(format!(
                "snapshot source contains a symlink: {}",
                child_relative.display()
            )));
        }
        if file_type.is_dir() {
            entries.push(TarEntry {
                relative: child_relative.clone(),
                kind: TarEntryKind::Directory,
            });
            collect_entries(root, &child_relative, include_entities, entries, cancel)?;
        } else if file_type.is_file() {
            let _ = name_str;
            entries.push(TarEntry {
                relative: child_relative,
                kind: TarEntryKind::File(meta.len()),
            });
        } else {
            return Err(SnapshotError::InvalidRequest(format!(
                "snapshot source contains a special file: {}",
                child_relative.display()
            )));
        }
    }
    Ok(())
}

fn write_snapshot_archive(
    source: &Path,
    file: File,
    include_entities: bool,
    cancel: &AtomicBool,
) -> Result<(u64, String), SnapshotError> {
    validate_source_root(source)?;
    let mut entries = Vec::new();
    collect_entries(
        source,
        Path::new(""),
        include_entities,
        &mut entries,
        cancel,
    )?;
    entries.sort_by(|a, b| a.relative.cmp(&b.relative));
    let hashing = HashingFile::new(file);
    let gzip = GzipEncoder::new(hashing)
        .map_err(|error| SnapshotError::Io(format!("failed to write gzip header: {error}")))?;
    let mut tar = TarWriter::new(gzip);
    for entry in entries {
        if cancel.load(Ordering::SeqCst) {
            return Err(SnapshotError::Cancelled);
        }
        let relative_str = entry.relative.to_string_lossy().replace('\\', "/");
        match entry.kind {
            TarEntryKind::Directory => {
                let name = if relative_str.ends_with('/') {
                    relative_str
                } else {
                    format!("{relative_str}/")
                };
                tar.write_header(&name, 0, 0o755, b'5').map_err(map_io)?;
            }
            TarEntryKind::File(size) => {
                tar.write_header(&relative_str, size, 0o644, b'0')
                    .map_err(map_io)?;
                let path = source.join(&entry.relative);
                let meta = fs::symlink_metadata(&path).map_err(|error| {
                    SnapshotError::Io(format!("failed to inspect {}: {error}", path.display()))
                })?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(SnapshotError::InvalidRequest(format!(
                        "snapshot source changed during archive: {}",
                        entry.relative.display()
                    )));
                }
                if meta.len() != size {
                    return Err(SnapshotError::Failed(format!(
                        "snapshot source changed size during archive: {}",
                        entry.relative.display()
                    )));
                }
                let mut input = File::open(&path).map_err(|error| {
                    SnapshotError::Io(format!("failed to open {}: {error}", path.display()))
                })?;
                let mut remaining = size;
                let mut buffer = [0u8; 64 * 1024];
                while remaining > 0 {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(SnapshotError::Cancelled);
                    }
                    let want = remaining.min(buffer.len() as u64) as usize;
                    let read = input.read(&mut buffer[..want]).map_err(|error| {
                        SnapshotError::Io(format!("failed to read {}: {error}", path.display()))
                    })?;
                    if read == 0 {
                        return Err(SnapshotError::Failed(format!(
                            "snapshot source ended early: {}",
                            path.display()
                        )));
                    }
                    tar.write_data(&buffer[..read]).map_err(map_io)?;
                    remaining -= read as u64;
                }
                let padding = ((512 - (size % 512)) % 512) as usize;
                tar.write_padding(padding).map_err(map_io)?;
            }
        }
    }
    tar.write_padding(1024).map_err(map_io)?;
    let gzip = tar.into_inner();
    let hashing = gzip
        .finish()
        .map_err(|error| SnapshotError::Io(format!("failed to finish gzip stream: {error}")))?;
    let (size_bytes, checksum) = hashing
        .finish_hashed()
        .map_err(|error| SnapshotError::Io(format!("failed to sync snapshot archive: {error}")))?;
    Ok((size_bytes, checksum))
}

fn map_io(error: io::Error) -> SnapshotError {
    SnapshotError::Io(error.to_string())
}

struct HashingFile {
    file: File,
    hasher: Sha256,
    written: u64,
}

impl HashingFile {
    fn new(file: File) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            written: 0,
        }
    }

    fn finish_hashed(mut self) -> io::Result<(u64, String)> {
        self.file.flush()?;
        self.file.sync_all()?;
        let digest = self.hasher.finalize();
        Ok((self.written, hex_lower(&digest)))
    }
}

impl Write for HashingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.written = self.written.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct GzipEncoder<W: Write> {
    inner: W,
    buffer: Vec<u8>,
    crc: u32,
    size: u32,
    finished: bool,
}

impl<W: Write> GzipEncoder<W> {
    fn new(mut inner: W) -> io::Result<Self> {
        inner.write_all(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03])?;
        Ok(Self {
            inner,
            buffer: Vec::with_capacity(65535),
            crc: 0,
            size: 0,
            finished: false,
        })
    }

    fn write_stored_block(&mut self, final_block: bool) -> io::Result<()> {
        let len = self.buffer.len();
        if len > 65535 {
            return Err(io::Error::other("stored deflate block overflow"));
        }
        let header = if final_block { 1u8 } else { 0u8 };
        self.inner.write_all(&[header])?;
        let len_u16 = len as u16;
        self.inner.write_all(&len_u16.to_le_bytes())?;
        self.inner.write_all(&(!len_u16).to_le_bytes())?;
        self.inner.write_all(&self.buffer)?;
        self.buffer.clear();
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        if !self.finished {
            self.write_stored_block(true)?;
            self.finished = true;
        }
        let crc = self.crc;
        let size = self.size;
        self.inner.write_all(&crc.to_le_bytes())?;
        self.inner.write_all(&size.to_le_bytes())?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for GzipEncoder<W> {
    fn write(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let total = data.len();
        while !data.is_empty() {
            let room = 65535 - self.buffer.len();
            let take = room.min(data.len());
            let chunk = &data[..take];
            self.crc = crc32_update(self.crc, chunk);
            self.size = self.size.wrapping_add(take as u32);
            self.buffer.extend_from_slice(chunk);
            data = &data[take..];
            if self.buffer.len() == 65535 {
                self.write_stored_block(false)?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct TarWriter<W: Write> {
    inner: W,
}

impl<W: Write> TarWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner }
    }

    fn into_inner(self) -> W {
        self.inner
    }

    fn write_data(&mut self, data: &[u8]) -> io::Result<()> {
        self.inner.write_all(data)
    }

    fn write_padding(&mut self, len: usize) -> io::Result<()> {
        if len == 0 {
            return Ok(());
        }
        const ZEROES: [u8; 512] = [0u8; 512];
        let mut remaining = len;
        while remaining > 0 {
            let take = remaining.min(ZEROES.len());
            self.inner.write_all(&ZEROES[..take])?;
            remaining -= take;
        }
        Ok(())
    }

    fn write_header(&mut self, name: &str, size: u64, mode: u32, typeflag: u8) -> io::Result<()> {
        let (prefix, name_field) = split_tar_name(name)?;
        let mut header = [0u8; 512];
        header[..name_field.len()].copy_from_slice(name_field.as_bytes());
        write_octal(&mut header[100..108], u64::from(mode))?;
        write_octal(&mut header[108..116], 0)?;
        write_octal(&mut header[116..124], 0)?;
        write_octal(&mut header[124..136], size)?;
        write_octal(&mut header[136..148], 0)?;
        header[148..156].fill(b' ');
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        let checksum = format!("{sum:06o}\0 ");
        let checksum_bytes = checksum.as_bytes();
        if checksum_bytes.len() != 8 {
            return Err(io::Error::other("tar checksum formatting overflow"));
        }
        header[148..156].copy_from_slice(checksum_bytes);
        self.inner.write_all(&header)
    }
}

fn split_tar_name(name: &str) -> io::Result<(&str, &str)> {
    if name.len() <= 100 {
        return Ok(("", name));
    }
    for (index, byte) in name.as_bytes().iter().enumerate().rev() {
        if *byte != b'/' {
            continue;
        }
        let prefix = &name[..index];
        let suffix = &name[index + 1..];
        if !prefix.is_empty() && prefix.len() <= 155 && !suffix.is_empty() && suffix.len() <= 100 {
            return Ok((prefix, suffix));
        }
    }
    Err(io::Error::other(format!("tar path is too long: {name}")))
}

fn write_octal(field: &mut [u8], value: u64) -> io::Result<()> {
    if field.len() < 2 {
        return Err(io::Error::other("tar octal field too short"));
    }
    let digits = field.len() - 1;
    let mut remaining = value;
    for index in (0..digits).rev() {
        field[index] = b'0' + (remaining & 7) as u8;
        remaining >>= 3;
    }
    if remaining != 0 {
        return Err(io::Error::other("tar numeric field overflow"));
    }
    field[field.len() - 1] = 0;
    Ok(())
}

pub fn restore_snapshot_archive(archive: &Path, destination: &Path) -> SdkResult<RestoredSnapshot> {
    restore_snapshot_archive_verified(archive, destination, None)
}

pub fn restore_snapshot_archive_verified(
    archive: &Path,
    destination: &Path,
    expected_checksum: Option<&str>,
) -> SdkResult<RestoredSnapshot> {
    let meta = fs::symlink_metadata(archive).map_err(|error| {
        SdkError::InvalidArgument(format!(
            "cannot inspect snapshot archive {}: {error}",
            archive.display()
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SdkError::InvalidArgument(format!(
            "snapshot archive {} is not a regular file",
            archive.display()
        )));
    }
    let checksum = sha256_file(archive).map_err(|error| {
        SdkError::PluginError(format!(
            "failed to checksum snapshot archive {}: {error}",
            archive.display()
        ))
    })?;
    if let Some(expected) = expected_checksum {
        let expected = expected.trim().to_ascii_lowercase();
        if checksum != expected {
            return Err(SdkError::InvalidArgument(format!(
                "snapshot checksum mismatch: expected {expected}, got {checksum}"
            )));
        }
    }
    prepare_restore_destination(destination)?;
    let file = File::open(archive).map_err(|error| {
        SdkError::PluginError(format!(
            "failed to open snapshot archive {}: {error}",
            archive.display()
        ))
    })?;
    let mut decoder = GzipDecoder::new(file).map_err(restore_error)?;
    let mut restored = RestoredSnapshot {
        checksum,
        ..RestoredSnapshot::default()
    };
    loop {
        let mut header = [0u8; 512];
        let mut filled = 0usize;
        while filled < header.len() {
            let read = decoder.read(&mut header[filled..]).map_err(restore_error)?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if filled == 0 {
            break;
        }
        if filled < header.len() {
            return Err(SdkError::InvalidArgument(
                "truncated tar header in snapshot archive".to_owned(),
            ));
        }
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        verify_tar_checksum(&header)?;
        let name = parse_tar_string(&header[0..100]);
        let prefix = parse_tar_string(&header[345..500]);
        let full_name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let relative = safe_relative_path(Path::new(&full_name)).ok_or_else(|| {
            SdkError::InvalidArgument(format!("unsafe path in snapshot archive: {full_name:?}"))
        })?;
        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];
        let pad = ((512 - (size % 512)) % 512) as usize;
        match typeflag {
            b'0' | 0 => {
                create_restore_file(destination, &relative, &mut decoder, size, &mut restored)?;
                skip_exact(&mut decoder, pad)?;
                restored.files += 1;
                restored.bytes_written = restored.bytes_written.saturating_add(size);
            }
            b'5' => {
                create_restore_dir(destination, &relative)?;
                if size > 0 {
                    skip_exact(&mut decoder, size as usize)?;
                    skip_exact(&mut decoder, pad)?;
                }
                restored.directories += 1;
            }
            _ => {
                return Err(SdkError::InvalidArgument(format!(
                    "unsupported tar entry type {:?} for {full_name:?}",
                    typeflag as char
                )));
            }
        }
        restored.entries += 1;
    }
    io::copy(&mut decoder, &mut io::sink()).map_err(restore_error)?;
    Ok(restored)
}

fn restore_error(error: io::Error) -> SdkError {
    if error.kind() == io::ErrorKind::InvalidData || error.kind() == io::ErrorKind::InvalidInput {
        SdkError::InvalidArgument(format!("invalid snapshot archive: {error}"))
    } else {
        SdkError::PluginError(format!("snapshot restore failed: {error}"))
    }
}

fn prepare_restore_destination(destination: &Path) -> SdkResult<()> {
    match fs::symlink_metadata(destination) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            Err(SdkError::InvalidArgument(format!(
                "restore destination {} is not a directory",
                destination.display()
            )))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(destination)
            .map_err(|error| {
                SdkError::PluginError(format!(
                    "failed to create restore destination {}: {error}",
                    destination.display()
                ))
            }),
        Err(error) => Err(SdkError::PluginError(format!(
            "failed to inspect restore destination {}: {error}",
            destination.display()
        ))),
    }
}

fn ensure_restore_parent(destination: &Path, relative: &Path) -> SdkResult<()> {
    let Some(parent) = relative.parent() else {
        return Ok(());
    };
    let mut current = destination.to_path_buf();
    for component in parent.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(SdkError::InvalidArgument(format!(
                    "restore path crosses symlink {}",
                    current.display()
                )));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(SdkError::InvalidArgument(format!(
                    "restore path component {} is not a directory",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|error| {
                    SdkError::PluginError(format!(
                        "failed to create restore directory {}: {error}",
                        current.display()
                    ))
                })?;
            }
            Err(error) => {
                return Err(SdkError::PluginError(format!(
                    "failed to inspect restore directory {}: {error}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

fn create_restore_dir(destination: &Path, relative: &Path) -> SdkResult<()> {
    let target = destination.join(relative);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => Err(SdkError::InvalidArgument(format!(
            "restore target {} is a symlink",
            target.display()
        ))),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(SdkError::InvalidArgument(format!(
            "restore target {} exists and is not a directory",
            target.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            ensure_restore_parent(destination, relative)?;
            fs::create_dir_all(&target).map_err(|error| {
                SdkError::PluginError(format!(
                    "failed to create restore directory {}: {error}",
                    target.display()
                ))
            })
        }
        Err(error) => Err(SdkError::PluginError(format!(
            "failed to inspect restore directory {}: {error}",
            target.display()
        ))),
    }
}

fn create_restore_file(
    destination: &Path,
    relative: &Path,
    decoder: &mut GzipDecoder<File>,
    size: u64,
    restored: &mut RestoredSnapshot,
) -> SdkResult<()> {
    let target = destination.join(relative);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(SdkError::InvalidArgument(format!(
                "restore target {} is a symlink",
                target.display()
            )));
        }
        Ok(meta) if meta.is_dir() => {
            return Err(SdkError::InvalidArgument(format!(
                "restore target {} is a directory",
                target.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(SdkError::PluginError(format!(
                "failed to inspect restore target {}: {error}",
                target.display()
            )));
        }
    }
    ensure_restore_parent(destination, relative)?;
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&target)
        .map_err(|error| {
            SdkError::PluginError(format!(
                "failed to create restored file {}: {error}",
                target.display()
            ))
        })?;
    let mut remaining = size;
    let mut buffer = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let read = decoder.read(&mut buffer[..want]).map_err(restore_error)?;
        if read == 0 {
            return Err(SdkError::InvalidArgument(
                "truncated tar entry in snapshot archive".to_owned(),
            ));
        }
        file.write_all(&buffer[..read]).map_err(|error| {
            SdkError::PluginError(format!(
                "failed to write restored file {}: {error}",
                target.display()
            ))
        })?;
        remaining -= read as u64;
    }
    file.sync_all().map_err(|error| {
        SdkError::PluginError(format!(
            "failed to sync restored file {}: {error}",
            target.display()
        ))
    })?;
    let _ = restored;
    Ok(())
}

fn skip_exact(decoder: &mut GzipDecoder<File>, mut bytes: usize) -> SdkResult<()> {
    let mut buffer = [0u8; 8192];
    while bytes > 0 {
        let take = bytes.min(buffer.len());
        let read = decoder.read(&mut buffer[..take]).map_err(restore_error)?;
        if read == 0 {
            return Err(SdkError::InvalidArgument(
                "truncated tar padding in snapshot archive".to_owned(),
            ));
        }
        bytes -= read;
    }
    Ok(())
}

fn parse_tar_string(field: &[u8]) -> String {
    let end = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_owned()
}

fn verify_tar_checksum(header: &[u8; 512]) -> SdkResult<()> {
    let expected = parse_tar_octal(&header[148..156])?;
    let mut sum = 0u64;
    for (index, byte) in header.iter().enumerate() {
        let value = if (148..156).contains(&index) {
            b' '
        } else {
            *byte
        };
        sum = sum.saturating_add(u64::from(value));
    }
    if sum != expected {
        return Err(SdkError::InvalidArgument(
            "tar header checksum mismatch in snapshot archive".to_owned(),
        ));
    }
    Ok(())
}

fn parse_tar_octal(field: &[u8]) -> SdkResult<u64> {
    let mut trimmed = field;
    while let Some((last, rest)) = trimmed.split_last() {
        if *last == 0 || *last == b' ' {
            trimmed = rest;
        } else {
            break;
        }
    }
    while let Some((first, rest)) = trimmed.split_first() {
        if *first == b' ' {
            trimmed = rest;
        } else {
            break;
        }
    }
    if trimmed.is_empty() {
        return Ok(0);
    }
    let mut value = 0u64;
    for byte in trimmed {
        if !(b'0'..=b'7').contains(byte) {
            return Err(SdkError::InvalidArgument(
                "invalid octal field in tar header".to_owned(),
            ));
        }
        value = value
            .checked_mul(8)
            .and_then(|value| value.checked_add(u64::from(byte - b'0')))
            .ok_or_else(|| SdkError::InvalidArgument("tar numeric field overflow".to_owned()))?;
    }
    Ok(value)
}

struct GzipDecoder<R: Read> {
    inner: R,
    header_read: bool,
    crc: u32,
    size: u32,
    remaining: usize,
    block_final: bool,
    need_trailer: bool,
    finished: bool,
}

impl<R: Read> GzipDecoder<R> {
    fn new(inner: R) -> io::Result<Self> {
        Ok(Self {
            inner,
            header_read: false,
            crc: 0,
            size: 0,
            remaining: 0,
            block_final: false,
            need_trailer: false,
            finished: false,
        })
    }

    fn read_header(&mut self) -> io::Result<()> {
        let mut header = [0u8; 10];
        self.inner.read_exact(&mut header)?;
        if header[0] != 0x1f || header[1] != 0x8b || header[2] != 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a gzip archive",
            ));
        }
        let flags = header[3];
        if flags & 0xe0 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported gzip header flags",
            ));
        }
        if flags & 0x04 != 0 {
            let mut extra_len = [0u8; 2];
            self.inner.read_exact(&mut extra_len)?;
            let len = usize::from(u16::from_le_bytes(extra_len));
            let mut skipped = 0usize;
            let mut buffer = [0u8; 256];
            while skipped < len {
                let take = (len - skipped).min(buffer.len());
                self.inner.read_exact(&mut buffer[..take])?;
                skipped += take;
            }
        }
        if flags & 0x08 != 0 {
            self.skip_nul_string()?;
        }
        if flags & 0x10 != 0 {
            self.skip_nul_string()?;
        }
        if flags & 0x02 != 0 {
            let mut crc16 = [0u8; 2];
            self.inner.read_exact(&mut crc16)?;
        }
        Ok(())
    }

    fn skip_nul_string(&mut self) -> io::Result<()> {
        let mut byte = [0u8; 1];
        loop {
            self.inner.read_exact(&mut byte)?;
            if byte[0] == 0 {
                return Ok(());
            }
        }
    }

    fn read_u16(&mut self) -> io::Result<u16> {
        let mut bytes = [0u8; 2];
        self.inner.read_exact(&mut bytes)?;
        Ok(u16::from_le_bytes(bytes))
    }

    fn read_trailer(&mut self) -> io::Result<()> {
        let mut trailer = [0u8; 8];
        self.inner.read_exact(&mut trailer)?;
        let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if crc != self.crc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "gzip CRC mismatch",
            ));
        }
        if size != self.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "gzip size mismatch",
            ));
        }
        Ok(())
    }
}

impl<R: Read> Read for GzipDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if !self.header_read {
            self.read_header()?;
            self.header_read = true;
        }
        loop {
            if self.finished {
                return Ok(0);
            }
            if self.need_trailer {
                self.read_trailer()?;
                self.finished = true;
                return Ok(0);
            }
            if self.remaining == 0 {
                let mut bits = [0u8; 1];
                self.inner.read_exact(&mut bits)?;
                let first = bits[0];
                let final_block = first & 1 != 0;
                let block_type = (first >> 1) & 0x03;
                if block_type != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "only stored deflate blocks are supported",
                    ));
                }
                let len = usize::from(self.read_u16()?);
                let nlen = self.read_u16()?;
                if (len as u16) != !nlen {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid deflate stored block length",
                    ));
                }
                self.remaining = len;
                self.block_final = final_block;
                if self.remaining == 0 && self.block_final {
                    self.need_trailer = true;
                }
                if self.remaining == 0 {
                    continue;
                }
            }
            let take = self.remaining.min(buf.len());
            let read = self.inner.read(&mut buf[..take])?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated deflate block",
                ));
            }
            self.crc = crc32_update(self.crc, &buf[..read]);
            self.size = self.size.wrapping_add(read as u32);
            self.remaining -= read;
            if self.remaining == 0 && self.block_final {
                self.need_trailer = true;
            }
            return Ok(read);
        }
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

const CRC_TABLE: [u32; 256] = make_crc_table();

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

fn crc32_update(initial: u32, data: &[u8]) -> u32 {
    let mut crc = !initial;
    for byte in data {
        let index = ((crc ^ u32::from(*byte)) & 0xff) as usize;
        crc = (crc >> 8) ^ CRC_TABLE[index];
    }
    !crc
}

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let needed = 64 - self.buffer_len;
            let take = needed.min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a_2f98,
            0x7137_4491,
            0xb5c0_fbcf,
            0xe9b5_dba5,
            0x3956_c25b,
            0x59f1_11f1,
            0x923f_82a4,
            0xab1c_5ed5,
            0xd807_aa98,
            0x1283_5b01,
            0x2431_85be,
            0x550c_7dc3,
            0x72be_5d74,
            0x80de_b1fe,
            0x9bdc_06a7,
            0xc19b_f174,
            0xe49b_69c1,
            0xefbe_4786,
            0x0fc1_9dc6,
            0x240c_a1cc,
            0x2de9_2c6f,
            0x4a74_84aa,
            0x5cb0_a9dc,
            0x76f9_88da,
            0x983e_5152,
            0xa831_c66d,
            0xb003_27c8,
            0xbf59_7fc7,
            0xc6e0_0bf3,
            0xd5a7_9147,
            0x06ca_6351,
            0x1429_2967,
            0x27b7_0a85,
            0x2e1b_2138,
            0x4d2c_6dfc,
            0x5338_0d13,
            0x650a_7354,
            0x766a_0abb,
            0x81c2_c92e,
            0x9272_2c85,
            0xa2bf_e8a1,
            0xa81a_664b,
            0xc24b_8b70,
            0xc76c_51a3,
            0xd192_e819,
            0xd699_0624,
            0xf40e_3585,
            0x106a_a070,
            0x19a4_c116,
            0x1e37_6c08,
            0x2748_774c,
            0x34b0_bcb5,
            0x391c_0cb3,
            0x4ed8_aa4a,
            0x5b9c_ca4f,
            0x682e_6ff3,
            0x748f_82ee,
            0x78a5_636f,
            0x84c8_7814,
            0x8cc7_0208,
            0x90be_fffa,
            0xa450_6ceb,
            0xbef9_a3f7,
            0xc671_78f2,
        ];
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().enumerate().take(16) {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                block[offset],
                block[offset + 1],
                block[offset + 2],
                block[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            for byte in &mut self.buffer[self.buffer_len..64] {
                *byte = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        for byte in &mut self.buffer[self.buffer_len..56] {
            *byte = 0;
        }
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::prelude::*;
    use sunrise_plugin_sdk::world_snapshot::{SnapshotFormat, SnapshotRequest};

    struct SnapshotPlugin {
        meta: PluginMeta,
    }

    impl SnapshotPlugin {
        fn new() -> Self {
            Self {
                meta: PluginMeta::new("snap-plugin", "1.0.0")
                    .with_api_version(ApiVersion::new(8, 0)),
            }
        }
    }

    impl Plugin for SnapshotPlugin {
        fn meta(&self) -> &PluginMeta {
            &self.meta
        }

        fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
            let owner = ctx.snapshot_owner();
            let request = SnapshotRequest::new(
                WorldId::new("overworld")?,
                "world.tar.gz",
                SnapshotFormat::TarGz,
            )?;
            let host = ctx
                .server()
                .world_snapshot_host()
                .ok_or_else(|| SdkError::Unsupported("snapshot host unavailable".to_owned()))?;
            host.snapshot_world(&owner, request)?;
            Ok(())
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-snapshot-test-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reentrant_world_saved_signal_starts_snapshot_and_paths_are_namespaced() {
        let data_dir = TempDir::new("data");
        let world_dir = TempDir::new("world");
        fs::write(world_dir.0.join("level.dat"), b"world").expect("write world file");

        let bridge = crate::BridgeMod::with_data_dir(&data_dir.0);
        {
            let mut state = bridge.state();
            state
                .plugins
                .register(Box::new(SnapshotPlugin::new()))
                .expect("register snapshot plugin");
        }

        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "sunrise-sdk-bridge",
            Box::new(bridge.clone()),
        )]
        .into();
        let mut host = mod_api::testing::FakeHost::new();
        host.world_dir = Some(world_dir.0.clone());
        host.commands.known("save-all flush");

        mod_api::testing::with_mods(mods, || {
            let _ = bridge.dispatch_hook(
                &mut host,
                "outer",
                "bridge",
                |ctx| {
                    crate::events::on_server_tick_phase(ctx, true, true);
                    mod_api::dispatch_world_saved(ctx.host(), true);
                    crate::events::on_server_tick_phase(ctx, true, true);
                },
                || Box::new(|_| {}),
            );
        });

        assert_eq!(bridge.reentrant_drops(), 0);
        let mut state = bridge.state();
        assert!(!state.aux.snapshot.waiting_for_save());
        let job = state
            .aux
            .snapshot
            .jobs
            .get(&SnapshotJobId(1))
            .expect("snapshot job queued");
        assert_eq!(
            job.request.path,
            PathBuf::from("snap-plugin").join("world.tar.gz")
        );
        assert!(job.started);
        let removed = state.aux.snapshot.cleanup_plugin("snap-plugin");
        assert!(removed >= 1);
        assert!(
            state
                .aux
                .snapshot
                .results
                .iter()
                .all(|result| result.plugin != "snap-plugin")
        );
    }
}
