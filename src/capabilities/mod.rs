//! Optional SDK capability host adapters.

pub mod advancement;
pub mod batch;
pub mod chunk_world;
pub mod custom_entity;
pub mod display;
pub mod effect;
pub mod enchantment;
pub mod hologram;
pub mod inventory_tx;
pub mod loot;
pub mod network;

pub use advancement::BridgeAdvancementHost;
pub use batch::BridgeBatchHost;
pub use chunk_world::BridgeChunkWorldHost;
pub use custom_entity::BridgeCustomEntityHost;
pub use display::BridgeDisplayHost;
pub use effect::BridgeEffectHost;
pub use enchantment::BridgeEnchantmentHost;
pub use hologram::BridgeHologramHost;
pub use inventory_tx::{BridgeEscrowHost, BridgeInventoryTxHost};
pub use loot::BridgeLootHost;
pub use network::BridgeNetworkHost;
