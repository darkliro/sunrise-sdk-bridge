//! SDK `Entity`/`LivingEntity` view over a scoped bridge host borrow.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};

use mod_api::{
    ActiveEffect as ModActiveEffect, AttributeOperation as ModAttributeOperation,
    EntityRef as ModEntityRef, EquipmentSlot as ModEquipmentSlot, Host, Identifier,
    ItemStack as ModItemStack, ItemStackView as ModItemStackView, RemovalReason, ServerHost,
};
use sunrise_plugin_sdk::attribute::{
    Attribute, AttributeInstance, AttributeModifier, AttributeOperation,
};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::entity::{
    Entity, EntityId, EntityUuid, EquipmentHolder, EquipmentSlot, EquipmentSlotGroup, LivingEntity,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::nbt::{NbtCompound, NbtValue};
use sunrise_plugin_sdk::pdc::{NamespacedKey, PersistentDataContainer};
use sunrise_plugin_sdk::potion::{PotionEffect, PotionEffectType};
use sunrise_plugin_sdk::spatial::{Location, Vec3};

use crate::host::worlds::world_id_for;

pub(crate) fn plain_text_from_mod_text(text: &mod_api::Text) -> String {
    let mut out = String::new();
    match &text.content {
        mod_api::text::TextContent::Literal(value) => out.push_str(value),
        mod_api::text::TextContent::Translatable { key, fallback, .. } => {
            out.push_str(fallback.as_deref().unwrap_or(key))
        }
        mod_api::text::TextContent::Keybind(key) => out.push_str(key),
        mod_api::text::TextContent::Selector { pattern, .. } => out.push_str(pattern),
        mod_api::text::TextContent::Score { name, .. } => out.push_str(name),
        mod_api::text::TextContent::Nbt { path, .. } => out.push_str(path),
        mod_api::text::TextContent::Object(_) => {}
    }
    for child in &text.children {
        out.push_str(&plain_text_from_mod_text(child));
    }
    out
}

pub fn mod_compound_to_nbt(compound: &mod_api::Compound) -> NbtCompound {
    let mut out = NbtCompound::new();
    for (key, value) in compound {
        if let Some(value) = mod_tag_to_nbt(value) {
            out.insert(key.to_string_lossy(), value);
        }
    }
    out
}

pub fn mod_tag_to_nbt(tag: &mod_api::Tag) -> Option<NbtValue> {
    Some(match tag {
        mod_api::Tag::Byte(value) => NbtValue::Byte(*value),
        mod_api::Tag::Short(value) => NbtValue::Short(*value),
        mod_api::Tag::Int(value) => NbtValue::Int(*value),
        mod_api::Tag::Long(value) => NbtValue::Long(*value),
        mod_api::Tag::Float(value) => NbtValue::Float(f32::from_bits(*value)),
        mod_api::Tag::Double(value) => NbtValue::Double(f64::from_bits(*value)),
        mod_api::Tag::ByteArray(value) => {
            NbtValue::ByteArray(value.iter().map(|byte| *byte as i8).collect())
        }
        mod_api::Tag::String(value) => NbtValue::String(value.to_string_lossy()),
        mod_api::Tag::List(value) => {
            NbtValue::List(value.iter().filter_map(mod_tag_to_nbt).collect())
        }
        mod_api::Tag::Compound(value) => NbtValue::Compound(mod_compound_to_nbt(value)),
        mod_api::Tag::IntArray(value) => NbtValue::IntArray(value.clone()),
        mod_api::Tag::LongArray(value) => NbtValue::LongArray(value.clone()),
        mod_api::Tag::End => return None,
    })
}

pub fn nbt_compound_to_mod(compound: &NbtCompound) -> mod_api::Compound {
    let mut out = mod_api::Compound::new();
    for (key, value) in compound.iter() {
        if let Some(value) = nbt_value_to_mod(value) {
            out.insert(mod_api::JavaString::from(key), value);
        }
    }
    out
}

pub fn nbt_value_to_mod(value: &NbtValue) -> Option<mod_api::Tag> {
    Some(match value {
        NbtValue::Byte(value) => mod_api::Tag::Byte(*value),
        NbtValue::Short(value) => mod_api::Tag::Short(*value),
        NbtValue::Int(value) => mod_api::Tag::Int(*value),
        NbtValue::Long(value) => mod_api::Tag::Long(*value),
        NbtValue::Float(value) => mod_api::Tag::Float(value.to_bits()),
        NbtValue::Double(value) => mod_api::Tag::Double(value.to_bits()),
        NbtValue::ByteArray(value) => {
            mod_api::Tag::ByteArray(value.iter().map(|byte| *byte as u8).collect())
        }
        NbtValue::String(value) => mod_api::Tag::String(mod_api::JavaString::from(value.as_str())),
        NbtValue::List(value) => {
            mod_api::Tag::List(value.iter().filter_map(nbt_value_to_mod).collect())
        }
        NbtValue::Compound(value) => mod_api::Tag::Compound(nbt_compound_to_mod(value)),
        NbtValue::IntArray(value) => mod_api::Tag::IntArray(value.clone()),
        NbtValue::LongArray(value) => mod_api::Tag::LongArray(value.clone()),
        _ => return None,
    })
}

pub(crate) fn mod_stack_view_to_sdk(
    host: &dyn Host,
    view: &ModItemStackView<'_>,
) -> Option<ItemStack> {
    let name = mod_api::backend_of(host)?.item_key_id(view.item())?;
    let material = MaterialId::parse(name).ok()?;
    let amount = view.count().min(u32::from(u8::MAX)) as u8;
    if amount == 0 {
        return None;
    }
    let mut stack = ItemStack::new(material, amount).ok()?;
    if view.damage() > 0 {
        stack = stack.with_damage(view.damage());
    }
    if let Some(projected) = view.project()
        && let Some(components) = projected.components()
    {
        stack.set_raw_components(mod_compound_to_nbt(components.as_nbt()));
    }
    Some(stack)
}

pub(crate) fn sdk_stack_to_mod(host: &dyn Host, stack: &ItemStack) -> Option<ModItemStack> {
    if stack.amount == 0 {
        return None;
    }
    let identifier = Identifier::parse(&stack.material.to_string()).ok()?;
    let key = host.item_key(&identifier)?;
    let mut native = ModItemStack::new(key, u32::from(stack.amount))?;
    if let Some(damage) = stack.components.damage {
        native.set_damage(damage);
    }
    if !stack.raw_components.is_empty() {
        let patch = nbt_compound_to_mod(&stack.raw_components);
        native.set_components(patch).ok()?;
    }
    Some(native)
}

fn mod_operation_to_sdk(operation: ModAttributeOperation) -> Option<AttributeOperation> {
    match operation {
        ModAttributeOperation::AddValue => Some(AttributeOperation::AddNumber),
        ModAttributeOperation::AddMultipliedBase => Some(AttributeOperation::AddScalar),
        ModAttributeOperation::AddMultipliedTotal => Some(AttributeOperation::MultiplyScalar1),
        _ => None,
    }
}

fn sdk_operation_to_mod(operation: AttributeOperation) -> Option<ModAttributeOperation> {
    match operation {
        AttributeOperation::AddNumber => Some(ModAttributeOperation::AddValue),
        AttributeOperation::AddScalar => Some(ModAttributeOperation::AddMultipliedBase),
        AttributeOperation::MultiplyScalar1 => Some(ModAttributeOperation::AddMultipliedTotal),
        _ => None,
    }
}

pub(crate) fn mod_effect_to_sdk(host: &dyn Host, effect: ModActiveEffect) -> Option<PotionEffect> {
    let name = mod_api::backend_of(host)?.effect_key_id(effect.id)?;
    let key = NamespacedKey::parse(name).ok()?;
    PotionEffect::new(
        PotionEffectType::from(key),
        effect.duration,
        effect.amplifier.clamp(0, 255) as u8,
        effect.ambient,
        effect.visible,
        effect.show_icon,
    )
    .ok()
}

pub(crate) fn sdk_effect_to_mod(host: &dyn Host, effect: &PotionEffect) -> Option<ModActiveEffect> {
    let id = effect.effect_type().to_string();
    let key = host.effect_key(&id)?;
    Some(ModActiveEffect::new(
        key,
        effect.duration_ticks(),
        i32::from(effect.amplifier()),
        effect.ambient(),
        effect.particles(),
        effect.icon(),
    ))
}

pub(crate) struct LivingSnapshot {
    pub(crate) attributes: HashMap<Attribute, AttributeInstance>,
    pub(crate) potion_effects: Vec<PotionEffect>,
}

pub(crate) fn load_living_snapshot(host: &dyn Host, entity: ModEntityRef) -> LivingSnapshot {
    let mut attributes = HashMap::new();
    let mut potion_effects = Vec::new();
    let Some(living) = host.living(entity) else {
        return LivingSnapshot {
            attributes,
            potion_effects,
        };
    };
    let mut ids = Vec::new();
    let _ = living.visit_attributes(host, &mut |id| {
        ids.push(id.to_owned());
        ControlFlow::Continue(())
    });
    for id in ids {
        let Ok(key) = NamespacedKey::parse(&id) else {
            continue;
        };
        let Some(attribute) = Attribute::from_key(&key) else {
            continue;
        };
        let Some(base) = living.attribute_base(host, &id) else {
            continue;
        };
        let mut instance = AttributeInstance::with_base_value(attribute, base)
            .unwrap_or_else(|_| AttributeInstance::new(attribute));
        let mut modifiers = Vec::new();
        let _ = living.visit_attribute_modifiers(host, &id, &mut |modifier| {
            if let (Ok(key), Some(operation)) = (
                NamespacedKey::parse(modifier.id),
                mod_operation_to_sdk(modifier.operation),
            ) && let Ok(converted) =
                AttributeModifier::new(key, modifier.amount, operation, EquipmentSlotGroup::Any)
            {
                modifiers.push(converted);
            }
            ControlFlow::Continue(())
        });
        for modifier in modifiers {
            instance.add_modifier(modifier);
        }
        attributes.insert(attribute, instance);
    }
    let _ = living.visit_effects(host, &mut |effect| {
        if let Some(effect) = mod_effect_to_sdk(host, effect) {
            potion_effects.push(effect);
        }
        ControlFlow::Continue(())
    });
    LivingSnapshot {
        attributes,
        potion_effects,
    }
}

pub(crate) fn flush_living_attributes(
    host: &mut dyn ServerHost,
    entity: ModEntityRef,
    current: &HashMap<Attribute, AttributeInstance>,
    original: &HashMap<Attribute, AttributeInstance>,
) {
    let living = {
        let host_ref: &dyn Host = &*host;
        host_ref.living(entity)
    };
    let Some(living) = living else {
        return;
    };
    for (attribute, instance) in current {
        let key = attribute.key();
        let attribute_id = key.to_string();
        let Some(old) = original.get(attribute) else {
            let _ = living.set_attribute_base(&mut *host, &attribute_id, instance.base_value());
            continue;
        };
        if instance.base_value() != old.base_value() {
            let _ = living.set_attribute_base(&mut *host, &attribute_id, instance.base_value());
        }
        for modifier_key in old.modifiers().keys() {
            if !instance.modifiers().contains_key(modifier_key)
                && let Ok(identifier) = Identifier::parse(&modifier_key.to_string())
            {
                let _ = living.remove_attribute_modifier(&mut *host, &attribute_id, &identifier);
            }
        }
        for (modifier_key, modifier) in instance.modifiers() {
            if old.modifiers().get(modifier_key) == Some(modifier) {
                continue;
            }
            let (Ok(identifier), Some(operation)) = (
                Identifier::parse(&modifier_key.to_string()),
                sdk_operation_to_mod(modifier.operation()),
            ) else {
                continue;
            };
            let native = mod_api::AttributeModifier::new(identifier, modifier.amount(), operation);
            let _ = living.replace_attribute_modifier(
                &mut *host,
                &attribute_id,
                native,
                mod_api::ModifierLifetime::Permanent,
            );
        }
    }
}

fn entity_kind_for(host: &dyn Host, entity: ModEntityRef) -> NamespacedKey {
    entity
        .kind(host)
        .and_then(|key| {
            mod_api::backend_of(host).and_then(|backend| backend.entity_type_key_id(key))
        })
        .and_then(|name| NamespacedKey::parse(name.as_str()).ok())
        .unwrap_or_else(|| NamespacedKey::minecraft_static("unknown"))
}

fn sdk_equipment_slot_to_mod(slot: EquipmentSlot) -> Option<ModEquipmentSlot> {
    match slot {
        EquipmentSlot::Hand => Some(ModEquipmentSlot::MainHand),
        EquipmentSlot::OffHand => Some(ModEquipmentSlot::OffHand),
        EquipmentSlot::Feet => Some(ModEquipmentSlot::Feet),
        EquipmentSlot::Legs => Some(ModEquipmentSlot::Legs),
        EquipmentSlot::Chest => Some(ModEquipmentSlot::Chest),
        EquipmentSlot::Head => Some(ModEquipmentSlot::Head),
        EquipmentSlot::Body => Some(ModEquipmentSlot::Body),
        _ => None,
    }
}

/// SDK `Entity`/`LivingEntity` view over a scoped bridge host borrow and a live entity handle.
pub struct EntityView<'a> {
    host: &'a mut dyn ServerHost,
    entity: ModEntityRef,
    uuid: EntityUuid,
    kind: NamespacedKey,
    custom_name: Option<Component>,
    pdc: PersistentDataContainer,
    attributes: HashMap<Attribute, AttributeInstance>,
    original_attributes: HashMap<Attribute, AttributeInstance>,
    potion_effects: Vec<PotionEffect>,
    scoreboard_tags: Vec<String>,
    is_tamed: bool,
    owner_uuid: Option<EntityUuid>,
    dropped_item: Option<ItemStack>,
    persistent_data: Option<Vec<u8>>,
}

impl<'a> EntityView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, entity: ModEntityRef) -> Self {
        let uuid = entity
            .uuid(&mut *host)
            .map(EntityUuid::new)
            .unwrap_or_else(|| EntityUuid::new(u128::from(entity.id().get())));
        let kind = entity_kind_for(&*host, entity);
        let custom_name = entity
            .custom_name(&*host)
            .ok()
            .flatten()
            .map(|text| Component::text(plain_text_from_mod_text(&text)));
        let snapshot = load_living_snapshot(&*host, entity);
        let (scoreboard_tags, is_tamed, owner_uuid, dropped_item) = {
            let host_ref: &dyn Host = &*host;
            let scoreboard_tags = catch_unwind(AssertUnwindSafe(|| {
                entity
                    .tags(host_ref)
                    .map(|tags| {
                        tags.iter_utf16()
                            .map(String::from_utf16_lossy)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            }))
            .unwrap_or_default();
            let (is_tamed, owner_uuid) =
                catch_unwind(AssertUnwindSafe(|| match host_ref.living(entity) {
                    Some(living) => (
                        living.is_tamed(host_ref).unwrap_or(false),
                        living.owner(host_ref).map(EntityUuid::new),
                    ),
                    None => (false, None),
                }))
                .unwrap_or((false, None));
            let dropped_item = catch_unwind(AssertUnwindSafe(|| {
                host_ref
                    .item_entity(entity)
                    .and_then(|item| {
                        item.with_stack(host_ref, |view| mod_stack_view_to_sdk(host_ref, &view))
                    })
                    .flatten()
            }))
            .unwrap_or(None);
            (scoreboard_tags, is_tamed, owner_uuid, dropped_item)
        };
        let persistent_data = catch_unwind(AssertUnwindSafe(|| {
            entity
                .nbt(&mut *host)
                .filter(|compound| !compound.is_empty())
                .and_then(|compound| mod_compound_to_nbt(&compound).to_bytes().ok())
        }))
        .unwrap_or(None);
        Self {
            host,
            entity,
            uuid,
            kind,
            custom_name,
            pdc: PersistentDataContainer::new(),
            original_attributes: snapshot.attributes.clone(),
            attributes: snapshot.attributes,
            potion_effects: snapshot.potion_effects,
            scoreboard_tags,
            is_tamed,
            owner_uuid,
            dropped_item,
            persistent_data,
        }
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }
}

impl Drop for EntityView<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        flush_living_attributes(
            &mut *self.host,
            self.entity,
            &self.attributes,
            &self.original_attributes,
        );
    }
}

impl Entity for EntityView<'_> {
    fn entity_id(&self) -> EntityId {
        EntityId::new(u64::from(self.entity.id().get()))
    }

    fn entity_uuid(&self) -> EntityUuid {
        self.uuid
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

    fn persistent_data(&self) -> Option<&[u8]> {
        self.persistent_data.as_deref()
    }

    fn set_persistent_data(&mut self, data: Option<Vec<u8>>) -> bool {
        let Some(bytes) = data else {
            return self.persistent_data.is_none();
        };
        let Ok(nbt) = NbtCompound::from_bytes(&bytes) else {
            return false;
        };
        let compound = nbt_compound_to_mod(&nbt);
        let applied = catch_unwind(AssertUnwindSafe(|| {
            self.entity.merge_nbt(&mut *self.host, compound)
        }))
        .unwrap_or(false);
        if applied {
            self.persistent_data = Some(bytes);
            true
        } else {
            self.persistent_data.as_deref() == Some(bytes.as_slice())
        }
    }

    fn scoreboard_tags(&self) -> &[String] {
        &self.scoreboard_tags
    }

    fn is_tamed(&self) -> bool {
        self.is_tamed
    }

    fn owner_uuid(&self) -> Option<EntityUuid> {
        self.owner_uuid
    }

    fn dropped_item(&self) -> Option<&ItemStack> {
        self.dropped_item.as_ref()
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

impl EquipmentHolder for EntityView<'_> {
    fn with_equipment(
        &mut self,
        slot: EquipmentSlot,
        f: &mut dyn FnMut(Option<&ItemStack>),
    ) -> bool {
        let Some(slot) = sdk_equipment_slot_to_mod(slot) else {
            return false;
        };
        let host = self.host_ref();
        let Some(living) = host.living(self.entity) else {
            return false;
        };
        let item = living
            .with_equipment(host, slot, |view| mod_stack_view_to_sdk(host, &view))
            .flatten();
        f(item.as_ref());
        true
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, item: Option<ItemStack>) -> SdkResult<()> {
        let Some(slot) = sdk_equipment_slot_to_mod(slot) else {
            return Err(SdkError::Unsupported(
                "entity has no such equipment slot".to_owned(),
            ));
        };
        let Some(living) = self.host_ref().living(self.entity) else {
            return Err(SdkError::Unsupported(
                "entity equipment write was refused".to_owned(),
            ));
        };
        let native = match item.as_ref() {
            Some(stack) if !stack.is_empty() => {
                Some(sdk_stack_to_mod(self.host_ref(), stack).ok_or_else(|| {
                    SdkError::InvalidArgument("equipment stack cannot be represented".to_owned())
                })?)
            }
            _ => None,
        };
        match living.set_equipment(&mut *self.host, slot, native) {
            Ok(true) => Ok(()),
            Ok(false) => Err(SdkError::Unsupported(
                "entity equipment write was refused".to_owned(),
            )),
            Err(_) => Err(SdkError::InvalidArgument(
                "equipment stack was refused".to_owned(),
            )),
        }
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
        if !amount.is_finite() || amount < 0.0 {
            return Err(SdkError::InvalidArgument(format!(
                "invalid damage amount: {amount}"
            )));
        }
        match self.entity.hurt(
            &mut *self.host,
            "minecraft:generic",
            amount as f32,
            None,
            None,
        ) {
            Some(true) => Ok(()),
            Some(false) | None => Err(SdkError::Unsupported(
                "direct damage from the bridge was refused".to_owned(),
            )),
        }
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

    fn attribute(&self, attr: Attribute) -> Option<&AttributeInstance> {
        self.attributes.get(&attr)
    }

    fn attribute_mut(&mut self, attr: Attribute) -> Option<&mut AttributeInstance> {
        self.attributes.get_mut(&attr)
    }

    fn potion_effects(&self) -> &[PotionEffect] {
        &self.potion_effects
    }

    fn add_potion_effect(&mut self, effect: PotionEffect) {
        if let Some(existing) = self
            .potion_effects
            .iter_mut()
            .find(|current| current.effect_type() == effect.effect_type())
        {
            *existing = effect.clone();
        } else {
            self.potion_effects.push(effect.clone());
        }
        let Some(living) = self.host_ref().living(self.entity) else {
            return;
        };
        if let Some(native) = sdk_effect_to_mod(self.host_ref(), &effect) {
            let _ = living.add_effect(&mut *self.host, &native);
        }
    }

    fn remove_potion_effect(&mut self, kind: &PotionEffectType) {
        self.potion_effects
            .retain(|effect| effect.effect_type() != kind);
        let id = kind.to_string();
        let living = self.host_ref().living(self.entity);
        let key = self.host_ref().effect_key(&id);
        if let (Some(living), Some(key)) = (living, key) {
            let _ = living.remove_effect(&mut *self.host, key);
        }
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{EntityId as ModEntityId, EntityRef as ModEntityRef, Incarnation, WorldEpoch};

    use super::*;
    use crate::views::test_support::TestHost;

    #[test]
    fn entity_view_reads_handle_position_and_world() {
        let entity_ref = ModEntityRef::new(
            WorldEpoch::new(1),
            ModEntityId::new(42).expect("nonzero entity id"),
            Incarnation::new(1).expect("nonzero incarnation"),
        );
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
