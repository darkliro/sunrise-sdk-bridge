//! Registry tag and entity-category lookup backed by the native tag service.

use std::panic::{AssertUnwindSafe, catch_unwind};

use mod_api::{Host, Identifier, MobCategory as ModMobCategory};
use sunrise_plugin_sdk::item::MaterialId;
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::tags::{MobCategory, RegistryLookup};

/// Read-only `RegistryLookup` view over the live native host.
#[derive(Clone, Copy)]
pub struct BridgeRegistryLookup<'a> {
    host: &'a dyn Host,
}

impl<'a> BridgeRegistryLookup<'a> {
    pub fn new(host: &'a dyn Host) -> Self {
        Self { host }
    }

    pub fn host(&self) -> &'a dyn Host {
        self.host
    }

    fn identifier(key: &NamespacedKey) -> Option<Identifier> {
        Identifier::parse(&key.to_string()).ok()
    }

    fn item_key(&self, item: &MaterialId) -> Option<mod_api::ItemKey> {
        let raw = item.to_string();
        self.host.item_key(&Identifier::parse(&raw).ok()?)
    }

    fn block_key(&self, block: &MaterialId) -> Option<mod_api::BlockKey> {
        self.host.block_key(&block.to_string())
    }

    fn tag_key(&self, tag: &NamespacedKey) -> Option<mod_api::TagKey> {
        let identifier = Self::identifier(tag)?;
        self.host.tags().key(&identifier)
    }

    fn entity_type_key(&self, entity_type: &NamespacedKey) -> Option<mod_api::EntityTypeKey> {
        let raw = entity_type.to_string();
        mod_api::__private::resolved_entity_type_key(&raw).or_else(|| {
            catch_unwind(AssertUnwindSafe(|| {
                self.host.entity_type_keys().into_iter().find(|key| {
                    mod_api::backend_of(self.host)
                        .and_then(|backend| backend.entity_type_key_id(*key))
                        .is_some_and(|name| name.as_str() == raw)
                })
            }))
            .ok()
            .flatten()
        })
    }
}

impl RegistryLookup for BridgeRegistryLookup<'_> {
    fn item_in_tag(&self, item: &MaterialId, tag: &NamespacedKey) -> bool {
        let Some(item_key) = self.item_key(item) else {
            return false;
        };
        let Some(tag_key) = self.tag_key(tag) else {
            return false;
        };
        self.host
            .tags()
            .is_in_tag(item_key, tag_key.typed())
            .unwrap_or(false)
    }

    fn item_tags(&self, item: &MaterialId) -> Vec<NamespacedKey> {
        let Some(item_key) = self.item_key(item) else {
            return Vec::new();
        };
        self.host
            .tags()
            .item_tags(item_key)
            .map(|tags| {
                tags.into_iter()
                    .filter_map(|tag| NamespacedKey::parse(tag.as_str()).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn block_in_tag(&self, block: &MaterialId, tag: &NamespacedKey) -> bool {
        let Some(block_key) = self.block_key(block) else {
            return false;
        };
        let Some(tag_key) = self.tag_key(tag) else {
            return false;
        };
        self.host
            .tags()
            .block_in_tag(block_key, tag_key.typed())
            .unwrap_or(false)
    }

    fn block_tags(&self, block: &MaterialId) -> Vec<NamespacedKey> {
        let Some(block_key) = self.block_key(block) else {
            return Vec::new();
        };
        self.host
            .tags()
            .block_tags(block_key)
            .map(|tags| {
                tags.into_iter()
                    .filter_map(|tag| NamespacedKey::parse(tag.as_str()).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn entity_type_in_tag(&self, entity_type: &NamespacedKey, tag: &NamespacedKey) -> bool {
        self.host
            .entity_type_in_tag(&entity_type.to_string(), &tag.to_string())
    }

    fn entity_type_tags(&self, entity_type: &NamespacedKey) -> Vec<NamespacedKey> {
        let Ok(registry) = Identifier::parse("minecraft:entity_type") else {
            return Vec::new();
        };
        let Some(names) = self.host.tags().registry_tag_names(&registry) else {
            return Vec::new();
        };
        let raw = entity_type.to_string();
        names
            .into_iter()
            .filter(|tag| self.host.entity_type_in_tag(&raw, tag.as_str()))
            .filter_map(|tag| NamespacedKey::parse(tag.as_str()).ok())
            .collect()
    }

    fn entity_type_category(&self, entity_type: &NamespacedKey) -> Option<MobCategory> {
        let key = self.entity_type_key(entity_type)?;
        mod_api::backend_of(self.host)
            .and_then(|backend| backend.entity_type_category(key))
            .map(|category| match category {
                ModMobCategory::Monster => MobCategory::Hostile,
                ModMobCategory::Creature => MobCategory::Passive,
                ModMobCategory::Ambient => MobCategory::Ambient,
                ModMobCategory::Axolotls
                | ModMobCategory::UndergroundWaterCreature
                | ModMobCategory::WaterCreature
                | ModMobCategory::WaterAmbient => MobCategory::Water,
                ModMobCategory::Misc => MobCategory::Other,
                _ => MobCategory::Other,
            })
    }
}
