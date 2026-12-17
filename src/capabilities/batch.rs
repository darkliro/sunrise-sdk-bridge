//! Bridge host adapter for atomic staged block batches.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use mod_api::{BlockEdit, BlockEditError, BlockRun, BlockUpdateFlags, ServerHost};
use sunrise_plugin_sdk::batch::{DEFAULT_MAX_ENTRIES, MAX_REGION_AXIS_SPAN, MAX_REGION_VOLUME};
use sunrise_plugin_sdk::capabilities::{
    BatchHandle, BatchHost, BatchOptions, BatchOwner, BatchRegion, BatchReport, HostTeardownToken,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::WorldId;
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::spatial::BlockPos;
use sunrise_plugin_sdk::world::BlockState;

#[derive(Default)]
struct BatchBuffer {
    writes: Vec<(BlockPos, BlockState)>,
    slots: HashMap<BlockPos, usize>,
}

impl BatchBuffer {
    fn stage(&mut self, pos: BlockPos, state: BlockState, max_entries: usize) -> SdkResult<()> {
        if let Some(&slot) = self.slots.get(&pos) {
            self.writes[slot].1 = state;
            return Ok(());
        }
        if self.writes.len() >= max_entries {
            return Err(SdkError::InvalidArgument(format!(
                "batch entry cap {max_entries} reached; a batch stages distinct positions only"
            )));
        }
        let slot = self.writes.len();
        self.slots.insert(pos, slot);
        self.writes.push((pos, state));
        Ok(())
    }

    fn take(&mut self) -> Vec<(BlockPos, BlockState)> {
        self.slots.clear();
        std::mem::take(&mut self.writes)
    }
}

struct BridgeLease {
    owner: Arc<str>,
    generation: u64,
    region: BatchRegion,
    max_entries: usize,
    buffer: Mutex<BatchBuffer>,
    revoked: AtomicBool,
}

impl BridgeLease {
    fn lock(&self) -> MutexGuard<'_, BatchBuffer> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stage(&self, pos: BlockPos, state: BlockState) -> SdkResult<()> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(SdkError::PluginError(format!(
                "batch of '{}' was revoked; its staging no longer applies",
                self.owner
            )));
        }
        if !self.region.contains(pos) {
            return Err(SdkError::InvalidArgument(format!(
                "{pos:?} is outside the batch region {:?}",
                self.region.bounds()
            )));
        }
        self.lock().stage(pos, state, self.max_entries)
    }

    fn take(&self) -> Vec<(BlockPos, BlockState)> {
        self.lock().take()
    }
}

struct BridgeBatchHandle {
    lease: Arc<BridgeLease>,
}

impl BatchHandle for BridgeBatchHandle {
    fn region(&self) -> &BatchRegion {
        &self.lease.region
    }

    fn len(&self) -> usize {
        self.lease.lock().writes.len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn set_block(&mut self, pos: BlockPos, state: BlockState) -> SdkResult<()> {
        self.lease.stage(pos, state)
    }

    fn take_blocks(self: Box<Self>) -> Vec<(BlockPos, BlockState)> {
        self.lease.take()
    }
}

struct PendingBatch {
    owner: String,
    world: WorldId,
    writes: Vec<(BlockPos, BlockState)>,
}

pub struct BridgeBatchHost {
    leases: Vec<Weak<BridgeLease>>,
    revoked_before: BTreeMap<String, u64>,
    pending: VecDeque<PendingBatch>,
    failed_batches: usize,
}

impl Default for BridgeBatchHost {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeBatchHost {
    pub fn new() -> Self {
        Self {
            leases: Vec::new(),
            revoked_before: BTreeMap::new(),
            pending: VecDeque::new(),
            failed_batches: 0,
        }
    }

    pub fn live_batch_count(&self) -> usize {
        self.leases
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|lease| !lease.revoked.load(Ordering::SeqCst))
            .count()
    }

    pub fn pending_batch_count(&self) -> usize {
        self.pending.len()
    }

    pub fn failed_batches(&self) -> usize {
        self.failed_batches
    }

    /// Releases every batch owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.revoke_by_plugin(plugin)
    }

    fn revoke_by_plugin(&mut self, plugin: &str) -> usize {
        self.revoked_before
            .insert(plugin.to_owned(), owner_generation_ceiling());
        self.pending.retain(|batch| batch.owner != plugin);
        let mut revoked = 0;
        self.leases.retain(|weak| {
            let Some(lease) = weak.upgrade() else {
                return false;
            };
            if lease.owner.as_ref() == plugin && !lease.revoked.swap(true, Ordering::SeqCst) {
                revoked += 1;
            }
            true
        });
        revoked
    }

    fn owner_revoked(&self, owner: &BatchOwner) -> bool {
        self.revoked_before
            .get(owner.plugin_name())
            .is_some_and(|cutoff| owner.generation() <= *cutoff)
    }

    fn flush_overlaps(&self, lease: &BridgeLease) -> Option<String> {
        for other in self.leases.iter().filter_map(Weak::upgrade) {
            if !std::ptr::eq(&other.region, &lease.region)
                && !other.revoked.load(Ordering::SeqCst)
                && other.region.overlaps(&lease.region)
            {
                return Some(format!(
                    "batch region {:?} overlaps a live batch of '{}'",
                    lease.region.bounds(),
                    other.owner
                ));
            }
        }
        None
    }

    /// Applies every committed batch to the native server in order.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> SdkResult<usize> {
        let mut applied = 0;
        let mut first_error = None;
        while let Some(batch) = self.pending.pop_front() {
            match apply_batch(host, &batch) {
                Ok(changed) => applied += changed,
                Err(error) => {
                    self.failed_batches = self.failed_batches.saturating_add(1);
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(applied),
        }
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> SdkResult<usize> {
        self.flush_to(host)
    }
}

fn validate_region(region: &BatchRegion) -> SdkResult<()> {
    let bounds = region.bounds();
    let (min, max) = (bounds.min(), bounds.max());
    let mut spans = [0i64; 3];
    for (index, (low, high)) in [(min.x, max.x), (min.y, max.y), (min.z, max.z)]
        .into_iter()
        .enumerate()
    {
        let span = i64::from(high) - i64::from(low) + 1;
        if span <= 0 || span >= MAX_REGION_AXIS_SPAN {
            return Err(SdkError::InvalidArgument(format!(
                "batch region axis {index} spans {span} blocks; the limit is below {MAX_REGION_AXIS_SPAN}"
            )));
        }
        spans[index] = span;
    }
    let volume = spans[0].saturating_mul(spans[1]).saturating_mul(spans[2]);
    if volume > MAX_REGION_VOLUME {
        return Err(SdkError::InvalidArgument(format!(
            "batch region covers {volume} blocks; the limit is {MAX_REGION_VOLUME}"
        )));
    }
    Ok(())
}

fn apply_batch(host: &mut dyn ServerHost, batch: &PendingBatch) -> SdkResult<usize> {
    if batch.writes.is_empty() {
        return Ok(0);
    }
    let Some(level) = crate::host::worlds::level_for_world(&*host, &batch.world) else {
        return Err(SdkError::InvalidArgument(format!(
            "batch world {} is not loaded",
            batch.world
        )));
    };
    let mut palette: Vec<mod_api::BlockState> = Vec::new();
    let mut runs = Vec::with_capacity(batch.writes.len());
    for (pos, state) in &batch.writes {
        let mod_state = crate::views::sdk_block_state_to_mod(&*host, state).ok_or_else(|| {
            SdkError::InvalidArgument(format!("unknown block state for batch write at {pos:?}"))
        })?;
        let index = match palette.iter().position(|known| known == &mod_state) {
            Some(index) => index,
            None => {
                palette.push(mod_state);
                palette.len() - 1
            }
        };
        runs.push(BlockRun {
            x: pos.x,
            y: pos.y,
            z: pos.z,
            height: 1,
            block: index as u32,
            surface: None,
            only: None,
        });
    }
    let edit = BlockEdit {
        palette,
        filters: Vec::new(),
        runs,
    };
    match level.edit_blocks(&mut *host, &edit) {
        Ok(changed) => Ok(changed as usize),
        Err(BlockEditError::Unavailable) => apply_batch_per_block(host, level, &batch.writes),
        Err(BlockEditError::Stale) => Err(SdkError::Unsupported(
            "batch level handle is stale".to_owned(),
        )),
        Err(BlockEditError::InvalidState(error)) => Err(SdkError::InvalidArgument(format!(
            "batch block state rejected: {error:?}"
        ))),
        Err(other) => Err(SdkError::Unsupported(format!(
            "batch edit refused: {other:?}"
        ))),
    }
}

fn apply_batch_per_block(
    host: &mut dyn ServerHost,
    level: mod_api::LevelRef,
    writes: &[(BlockPos, BlockState)],
) -> SdkResult<usize> {
    let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
    let mut applied = 0;
    for (pos, state) in writes {
        let mod_state = crate::views::sdk_block_state_to_mod(&*host, state).ok_or_else(|| {
            SdkError::InvalidArgument(format!("unknown block state for batch write at {pos:?}"))
        })?;
        match level.set_block(&mut *host, [pos.x, pos.y, pos.z], mod_state, flags) {
            Ok(true) => applied += 1,
            Ok(false) => {}
            Err(error) => {
                return Err(SdkError::Unsupported(format!(
                    "batch set_block failed: {error:?}"
                )));
            }
        }
    }
    Ok(applied)
}

impl BatchHost for BridgeBatchHost {
    fn open_batch(
        &mut self,
        owner: &BatchOwner,
        region: BatchRegion,
        options: BatchOptions,
    ) -> SdkResult<Box<dyn BatchHandle>> {
        if self.owner_revoked(owner) {
            return Err(SdkError::PluginError(format!(
                "owner token of '{}' was revoked",
                owner.plugin_name()
            )));
        }
        validate_region(&region)?;
        self.leases.retain(|weak| weak.strong_count() > 0);
        for lease in self.leases.iter().filter_map(Weak::upgrade) {
            if !lease.revoked.load(Ordering::SeqCst) && lease.region.overlaps(&region) {
                return Err(SdkError::InvalidArgument(format!(
                    "batch region {:?} overlaps a live batch of '{}' in {}",
                    region.bounds(),
                    lease.owner,
                    region.world()
                )));
            }
        }
        let max_entries = options.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES);
        let lease = Arc::new(BridgeLease {
            owner: Arc::from(owner.plugin_name()),
            generation: owner.generation(),
            region,
            max_entries,
            buffer: Mutex::new(BatchBuffer::default()),
            revoked: AtomicBool::new(false),
        });
        self.leases.push(Arc::downgrade(&lease));
        Ok(Box::new(BridgeBatchHandle { lease }))
    }

    fn flush_batch(
        &mut self,
        owner: &BatchOwner,
        batch: Box<dyn BatchHandle>,
    ) -> SdkResult<BatchReport> {
        let started = Instant::now();
        if self.owner_revoked(owner) {
            return Err(SdkError::PluginError(format!(
                "owner token of '{}' was revoked",
                owner.plugin_name()
            )));
        }
        let recorded = match catch_unwind(AssertUnwindSafe(|| batch.region() as *const BatchRegion))
        {
            Ok(recorded) => recorded,
            Err(_) => {
                let _ = catch_unwind(AssertUnwindSafe(move || batch.take_blocks()));
                return Err(SdkError::PluginError(
                    "batch handle panicked while reporting its region; nothing was staged or written"
                        .to_owned(),
                ));
            }
        };
        let lease = self
            .leases
            .iter()
            .filter_map(Weak::upgrade)
            .find(|lease| std::ptr::eq(&lease.region, recorded));
        let Some(lease) = lease else {
            let _ = catch_unwind(AssertUnwindSafe(move || batch.take_blocks()));
            return Err(SdkError::InvalidArgument(
                "this handle was not opened by this host; nothing was staged or written".to_owned(),
            ));
        };
        drop(batch);
        if lease.owner.as_ref() != owner.plugin_name() {
            return Err(SdkError::PermissionDenied {
                node: format!(
                    "batch of '{}' cannot be flushed by '{}'",
                    lease.owner,
                    owner.plugin_name()
                ),
            });
        }
        if lease.generation != owner.generation() || lease.revoked.load(Ordering::SeqCst) {
            return Err(SdkError::PluginError(format!(
                "batch of '{}' was revoked before it flushed",
                lease.owner
            )));
        }
        if let Some(message) = self.flush_overlaps(&lease) {
            return Err(SdkError::InvalidArgument(message));
        }
        let staged = lease.take();
        if staged.is_empty() {
            return Ok(BatchReport {
                elapsed: started.elapsed(),
                ..BatchReport::default()
            });
        }
        let applied = staged.len();
        self.pending.push_back(PendingBatch {
            owner: lease.owner.to_string(),
            world: lease.region.world().clone(),
            writes: staged,
        });
        Ok(BatchReport {
            applied,
            unchanged: 0,
            block_entities_replaced: 0,
            elapsed: started.elapsed(),
        })
    }

    fn revoke_batches(&mut self, owner: &BatchOwner) -> usize {
        self.revoke_by_plugin(owner.plugin_name())
    }

    fn revoke_plugin_batches(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeBatchHost::cleanup_plugin(self, plugin)
    }
}
