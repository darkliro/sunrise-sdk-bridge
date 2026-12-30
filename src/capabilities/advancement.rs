//! Bridge host adapter for advancement progress, awards, and revocation.

use std::collections::BTreeMap;

use mod_api::{Identifier, PlayerRef as ModPlayerRef, ServerHost};
use sunrise_plugin_sdk::advancement::{
    AdvancementEngine, AdvancementHandle, AdvancementHost, AdvancementOwner, AdvancementRequest,
    CustomAdvancement,
};
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::plugin::owner_generation_ceiling;
use sunrise_plugin_sdk::progression::AdvancementProgress;

#[derive(Clone, Debug)]
struct NativeAdvancementOp {
    plugin: String,
    player: PlayerId,
    advancement: NamespacedKey,
    action: NativeAdvancementAction,
}

#[derive(Clone, Debug)]
enum NativeAdvancementAction {
    Award { criterion: Option<String> },
    Revoke { criterion: Option<String> },
    GrantCriterion { criterion: String },
    RevokeCriterion { criterion: String },
}

#[derive(Default)]
pub struct BridgeAdvancementHost {
    engine: AdvancementEngine,
    pending: Vec<NativeAdvancementOp>,
    handles: BTreeMap<AdvancementHandle, (String, PlayerId, NamespacedKey)>,
    progress_cache: BTreeMap<(String, PlayerId, NamespacedKey), AdvancementProgress>,
    revoked_before: BTreeMap<String, u64>,
}

impl BridgeAdvancementHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_quotas(plugin_quota: usize, global_quota: usize) -> Self {
        Self {
            engine: AdvancementEngine::with_quotas(plugin_quota, global_quota),
            pending: Vec::new(),
            handles: BTreeMap::new(),
            progress_cache: BTreeMap::new(),
            revoked_before: BTreeMap::new(),
        }
    }

    pub fn engine(&self) -> &AdvancementEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut AdvancementEngine {
        &mut self.engine
    }

    pub fn awarded_count(&self, owner: &AdvancementOwner) -> usize {
        self.engine.awarded_count(owner)
    }

    pub fn custom_advancement(&self, key: &NamespacedKey) -> Option<&CustomAdvancement> {
        self.engine.custom_advancement(key)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Applies queued advancement mutations to the native server through player handles.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let pending = std::mem::take(&mut self.pending);
        let mut applied = 0usize;
        for op in pending {
            let Some(player) = resolve_player(&*host, op.player) else {
                continue;
            };
            let Ok(id) = Identifier::parse(&op.advancement.to_string()) else {
                continue;
            };
            let changed = match op.action {
                NativeAdvancementAction::Award { criterion } => player
                    .award_advancement(&mut *host, &id, criterion.as_deref())
                    .unwrap_or(false),
                NativeAdvancementAction::Revoke { criterion } => player
                    .revoke_advancement(&mut *host, &id, criterion.as_deref())
                    .unwrap_or(false),
                NativeAdvancementAction::GrantCriterion { criterion } => player
                    .award_advancement(&mut *host, &id, Some(&criterion))
                    .unwrap_or(false),
                NativeAdvancementAction::RevokeCriterion { criterion } => player
                    .revoke_advancement(&mut *host, &id, Some(&criterion))
                    .unwrap_or(false),
            };
            if changed {
                applied += 1;
            }
            if let Some(native_progress) = player.advancement_progress(&*host, &id) {
                self.progress_cache.insert(
                    (op.plugin.clone(), op.player, op.advancement.clone()),
                    sdk_progress(op.advancement.clone(), native_progress),
                );
            }
        }
        applied
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
    }

    /// Removes every award, registration, and progress entry owned by `plugin` and revokes its
    /// generation.
    #[allow(deprecated)]
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.revoked_before
            .insert(plugin.to_owned(), owner_generation_ceiling());
        self.pending.retain(|op| op.plugin != plugin);
        self.handles.retain(|_, (owner, _, _)| owner != plugin);
        self.progress_cache
            .retain(|(owner, _, _), _| owner != plugin);
        self.engine.cleanup_plugin_direct(plugin)
    }

    fn ensure_owner(&self, owner: &AdvancementOwner) -> SdkResult<()> {
        if self
            .revoked_before
            .get(owner.plugin_name())
            .is_some_and(|cutoff| owner.generation() <= *cutoff)
        {
            return Err(SdkError::Schedule(ScheduleError::OwnerRevoked));
        }
        Ok(())
    }

    fn enqueue(
        &mut self,
        owner: &AdvancementOwner,
        player: PlayerId,
        advancement: &NamespacedKey,
        action: NativeAdvancementAction,
    ) {
        let plugin = owner.plugin_name().to_owned();
        self.progress_cache
            .remove(&(plugin.clone(), player, advancement.clone()));
        self.pending.push(NativeAdvancementOp {
            plugin,
            player,
            advancement: advancement.clone(),
            action,
        });
    }
}

fn resolve_player(host: &dyn ServerHost, player: PlayerId) -> Option<ModPlayerRef> {
    host.player(player.as_u128()).or_else(|| {
        host.players()
            .server_players()
            .into_iter()
            .find(|candidate| candidate.uuid() == player.as_u128())
    })
}

fn sdk_progress(key: NamespacedKey, native: mod_api::AdvancementProgress) -> AdvancementProgress {
    let mut progress =
        AdvancementProgress::new(key, native.criteria.iter().map(|c| c.name.clone()));
    for criterion in &native.criteria {
        if criterion.obtained_at.is_some() {
            progress.award(&criterion.name);
        }
    }
    progress
}

impl AdvancementHost for BridgeAdvancementHost {
    fn award_advancement(
        &mut self,
        owner: &AdvancementOwner,
        request: AdvancementRequest,
    ) -> SdkResult<AdvancementHandle> {
        self.ensure_owner(owner)?;
        let handle = self.engine.award_advancement(owner, request.clone())?;
        self.handles.insert(
            handle,
            (
                owner.plugin_name().to_owned(),
                request.player,
                request.advancement.clone(),
            ),
        );
        self.enqueue(
            owner,
            request.player,
            &request.advancement,
            NativeAdvancementAction::Award {
                criterion: request.criterion,
            },
        );
        Ok(handle)
    }

    fn revoke_advancement(
        &mut self,
        owner: &AdvancementOwner,
        handle: AdvancementHandle,
    ) -> SdkResult<bool> {
        self.ensure_owner(owner)?;
        let record = self.handles.get(&handle).cloned();
        let revoked = self.engine.revoke_advancement(owner, handle)?;
        if !revoked {
            return Ok(false);
        }
        self.handles.remove(&handle);
        if let Some((_, player, advancement)) = record {
            self.enqueue(
                owner,
                player,
                &advancement,
                NativeAdvancementAction::Revoke { criterion: None },
            );
        }
        Ok(true)
    }

    fn advancement_progress(
        &self,
        owner: &AdvancementOwner,
        player: PlayerId,
        advancement: &NamespacedKey,
    ) -> Option<AdvancementProgress> {
        self.ensure_owner(owner).ok()?;
        self.progress_cache
            .get(&(owner.plugin_name().to_owned(), player, advancement.clone()))
            .cloned()
            .or_else(|| self.engine.advancement_progress(owner, player, advancement))
    }

    fn advancement_count(&self, owner: &AdvancementOwner) -> usize {
        self.engine.advancement_count(owner)
    }

    fn register_advancement(
        &mut self,
        owner: &AdvancementOwner,
        advancement: NamespacedKey,
        criteria: &[&str],
    ) -> SdkResult<()> {
        self.ensure_owner(owner)?;
        self.engine
            .register_advancement(owner, advancement.clone(), criteria)?;
        let plugin = owner.plugin_name();
        self.progress_cache
            .retain(|(cache_plugin, _, key), _| !(cache_plugin == plugin && key == &advancement));
        Ok(())
    }

    fn grant_criterion(
        &mut self,
        owner: &AdvancementOwner,
        player: PlayerId,
        advancement: &NamespacedKey,
        criterion: &str,
    ) -> SdkResult<bool> {
        self.ensure_owner(owner)?;
        let changed = self
            .engine
            .grant_criterion(owner, player, advancement, criterion)?;
        if changed {
            self.enqueue(
                owner,
                player,
                advancement,
                NativeAdvancementAction::GrantCriterion {
                    criterion: criterion.to_owned(),
                },
            );
        }
        Ok(changed)
    }

    fn revoke_criterion(
        &mut self,
        owner: &AdvancementOwner,
        player: PlayerId,
        advancement: &NamespacedKey,
        criterion: &str,
    ) -> SdkResult<bool> {
        self.ensure_owner(owner)?;
        let changed = self
            .engine
            .revoke_criterion(owner, player, advancement, criterion)?;
        if changed {
            self.enqueue(
                owner,
                player,
                advancement,
                NativeAdvancementAction::RevokeCriterion {
                    criterion: criterion.to_owned(),
                },
            );
        }
        Ok(changed)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeAdvancementHost::cleanup_plugin(self, plugin)
    }
}
