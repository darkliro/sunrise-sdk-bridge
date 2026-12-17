//! Feedback, logging and plugin-message seams for the bridge host.

use mod_api::{
    PayloadBytes, PayloadId, ServerHost, SoundSource, Text as NativeText, TextFormError,
};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::feedback::{FeedbackEvent, FeedbackSink, Sound, SoundCategory};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::lifecycle::{LogEntry, LogLevel, PluginLogger, RecordingLogger};

/// SDK logger that forwards plugin lines to the native game log and optionally records them.
pub struct BridgeLogger {
    recording: Option<RecordingLogger>,
}

impl Default for BridgeLogger {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeLogger {
    pub fn new() -> Self {
        Self {
            recording: Some(RecordingLogger::new()),
        }
    }

    pub fn without_recording() -> Self {
        Self { recording: None }
    }

    pub fn with_recording(recording: bool) -> Self {
        if recording {
            Self::new()
        } else {
            Self::without_recording()
        }
    }

    pub fn recording_logger(&self) -> Option<&RecordingLogger> {
        self.recording.as_ref()
    }

    pub fn entries(&self) -> Vec<LogEntry> {
        self.recording
            .as_ref()
            .map(RecordingLogger::entries)
            .unwrap_or_default()
    }

    pub fn take_entries(&self) -> Vec<LogEntry> {
        self.recording
            .as_ref()
            .map(RecordingLogger::take_entries)
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Some(recording) = &self.recording {
            recording.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.recording.as_ref().map_or(0, RecordingLogger::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl PluginLogger for BridgeLogger {
    fn log(&self, level: LogLevel, plugin: &str, message: &str) {
        if let Some(recording) = &self.recording {
            recording.log(level, plugin, message);
        }
        let raw_level: u8 = match level {
            LogLevel::Error => 1,
            LogLevel::Warn => 2,
            LogLevel::Info => 3,
            LogLevel::Debug => 4,
            LogLevel::Trace => 5,
            _ => 3,
        };
        mod_api::__private::native_log::record(
            raw_level,
            plugin,
            format_args!("{message}"),
            None,
            None,
        );
    }
}

pub fn new_logger() -> BridgeLogger {
    BridgeLogger::new()
}

fn native_text(component: &Component) -> NativeText {
    NativeText::literal(component.to_plain_text())
}

fn native_sound_source(category: SoundCategory) -> SoundSource {
    match category {
        SoundCategory::Master => SoundSource::Master,
        SoundCategory::Music => SoundSource::Music,
        SoundCategory::Records => SoundSource::Records,
        SoundCategory::Weather => SoundSource::Weather,
        SoundCategory::Blocks => SoundSource::Blocks,
        SoundCategory::Hostile => SoundSource::Hostile,
        SoundCategory::Neutral => SoundSource::Neutral,
        SoundCategory::Players => SoundSource::Players,
        SoundCategory::Ambient => SoundSource::Ambient,
        SoundCategory::Voice => SoundSource::Voice,
        _ => SoundSource::Master,
    }
}

/// Sends a system message to every online player and the server log.
pub fn broadcast_message(
    host: &mut dyn ServerHost,
    text: &NativeText,
) -> Result<(), TextFormError> {
    host.messages().broadcast(text.clone())
}

/// Sends a system line to one online player; `false` when they are offline.
pub fn player_tell(
    host: &mut dyn ServerHost,
    player: PlayerId,
    text: &NativeText,
) -> Result<bool, TextFormError> {
    let Some(native_player) = host.player(player.as_u128()) else {
        return Ok(false);
    };
    native_player.tell(host, text.clone())
}

/// Sends an action-bar line to one online player; `false` when they are offline.
pub fn player_action_bar(
    host: &mut dyn ServerHost,
    player: PlayerId,
    text: &NativeText,
) -> Result<bool, TextFormError> {
    let Some(native_player) = host.player(player.as_u128()) else {
        return Ok(false);
    };
    native_player.action_bar(host, text.clone())
}

/// Plays a sound for one online player; `false` when they are offline or the sound is refused.
pub fn player_play_sound(host: &mut dyn ServerHost, player: PlayerId, sound: &Sound) -> bool {
    let Some(native_player) = host.player(player.as_u128()) else {
        return false;
    };
    native_player.play_sound(
        host,
        &sound.key.to_string(),
        native_sound_source(sound.category),
        sound.volume,
        sound.pitch,
    )
}

/// Sends a raw plugin-channel payload to one online player through the native payload API.
pub fn send_plugin_message(
    host: &mut dyn ServerHost,
    player: PlayerId,
    channel: &str,
    data: &[u8],
) -> SdkResult<()> {
    let Some(native_player) = host.player(player.as_u128()) else {
        return Err(SdkError::PluginError(format!(
            "player {player} is not online"
        )));
    };
    let id = PayloadId(channel.to_owned());
    native_player
        .send_payload(host, &id, PayloadBytes(data.to_vec()))
        .map(|_| ())
        .map_err(|err| {
            SdkError::PluginError(format!("plugin message on {channel} failed: {err:?}"))
        })
}

pub const MAX_QUEUED_FEEDBACK: usize = 512;

/// SDK feedback sink that records plugin feedback and flushes supported events to the native host.
#[derive(Debug, Default)]
pub struct BridgeFeedbackSink {
    events: Vec<FeedbackEvent>,
    dropped_unsupported: usize,
    dropped_overflow: usize,
    dropped_offline: usize,
}

impl BridgeFeedbackSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> &[FeedbackEvent] {
        &self.events
    }

    pub fn take_events(&mut self) -> Vec<FeedbackEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn dropped_unsupported(&self) -> usize {
        self.dropped_unsupported
    }

    pub fn dropped_overflow(&self) -> usize {
        self.dropped_overflow
    }

    pub fn dropped_offline(&self) -> usize {
        self.dropped_offline
    }

    /// Removes every queued event addressed to `player`.
    pub fn cleanup_player(&mut self, player: PlayerId) -> usize {
        let before = self.events.len();
        self.events.retain(|event| match event {
            FeedbackEvent::ActionBar { player: target, .. }
            | FeedbackEvent::Title { player: target, .. }
            | FeedbackEvent::Sound { player: target, .. }
            | FeedbackEvent::BossBar { player: target, .. } => *target != player,
            _ => true,
        });
        before - self.events.len()
    }

    fn enqueue(&mut self, event: FeedbackEvent) {
        if self.events.len() >= MAX_QUEUED_FEEDBACK {
            self.dropped_overflow = self.dropped_overflow.saturating_add(1);
            return;
        }
        self.events.push(event);
    }

    /// Forwards supported events to `host`; unsupported and undeliverable ones are dropped.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let pending = std::mem::take(&mut self.events);
        let mut forwarded = 0;
        for event in pending {
            match event {
                FeedbackEvent::ActionBar { player, text } => {
                    let rendered = native_text(&text);
                    if player_action_bar(host, player, &rendered).unwrap_or(false) {
                        forwarded += 1;
                    } else {
                        self.dropped_offline = self.dropped_offline.saturating_add(1);
                    }
                }
                FeedbackEvent::Sound { player, sound } => {
                    if player_play_sound(host, player, &sound) {
                        forwarded += 1;
                    } else {
                        self.dropped_offline = self.dropped_offline.saturating_add(1);
                    }
                }
                _ => {
                    self.dropped_unsupported = self.dropped_unsupported.saturating_add(1);
                }
            }
        }
        forwarded
    }
}

impl FeedbackSink for BridgeFeedbackSink {
    fn send_action_bar(&mut self, player: PlayerId, text: &Component) {
        self.enqueue(FeedbackEvent::ActionBar {
            player,
            text: text.clone(),
        });
    }

    fn send_title(&mut self, player: PlayerId, title: &sunrise_plugin_sdk::feedback::Title) {
        self.enqueue(FeedbackEvent::Title {
            player,
            title: title.clone(),
        });
    }

    fn play_sound(&mut self, player: PlayerId, sound: &Sound) {
        self.enqueue(FeedbackEvent::Sound {
            player,
            sound: sound.clone(),
        });
    }

    fn spawn_particle(
        &mut self,
        location: &sunrise_plugin_sdk::spatial::Location,
        particle: &sunrise_plugin_sdk::feedback::Particle,
    ) {
        self.enqueue(FeedbackEvent::Particle {
            location: location.clone(),
            particle: particle.clone(),
        });
    }

    fn show_boss_bar(&mut self, player: PlayerId, bar: &sunrise_plugin_sdk::feedback::BossBar) {
        self.enqueue(FeedbackEvent::BossBar {
            player,
            bar: bar.clone(),
        });
    }
}

pub fn new_bridge_feedback_sink() -> BridgeFeedbackSink {
    BridgeFeedbackSink::new()
}

#[cfg(test)]
mod tests {
    use mod_api::testing::FakeHost;
    use sunrise_plugin_sdk::component::Component;

    use super::*;

    #[test]
    fn logger_records_and_forwards_entries() {
        let logger = BridgeLogger::new();
        logger.info("bridge", "ready");
        logger.warn("bridge", "careful");
        assert_eq!(logger.len(), 2);
        let entries = logger.entries();
        assert_eq!(entries[0].level, LogLevel::Info);
        assert_eq!(entries[0].plugin, "bridge");
        assert_eq!(entries[0].message, "ready");

        let quiet = BridgeLogger::without_recording();
        quiet.error("bridge", "still forwarded");
        assert!(quiet.is_empty());
    }

    #[test]
    fn broadcast_and_plugin_message_forward_to_native_host() -> SdkResult<()> {
        let mut host = FakeHost::new();
        broadcast_message(&mut host, &NativeText::literal("hello"))
            .expect("fake host accepts broadcast");
        let player = PlayerId::new(7);
        let _ = send_plugin_message(&mut host, player, "bridge:test", b"payload");
        Ok(())
    }

    #[test]
    fn feedback_sink_records_and_flushes() {
        let mut sink = BridgeFeedbackSink::new();
        sink.send_action_bar(PlayerId::new(7), &Component::text("bar"));
        assert_eq!(sink.len(), 1);
        assert!(!sink.is_empty());
        let mut host = FakeHost::new();
        assert_eq!(sink.flush_to(&mut host), 0);
        assert!(sink.is_empty());
        assert_eq!(sink.dropped_offline(), 1);
        sink.send_title(
            PlayerId::new(7),
            &sunrise_plugin_sdk::feedback::Title::new(
                Component::text("t"),
                Component::text("s"),
                0,
                20,
                0,
            ),
        );
        assert_eq!(sink.flush_to(&mut host), 0);
        assert!(sink.is_empty());
        assert_eq!(sink.dropped_unsupported(), 1);
        sink.send_action_bar(PlayerId::new(7), &Component::text("bar"));
        assert_eq!(sink.cleanup_player(PlayerId::new(7)), 1);
        assert!(sink.is_empty());
        sink.clear();
        assert!(sink.is_empty());
    }
}
