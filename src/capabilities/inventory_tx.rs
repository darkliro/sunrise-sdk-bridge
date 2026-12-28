//! Bridge host adapters for atomic inventory transactions and escrow WAL state.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::escrow::{EscrowHost, EscrowState, EscrowTx};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::inventory::Inventory;
use sunrise_plugin_sdk::inventory_tx::{
    InventoryRef, InventorySlot, InventoryTx, InventoryTxEngine, InventoryTxHost, InventoryTxOwner,
    TxError,
};
use sunrise_plugin_sdk::item::ItemStack;
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::spatial::BlockPos;
use sunrise_plugin_sdk::world::WorldUuid;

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

    pub fn register_double_chest(
        &mut self,
        world: WorldUuid,
        primary: BlockPos,
        secondary: BlockPos,
    ) {
        self.engine.register_double_chest(world, primary, secondary);
    }

    pub fn canonical_inventory(&self, reference: InventoryRef) -> InventoryRef {
        self.engine.canonical_inventory(reference)
    }

    pub fn set_item(&mut self, slot: InventorySlot, item: Option<ItemStack>) {
        self.engine.set_item(slot, item);
    }

    pub fn get_item(&self, slot: &InventorySlot) -> Option<ItemStack> {
        self.engine.get_item(slot)
    }

    pub fn load_inventory(&mut self, reference: InventoryRef, inventory: &Inventory) {
        self.engine.load_inventory(reference, inventory);
    }

    pub fn invalidate(&mut self, reference: InventoryRef) -> usize {
        self.engine.invalidate(reference)
    }

    pub fn restore(&mut self, reference: InventoryRef) {
        self.engine.restore(reference);
    }

    pub fn is_stale(&self, reference: InventoryRef) -> bool {
        self.engine.is_stale(reference)
    }

    pub fn on_block_change(&mut self, world: WorldUuid, pos: BlockPos) -> usize {
        self.engine.on_block_change(world, pos)
    }

    pub fn on_container_unload(&mut self, world: WorldUuid, pos: BlockPos) -> usize {
        self.engine.on_container_unload(world, pos)
    }

    pub fn on_world_unload(&mut self, world: WorldUuid) -> usize {
        self.engine.on_world_unload(world)
    }

    pub fn on_entity_death(&mut self, entity: EntityId) -> usize {
        self.engine.on_entity_death(entity)
    }

    pub fn on_player_death(&mut self, player: PlayerId) -> usize {
        self.engine.on_player_death(player)
    }

    pub fn on_player_quit(&mut self, player: PlayerId) -> usize {
        self.engine.on_player_quit(player)
    }

    pub fn on_player_join(&mut self, player: PlayerId) {
        self.engine.on_player_join(player);
    }

    pub fn dispatch_depth(&self) -> usize {
        self.engine.dispatch_depth()
    }

    pub fn set_dispatch_depth(&mut self, depth: usize) {
        self.engine.set_dispatch_depth(depth);
    }

    pub fn enter_dispatch(&mut self) -> Result<(), TxError> {
        self.engine.enter_dispatch()
    }

    pub fn exit_dispatch(&mut self) {
        self.engine.exit_dispatch();
    }

    pub fn begin_click_event(&mut self, player: PlayerId, slots: &[InventorySlot]) {
        self.engine.begin_click_event(player, slots);
    }

    pub fn begin_drag_event(&mut self, player: PlayerId, slots: &[InventorySlot]) {
        self.engine.begin_drag_event(player, slots);
    }

    pub fn end_click_event(&mut self) -> bool {
        self.engine.end_click_event()
    }

    pub fn end_drag_event(&mut self) -> bool {
        self.engine.end_drag_event()
    }

    pub fn click_suppressed(&self) -> bool {
        self.engine.click_suppressed()
    }

    pub fn take_click_suppressed(&mut self) -> bool {
        self.engine.take_click_suppressed()
    }

    pub fn locked_inventories(&self) -> Vec<InventoryRef> {
        self.engine.locked_inventories()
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

/// File in the bridge data directory holding the canonical escrow WAL journal.
pub const ESCROW_JOURNAL_FILE: &str = "smp_escrow.wal";
const WAL_VERSION: &str = "v1";

fn io_error(context: &str, error: std::io::Error) -> SdkError {
    SdkError::PluginError(format!("{context}: {error}"))
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

fn encode_optional_text(value: Option<&str>) -> String {
    match value {
        Some(text) => format!("+{}", hex_encode(text.as_bytes())),
        None => "-".to_owned(),
    }
}

fn decode_optional_text(raw: &str) -> Option<Option<String>> {
    if raw == "-" {
        return Some(None);
    }
    let hex = raw.strip_prefix('+')?;
    let bytes = hex_decode(hex)?;
    String::from_utf8(bytes).ok().map(Some)
}

fn encode_player(player: PlayerId) -> String {
    format!("{:032x}", player.as_u128())
}

fn decode_player(raw: &str) -> Option<PlayerId> {
    if raw.len() != 32 {
        return None;
    }
    u128::from_str_radix(raw, 16).ok().map(PlayerId::new)
}

fn encode_namespaced_key(key: &NamespacedKey) -> (String, String) {
    (
        hex_encode(key.namespace().as_bytes()),
        hex_encode(key.key().as_bytes()),
    )
}

fn decode_namespaced_key(namespace: &str, key: &str) -> Option<NamespacedKey> {
    let namespace = String::from_utf8(hex_decode(namespace)?).ok()?;
    let key = String::from_utf8(hex_decode(key)?).ok()?;
    NamespacedKey::new(namespace, key).ok()
}

fn encode_begin_record(tx: &EscrowTx, idempotency_key: Option<&str>) -> String {
    let (namespace, key) = encode_namespaced_key(&tx.currency);
    format!(
        "BEGIN\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        WAL_VERSION,
        tx.id,
        encode_player(tx.from),
        encode_player(tx.to),
        tx.amount,
        namespace,
        key,
        encode_optional_text(tx.memo.as_deref()),
        encode_optional_text(idempotency_key),
    )
}

fn encode_state_record(tag: &str, tx_id: u64) -> String {
    format!("{tag}\t{WAL_VERSION}\t{tx_id}\n")
}

fn payload_matches(left: &EscrowTx, right: &EscrowTx) -> bool {
    left.from == right.from
        && left.to == right.to
        && left.amount == right.amount
        && left.currency == right.currency
        && left.memo == right.memo
}

/// Bridge host for atomic escrow transactions backed by a canonical append-only WAL.
#[derive(Clone, Debug, Default)]
pub struct BridgeEscrowHost {
    journal_path: Option<PathBuf>,
    transactions: BTreeMap<u64, EscrowTx>,
    idempotency: BTreeMap<String, u64>,
    next_id: u64,
    recovered_entries: usize,
    last_recovery_error: Option<String>,
}

impl BridgeEscrowHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let path = data_dir.into().join(ESCROW_JOURNAL_FILE);
        let mut host = Self {
            journal_path: Some(path),
            ..Self::default()
        };
        if let Err(error) = host.recover() {
            let message = format!("escrow WAL recovery failed: {error}");
            eprintln!("{message}");
            host.last_recovery_error = Some(message);
        }
        host
    }

    pub fn open(data_dir: impl Into<PathBuf>) -> SdkResult<Self> {
        let path = data_dir.into().join(ESCROW_JOURNAL_FILE);
        let mut host = Self {
            journal_path: Some(path),
            ..Self::default()
        };
        host.recover()?;
        Ok(host)
    }

    pub fn with_journal_path(path: impl Into<PathBuf>) -> Self {
        let mut host = Self {
            journal_path: Some(path.into()),
            ..Self::default()
        };
        if let Err(error) = host.recover() {
            let message = format!("escrow WAL recovery failed: {error}");
            eprintln!("{message}");
            host.last_recovery_error = Some(message);
        }
        host
    }

    pub fn journal_path(&self) -> Option<&Path> {
        self.journal_path.as_deref()
    }

    pub fn recovered_entries(&self) -> usize {
        self.recovered_entries
    }

    pub fn last_recovery_error(&self) -> Option<&str> {
        self.last_recovery_error.as_deref()
    }

    pub(crate) fn note_recovery_error(&mut self, error: impl Into<String>) {
        self.last_recovery_error = Some(error.into());
    }

    pub fn transaction_count(&self) -> usize {
        self.transactions.len()
    }

    pub fn pending_escrow_count(&self) -> usize {
        self.transactions
            .values()
            .filter(|tx| tx.state == EscrowState::Pending)
            .count()
    }

    pub fn idempotency_key_count(&self) -> usize {
        self.idempotency.len()
    }

    pub fn all_escrows(&self) -> Vec<EscrowTx> {
        self.transactions.values().cloned().collect()
    }

    pub fn escrow_state(&self, tx_id: u64) -> Option<EscrowState> {
        self.transactions.get(&tx_id).map(|tx| tx.state)
    }

    /// Replays the WAL journal from disk, rebuilding canonical transaction state.
    pub fn recover(&mut self) -> SdkResult<usize> {
        let Some(path) = self.journal_path.clone() else {
            self.recovered_entries = self.transactions.len();
            return Ok(self.recovered_entries);
        };
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.transactions.clear();
                self.idempotency.clear();
                self.next_id = 0;
                self.recovered_entries = 0;
                self.last_recovery_error = None;
                return Ok(0);
            }
            Err(error) => return Err(io_error("escrow WAL read failed", error)),
        };
        self.transactions.clear();
        self.idempotency.clear();
        self.next_id = 0;
        let mut valid_end = 0usize;
        for raw_line in bytes.split_inclusive(|&byte| byte == b'\n') {
            let Some(line_bytes) = raw_line.strip_suffix(b"\n") else {
                break;
            };
            if String::from_utf8_lossy(line_bytes).is_empty() {
                valid_end += raw_line.len();
                continue;
            }
            let line = String::from_utf8_lossy(line_bytes);
            if !self.replay_line(&line) {
                break;
            }
            valid_end += raw_line.len();
        }
        if valid_end < bytes.len() {
            let file = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|error| io_error("escrow WAL open for truncate failed", error))?;
            file.set_len(valid_end as u64)
                .map_err(|error| io_error("escrow WAL truncate failed", error))?;
            file.sync_all()
                .map_err(|error| io_error("escrow WAL truncate sync failed", error))?;
        }
        self.recovered_entries = self.transactions.len();
        self.last_recovery_error = None;
        Ok(self.recovered_entries)
    }

    pub fn recover_from_wal(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    pub fn recover_startup(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    pub fn startup_recovery(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    pub fn recover_before_players_join(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    pub fn recover_on_startup(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    pub fn replay_wal(&mut self) -> SdkResult<usize> {
        self.recover()
    }

    fn replay_line(&mut self, line: &str) -> bool {
        let mut fields = line.split('\t');
        let Some(tag) = fields.next() else {
            return false;
        };
        if fields.next() != Some(WAL_VERSION) {
            return false;
        }
        match tag {
            "BEGIN" => {
                let Some(raw_id) = fields.next() else {
                    return false;
                };
                let Ok(id) = raw_id.parse::<u64>() else {
                    return false;
                };
                let Some(from) = fields.next().and_then(decode_player) else {
                    return false;
                };
                let Some(to) = fields.next().and_then(decode_player) else {
                    return false;
                };
                let Some(Ok(amount)) = fields.next().map(str::parse::<u64>) else {
                    return false;
                };
                let Some(namespace) = fields.next() else {
                    return false;
                };
                let Some(key) = fields.next() else {
                    return false;
                };
                let Some(currency) = decode_namespaced_key(namespace, key) else {
                    return false;
                };
                let Some(Some(memo)) = fields.next().map(decode_optional_text) else {
                    return false;
                };
                let Some(Some(idempotency_key)) = fields.next().map(decode_optional_text) else {
                    return false;
                };
                if let Some(key) = idempotency_key {
                    self.idempotency.entry(key).or_insert(id);
                }
                self.next_id = self.next_id.max(id.saturating_add(1));
                if self.transactions.contains_key(&id) {
                    return true;
                }
                let mut tx = EscrowTx::new(from, to, amount, currency).with_id(id);
                if let Some(memo) = memo {
                    tx = tx.with_memo(memo);
                }
                tx.state = EscrowState::Pending;
                self.transactions.insert(id, tx);
                true
            }
            "COMMIT" => {
                let Some(Ok(id)) = fields.next().map(str::parse::<u64>) else {
                    return false;
                };
                if let Some(tx) = self.transactions.get_mut(&id)
                    && tx.state == EscrowState::Pending
                {
                    tx.state = EscrowState::Committed;
                }
                true
            }
            "CANCEL" => {
                let Some(Ok(id)) = fields.next().map(str::parse::<u64>) else {
                    return false;
                };
                if let Some(tx) = self.transactions.get_mut(&id)
                    && tx.state == EscrowState::Pending
                {
                    tx.state = EscrowState::Cancelled;
                }
                true
            }
            "FAIL" => {
                let Some(Ok(id)) = fields.next().map(str::parse::<u64>) else {
                    return false;
                };
                if let Some(tx) = self.transactions.get_mut(&id)
                    && tx.state == EscrowState::Pending
                {
                    tx.state = EscrowState::Failed;
                }
                true
            }
            _ => false,
        }
    }

    fn append_wal(&self, line: &str) -> SdkResult<()> {
        let Some(path) = &self.journal_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("escrow WAL mkdir failed", error))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|error| io_error("escrow WAL open failed", error))?;
        file.write_all(line.as_bytes())
            .map_err(|error| io_error("escrow WAL write failed", error))?;
        file.sync_data()
            .map_err(|error| io_error("escrow WAL sync failed", error))?;
        Ok(())
    }

    fn allocate_id(&mut self) -> SdkResult<u64> {
        let mut candidate = self.next_id.max(1);
        while self.transactions.contains_key(&candidate) {
            candidate = candidate.checked_add(1).ok_or_else(|| {
                SdkError::PluginError("escrow transaction id space exhausted".to_owned())
            })?;
        }
        self.next_id = candidate.saturating_add(1);
        Ok(candidate)
    }

    fn begin_escrow_internal(
        &mut self,
        tx: EscrowTx,
        idempotency_key: Option<&str>,
    ) -> SdkResult<u64> {
        if tx.state != EscrowState::Pending {
            return Err(SdkError::InvalidArgument(
                "escrow transaction must start pending".to_owned(),
            ));
        }
        if let Some(key) = idempotency_key
            && let Some(existing_id) = self.idempotency.get(key).copied()
        {
            let existing = self.transactions.get(&existing_id).ok_or_else(|| {
                SdkError::PluginError("escrow idempotency index is stale".to_owned())
            })?;
            if payload_matches(existing, &tx) {
                return Ok(existing_id);
            }
            return Err(SdkError::InvalidArgument(format!(
                "escrow idempotency key '{key}' conflicts with transaction {existing_id}"
            )));
        }
        if tx.id != 0
            && let Some(existing) = self.transactions.get(&tx.id)
        {
            if payload_matches(existing, &tx) {
                if let Some(key) = idempotency_key {
                    self.idempotency.insert(key.to_owned(), tx.id);
                }
                return Ok(tx.id);
            }
            return Err(SdkError::InvalidArgument(format!(
                "escrow transaction id {} already exists with different payload",
                tx.id
            )));
        }
        let id = if tx.id != 0 {
            tx.id
        } else {
            self.allocate_id()?
        };
        let mut stored = tx;
        stored.id = id;
        stored.state = EscrowState::Pending;
        let line = encode_begin_record(&stored, idempotency_key);
        self.append_wal(&line)?;
        self.transactions.insert(id, stored);
        if let Some(key) = idempotency_key {
            self.idempotency.insert(key.to_owned(), id);
        }
        self.next_id = self.next_id.max(id.saturating_add(1));
        Ok(id)
    }

    pub fn begin_escrow(&mut self, tx: EscrowTx) -> SdkResult<u64> {
        self.begin_escrow_internal(tx, None)
    }

    pub fn begin_escrow_with_key(
        &mut self,
        key: impl Into<String>,
        tx: EscrowTx,
    ) -> SdkResult<u64> {
        let key = key.into();
        self.begin_escrow_internal(tx, Some(&key))
    }

    pub fn begin_escrow_idempotent(
        &mut self,
        key: impl Into<String>,
        tx: EscrowTx,
    ) -> SdkResult<u64> {
        self.begin_escrow_with_key(key, tx)
    }

    pub fn begin_escrow_keyed(&mut self, key: impl Into<String>, tx: EscrowTx) -> SdkResult<u64> {
        self.begin_escrow_with_key(key, tx)
    }

    fn finish_escrow(&mut self, tx_id: u64, next_state: EscrowState, tag: &str) -> SdkResult<bool> {
        let Some(tx) = self.transactions.get(&tx_id) else {
            return Ok(false);
        };
        if tx.state != EscrowState::Pending {
            return Ok(false);
        }
        let line = encode_state_record(tag, tx_id);
        self.append_wal(&line)?;
        if let Some(tx) = self.transactions.get_mut(&tx_id) {
            tx.state = next_state;
        }
        Ok(true)
    }

    pub fn commit_escrow(&mut self, tx_id: u64) -> SdkResult<bool> {
        self.finish_escrow(tx_id, EscrowState::Committed, "COMMIT")
    }

    pub fn cancel_escrow(&mut self, tx_id: u64) -> SdkResult<bool> {
        self.finish_escrow(tx_id, EscrowState::Cancelled, "CANCEL")
    }

    pub fn fail_escrow(&mut self, tx_id: u64) -> SdkResult<bool> {
        self.finish_escrow(tx_id, EscrowState::Failed, "FAIL")
    }

    pub fn escrow(&self, tx_id: u64) -> Option<EscrowTx> {
        self.transactions.get(&tx_id).cloned()
    }
}

impl EscrowHost for BridgeEscrowHost {
    fn begin_escrow(&mut self, tx: EscrowTx) -> SdkResult<u64> {
        BridgeEscrowHost::begin_escrow(self, tx)
    }

    fn commit_escrow(&mut self, tx_id: u64) -> SdkResult<bool> {
        BridgeEscrowHost::commit_escrow(self, tx_id)
    }

    fn cancel_escrow(&mut self, tx_id: u64) -> SdkResult<bool> {
        BridgeEscrowHost::cancel_escrow(self, tx_id)
    }

    fn escrow(&self, tx_id: u64) -> Option<EscrowTx> {
        BridgeEscrowHost::escrow(self, tx_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-escrow-wal-{tag}-{}-{id}",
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

    fn escrow(amount: u64) -> EscrowTx {
        EscrowTx::new(
            PlayerId::new(1),
            PlayerId::new(2),
            amount,
            NamespacedKey::new("sunrise", "coins").expect("valid key"),
        )
    }

    #[test]
    fn torn_wal_tail_is_truncated_before_next_append_and_both_transactions_survive() {
        let dir = TempDir::new("torn");
        let wal_path = dir.0.join(ESCROW_JOURNAL_FILE);
        let mut host = BridgeEscrowHost::with_data_dir(&dir.0);
        let first = host.begin_escrow(escrow(10)).expect("first escrow");
        drop(host);

        let mut file = OpenOptions::new()
            .append(true)
            .open(&wal_path)
            .expect("open wal");
        file.write_all(b"BEGIN\\tv1\\t2\\t")
            .expect("write torn tail");
        file.sync_all().expect("sync torn tail");
        drop(file);

        let mut recovered = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(recovered.recovered_entries(), 1);
        assert!(recovered.last_recovery_error().is_none());
        let second = recovered.begin_escrow(escrow(20)).expect("second escrow");
        drop(recovered);

        let reloaded = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(reloaded.recovered_entries(), 2);
        assert_eq!(reloaded.escrow_state(first), Some(EscrowState::Pending));
        assert_eq!(reloaded.escrow_state(second), Some(EscrowState::Pending));
        assert_eq!(reloaded.escrow(first).map(|tx| tx.amount), Some(10));
        assert_eq!(reloaded.escrow(second).map(|tx| tx.amount), Some(20));
    }

    #[test]
    fn recovery_truncates_invalid_trailing_record() {
        let dir = TempDir::new("invalid");
        let wal_path = dir.0.join(ESCROW_JOURNAL_FILE);
        let mut host = BridgeEscrowHost::with_data_dir(&dir.0);
        let first = host.begin_escrow(escrow(10)).expect("first escrow");
        drop(host);
        let mut file = OpenOptions::new()
            .append(true)
            .open(&wal_path)
            .expect("open wal");
        file.write_all(b"CORRUPT\\tv1\\tnot-a-number\\n")
            .expect("append corrupt");
        file.sync_all().expect("sync corrupt");
        drop(file);

        let mut recovered = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(recovered.recovered_entries(), 1);
        let second = recovered.begin_escrow(escrow(20)).expect("second escrow");
        drop(recovered);
        let reloaded = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(reloaded.recovered_entries(), 2);
        assert_eq!(reloaded.escrow_state(first), Some(EscrowState::Pending));
        assert_eq!(reloaded.escrow_state(second), Some(EscrowState::Pending));
    }

    #[test]
    fn complete_record_without_trailing_newline_is_treated_as_torn() {
        let dir = TempDir::new("no-newline");
        let wal_path = dir.0.join(ESCROW_JOURNAL_FILE);
        let mut host = BridgeEscrowHost::with_data_dir(&dir.0);
        let first = host.begin_escrow(escrow(10)).expect("first escrow");
        let second = host.begin_escrow(escrow(20)).expect("second escrow");
        drop(host);

        let mut bytes = std::fs::read(&wal_path).expect("read wal");
        assert_eq!(bytes.pop(), Some(b'\n'));
        std::fs::write(&wal_path, &bytes).expect("rewrite wal without trailing newline");

        let mut recovered = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(recovered.recovered_entries(), 1);
        assert_eq!(recovered.escrow_state(first), Some(EscrowState::Pending));
        assert_eq!(recovered.escrow_state(second), None);

        let third = recovered.begin_escrow(escrow(30)).expect("third escrow");
        drop(recovered);

        let reloaded = BridgeEscrowHost::with_data_dir(&dir.0);
        assert_eq!(reloaded.recovered_entries(), 2);
        assert_eq!(reloaded.escrow_state(first), Some(EscrowState::Pending));
        assert_eq!(reloaded.escrow_state(third), Some(EscrowState::Pending));
        assert_eq!(reloaded.escrow(third).map(|tx| tx.amount), Some(30));
    }
}
