//! Player profile host with native PDC persistence and an offline directory.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mod_api::{JavaString, ServerHost, Tag};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::player::OfflinePlayer;
use sunrise_plugin_sdk::profile::{PlayerProfile, PlayerProfileHost, ProfileProperty};

/// NBT key under which a profile is persisted in a player's native PDC.
pub const PROFILE_PDC_KEY: &str = "sunrise_sdk_bridge:profile";
/// File in the bridge data directory holding the UUID/name/profile directory.
pub const PROFILE_DIRECTORY_FILE: &str = "smp_profiles.tsv";

const DIRECTORY_VERSION: &str = "v1";

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn io_error(context: &str, error: std::io::Error) -> SdkError {
    SdkError::PluginError(format!("{context}: {error}"))
}

fn resolve_native_player(host: &dyn ServerHost, id: PlayerId) -> Option<mod_api::PlayerRef> {
    host.player(id.as_u128()).or_else(|| {
        host.players()
            .server_players()
            .into_iter()
            .find(|player| player.uuid() == id.as_u128())
    })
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

fn profile_to_tag(profile: &PlayerProfile) -> Tag {
    let mut compound = mod_api::Compound::new();
    if let Some(name) = &profile.name {
        compound.insert(
            JavaString::from("name"),
            Tag::String(JavaString::from(name.as_str())),
        );
    }
    let properties = profile
        .properties
        .iter()
        .map(|property| {
            let mut entry = mod_api::Compound::new();
            entry.insert(
                JavaString::from("name"),
                Tag::String(JavaString::from(property.name.as_str())),
            );
            entry.insert(
                JavaString::from("value"),
                Tag::String(JavaString::from(property.value.as_str())),
            );
            if let Some(signature) = &property.signature {
                entry.insert(
                    JavaString::from("signature"),
                    Tag::String(JavaString::from(signature.as_str())),
                );
            }
            Tag::Compound(entry)
        })
        .collect();
    compound.insert(JavaString::from("properties"), Tag::List(properties));
    Tag::Compound(compound)
}

fn profile_from_tag(player: PlayerId, tag: &Tag) -> Option<PlayerProfile> {
    let Tag::Compound(compound) = tag else {
        return None;
    };
    let mut profile = PlayerProfile::new(player);
    if let Some(Tag::String(name)) = compound.get_str("name") {
        profile.name = Some(name.to_string_lossy());
    }
    if let Some(Tag::List(properties)) = compound.get_str("properties") {
        for property in properties {
            let Tag::Compound(entry) = property else {
                continue;
            };
            let Some(Tag::String(name)) = entry.get_str("name") else {
                continue;
            };
            let Some(Tag::String(value)) = entry.get_str("value") else {
                continue;
            };
            let mut parsed = ProfileProperty::new(name.to_string_lossy(), value.to_string_lossy());
            if let Some(Tag::String(signature)) = entry.get_str("signature") {
                parsed = parsed.with_signature(signature.to_string_lossy());
            }
            profile.properties.push(parsed);
        }
    }
    Some(profile)
}

fn profile_from_native(host: &dyn ServerHost, native: mod_api::PlayerRef) -> Option<PlayerProfile> {
    let game_profile = native.profile(host)?;
    let mut profile = PlayerProfile::new(PlayerId::new(game_profile.uuid))
        .with_name(game_profile.name.to_owned());
    for property in game_profile.properties() {
        let mut parsed = ProfileProperty::new(property.name.to_owned(), property.value.to_owned());
        if let Some(signature) = property.signature {
            parsed = parsed.with_signature(signature.to_owned());
        }
        profile.properties.push(parsed);
    }
    Some(profile)
}

fn encode_directory_line(profile: &PlayerProfile) -> String {
    let mut fields = vec![
        DIRECTORY_VERSION.to_owned(),
        format!("{:032x}", profile.player.as_u128()),
        encode_optional_text(profile.name.as_deref()),
        profile.properties.len().to_string(),
    ];
    for property in &profile.properties {
        fields.push(hex_encode(property.name.as_bytes()));
        fields.push(hex_encode(property.value.as_bytes()));
        fields.push(encode_optional_text(property.signature.as_deref()));
    }
    fields.join("\t")
}

fn decode_directory_line(line: &str) -> Option<PlayerProfile> {
    let mut fields = line.split('\t');
    if fields.next()? != DIRECTORY_VERSION {
        return None;
    }
    let raw_id = fields.next()?;
    if raw_id.len() != 32 {
        return None;
    }
    let id = PlayerId::new(u128::from_str_radix(raw_id, 16).ok()?);
    let name = decode_optional_text(fields.next()?)?;
    let property_count: usize = fields.next()?.parse().ok()?;
    let mut profile = PlayerProfile::new(id);
    profile.name = name;
    for _ in 0..property_count {
        let name = String::from_utf8(hex_decode(fields.next()?)?).ok()?;
        let value = String::from_utf8(hex_decode(fields.next()?)?).ok()?;
        let signature = decode_optional_text(fields.next()?)?;
        let mut property = ProfileProperty::new(name, value);
        property.signature = signature;
        profile.properties.push(property);
    }
    if fields.next().is_some() {
        return None;
    }
    Some(profile)
}

/// Offline player directory entry exposed through the SDK [`OfflinePlayer`] view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeOfflinePlayer {
    id: PlayerId,
    name: Option<String>,
    online: bool,
    op: bool,
    banned: bool,
    whitelisted: bool,
    first_played_ms: u64,
    last_seen_ms: u64,
}

impl BridgeOfflinePlayer {
    pub fn new(id: PlayerId, name: Option<String>) -> Self {
        Self {
            id,
            name,
            online: false,
            op: false,
            banned: false,
            whitelisted: false,
            first_played_ms: 0,
            last_seen_ms: 0,
        }
    }

    pub fn id(&self) -> PlayerId {
        self.id
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn set_name(&mut self, name: Option<String>) {
        self.name = name;
    }

    pub fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub fn set_banned(&mut self, banned: bool) {
        self.banned = banned;
    }

    pub fn set_whitelisted(&mut self, whitelisted: bool) {
        self.whitelisted = whitelisted;
    }

    pub fn set_first_played_ms(&mut self, ts_ms: u64) {
        self.first_played_ms = ts_ms;
    }

    pub fn set_last_seen_ms(&mut self, ts_ms: u64) {
        self.last_seen_ms = ts_ms;
    }
}

impl OfflinePlayer for BridgeOfflinePlayer {
    fn id(&self) -> PlayerId {
        self.id
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn is_online(&self) -> bool {
        self.online
    }

    fn is_op(&self) -> bool {
        self.op
    }

    fn set_op(&mut self, op: bool) {
        self.op = op;
    }

    fn is_banned(&self) -> bool {
        self.banned
    }

    fn is_whitelisted(&self) -> bool {
        self.whitelisted
    }

    fn first_played_ms(&self) -> u64 {
        self.first_played_ms
    }

    fn last_seen_ms(&self) -> u64 {
        self.last_seen_ms
    }
}

/// Bridge host for player profiles, persisted in native player PDC plus a UUID/name directory.
#[derive(Clone, Debug, Default)]
pub struct BridgePlayerProfileHost {
    profiles: BTreeMap<PlayerId, PlayerProfile>,
    directory: BTreeMap<PlayerId, BridgeOfflinePlayer>,
    name_index: BTreeMap<String, PlayerId>,
    dirty: BTreeSet<PlayerId>,
    directory_path: Option<PathBuf>,
    failed_writes: usize,
}

impl BridgePlayerProfileHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let path = data_dir.into().join(PROFILE_DIRECTORY_FILE);
        let mut host = Self {
            directory_path: Some(path),
            ..Self::default()
        };
        let _ = host.load_directory();
        host
    }

    pub fn open(data_dir: impl Into<PathBuf>) -> SdkResult<Self> {
        let path = data_dir.into().join(PROFILE_DIRECTORY_FILE);
        let mut host = Self {
            directory_path: Some(path),
            ..Self::default()
        };
        host.load_directory()?;
        Ok(host)
    }

    pub fn directory_path(&self) -> Option<&Path> {
        self.directory_path.as_deref()
    }

    pub fn profiles(&self) -> impl Iterator<Item = &PlayerProfile> {
        self.profiles.values()
    }

    pub fn profile_count(&self) -> usize {
        self.profiles.len()
    }

    pub fn pending_write_count(&self) -> usize {
        self.dirty.len()
    }

    pub fn failed_writes(&self) -> usize {
        self.failed_writes
    }

    pub fn directory_entry(&self, id: PlayerId) -> Option<&BridgeOfflinePlayer> {
        self.directory.get(&id)
    }

    pub fn offline_player(&self, id: PlayerId) -> Option<&dyn OfflinePlayer> {
        self.directory
            .get(&id)
            .map(|entry| entry as &dyn OfflinePlayer)
    }

    pub fn offline_player_by_name(&self, name: &str) -> Option<&dyn OfflinePlayer> {
        let id = self.lookup_name(name)?;
        self.offline_player(id)
    }

    pub fn load_directory(&mut self) -> SdkResult<usize> {
        let Some(path) = self.directory_path.clone() else {
            return Ok(0);
        };
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(io_error("player profile directory read failed", error)),
        };
        let mut loaded = 0;
        for line in contents.lines() {
            let Some(profile) = decode_directory_line(line) else {
                continue;
            };
            self.insert_profile(profile, false);
            loaded += 1;
        }
        Ok(loaded)
    }

    pub fn save_directory(&self) -> SdkResult<()> {
        let Some(path) = &self.directory_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("player profile directory mkdir failed", error))?;
        }
        let mut contents = String::new();
        for profile in self.profiles.values() {
            contents.push_str(&encode_directory_line(profile));
            contents.push('\n');
        }
        let tmp = path.with_extension("tsv.tmp");
        fs::write(&tmp, contents)
            .map_err(|error| io_error("player profile directory write failed", error))?;
        fs::rename(&tmp, path)
            .map_err(|error| io_error("player profile directory rename failed", error))?;
        Ok(())
    }

    pub fn remember_player(&mut self, player: PlayerId, name: impl Into<String>) -> SdkResult<()> {
        let name = name.into();
        let mut profile = self
            .profiles
            .get(&player)
            .cloned()
            .unwrap_or_else(|| PlayerProfile::new(player));
        profile.name = Some(name.clone());
        self.profiles.insert(player, profile.clone());
        self.record_directory_name(player, Some(name));
        self.dirty.insert(player);
        self.save_directory()
    }

    pub fn register_player(&mut self, player: PlayerId, name: impl Into<String>) -> SdkResult<()> {
        self.remember_player(player, name)
    }

    pub fn on_player_join(&mut self, player: PlayerId, name: impl Into<String>) -> SdkResult<()> {
        let name = name.into();
        let now = now_millis();
        let mut profile = self
            .profiles
            .get(&player)
            .cloned()
            .unwrap_or_else(|| PlayerProfile::new(player));
        profile.name = Some(name.clone());
        self.profiles.insert(player, profile);
        self.record_directory_name(player, Some(name));
        let entry = self
            .directory
            .entry(player)
            .or_insert_with(|| BridgeOfflinePlayer::new(player, None));
        entry.online = true;
        entry.last_seen_ms = now;
        if entry.first_played_ms == 0 {
            entry.first_played_ms = now;
        }
        self.dirty.insert(player);
        self.save_directory()
    }

    pub fn on_player_quit(&mut self, player: PlayerId) -> SdkResult<()> {
        let now = now_millis();
        if let Some(entry) = self.directory.get_mut(&player) {
            entry.online = false;
            entry.last_seen_ms = now;
        }
        self.save_directory()
    }

    pub fn set_online(&mut self, player: PlayerId, online: bool) {
        let now = now_millis();
        if let Some(entry) = self.directory.get_mut(&player) {
            entry.online = online;
            entry.last_seen_ms = now;
            if online && entry.first_played_ms == 0 {
                entry.first_played_ms = now;
            }
        }
    }

    /// Loads a player's profile from their native PDC (and live game profile when absent).
    pub fn load_from_native(&mut self, host: &dyn ServerHost, player: PlayerId) -> bool {
        let Some(native) = resolve_native_player(host, player) else {
            return false;
        };
        let stored = native
            .persistent_data(host)
            .and_then(|pdc| pdc.get_str(PROFILE_PDC_KEY).cloned())
            .and_then(|tag| profile_from_tag(player, &tag));
        let mut profile = match stored {
            Some(profile) => profile,
            None => profile_from_native(host, native).unwrap_or_else(|| PlayerProfile::new(player)),
        };
        if profile.name.is_none()
            && let Some(entry) = self.directory.get(&player)
            && entry.name.is_some()
        {
            profile.name = entry.name.clone();
        }
        let known = !profile.properties.is_empty() || profile.name.is_some();
        if known {
            self.insert_profile(profile, false);
        }
        known
    }

    pub fn load_all_from_native(&mut self, host: &dyn ServerHost) -> usize {
        let ids: Vec<PlayerId> = host
            .players()
            .server_players()
            .into_iter()
            .map(|player| PlayerId::new(player.uuid()))
            .collect();
        let mut loaded = 0;
        for id in ids {
            if self.load_from_native(host, id) {
                loaded += 1;
            }
        }
        loaded
    }

    pub fn sync_player(&mut self, host: &dyn ServerHost, player: PlayerId) -> bool {
        self.load_from_native(host, player)
    }

    /// Persists one profile into an online player's native PDC.
    pub fn flush_profile(
        &mut self,
        host: &mut dyn ServerHost,
        player: PlayerId,
    ) -> SdkResult<bool> {
        let Some(profile) = self.profiles.get(&player).cloned() else {
            return Ok(false);
        };
        let Some(native) = resolve_native_player(&*host, player) else {
            return Ok(false);
        };
        let tag = profile_to_tag(&profile);
        let key = JavaString::from(PROFILE_PDC_KEY);
        match native.set_persistent_data_key(&mut *host, &key, Some(&tag)) {
            Ok(()) => {
                self.dirty.remove(&player);
                Ok(true)
            }
            Err(error) => {
                self.failed_writes += 1;
                Err(SdkError::PluginError(format!(
                    "player profile PDC write failed: {error:?}"
                )))
            }
        }
    }

    /// Flushes dirty profiles to online players' native PDC and returns how many were written.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let dirty: Vec<PlayerId> = self.dirty.iter().copied().collect();
        let mut written = 0;
        for player in dirty {
            match self.flush_profile(host, player) {
                Ok(true) => written += 1,
                Ok(false) => {}
                Err(_) => {}
            }
        }
        let _ = self.save_directory();
        written
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
    }

    fn lookup_name(&self, name: &str) -> Option<PlayerId> {
        self.name_index.get(&name.to_ascii_lowercase()).copied()
    }

    fn insert_profile(&mut self, profile: PlayerProfile, mark_dirty: bool) {
        let player = profile.player;
        let name = profile.name.clone();
        self.profiles.insert(player, profile);
        self.record_directory_name(player, name);
        if mark_dirty {
            self.dirty.insert(player);
        }
    }

    fn record_directory_name(&mut self, player: PlayerId, name: Option<String>) {
        if let Some(entry) = self.directory.get(&player)
            && let Some(old_name) = &entry.name
            && name.as_deref() != Some(old_name.as_str())
        {
            let old_key = old_name.to_ascii_lowercase();
            if self.name_index.get(&old_key) == Some(&player) {
                self.name_index.remove(&old_key);
            }
        }
        let entry = self
            .directory
            .entry(player)
            .or_insert_with(|| BridgeOfflinePlayer::new(player, None));
        entry.name = name;
        if let Some(name) = &entry.name {
            self.name_index.insert(name.to_ascii_lowercase(), player);
        }
    }
}

impl PlayerProfileHost for BridgePlayerProfileHost {
    fn profile(&self, player: PlayerId) -> Option<PlayerProfile> {
        self.profiles.get(&player).cloned()
    }

    fn profile_by_name(&self, name: &str) -> Option<PlayerProfile> {
        let id = self.lookup_name(name)?;
        if let Some(profile) = self.profiles.get(&id) {
            return Some(profile.clone());
        }
        self.directory
            .get(&id)
            .and_then(|entry| entry.name.clone())
            .map(|name| PlayerProfile::new(id).with_name(name))
    }

    fn update_profile(&mut self, profile: PlayerProfile) -> SdkResult<()> {
        self.insert_profile(profile, true);
        self.save_directory()
    }
}
