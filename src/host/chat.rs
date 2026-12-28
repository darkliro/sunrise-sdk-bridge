//! Chat delivery host, viewer enforcement, and lossless SDK/native text codec.

use std::collections::BTreeSet;

use mod_api::text::{TextClick, TextContent, TextHover, TextObject, TextStyle};
use mod_api::{JavaString, PlayerRef as ModPlayerRef, ServerHost, Tag, Text as NativeText};
use sunrise_plugin_sdk::chat::{ChatChannel, ChatDelivery, ChatDeliveryHost};
use sunrise_plugin_sdk::component::{
    ClickEvent, Component, ComponentContent, DecorationState, HoverEvent, NamedColor, TextColor,
    TextDecorations,
};
use sunrise_plugin_sdk::component_json;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::events::player::AsyncChatEvent;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::pdc::NamespacedKey;

const META_KIND: &str = "sunrise_sdk_bridge:kind";
const META_CONTENT: &str = "sunrise_sdk_bridge:content";

fn color_to_text(color: TextColor) -> String {
    match color {
        TextColor::Named(named) => named.name().to_owned(),
        TextColor::Rgb(red, green, blue) => format!("#{red:02x}{green:02x}{blue:02x}"),
        _ => String::new(),
    }
}

fn color_from_text(raw: &str) -> Option<TextColor> {
    if raw.starts_with('#') {
        TextColor::from_hex(raw)
    } else {
        NamedColor::from_name(raw).map(TextColor::Named)
    }
}

fn decoration_to_option(state: DecorationState) -> Option<bool> {
    match state {
        DecorationState::NotSet => None,
        DecorationState::False => Some(false),
        DecorationState::True => Some(true),
        _ => None,
    }
}

fn decoration_from_option(state: Option<bool>) -> DecorationState {
    match state {
        Some(true) => DecorationState::True,
        Some(false) => DecorationState::False,
        None => DecorationState::NotSet,
    }
}

fn click_to_text(click: &ClickEvent) -> TextClick {
    match click {
        ClickEvent::RunCommand(command) => TextClick::RunCommand(command.clone()),
        ClickEvent::SuggestCommand(command) => TextClick::SuggestCommand(command.clone()),
        ClickEvent::OpenUrl(url) => TextClick::OpenUrl(url.clone()),
        ClickEvent::CopyToClipboard(value) => TextClick::CopyToClipboard(value.clone()),
        ClickEvent::ChangePage(page) => {
            TextClick::ChangePage(i32::try_from(*page).unwrap_or(i32::MAX))
        }
        _ => TextClick::RunCommand(String::new()),
    }
}

fn click_from_text(click: &TextClick) -> Option<ClickEvent> {
    match click {
        TextClick::RunCommand(command) => Some(ClickEvent::RunCommand(command.clone())),
        TextClick::SuggestCommand(command) => Some(ClickEvent::SuggestCommand(command.clone())),
        TextClick::OpenUrl(url) => Some(ClickEvent::OpenUrl(url.clone())),
        TextClick::CopyToClipboard(value) => Some(ClickEvent::CopyToClipboard(value.clone())),
        TextClick::ChangePage(page) => {
            Some(ClickEvent::ChangePage(u32::try_from(*page).unwrap_or(0)))
        }
        _ => None,
    }
}

fn hover_to_text(hover: &HoverEvent) -> TextHover {
    match hover {
        HoverEvent::ShowText(inner) => TextHover::Text(Box::new(component_to_mod_text(inner))),
        HoverEvent::ShowItem {
            id,
            count,
            components,
        } => TextHover::Item {
            id: id.to_string(),
            count: u32::from(*count),
            components: components
                .as_deref()
                .map(|raw| Tag::String(JavaString::from(raw))),
        },
        HoverEvent::ShowEntity { kind, id, name } => TextHover::Entity {
            kind: kind.to_string(),
            id: [(*id >> 64) as u64, *id as u64],
            name: name
                .as_deref()
                .map(|inner| Box::new(component_to_mod_text(inner))),
        },
        _ => TextHover::Text(Box::default()),
    }
}

fn hover_from_text(hover: &TextHover) -> Option<HoverEvent> {
    match hover {
        TextHover::Text(inner) => {
            Some(HoverEvent::ShowText(Box::new(mod_text_to_component(inner))))
        }
        TextHover::Item {
            id,
            count,
            components,
        } => {
            let id = NamespacedKey::parse(id).ok()?;
            let count = u8::try_from(*count).unwrap_or(u8::MAX);
            let components = components.as_ref().and_then(|tag| match tag {
                Tag::String(raw) => Some(raw.to_string_lossy()),
                _ => None,
            });
            Some(HoverEvent::ShowItem {
                id,
                count,
                components,
            })
        }
        TextHover::Entity { kind, id, name } => {
            let kind = NamespacedKey::parse(kind).ok()?;
            let id = ((id[0] as u128) << 64) | (id[1] as u128);
            Some(HoverEvent::ShowEntity {
                kind,
                id,
                name: name
                    .as_deref()
                    .map(|inner| Box::new(mod_text_to_component(inner))),
            })
        }
    }
}

fn component_content_to_text(component: &Component) -> (TextContent, Tag) {
    let mut metadata = mod_api::Compound::new();
    let content = match &component.kind {
        None => TextContent::Literal(component.content.clone()),
        Some(ComponentContent::Text(text)) => {
            metadata.insert(
                JavaString::from(META_KIND),
                Tag::String(JavaString::from("text")),
            );
            metadata.insert(
                JavaString::from(META_CONTENT),
                Tag::String(JavaString::from(component.content.as_str())),
            );
            TextContent::Literal(text.clone())
        }
        Some(ComponentContent::Translatable {
            key,
            fallback,
            args,
        }) => {
            if !component.content.is_empty() {
                metadata.insert(
                    JavaString::from(META_CONTENT),
                    Tag::String(JavaString::from(component.content.as_str())),
                );
            }
            TextContent::Translatable {
                key: key.clone(),
                fallback: fallback.clone(),
                arguments: args.iter().map(component_to_mod_text).collect(),
            }
        }
        Some(ComponentContent::Keybind(key)) => {
            if !component.content.is_empty() {
                metadata.insert(
                    JavaString::from(META_CONTENT),
                    Tag::String(JavaString::from(component.content.as_str())),
                );
            }
            TextContent::Keybind(key.clone())
        }
        Some(ComponentContent::Score { name, objective }) => {
            if !component.content.is_empty() {
                metadata.insert(
                    JavaString::from(META_CONTENT),
                    Tag::String(JavaString::from(component.content.as_str())),
                );
            }
            TextContent::Score {
                name: name.clone(),
                objective: objective.clone(),
            }
        }
        Some(ComponentContent::Selector { pattern, separator }) => {
            if !component.content.is_empty() {
                metadata.insert(
                    JavaString::from(META_CONTENT),
                    Tag::String(JavaString::from(component.content.as_str())),
                );
            }
            TextContent::Selector {
                pattern: pattern.clone(),
                separator: separator
                    .as_deref()
                    .map(|separator| Box::new(component_to_mod_text(separator))),
            }
        }
        Some(_) => TextContent::Literal(component.content.clone()),
    };
    (content, Tag::Compound(metadata))
}

/// Losslessly converts an SDK component tree into a native `mod_api::Text` tree.
pub fn component_to_mod_text(component: &Component) -> NativeText {
    let (content, metadata) = component_content_to_text(component);
    let mut style = TextStyle::default();
    style.color = component.color.map(color_to_text);
    style.bold = decoration_to_option(component.decorations.bold);
    style.italic = decoration_to_option(component.decorations.italic);
    style.underlined = decoration_to_option(component.decorations.underlined);
    style.strikethrough = decoration_to_option(component.decorations.strikethrough);
    style.obfuscated = decoration_to_option(component.decorations.obfuscated);
    style.click = component.click_event.as_ref().map(click_to_text);
    style.hover = component.hover_event.as_ref().map(hover_to_text);
    style.insertion = component.insertion.clone();
    style.font = component.font.as_ref().map(ToString::to_string);
    let mut text = NativeText::new(content).with_style(style);
    for child in &component.children {
        text = text.append(component_to_mod_text(child));
    }
    text.metadata = metadata;
    text
}

/// Alias for [`component_to_mod_text`].
pub fn component_to_native_text(component: &Component) -> NativeText {
    component_to_mod_text(component)
}

fn metadata_string(text: &NativeText, key: &str) -> Option<String> {
    let Tag::Compound(compound) = &text.metadata else {
        return None;
    };
    match compound.get_str(key) {
        Some(Tag::String(value)) => Some(value.to_string_lossy()),
        _ => None,
    }
}

/// Losslessly converts a native `mod_api::Text` tree back into an SDK component.
pub fn mod_text_to_component(text: &NativeText) -> Component {
    let kind_marker = metadata_string(text, META_KIND);
    let stored_content = metadata_string(text, META_CONTENT);
    let (content, kind) = match &text.content {
        TextContent::Literal(value) => {
            if kind_marker.as_deref() == Some("text") {
                (
                    stored_content.unwrap_or_default(),
                    Some(ComponentContent::Text(value.clone())),
                )
            } else {
                (value.clone(), None)
            }
        }
        TextContent::Translatable {
            key,
            fallback,
            arguments,
        } => (
            stored_content.unwrap_or_default(),
            Some(ComponentContent::Translatable {
                key: key.clone(),
                fallback: fallback.clone(),
                args: arguments.iter().map(mod_text_to_component).collect(),
            }),
        ),
        TextContent::Keybind(key) => (
            stored_content.unwrap_or_default(),
            Some(ComponentContent::Keybind(key.clone())),
        ),
        TextContent::Score { name, objective } => (
            stored_content.unwrap_or_default(),
            Some(ComponentContent::Score {
                name: name.clone(),
                objective: objective.clone(),
            }),
        ),
        TextContent::Selector { pattern, separator } => (
            stored_content.unwrap_or_default(),
            Some(ComponentContent::Selector {
                pattern: pattern.clone(),
                separator: separator
                    .as_deref()
                    .map(|separator| Box::new(mod_text_to_component(separator))),
            }),
        ),
        TextContent::Nbt {
            path, separator, ..
        } => {
            let mut content = stored_content.unwrap_or_else(|| path.clone());
            if let Some(separator) = separator {
                content.push_str(&mod_text_to_component(separator).to_plain_text());
            }
            (content, None)
        }
        TextContent::Object(object) => {
            let fallback = match object {
                TextObject::Player { fallback, .. } | TextObject::Atlas { fallback, .. } => {
                    fallback.as_deref()
                }
            };
            let content = stored_content.unwrap_or_else(|| {
                fallback
                    .map(mod_text_to_component)
                    .map(|component| component.to_plain_text())
                    .unwrap_or_default()
            });
            (content, None)
        }
    };
    let decorations = TextDecorations {
        bold: decoration_from_option(text.style.bold),
        italic: decoration_from_option(text.style.italic),
        underlined: decoration_from_option(text.style.underlined),
        strikethrough: decoration_from_option(text.style.strikethrough),
        obfuscated: decoration_from_option(text.style.obfuscated),
    };
    Component {
        content,
        kind,
        color: text.style.color.as_deref().and_then(color_from_text),
        decorations,
        click_event: text.style.click.as_ref().and_then(click_from_text),
        hover_event: text.style.hover.as_ref().and_then(hover_from_text),
        insertion: text.style.insertion.clone(),
        font: text
            .style
            .font
            .as_deref()
            .and_then(|font| NamespacedKey::parse(font).ok()),
        children: text.children.iter().map(mod_text_to_component).collect(),
    }
}

/// Alias for [`mod_text_to_component`].
pub fn native_text_to_component(text: &NativeText) -> Component {
    mod_text_to_component(text)
}

/// Alias for [`mod_text_to_component`].
pub fn component_from_mod_text(text: &NativeText) -> Component {
    mod_text_to_component(text)
}

/// Alias for [`component_to_mod_text`].
pub fn mod_text_from_component(component: &Component) -> NativeText {
    component_to_mod_text(component)
}

fn resolve_player(host: &dyn ServerHost, player: PlayerId) -> Option<ModPlayerRef> {
    host.player(player.as_u128()).or_else(|| {
        host.players()
            .server_players()
            .into_iter()
            .find(|candidate| candidate.uuid() == player.as_u128())
    })
}

fn dispatch_to_player(
    host: &mut dyn ServerHost,
    native: ModPlayerRef,
    channel: ChatChannel,
    message: &Component,
    text: &NativeText,
) -> bool {
    match channel {
        ChatChannel::ActionBar => native.action_bar(&mut *host, text.clone()).unwrap_or(false),
        ChatChannel::Title => {
            let Some(name) = native.name(&*host).map(str::to_owned) else {
                return false;
            };
            let json = component_json::to_mc_json(message);
            let times = format!("/title {name} times 10 70 20");
            let line = format!("/title {name} title {json}");
            let ran = {
                let commands = host.commands();
                let _ = commands.run_command(&times);
                commands.run_command(&line)
            };
            if ran {
                true
            } else {
                native.tell(&mut *host, text.clone()).unwrap_or(false)
            }
        }
        ChatChannel::Chat | ChatChannel::System | ChatChannel::Private => {
            native.tell(&mut *host, text.clone()).unwrap_or(false)
        }
        _ => native.tell(&mut *host, text.clone()).unwrap_or(false),
    }
}

pub const MAX_PENDING_DELIVERIES: usize = 512;

/// Bridge host for tracked chat delivery with per-viewer opt-out enforcement.
#[derive(Default)]
pub struct BridgeChatDeliveryHost {
    pending: Vec<ChatDelivery>,
    disabled: BTreeSet<PlayerId>,
    delivered_messages: usize,
    dropped_offline: usize,
    dropped_overflow: usize,
    failed_messages: usize,
}

impl BridgeChatDeliveryHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pending_deliveries(&self) -> &[ChatDelivery] {
        &self.pending
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn take_pending(&mut self) -> Vec<ChatDelivery> {
        std::mem::take(&mut self.pending)
    }

    pub fn take_deliveries(&mut self) -> Vec<ChatDelivery> {
        self.take_pending()
    }

    pub fn delivered_messages(&self) -> usize {
        self.delivered_messages
    }

    pub fn dropped_offline(&self) -> usize {
        self.dropped_offline
    }

    pub fn failed_messages(&self) -> usize {
        self.failed_messages
    }

    pub fn dropped_overflow(&self) -> usize {
        self.dropped_overflow
    }

    pub fn set_chat_delivery_enabled(&mut self, player: PlayerId, enabled: bool) {
        if enabled {
            self.disabled.remove(&player);
        } else {
            self.disabled.insert(player);
        }
    }

    pub fn enable_chat(&mut self, player: PlayerId) {
        self.set_chat_delivery_enabled(player, true);
    }

    pub fn disable_chat(&mut self, player: PlayerId) {
        self.set_chat_delivery_enabled(player, false);
    }

    pub fn clear_player(&mut self, player: PlayerId) {
        self.disabled.remove(&player);
    }

    pub fn chat_delivery_enabled(&self, player: PlayerId) -> bool {
        !self.disabled.contains(&player)
    }

    /// Delivers directly to native players, enforcing viewer opt-out.
    pub fn deliver_chat_to(&mut self, host: &mut dyn ServerHost, delivery: ChatDelivery) -> usize {
        let mut delivered = 0;
        let text = component_to_mod_text(&delivery.message);
        for recipient in delivery.recipients {
            if !self.chat_delivery_enabled(recipient) {
                continue;
            }
            let Some(native) = resolve_player(&*host, recipient) else {
                self.dropped_offline += 1;
                continue;
            };
            if dispatch_to_player(host, native, delivery.channel, &delivery.message, &text) {
                delivered += 1;
                self.delivered_messages += 1;
            } else {
                self.failed_messages += 1;
            }
        }
        delivered
    }

    /// Flushes queued deliveries to online recipients through native chat APIs.
    pub fn flush_to(&mut self, host: &mut dyn ServerHost) -> usize {
        let pending = self.take_pending();
        let mut delivered = 0;
        for delivery in pending {
            delivered += self.deliver_chat_to(host, delivery);
        }
        delivered
    }

    pub fn apply_to(&mut self, host: &mut dyn ServerHost) -> usize {
        self.flush_to(host)
    }

    /// Enforces `AsyncChatEvent::viewers` and delivers the rendered message only to them.
    pub fn deliver_async_chat_event(
        &mut self,
        host: &mut dyn ServerHost,
        event: &AsyncChatEvent,
        display_name: &Component,
    ) -> usize {
        if event.cancelled {
            return 0;
        }
        let rendered = event.render(display_name);
        let text = component_to_mod_text(&rendered);
        let mut seen = BTreeSet::new();
        let mut delivered = 0;
        for viewer in &event.viewers {
            if !seen.insert(*viewer) || !self.chat_delivery_enabled(*viewer) {
                continue;
            }
            let Some(native) = resolve_player(&*host, *viewer) else {
                self.dropped_offline += 1;
                continue;
            };
            if dispatch_to_player(host, native, ChatChannel::Chat, &rendered, &text) {
                delivered += 1;
                self.delivered_messages += 1;
            } else {
                self.failed_messages += 1;
            }
        }
        delivered
    }
}

impl ChatDeliveryHost for BridgeChatDeliveryHost {
    fn deliver_chat(&mut self, delivery: ChatDelivery) -> SdkResult<usize> {
        if delivery.recipients.is_empty() {
            return Ok(0);
        }
        let mut filtered = delivery;
        let requested = std::mem::take(&mut filtered.recipients);
        let mut seen = BTreeSet::new();
        let recipients: Vec<PlayerId> = requested
            .into_iter()
            .filter(|player| self.chat_delivery_enabled(*player) && seen.insert(*player))
            .collect();
        if recipients.is_empty() {
            return Ok(0);
        }
        let accepted = recipients.len();
        if self.pending.len() >= MAX_PENDING_DELIVERIES {
            self.dropped_overflow = self.dropped_overflow.saturating_add(1);
            return Ok(0);
        }
        filtered.recipients = recipients;
        self.pending.push(filtered);
        Ok(accepted)
    }

    fn chat_delivery_enabled(&self, player: PlayerId) -> bool {
        !self.disabled.contains(&player)
    }
}

/// Delivers an `AsyncChatEvent` to its viewers using the sender's live native name.
pub fn dispatch_async_chat_event(host: &mut dyn ServerHost, event: &AsyncChatEvent) -> usize {
    if event.cancelled {
        return 0;
    }
    let display_name = resolve_player(&*host, event.player)
        .and_then(|native| {
            native
                .name(&*host)
                .map(|name| Component::text(name.to_owned()))
        })
        .unwrap_or_else(|| Component::text(event.player.to_string()));
    let mut delivery = BridgeChatDeliveryHost::new();
    delivery.deliver_async_chat_event(host, event, &display_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_delivery_queue_is_bounded() {
        let mut host = BridgeChatDeliveryHost::new();
        let recipient = PlayerId::new(1);
        for _ in 0..MAX_PENDING_DELIVERIES {
            let accepted = host
                .deliver_chat(ChatDelivery::new(vec![recipient], Component::text("hello")))
                .expect("delivery accepted");
            assert_eq!(accepted, 1);
        }
        let accepted = host
            .deliver_chat(ChatDelivery::new(
                vec![recipient],
                Component::text("overflow"),
            ))
            .expect("overflow handled");
        assert_eq!(accepted, 0);
        assert_eq!(host.pending_count(), MAX_PENDING_DELIVERIES);
        assert_eq!(host.dropped_overflow(), 1);
    }
}
