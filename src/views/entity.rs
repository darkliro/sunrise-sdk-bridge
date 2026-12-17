//! SDK `Entity`/`LivingEntity` view over a scoped bridge host borrow.

use mod_api::{EntityRef as ModEntityRef, Host, RemovalReason, ServerHost};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::entity::{Entity, EntityId, EntityUuid, LivingEntity};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::pdc::{NamespacedKey, PersistentDataContainer};
use sunrise_plugin_sdk::spatial::{Location, Vec3};

use crate::host::worlds::world_id_for;

/// SDK `Entity`/`LivingEntity` view over a scoped bridge host borrow and a live entity handle.
pub struct EntityView<'a> {
    host: &'a mut dyn ServerHost,
    entity: ModEntityRef,
    kind: NamespacedKey,
    custom_name: Option<Component>,
    pdc: PersistentDataContainer,
}

impl<'a> EntityView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, entity: ModEntityRef) -> Self {
        Self {
            host,
            entity,
            kind: NamespacedKey::minecraft_static("unknown"),
            custom_name: None,
            pdc: PersistentDataContainer::new(),
        }
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }
}

impl Entity for EntityView<'_> {
    fn entity_id(&self) -> EntityId {
        EntityId::new(u64::from(self.entity.id()))
    }

    fn entity_uuid(&self) -> EntityUuid {
        EntityUuid::new(u128::from(self.entity.id()))
    }

    fn kind(&self) -> &NamespacedKey {
        &self.kind
    }

    fn location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.entity
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let [x, y, z] = self.entity.position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = self.entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn velocity(&self) -> Vec3 {
        self.entity
            .delta_movement(self.host_ref())
            .map(|[x, y, z]| Vec3::new(x, y, z))
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, velocity: Vec3) -> SdkResult<()> {
        self.entity
            .set_delta_movement(&mut *self.host, [velocity.x, velocity.y, velocity.z])
            .map_err(|_| SdkError::Unsupported("entity velocity write was refused".to_owned()))
    }

    fn teleport(&mut self, dest: Location) -> SdkResult<()> {
        if self.entity.teleport_to(
            &mut *self.host,
            [dest.x, dest.y, dest.z],
            Some([dest.yaw, dest.pitch]),
        ) {
            Ok(())
        } else {
            Err(SdkError::Unsupported(
                "entity teleport was refused".to_owned(),
            ))
        }
    }

    fn is_dead(&self) -> bool {
        !self.entity.is_alive(self.host_ref()).unwrap_or(true)
    }

    fn remove(&mut self) {
        let _ = self
            .entity
            .remove(&mut *self.host, RemovalReason::Discarded);
    }

    fn is_on_ground(&self) -> bool {
        self.entity.on_ground(self.host_ref()).unwrap_or(false)
    }

    fn fire_ticks(&self) -> i32 {
        self.entity.fire_ticks(self.host_ref()).unwrap_or(0)
    }

    fn freeze_ticks(&self) -> i32 {
        self.entity.ticks_frozen(self.host_ref()).unwrap_or(0)
    }

    fn custom_name(&self) -> Option<&Component> {
        self.custom_name.as_ref()
    }

    fn pdc(&self) -> &PersistentDataContainer {
        &self.pdc
    }

    fn pdc_mut(&mut self) -> &mut PersistentDataContainer {
        &mut self.pdc
    }

    fn is_glowing(&self) -> bool {
        self.entity.glowing(self.host_ref()).unwrap_or(false)
    }

    fn set_glowing(&mut self, glowing: bool) {
        let _ = self.entity.set_glowing(&mut *self.host, glowing);
    }

    fn is_invulnerable(&self) -> bool {
        self.entity
            .permanently_invulnerable(self.host_ref())
            .unwrap_or(false)
    }

    fn set_invulnerable(&mut self, invulnerable: bool) {
        let _ = self.entity.set_invulnerable(&mut *self.host, invulnerable);
    }

    fn is_silent(&self) -> bool {
        self.entity.is_silent(self.host_ref()).unwrap_or(false)
    }

    fn set_silent(&mut self, silent: bool) {
        let _ = self.entity.set_silent(&mut *self.host, silent);
    }

    fn has_gravity(&self) -> bool {
        !self.entity.no_gravity(self.host_ref()).unwrap_or(false)
    }

    fn set_gravity(&mut self, gravity: bool) {
        let _ = self.entity.set_no_gravity(&mut *self.host, !gravity);
    }

    fn is_custom_name_visible(&self) -> bool {
        self.entity
            .custom_name_visible(self.host_ref())
            .unwrap_or(false)
    }

    fn set_custom_name_visible(&mut self, visible: bool) {
        let _ = self
            .entity
            .set_custom_name_visible(&mut *self.host, visible);
    }
}

impl LivingEntity for EntityView<'_> {
    fn health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.entity)
            .and_then(|living| living.health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn max_health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.entity)
            .and_then(|living| living.max_health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn damage(&mut self, amount: f64) -> SdkResult<()> {
        let _ = amount;
        Err(SdkError::Unsupported(
            "direct damage from the bridge is not supported".to_owned(),
        ))
    }

    fn ai_enabled(&self) -> bool {
        let host = self.host_ref();
        host.mob(self.entity)
            .and_then(|mob| mob.no_ai(host))
            .map(|no_ai| !no_ai)
            .unwrap_or(false)
    }

    fn set_ai_enabled(&mut self, enabled: bool) {
        let Some(mob) = self.host_ref().mob(self.entity) else {
            return;
        };
        let _ = mob.set_no_ai(&mut *self.host, !enabled);
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{EntityRef as ModEntityRef, WorldEpoch};

    use super::*;
    use crate::views::test_support::TestHost;

    #[test]
    fn entity_view_reads_handle_position_and_world() {
        let entity_ref = ModEntityRef::new(WorldEpoch::new(1), 42);
        let mut host = TestHost {
            position: Some([1.5, 64.0, -3.5]),
            rotation: Some([90.0, 15.0]),
            ..TestHost::default()
        };
        let mut entity = EntityView::new(&mut host, entity_ref);

        assert_eq!(entity.entity_id(), EntityId::new(42));
        let location = entity.location();
        assert_eq!(location.world.as_str(), "minecraft:overworld");
        assert_eq!((location.x, location.y, location.z), (1.5, 64.0, -3.5));
        assert_eq!((location.yaw, location.pitch), (90.0, 15.0));

        entity.pdc_mut().set(
            NamespacedKey::minecraft_static("test"),
            sunrise_plugin_sdk::pdc::PdcValue::Int(7),
        );
        assert_eq!(
            entity
                .pdc()
                .get_i32(&NamespacedKey::minecraft_static("test")),
            Some(7)
        );
    }
}
