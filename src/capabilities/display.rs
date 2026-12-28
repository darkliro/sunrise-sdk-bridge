//! Bridge host adapter for sidebar, team and boss bar displays.

use std::collections::BTreeSet;

use mod_api::{PlayerRef as ModPlayerRef, ServerHost};
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::component::{Component, NamedColor};
use sunrise_plugin_sdk::display::{
    BossBarHandle, DisplayEngine, DisplayHost, DisplayOwner, DisplayPacket, PacketBudget,
    SidebarHandle, TeamSpec,
};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::feedback::{BossBar, BossBarColor, BossBarFlag, BossBarStyle};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::scoreboard::TeamOptionStatus;

#[derive(Default)]
pub struct BridgeDisplayHost {
    engine: DisplayEngine,
    viewer_sync: BTreeSet<BossBarHandle>,
}

impl BridgeDisplayHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_budget(budget: PacketBudget) -> Self {
        Self {
            engine: DisplayEngine::with_budget(budget),
            viewer_sync: BTreeSet::new(),
        }
    }

    pub fn engine(&self) -> &DisplayEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut DisplayEngine {
        &mut self.engine
    }

    pub fn packets(&self) -> &[DisplayPacket] {
        self.engine.packets()
    }

    pub fn take_packets(&mut self) -> Vec<DisplayPacket> {
        self.engine.take_packets()
    }

    pub fn tick(&mut self) {
        self.engine.tick();
    }

    pub fn advance_ticks(&mut self, ticks: u32) {
        self.engine.advance_ticks(ticks);
    }

    /// Removes every display object owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        let removed = self.engine.cleanup_plugin_direct(plugin);
        self.viewer_sync
            .retain(|handle| self.engine.boss_bar_viewers(*handle).is_some());
        removed
    }

    pub fn cleanup_player(&mut self, player: PlayerId) -> usize {
        let removed = self.engine.cleanup_player_direct(player);
        self.viewer_sync
            .retain(|handle| self.engine.boss_bar_viewers(*handle).is_some());
        removed
    }

    /// Dispatches ready display packets to the native server.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.engine.flush();
        let packets = self.engine.take_packets();
        let mut viewers: BTreeSet<BossBarHandle> = std::mem::take(&mut self.viewer_sync);
        let mut applied = 0;
        for packet in packets {
            match packet {
                DisplayPacket::Sidebar {
                    player,
                    title,
                    lines,
                    ..
                } => {
                    let Some(native_player) = resolve_player(&*host, player) else {
                        continue;
                    };
                    let sidebar = mod_api::Sidebar {
                        title: native_text(&title),
                        lines: lines
                            .iter()
                            .map(|line| mod_api::SidebarLine {
                                text: native_text(line),
                                value: None,
                            })
                            .collect(),
                    };
                    if native_player.set_sidebar(&mut *host, Some(sidebar)).is_ok() {
                        applied += 1;
                    }
                }
                DisplayPacket::ResetSidebar { player } => {
                    let Some(native_player) = resolve_player(&*host, player) else {
                        continue;
                    };
                    if native_player.set_sidebar(&mut *host, None).is_ok() {
                        applied += 1;
                    }
                }
                DisplayPacket::Team { team } => {
                    if apply_team(host, &team) {
                        applied += 1;
                    }
                }
                DisplayPacket::RemoveTeam { name } => {
                    if let Some(team) = host.team(&name)
                        && team.remove(&mut *host)
                    {
                        applied += 1;
                    }
                }
                DisplayPacket::BossBar { handle, bar } => {
                    if apply_boss_bar(host, &boss_bar_id(handle), &bar) {
                        applied += 1;
                    }
                    viewers.insert(handle);
                }
                DisplayPacket::RemoveBossBar { handle } => {
                    viewers.remove(&handle);
                    if let Some(bar) = host.boss_bar(&boss_bar_id(handle))
                        && bar.remove(&mut *host)
                    {
                        applied += 1;
                    }
                }
                DisplayPacket::ShowBossBar { player, bar } => {
                    let id = shim_boss_bar_id(player);
                    if apply_boss_bar(host, &id, &bar) {
                        if let (Some(bar_ref), Some(native_player)) =
                            (host.boss_bar(&id), resolve_player(&*host, player))
                        {
                            let _ = bar_ref.add_player(&mut *host, native_player);
                        }
                        applied += 1;
                    }
                }
                DisplayPacket::ResetBossBar { player } => {
                    if let Some(bar) = host.boss_bar(&shim_boss_bar_id(player))
                        && bar.remove(&mut *host)
                    {
                        applied += 1;
                    }
                }
                _ => {}
            }
        }
        for handle in viewers {
            applied += sync_boss_bar_viewers(host, &self.engine, handle);
        }
        applied
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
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

fn native_text(component: &Component) -> mod_api::Text {
    mod_api::Text::literal(component.to_plain_text())
}

fn boss_bar_id(handle: BossBarHandle) -> String {
    format!("sunrise_bridge:boss_{}", handle.0)
}

fn shim_boss_bar_id(player: PlayerId) -> String {
    format!("sunrise_bridge:shim_{}", player.as_u128())
}

fn native_team_color(color: NamedColor) -> mod_api::TeamColor {
    match color {
        NamedColor::Black => mod_api::TeamColor::Black,
        NamedColor::DarkBlue => mod_api::TeamColor::DarkBlue,
        NamedColor::DarkGreen => mod_api::TeamColor::DarkGreen,
        NamedColor::DarkAqua => mod_api::TeamColor::DarkAqua,
        NamedColor::DarkRed => mod_api::TeamColor::DarkRed,
        NamedColor::DarkPurple => mod_api::TeamColor::DarkPurple,
        NamedColor::Gold => mod_api::TeamColor::Gold,
        NamedColor::Gray => mod_api::TeamColor::Gray,
        NamedColor::DarkGray => mod_api::TeamColor::DarkGray,
        NamedColor::Blue => mod_api::TeamColor::Blue,
        NamedColor::Green => mod_api::TeamColor::Green,
        NamedColor::Aqua => mod_api::TeamColor::Aqua,
        NamedColor::Red => mod_api::TeamColor::Red,
        NamedColor::LightPurple => mod_api::TeamColor::LightPurple,
        NamedColor::Yellow => mod_api::TeamColor::Yellow,
        NamedColor::White => mod_api::TeamColor::White,
        _ => mod_api::TeamColor::White,
    }
}

fn native_boss_bar_color(color: BossBarColor) -> mod_api::BossBarColor {
    match color {
        BossBarColor::Pink => mod_api::BossBarColor::Pink,
        BossBarColor::Blue => mod_api::BossBarColor::Blue,
        BossBarColor::Red => mod_api::BossBarColor::Red,
        BossBarColor::Green => mod_api::BossBarColor::Green,
        BossBarColor::Yellow => mod_api::BossBarColor::Yellow,
        BossBarColor::Purple => mod_api::BossBarColor::Purple,
        BossBarColor::White => mod_api::BossBarColor::White,
        _ => mod_api::BossBarColor::White,
    }
}

fn native_boss_bar_overlay(style: BossBarStyle) -> mod_api::BossBarOverlay {
    match style {
        BossBarStyle::Progress => mod_api::BossBarOverlay::Progress,
        BossBarStyle::Notched6 => mod_api::BossBarOverlay::Notched6,
        BossBarStyle::Notched10 => mod_api::BossBarOverlay::Notched10,
        BossBarStyle::Notched12 => mod_api::BossBarOverlay::Notched12,
        BossBarStyle::Notched20 => mod_api::BossBarOverlay::Notched20,
        _ => mod_api::BossBarOverlay::Progress,
    }
}

fn native_team_visibility(status: TeamOptionStatus) -> mod_api::TeamVisibility {
    match status {
        TeamOptionStatus::Always => mod_api::TeamVisibility::Always,
        TeamOptionStatus::Never => mod_api::TeamVisibility::Never,
        TeamOptionStatus::ForOtherTeams => mod_api::TeamVisibility::HideForOtherTeams,
        TeamOptionStatus::ForOwnTeam => mod_api::TeamVisibility::HideForOwnTeam,
        _ => mod_api::TeamVisibility::Always,
    }
}

fn native_collision_rule(status: TeamOptionStatus) -> mod_api::CollisionRule {
    match status {
        TeamOptionStatus::Always => mod_api::CollisionRule::Always,
        TeamOptionStatus::Never => mod_api::CollisionRule::Never,
        TeamOptionStatus::ForOtherTeams => mod_api::CollisionRule::PushOtherTeams,
        TeamOptionStatus::ForOwnTeam => mod_api::CollisionRule::PushOwnTeam,
        _ => mod_api::CollisionRule::Always,
    }
}

fn sync_boss_bar_viewers(
    host: &mut dyn ServerHost,
    engine: &DisplayEngine,
    handle: BossBarHandle,
) -> usize {
    let Some(viewers) = engine.boss_bar_viewers(handle) else {
        return 0;
    };
    let Some(native_bar) = host.boss_bar(&boss_bar_id(handle)) else {
        return 0;
    };
    let current = native_bar.players(&*host).unwrap_or_default();
    let current_ids: BTreeSet<PlayerId> = current
        .iter()
        .map(|player| PlayerId::new(player.uuid()))
        .collect();
    let mut applied = 0;
    for player in current {
        if !viewers.contains(&PlayerId::new(player.uuid()))
            && native_bar.remove_player(&mut *host, player)
        {
            applied += 1;
        }
    }
    for viewer in viewers {
        if current_ids.contains(viewer) {
            continue;
        }
        let Some(native_player) = resolve_player(&*host, *viewer) else {
            continue;
        };
        if native_bar.add_player(&mut *host, native_player) {
            applied += 1;
        }
    }
    applied
}

fn apply_team(host: &mut dyn ServerHost, spec: &TeamSpec) -> bool {
    let team = match host.team(&spec.name) {
        Some(team) => team,
        None => match host.add_team(&spec.name) {
            Ok(team) => team,
            Err(_) => return false,
        },
    };
    let _ = team.set_display_name(&mut *host, native_text(&spec.display_name));
    let _ = team.set_prefix(&mut *host, native_text(&spec.prefix));
    let _ = team.set_suffix(&mut *host, native_text(&spec.suffix));
    let _ = team.set_color(&mut *host, spec.color.map(native_team_color));
    let _ = team.set_friendly_fire(&mut *host, spec.friendly_fire);
    let _ = team.set_see_friendly_invisibles(&mut *host, spec.see_friendly_invisibles);
    let _ =
        team.set_name_tag_visibility(&mut *host, native_team_visibility(spec.name_tag_visibility));
    let _ = team.set_collision_rule(&mut *host, native_collision_rule(spec.collision_rule));
    let _ = team.set_death_message_visibility(
        &mut *host,
        native_team_visibility(spec.death_message_visibility),
    );
    for entry in &spec.entries {
        let _ = team.join(&mut *host, mod_api::ScoreHolder::Name(entry.clone()));
    }
    true
}

fn apply_boss_bar(host: &mut dyn ServerHost, id: &str, bar: &BossBar) -> bool {
    let native_bar = match host.boss_bar(id) {
        Some(native_bar) => native_bar,
        None => match host.create_boss_bar(id, native_text(bar.title())) {
            Ok(Some(native_bar)) => native_bar,
            _ => return false,
        },
    };
    let _ = native_bar.set_name(&mut *host, native_text(bar.title()));
    let _ = native_bar.set_color(&mut *host, native_boss_bar_color(bar.color()));
    let _ = native_bar.set_overlay(&mut *host, native_boss_bar_overlay(bar.style()));
    let _ = native_bar.set_darken_screen(&mut *host, bar.has_flag(BossBarFlag::DarkenScreen));
    let _ = native_bar.set_play_boss_music(&mut *host, bar.has_flag(BossBarFlag::PlayBossMusic));
    let _ = native_bar.set_create_world_fog(&mut *host, bar.has_flag(BossBarFlag::CreateWorldFog));
    let _ = native_bar.set_max(&mut *host, 100);
    let value = (bar.progress().clamp(0.0, 1.0) * 100.0).round() as i32;
    let _ = native_bar.set_value(&mut *host, value);
    let _ = native_bar.set_visible(&mut *host, true);
    true
}

impl DisplayHost for BridgeDisplayHost {
    fn packet_budget(&self) -> &PacketBudget {
        self.engine.budget()
    }

    fn set_sidebar(
        &mut self,
        owner: &DisplayOwner,
        player: PlayerId,
        title: &Component,
        lines: &[Component],
    ) -> SdkResult<SidebarHandle> {
        <DisplayEngine as DisplayHost>::set_sidebar(&mut self.engine, owner, player, title, lines)
    }

    fn update_sidebar(
        &mut self,
        owner: &DisplayOwner,
        handle: SidebarHandle,
        title: &Component,
        lines: &[Component],
    ) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::update_sidebar(
            &mut self.engine,
            owner,
            handle,
            title,
            lines,
        )
    }

    fn remove_sidebar(&mut self, owner: &DisplayOwner, handle: SidebarHandle) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::remove_sidebar(&mut self.engine, owner, handle)
    }

    fn set_team(&mut self, owner: &DisplayOwner, team: TeamSpec) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::set_team(&mut self.engine, owner, team)
    }

    fn remove_team(&mut self, owner: &DisplayOwner, name: &str) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::remove_team(&mut self.engine, owner, name)
    }

    fn create_boss_bar(&mut self, owner: &DisplayOwner, bar: &BossBar) -> SdkResult<BossBarHandle> {
        <DisplayEngine as DisplayHost>::create_boss_bar(&mut self.engine, owner, bar)
    }

    fn update_boss_bar(
        &mut self,
        owner: &DisplayOwner,
        handle: BossBarHandle,
        bar: &BossBar,
    ) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::update_boss_bar(&mut self.engine, owner, handle, bar)
    }

    fn remove_boss_bar(&mut self, owner: &DisplayOwner, handle: BossBarHandle) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::remove_boss_bar(&mut self.engine, owner, handle)
    }

    fn add_viewer(
        &mut self,
        owner: &DisplayOwner,
        handle: BossBarHandle,
        player: PlayerId,
    ) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::add_viewer(&mut self.engine, owner, handle, player)?;
        self.viewer_sync.insert(handle);
        Ok(())
    }

    fn remove_viewer(
        &mut self,
        owner: &DisplayOwner,
        handle: BossBarHandle,
        player: PlayerId,
    ) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::remove_viewer(&mut self.engine, owner, handle, player)?;
        self.viewer_sync.insert(handle);
        Ok(())
    }

    fn set_viewers(
        &mut self,
        owner: &DisplayOwner,
        handle: BossBarHandle,
        players: &[PlayerId],
    ) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::set_viewers(&mut self.engine, owner, handle, players)?;
        self.viewer_sync.insert(handle);
        Ok(())
    }

    fn show_boss_bar(&mut self, player: PlayerId, bar: &BossBar) -> SdkResult<()> {
        <DisplayEngine as DisplayHost>::show_boss_bar(&mut self.engine, player, bar)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeDisplayHost::cleanup_plugin(self, plugin)
    }

    fn cleanup_player(&mut self, _token: &HostTeardownToken, player: PlayerId) -> usize {
        BridgeDisplayHost::cleanup_player(self, player)
    }
}
