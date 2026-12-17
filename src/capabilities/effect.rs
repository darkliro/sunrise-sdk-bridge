//! Bridge host adapter for owner-bound particles and sounds.

use mod_api::{PlayerRef as ModPlayerRef, ServerHost};
use sunrise_plugin_sdk::capabilities::HostTeardownToken;
use sunrise_plugin_sdk::display::PacketBudget;
use sunrise_plugin_sdk::effect::{EffectEngine, EffectHost, EffectOwner, EffectPacket};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::feedback::{Particle, Sound, SoundCategory};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::spatial::Location;

#[derive(Default)]
pub struct BridgeEffectHost {
    engine: EffectEngine,
}

impl BridgeEffectHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_budget(budget: PacketBudget) -> Self {
        Self {
            engine: EffectEngine::with_budget(budget),
        }
    }

    pub fn engine(&self) -> &EffectEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut EffectEngine {
        &mut self.engine
    }

    pub fn packets(&self) -> &[EffectPacket] {
        self.engine.packets()
    }

    pub fn take_packets(&mut self) -> Vec<EffectPacket> {
        self.engine.take_packets()
    }

    pub fn tick(&mut self) {
        self.engine.tick();
    }

    pub fn advance_ticks(&mut self, ticks: u32) {
        self.engine.advance_ticks(ticks);
    }

    /// Removes every queued and pending effect owned by `plugin` and revokes its generation.
    pub fn cleanup_plugin(&mut self, plugin: &str) -> usize {
        self.engine.cleanup_plugin_direct(plugin)
    }

    pub fn cleanup_player(&mut self, player: PlayerId) -> usize {
        self.engine.cleanup_player_direct(player)
    }

    /// Dispatches ready effect packets to the native server.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.engine.flush();
        let packets = self.engine.take_packets();
        let mut dispatched = 0;
        for packet in packets {
            match packet {
                EffectPacket::Particle {
                    location, particle, ..
                } => {
                    if dispatch_particle(host, &location, &particle) {
                        dispatched += 1;
                    }
                }
                EffectPacket::Sound { player, sound, .. }
                    if dispatch_sound(host, player, &sound) =>
                {
                    dispatched += 1;
                }
                _ => {}
            }
        }
        dispatched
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

fn native_sound_source(category: SoundCategory) -> mod_api::SoundSource {
    match category {
        SoundCategory::Master => mod_api::SoundSource::Master,
        SoundCategory::Music => mod_api::SoundSource::Music,
        SoundCategory::Records => mod_api::SoundSource::Records,
        SoundCategory::Weather => mod_api::SoundSource::Weather,
        SoundCategory::Blocks => mod_api::SoundSource::Blocks,
        SoundCategory::Hostile => mod_api::SoundSource::Hostile,
        SoundCategory::Neutral => mod_api::SoundSource::Neutral,
        SoundCategory::Players => mod_api::SoundSource::Players,
        SoundCategory::Ambient => mod_api::SoundSource::Ambient,
        SoundCategory::Voice => mod_api::SoundSource::Voice,
        _ => mod_api::SoundSource::Master,
    }
}

fn dispatch_particle(host: &mut dyn ServerHost, location: &Location, particle: &Particle) -> bool {
    let Some(level) = crate::host::worlds::level_for_world(&*host, &location.world) else {
        return false;
    };
    let key = format!("{}:{}", particle.key.namespace(), particle.key.key());
    let Some(piece_key) = mod_api::__private::particle_named_key(&key) else {
        return false;
    };
    let options = mod_api::ParticleOptions::simple(piece_key);
    let at = [location.x, location.y, location.z];
    let spread = [
        f64::from(particle.offset_x),
        f64::from(particle.offset_y),
        f64::from(particle.offset_z),
    ];
    level.send_particles(
        &mut *host,
        &options,
        None,
        at,
        spread,
        f64::from(particle.speed),
        particle.count as i32,
    )
}

fn dispatch_sound(host: &mut dyn ServerHost, player: PlayerId, sound: &Sound) -> bool {
    let Some(native_player) = resolve_player(&*host, player) else {
        return false;
    };
    native_player.play_sound(
        &mut *host,
        &sound.key.to_string(),
        native_sound_source(sound.category),
        sound.volume,
        sound.pitch,
    )
}

impl EffectHost for BridgeEffectHost {
    fn packet_budget(&self) -> &PacketBudget {
        self.engine.budget()
    }

    fn spawn_particle(
        &mut self,
        owner: &EffectOwner,
        location: &Location,
        particle: &Particle,
    ) -> SdkResult<()> {
        <EffectEngine as EffectHost>::spawn_particle(&mut self.engine, owner, location, particle)
    }

    fn play_sound(
        &mut self,
        owner: &EffectOwner,
        player: PlayerId,
        sound: &Sound,
    ) -> SdkResult<()> {
        <EffectEngine as EffectHost>::play_sound(&mut self.engine, owner, player, sound)
    }

    fn cleanup_plugin(&mut self, _token: &HostTeardownToken, plugin: &str) -> usize {
        BridgeEffectHost::cleanup_plugin(self, plugin)
    }
}
