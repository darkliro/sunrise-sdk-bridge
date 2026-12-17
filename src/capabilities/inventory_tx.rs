//! Bridge host adapter for atomic inventory transactions.

use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::inventory_tx::{
    InventoryTx, InventoryTxEngine, InventoryTxHost, InventoryTxOwner, TxError,
};

#[derive(Clone, Default)]
pub struct BridgeInventoryTxHost {
    engine: InventoryTxEngine,
}

impl BridgeInventoryTxHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn engine(&self) -> &InventoryTxEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut InventoryTxEngine {
        &mut self.engine
    }

    pub fn open_transaction_count(&self) -> usize {
        self.engine.open_transaction_count()
    }

    /// Revokes `plugin`'s generation and aborts every open transaction it owns.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.abort_plugin_transactions_direct(plugin)
    }
}

impl InventoryTxHost for BridgeInventoryTxHost {
    fn begin_transaction(
        &mut self,
        owner: &InventoryTxOwner,
    ) -> Result<Box<dyn InventoryTx>, TxError> {
        self.engine.begin_transaction(owner)
    }

    fn transaction_count(&self, owner: &InventoryTxOwner) -> usize {
        self.engine.transaction_count(owner)
    }

    fn abort_plugin_transactions(&mut self, token: &HostTeardownToken, plugin: &str) -> usize {
        self.engine.abort_plugin_transactions(token, plugin)
    }

    fn on_player_disconnect(&mut self, token: &HostTeardownToken, player: PlayerId) -> usize {
        self.engine.on_player_disconnect(token, player)
    }
}
