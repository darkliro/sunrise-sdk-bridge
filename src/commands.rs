//! Command registration bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};

use mod_api::__private::{
    CommandExecutor,
    game::{player_body_ref, player_ref},
    split_command_registration,
};
use mod_api::{
    DimensionKey, EntityRef, Incarnation, PermissionLevel, PlayerRecord,
    ServerHost as ModServerHost, WorldEpoch,
};
use sunrise_plugin_sdk::actor::{CommandActor, MessageSink, VecMessageSink};
use sunrise_plugin_sdk::brigadier::ArgumentType;
use sunrise_plugin_sdk::command::{ArgSpec, CommandContext, CommandHandler, CommandSpec};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef};
use sunrise_plugin_sdk::live_host::LiveServerHost;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::server::{CommandHost, ServerContext};
use sunrise_plugin_sdk::spatial::Location;

use crate::host::players::NativePlayerHandle;
use crate::host::worlds::world_id_for;
use crate::runtime::{BridgeRuntime, PluginManagerGuard};
use crate::{ActiveBridgeContext, BridgeState};

struct BridgeHost;

impl mod_api::Host for BridgeHost {}

impl mod_api::ServerHost for BridgeHost {}

mod_api::impl_host_areas!(BridgeHost);
mod_api::impl_server_host_areas!(BridgeHost);

fn dimension_for(world: &str) -> DimensionKey {
    match world {
        "minecraft:the_nether" | "the_nether" | "nether" => DimensionKey::NETHER,
        "minecraft:the_end" | "the_end" | "end" => DimensionKey::END,
        _ => DimensionKey::OVERWORLD,
    }
}

fn dimension_name(dimension: DimensionKey) -> &'static str {
    if dimension == DimensionKey::NETHER {
        "minecraft:the_nether"
    } else if dimension == DimensionKey::END {
        "minecraft:the_end"
    } else {
        "minecraft:overworld"
    }
}

struct CommandHostGuard<'a> {
    host: LiveServerHost,
    state: &'a mut BridgeState,
}

impl<'a> CommandHostGuard<'a> {
    fn new(mut host: LiveServerHost, state: &'a mut BridgeState) -> Self {
        std::mem::swap(CommandHost::commands_mut(&mut host), &mut state.commands);
        Self { host, state }
    }
}

impl Drop for CommandHostGuard<'_> {
    fn drop(&mut self) {
        std::mem::swap(
            CommandHost::commands_mut(&mut self.host),
            &mut self.state.commands,
        );
    }
}

struct CommandRestoreGuard<'a, T> {
    slot: &'a mut Vec<T>,
    remaining: std::vec::IntoIter<T>,
}

impl<T> Drop for CommandRestoreGuard<'_, T> {
    fn drop(&mut self) {
        self.slot.extend(self.remaining.by_ref());
    }
}

const BRIDGE_MOD_ID: &str = "sunrise-sdk-bridge";
const NATIVE_ADAPTED_DESCRIPTION: &str = "\0sunrise-sdk-bridge:native";

#[derive(Clone, Debug, PartialEq, Eq)]
enum NativeArgKind {
    Word,
    Text,
    Integer,
    Long,
    Number,
    Boolean,
    Player,
    Players,
    Entity,
    Entities,
    BlockPos,
    Vec2,
    Vec3,
    ColumnPos,
    Rotation,
    Id,
    Custom(String),
    Other(String),
}

#[derive(Clone, Debug)]
struct NativeArgDef {
    name: String,
    kind: NativeArgKind,
    required: bool,
    arg_type: Option<ArgumentType>,
}

impl NativeArgDef {
    fn spec(&self) -> ArgSpec {
        let spec = ArgSpec::new(self.name.clone(), self.required);
        match self.arg_type.clone() {
            Some(arg_type) => spec.with_type(arg_type),
            None => spec,
        }
    }
}

struct ParsedUsage {
    spec: CommandSpec,
    leaf_path: Vec<String>,
    args: Vec<NativeArgDef>,
}

fn parse_integer_type(kind: &str) -> ArgumentType {
    if let Some(rest) = kind
        .strip_prefix("integer(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let (min, max) = rest.split_once(',').unwrap_or((rest, ""));
        let min = min.trim().parse::<i32>().unwrap_or(i32::MIN);
        let max = max.trim().parse::<i32>().unwrap_or(i32::MAX);
        ArgumentType::Integer { min, max }
    } else {
        ArgumentType::Integer {
            min: i32::MIN,
            max: i32::MAX,
        }
    }
}

fn native_arg_kind(kind: &str) -> (NativeArgKind, Option<ArgumentType>) {
    if kind == "word" {
        (NativeArgKind::Word, Some(ArgumentType::Word))
    } else if kind == "string" {
        (NativeArgKind::Word, Some(ArgumentType::QuotedString))
    } else if kind == "text" {
        (NativeArgKind::Text, Some(ArgumentType::GreedyString))
    } else if kind == "integer" || kind.starts_with("integer(") {
        (NativeArgKind::Integer, Some(parse_integer_type(kind)))
    } else if kind == "long" || kind.starts_with("long(") {
        (NativeArgKind::Long, None)
    } else if kind == "number" {
        (
            NativeArgKind::Number,
            Some(ArgumentType::Double {
                min: f64::MIN,
                max: f64::MAX,
            }),
        )
    } else if kind == "boolean" {
        (NativeArgKind::Boolean, Some(ArgumentType::Bool))
    } else if kind == "player" {
        (NativeArgKind::Player, Some(ArgumentType::EntitySelector))
    } else if kind == "players" {
        (NativeArgKind::Players, Some(ArgumentType::EntitySelector))
    } else if kind == "entity" {
        (NativeArgKind::Entity, Some(ArgumentType::EntitySelector))
    } else if kind == "entities" {
        (NativeArgKind::Entities, Some(ArgumentType::EntitySelector))
    } else if kind == "block_pos" {
        (NativeArgKind::BlockPos, Some(ArgumentType::BlockPosition))
    } else if kind == "vec3" {
        (NativeArgKind::Vec3, Some(ArgumentType::BlockPosition))
    } else if kind == "vec2" {
        (NativeArgKind::Vec2, None)
    } else if kind == "column_pos" {
        (NativeArgKind::ColumnPos, None)
    } else if kind == "rotation" {
        (NativeArgKind::Rotation, None)
    } else if kind == "id" || kind == "mod_id" {
        (NativeArgKind::Id, Some(ArgumentType::Word))
    } else if kind.starts_with("resource") {
        (NativeArgKind::Word, Some(ArgumentType::Word))
    } else if kind.contains(':') {
        (NativeArgKind::Custom(kind.to_owned()), None)
    } else {
        (NativeArgKind::Other(kind.to_owned()), None)
    }
}

fn parse_arg_token(token: &str) -> Option<(String, NativeArgKind, bool, Option<ArgumentType>)> {
    let (required, inner) =
        if let Some(inner) = token.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
            (true, inner)
        } else {
            let inner = token.strip_prefix('[').and_then(|t| t.strip_suffix(']'))?;
            (false, inner)
        };
    let (name, kind) = inner.split_once(':').unwrap_or((inner, "word"));
    if name.is_empty() {
        return None;
    }
    let (native_kind, arg_type) = native_arg_kind(kind);
    Some((name.to_owned(), native_kind, required, arg_type))
}

fn parse_usage(command: &mod_api::Command) -> ParsedUsage {
    let usage = command.usage.trim().trim_start_matches('/');
    let mut tokens = usage.split_whitespace();
    let root = tokens.next().unwrap_or("command").to_owned();
    let mut leaf_path = vec![root.clone()];
    let mut args = Vec::new();
    for token in tokens {
        if let Some((name, kind, required, arg_type)) = parse_arg_token(token) {
            args.push(NativeArgDef {
                name,
                kind,
                required,
                arg_type,
            });
        } else if args.is_empty() {
            leaf_path.push(token.to_owned());
        }
    }
    let mut spec = CommandSpec::new(&root)
        .usage(command.usage.clone())
        .description(NATIVE_ADAPTED_DESCRIPTION);
    if leaf_path.len() == 1 {
        for arg in &args {
            spec = spec.arg(arg.spec());
        }
    } else {
        let mut tail = CommandSpec::new(leaf_path.last().cloned().unwrap_or_default());
        for arg in &args {
            tail = tail.arg(arg.spec());
        }
        for literal in leaf_path[1..leaf_path.len() - 1].iter().rev() {
            tail = CommandSpec::new(literal.clone()).subcommand(tail);
        }
        spec = spec.subcommand(tail);
    }
    ParsedUsage {
        spec,
        leaf_path,
        args,
    }
}

fn arg_usage(arg: &ArgSpec) -> String {
    let mut usage = String::new();
    usage.push(if arg.required { '<' } else { '[' });
    usage.push_str(&arg.name);
    if let Some(arg_type) = &arg.arg_type
        && let Some(kind) = sdk_type_kind(arg_type)
    {
        usage.push(':');
        usage.push_str(&kind);
    }
    usage.push(if arg.required { '>' } else { ']' });
    usage
}

fn sdk_type_kind(arg_type: &ArgumentType) -> Option<String> {
    Some(match arg_type {
        ArgumentType::Bool => "boolean".to_owned(),
        ArgumentType::Integer { min, max } => {
            if *min == i32::MIN && *max == i32::MAX {
                "integer".to_owned()
            } else {
                let min = if *min == i32::MIN {
                    String::new()
                } else {
                    min.to_string()
                };
                let max = if *max == i32::MAX {
                    String::new()
                } else {
                    max.to_string()
                };
                format!("integer({min},{max})")
            }
        }
        ArgumentType::Float { .. } | ArgumentType::Double { .. } => "number".to_owned(),
        ArgumentType::Word => "word".to_owned(),
        ArgumentType::QuotedString => "string".to_owned(),
        ArgumentType::GreedyString => "text".to_owned(),
        ArgumentType::EntitySelector => "entity".to_owned(),
        ArgumentType::BlockPosition => "block_pos".to_owned(),
        ArgumentType::Angle => "number".to_owned(),
        ArgumentType::GameMode => "word".to_owned(),
        ArgumentType::NamespacedKey => "id".to_owned(),
        ArgumentType::TimeTicks => "integer".to_owned(),
        ArgumentType::Color => "word".to_owned(),
        _ => return None,
    })
}

fn find_arg<'a>(spec: &'a CommandSpec, name: &str) -> Option<&'a ArgSpec> {
    spec.args
        .iter()
        .find(|arg| arg.name == name)
        .or_else(|| spec.subcommands.iter().find_map(|sub| find_arg(sub, name)))
}

fn augment_usage(usage: &str, spec: &CommandSpec) -> String {
    let mut out = Vec::new();
    for token in usage.trim_start_matches('/').split_whitespace() {
        let augmented = if token.starts_with('<') || token.starts_with('[') {
            let open = token.chars().next().unwrap_or('<');
            let close = if open == '<' { '>' } else { ']' };
            if let Some(body) = token
                .strip_prefix(open)
                .and_then(|body| body.strip_suffix(close))
            {
                if !body.contains(':') {
                    if let Some(arg) = find_arg(spec, body) {
                        if let Some(kind) = arg.arg_type.as_ref().and_then(sdk_type_kind) {
                            format!("{open}{body}:{kind}{close}")
                        } else {
                            token.to_owned()
                        }
                    } else {
                        token.to_owned()
                    }
                } else {
                    token.to_owned()
                }
            } else {
                token.to_owned()
            }
        } else {
            token.to_owned()
        };
        out.push(augmented);
    }
    out.join(" ")
}

fn format_node_usage(base: &str, spec: &CommandSpec) -> String {
    let mut usage = base.to_owned();
    for arg in &spec.args {
        usage.push(' ');
        usage.push_str(&arg_usage(arg));
    }
    usage
}

fn push_exported_usage(out: &mut Vec<String>, usage: String) {
    if !out.contains(&usage) {
        out.push(usage);
    }
}

fn collect_usages(
    spec: &CommandSpec,
    parent_literals: &[String],
    is_root: bool,
    out: &mut Vec<String>,
) {
    let mut names = vec![spec.name.clone()];
    names.extend(spec.aliases.iter().cloned());
    let literal_paths: Vec<String> = if parent_literals.is_empty() {
        names
    } else {
        let mut paths = Vec::new();
        for parent in parent_literals {
            for name in &names {
                paths.push(format!("{parent} {name}"));
            }
        }
        paths
    };
    let executable = !spec.args.is_empty() || spec.subcommands.is_empty();
    for (index, literal) in literal_paths.iter().enumerate() {
        let explicit = is_root && index == 0 && !spec.usage.is_empty();
        if executable || explicit {
            let usage = if explicit {
                augment_usage(&spec.usage, spec)
            } else {
                format_node_usage(literal, spec)
            };
            push_exported_usage(out, usage);
        }
    }
    for sub in &spec.subcommands {
        collect_usages(sub, &literal_paths, false, out);
    }
}

fn exported_usages(spec: &CommandSpec) -> Vec<String> {
    let mut out = Vec::new();
    collect_usages(spec, &[], true, &mut out);
    out
}

fn quote_argument(value: &str) -> String {
    if value.is_empty()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch == '"' || ch == '\'')
    {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

fn sdk_player_name(handle: NativePlayerHandle, host: &dyn ModServerHost) -> String {
    let player = handle.to_sdk(host);
    if player.name.is_empty() {
        format!("{:032x}", player.id.as_u128())
    } else {
        player.name
    }
}

fn native_argument_text(host: &dyn ModServerHost, argument: &mod_api::CommandArgument) -> String {
    use mod_api::CommandArgumentValue as Value;
    match &argument.value {
        Value::String(value) => quote_argument(value),
        Value::Integer(value) => value.to_string(),
        Value::Long(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Boolean(value) => value.to_string(),
        Value::Player(player) => {
            quote_argument(&sdk_player_name(NativePlayerHandle::new(*player), host))
        }
        Value::Players(players) => match players.first() {
            Some(player) => {
                quote_argument(&sdk_player_name(NativePlayerHandle::new(*player), host))
            }
            None => "@a".to_owned(),
        },
        Value::Entity(_) | Value::Entities(_) => "@e".to_owned(),
        Value::BlockPos([x, y, z]) => format!("{x} {y} {z}"),
        Value::Vec3([x, y, z]) => format!("{x} {y} {z}"),
        Value::Vec2([x, z]) => format!("{x} {z}"),
        Value::ColumnPos([x, z]) => format!("{x} {z}"),
        Value::Rotation([yaw, pitch]) => format!("{yaw} {pitch}"),
        Value::Custom { value, .. } => quote_argument(value),
        _ => format!("{:?}", argument.value),
    }
}

fn command_actor(
    host: &dyn ModServerHost,
    source: &mod_api::CommandSource,
    invocation: &mod_api::CommandInvocation,
) -> Result<(CommandActor, Option<PlayerId>), String> {
    match source {
        mod_api::CommandSource::Console { .. } => Ok((CommandActor::console(), None)),
        mod_api::CommandSource::Player { player, .. } => {
            let player = *player;
            let id = PlayerId::new(player.uuid());
            let handle = NativePlayerHandle::resolve(host, id)
                .unwrap_or_else(|| NativePlayerHandle::new(player));
            let mut sdk_player = handle.to_sdk(host);
            if sdk_player.name.is_empty() {
                sdk_player.name = format!("{:032x}", sdk_player.id.as_u128());
            }
            let location = Location::new(
                world_id_for(dimension_name(invocation.dimension)),
                invocation.position[0],
                invocation.position[1],
                invocation.position[2],
                invocation.rotation[0],
                invocation.rotation[1],
            );
            Ok((CommandActor::player(sdk_player, Some(location)), Some(id)))
        }
        _ => Err("unsupported command source".to_owned()),
    }
}

fn native_permission_level(
    host: &dyn ModServerHost,
    source: &mod_api::CommandSource,
) -> Option<PermissionLevel> {
    let mod_api::CommandSource::Player { player, .. } = source else {
        return None;
    };
    let handle = NativePlayerHandle::resolve(host, PlayerId::new(player.uuid()))
        .unwrap_or_else(|| NativePlayerHandle::new(*player));
    let host_ref: &dyn mod_api::Host = host;
    handle
        .player()
        .permission_level(host_ref)
        .map(|level| PermissionLevel::from_level(i32::from(level)))
}

fn export_sdk_command(weak: Weak<BridgeRuntime>, usage: String) -> mod_api::CommandRegistration {
    mod_api::Command::new(&usage).executes(move |host, source, invocation| {
        let (actor, permission_player) = match command_actor(&*host, source, invocation) {
            Ok(actor) => actor,
            Err(message) => return Err(Box::new(mod_api::Text::literal(message))),
        };
        let native_level = permission_player.and_then(|_| native_permission_level(&*host, source));
        let mut line = invocation.literals.join(" ");
        for argument in &invocation.arguments {
            let text = native_argument_text(&*host, argument);
            if !text.is_empty() {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(&text);
            }
        }
        let runtime = match weak.upgrade() {
            Some(runtime) => runtime,
            None => return Err(Box::new(mod_api::Text::literal("bridge unavailable"))),
        };
        let mut state = runtime.state();
        let mut guard = CommandHostGuard::new(LiveServerHost::new(), &mut state);
        let CommandHostGuard { host: live, state } = &mut guard;
        let dispatcher = live.commands();
        let mut ctx = ActiveBridgeContext::new(host, state);
        let previous_permission = match (permission_player, native_level) {
            (Some(id), Some(level)) => {
                let previous = ctx.state.aux.permissions.native_op_level(id);
                ctx.state.aux.permissions.sync_native_op_level(id, level);
                Some((id, previous))
            }
            _ => None,
        };
        let mut sink = VecMessageSink::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            dispatcher.dispatch(&actor, &mut ctx, &line, &mut sink)
        }));
        if let Some((id, previous)) = previous_permission {
            match previous {
                Some(level) => ctx.state.aux.permissions.sync_native_op_level(id, level),
                None => ctx.state.aux.permissions.clear_native_op_level(id),
            }
        }
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(_) => {
                return Err(Box::new(mod_api::Text::literal(
                    "plugin panicked during command execution",
                )));
            }
        };
        match outcome {
            Ok(CommandResult::Ok(Some(code))) => Ok(code.parse::<i32>().unwrap_or(0)),
            Ok(CommandResult::Ok(None)) => Ok(0),
            Ok(CommandResult::Error(message)) => Err(Box::new(mod_api::Text::literal(message))),
            Ok(other) => Err(Box::new(mod_api::Text::literal(format!("{other:?}")))),
            Err(err) => Err(Box::new(mod_api::Text::literal(err.to_string()))),
        }
    })
}

fn fake_native_entity() -> EntityRef {
    EntityRef::new(
        WorldEpoch::new(0),
        mod_api::EntityId::new(1).expect("nonzero fake entity id"),
        Incarnation::new(1).expect("nonzero fake incarnation"),
    )
}

fn fake_native_player(id: PlayerId) -> mod_api::PlayerRef {
    player_ref(
        WorldEpoch::new(0),
        PlayerRecord::new(1).expect("nonzero fake player record"),
        id.as_u128(),
    )
}

fn fake_native_body(id: PlayerId) -> mod_api::PlayerBodyRef {
    let entity = fake_native_entity();
    player_body_ref(fake_native_player(id), entity.id(), entity.incarnation())
}

fn resolve_native_player(
    token: &str,
    server: &dyn ServerContext,
    actor: &CommandActor,
) -> Option<mod_api::PlayerRef> {
    let player = if token.starts_with('@') {
        if token == "@s" || token == "@p" {
            actor
                .player_ref()
                .cloned()
                .or_else(|| server.online_players().into_iter().next())
        } else {
            server.online_players().into_iter().next()
        }
    } else {
        server
            .online_players()
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(token))
            .or_else(|| {
                server
                    .player_by_name(token)
                    .map(|id| PlayerRef::new(id, token))
            })
    };
    player.map(|player| fake_native_player(player.id))
}

fn parse_axis(token: &str, origin: f64) -> f64 {
    if let Some(rest) = token.strip_prefix('~') {
        if rest.is_empty() {
            origin
        } else {
            origin + rest.parse::<f64>().unwrap_or(0.0)
        }
    } else if let Some(rest) = token.strip_prefix('^') {
        if rest.is_empty() {
            0.0
        } else {
            rest.parse::<f64>().unwrap_or(0.0)
        }
    } else {
        token.parse::<f64>().unwrap_or(0.0)
    }
}

fn next_token<'a>(tokens: &'a [String], index: &mut usize) -> Option<&'a str> {
    let token = tokens.get(*index)?;
    *index += 1;
    Some(token.as_str())
}

fn parse_native_argument_value(
    def: &NativeArgDef,
    tokens: &[String],
    index: &mut usize,
    origin: [f64; 3],
    server: &dyn ServerContext,
    actor: &CommandActor,
) -> mod_api::CommandArgument {
    use mod_api::CommandArgumentValue as Value;
    let value = match &def.kind {
        NativeArgKind::Word | NativeArgKind::Other(_) => next_token(tokens, index)
            .map(|token| Value::String(token.to_owned()))
            .unwrap_or_else(|| Value::String(String::new())),
        NativeArgKind::Text => {
            let rest = tokens.get(*index..).unwrap_or(&[]).join(" ");
            *index = tokens.len();
            Value::String(rest)
        }
        NativeArgKind::Integer => {
            match next_token(tokens, index).and_then(|token| token.parse::<i32>().ok()) {
                Some(value) => Value::Integer(value),
                None => Value::String(
                    tokens
                        .get(index.saturating_sub(1))
                        .cloned()
                        .unwrap_or_default(),
                ),
            }
        }
        NativeArgKind::Long => {
            match next_token(tokens, index).and_then(|token| token.parse::<i64>().ok()) {
                Some(value) => Value::Long(value),
                None => Value::String(
                    tokens
                        .get(index.saturating_sub(1))
                        .cloned()
                        .unwrap_or_default(),
                ),
            }
        }
        NativeArgKind::Number => {
            match next_token(tokens, index).and_then(|token| token.parse::<f64>().ok()) {
                Some(value) => Value::Number(value),
                None => Value::String(
                    tokens
                        .get(index.saturating_sub(1))
                        .cloned()
                        .unwrap_or_default(),
                ),
            }
        }
        NativeArgKind::Boolean => {
            match next_token(tokens, index).and_then(|token| token.parse::<bool>().ok()) {
                Some(value) => Value::Boolean(value),
                None => Value::String(
                    tokens
                        .get(index.saturating_sub(1))
                        .cloned()
                        .unwrap_or_default(),
                ),
            }
        }
        NativeArgKind::Player => match next_token(tokens, index) {
            Some(token) => match resolve_native_player(token, server, actor) {
                Some(player) => Value::Player(player),
                None => Value::String(token.to_owned()),
            },
            None => Value::String(String::new()),
        },
        NativeArgKind::Players => match next_token(tokens, index) {
            Some(token) => match resolve_native_player(token, server, actor) {
                Some(player) => Value::Players(vec![player]),
                None => Value::String(token.to_owned()),
            },
            None => Value::String(String::new()),
        },
        NativeArgKind::Entity => match next_token(tokens, index) {
            Some(token) => match resolve_native_player(token, server, actor) {
                Some(_) => Value::Entity(fake_native_entity()),
                None => Value::String(token.to_owned()),
            },
            None => Value::String(String::new()),
        },
        NativeArgKind::Entities => match next_token(tokens, index) {
            Some(token) => match resolve_native_player(token, server, actor) {
                Some(_) => Value::Entities(vec![fake_native_entity()]),
                None => Value::String(token.to_owned()),
            },
            None => Value::String(String::new()),
        },
        NativeArgKind::BlockPos => {
            let x = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[0]))
                .unwrap_or(origin[0]);
            let y = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[1]))
                .unwrap_or(origin[1]);
            let z = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[2]))
                .unwrap_or(origin[2]);
            Value::BlockPos([x.floor() as i32, y.floor() as i32, z.floor() as i32])
        }
        NativeArgKind::Vec3 => {
            let x = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[0]))
                .unwrap_or(origin[0]);
            let y = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[1]))
                .unwrap_or(origin[1]);
            let z = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[2]))
                .unwrap_or(origin[2]);
            Value::Vec3([x, y, z])
        }
        NativeArgKind::Vec2 | NativeArgKind::ColumnPos => {
            let x = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[0]))
                .unwrap_or(origin[0]);
            let z = next_token(tokens, index)
                .map(|token| parse_axis(token, origin[2]))
                .unwrap_or(origin[2]);
            if def.kind == NativeArgKind::Vec2 {
                Value::Vec2([x as f32, z as f32])
            } else {
                Value::ColumnPos([x.floor() as i32, z.floor() as i32])
            }
        }
        NativeArgKind::Rotation => {
            let yaw = next_token(tokens, index)
                .map(|token| parse_axis(token, 0.0))
                .unwrap_or(0.0);
            let pitch = next_token(tokens, index)
                .map(|token| parse_axis(token, 0.0))
                .unwrap_or(0.0);
            Value::Rotation([yaw as f32, pitch as f32])
        }
        NativeArgKind::Id => match next_token(tokens, index) {
            Some(token) => Value::String(token.to_owned()),
            None => Value::String(String::new()),
        },
        NativeArgKind::Custom(kind) => {
            let value = next_token(tokens, index).unwrap_or("").to_owned();
            Value::Custom {
                kind: kind.clone(),
                value,
            }
        }
    };
    mod_api::CommandArgument::new(def.name.clone(), value)
}

pub(crate) fn adapt_command(
    ctx: &mut ActiveBridgeContext<'_>,
    mod_id: &'static str,
    command: mod_api::Command,
    executor: Arc<CommandExecutor>,
) -> Result<(), String> {
    let parsed = parse_usage(&command);
    let spec = parsed.spec;
    let arg_defs = parsed.args;
    let leaf_path = parsed.leaf_path;
    let native_levels = ctx.state.aux.permissions.native_levels_handle();
    let executor_for_sdk = Arc::clone(&executor);
    let handler: CommandHandler = Box::new(
        move |cmd_ctx: &CommandContext<'_>,
              server: &mut dyn ServerContext,
              _sink: &mut dyn MessageSink| {
            let (source, dimension, position, rotation, acting_player) = match cmd_ctx.actor {
                CommandActor::Console => (
                    mod_api::CommandSource::Console {
                        permission: PermissionLevel::Owners,
                    },
                    DimensionKey::OVERWORLD,
                    [0.0, 0.0, 0.0],
                    [0.0, 0.0],
                    None,
                ),
                CommandActor::Player { player, location } => {
                    let native_level = native_levels.get(player.id);
                    let mut permission = native_level.unwrap_or(PermissionLevel::All);
                    let mut resolved_location = (*location).clone();
                    let _ = server.with_player(player.id, &mut |view| {
                        resolved_location = Some(view.location());
                        if native_level.is_none() && view.is_op() {
                            permission = PermissionLevel::Gamemasters;
                        } else if native_level.is_none() && view.has_permission("") {
                            permission = PermissionLevel::Moderators;
                        }
                    });
                    let native_player = fake_native_player(player.id);
                    let native_body = fake_native_body(player.id);
                    let resolved_location = resolved_location.as_ref().or(location.as_ref());
                    let (dimension, position, rotation) = match resolved_location {
                        Some(location) => (
                            dimension_for(location.world.as_str()),
                            [location.x, location.y, location.z],
                            [location.yaw, location.pitch],
                        ),
                        None => (DimensionKey::OVERWORLD, [0.0, 0.0, 0.0], [0.0, 0.0]),
                    };
                    (
                        mod_api::CommandSource::Player {
                            player: native_player,
                            permission,
                        },
                        dimension,
                        position,
                        rotation,
                        Some(native_body),
                    )
                }
                _ => return CommandResult::Error("unsupported command source".to_owned()),
            };
            let origin = match cmd_ctx.actor.location() {
                Some(location) => [location.x, location.y, location.z],
                None => [0.0, 0.0, 0.0],
            };
            let mut token_index = 0usize;
            if leaf_path.len() > 1 {
                for literal in &leaf_path[1..] {
                    if cmd_ctx
                        .args
                        .get(token_index)
                        .is_some_and(|token| token.eq_ignore_ascii_case(literal))
                    {
                        token_index += 1;
                    }
                }
            }
            let mut arguments = Vec::with_capacity(arg_defs.len());
            for def in &arg_defs {
                if token_index >= cmd_ctx.args.len() {
                    break;
                }
                arguments.push(parse_native_argument_value(
                    def,
                    cmd_ctx.args,
                    &mut token_index,
                    origin,
                    &*server,
                    cmd_ctx.actor,
                ));
            }
            let mut literals = leaf_path.clone();
            if let Some(first) = literals.first_mut() {
                *first = cmd_ctx.label.to_owned();
            }
            let mut invocation =
                mod_api::CommandInvocation::new(literals, arguments, dimension, position, rotation);
            if let Some(player) = acting_player {
                invocation = invocation.with_player(player);
            }
            let mut host = BridgeHost;
            match catch_unwind(AssertUnwindSafe(|| {
                executor_for_sdk(&mut host, &source, &invocation)
            })) {
                Ok(Ok(code)) => CommandResult::Ok(Some(code.to_string())),
                Ok(Err(_)) => CommandResult::Error("native command failed".to_owned()),
                Err(_) => CommandResult::Error(format!(
                    "plugin {mod_id} panicked during command execution"
                )),
            }
        },
    );

    let mut guard = CommandHostGuard::new(LiveServerHost::new(), &mut *ctx.state);
    let outcome = {
        let mut plugin_ctx = guard.host.plugin_context(mod_id);
        plugin_ctx.register_command(spec, handler)
    };
    drop(guard);
    outcome.map_err(|err| err.to_string())
}

fn snapshot_sdk_specs(state: &BridgeState) -> Vec<CommandSpec> {
    state
        .commands
        .registered_specs()
        .into_iter()
        .filter(|spec| spec.description != NATIVE_ADAPTED_DESCRIPTION)
        .collect()
}

pub fn refresh_commands(ctx: &mut ActiveBridgeContext<'_>) {
    ctx.state.sdk_commands_snapshotted = false;
    ctx.state.sdk_commands.clear();
}

pub fn register_commands(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::RegisterCommandsEvent<'_>,
) {
    if !ctx.state.booted {
        ctx.state.booted = true;
        let mut guard = PluginManagerGuard::take(ctx);
        let PluginManagerGuard {
            ctx: inner_ctx,
            plugins,
        } = &mut guard;
        if let Some(plugins) = plugins.as_mut() {
            let _ = plugins.enable_all(&mut **inner_ctx);
        }
    }
    let _ = ctx.state.sdk_commands_snapshotted;
    ctx.state.sdk_commands_snapshotted = true;
    let sdk_specs = snapshot_sdk_specs(ctx.state);
    ctx.state.sdk_commands = sdk_specs.clone();
    let runtime_weak = ctx.runtime.as_ref().map(Weak::clone);
    let entries = std::mem::take(&mut *event.commands);
    let mut guard = CommandRestoreGuard {
        slot: &mut *event.commands,
        remaining: entries.into_iter(),
    };
    for entry in guard.remaining.by_ref() {
        let (descriptor, executor) = split_command_registration(entry);
        let executor_for_native = Arc::clone(&executor);
        let rebuilt =
            descriptor
                .clone()
                .executes(move |host, source, invocation| {
                    match catch_unwind(AssertUnwindSafe(|| {
                        executor_for_native(host, source, invocation)
                    })) {
                        Ok(result) => result,
                        Err(_) => Err(Box::new(mod_api::Text::literal(format!(
                            "plugin {BRIDGE_MOD_ID} panicked in command"
                        )))),
                    }
                });
        if adapt_command(ctx, BRIDGE_MOD_ID, descriptor, executor).is_ok() {
            guard.slot.push(rebuilt);
        }
    }
    if let Some(weak) = runtime_weak {
        for spec in &sdk_specs {
            for usage in exported_usages(spec) {
                guard.slot.push(export_sdk_command(weak.clone(), usage));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BridgeState;

    struct TestHost;

    impl mod_api::Host for TestHost {}

    impl mod_api::ServerHost for TestHost {}

    mod_api::impl_host_areas!(TestHost);
    mod_api::impl_server_host_areas!(TestHost);

    #[test]
    fn native_command_is_adapted_into_sdk_dispatcher() {
        let mut state = BridgeState::default();
        let mut host = TestHost;
        let mut ctx = ActiveBridgeContext::new(&mut host, &mut state);
        let registration =
            mod_api::Command::new("ping").executes(|_, _, _| Ok::<i32, Box<mod_api::Text>>(0));
        let (command, executor) = split_command_registration(registration);
        adapt_command(&mut ctx, "demo", command, executor).unwrap();
        assert_eq!(ctx.state.commands.command_count(), 1);
    }

    #[test]
    fn sdk_command_exports_and_executes_without_duplicating_native_commands() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use mod_api::testing::FakeHost;

        let bridge = crate::BridgeMod::new();
        let handle = bridge.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        {
            let mut state = handle.state();
            let live = LiveServerHost::new();
            let mut guard = CommandHostGuard::new(live, &mut state);
            let mut plugin_ctx = guard.host.plugin_context("demo");
            let hits_for_handler = Arc::clone(&hits);
            plugin_ctx
                .register_command(
                    CommandSpec::new("sdkcmd")
                        .usage("sdkcmd <value>")
                        .arg(ArgSpec::required("value")),
                    Box::new(move |_ctx, _server, _sink| {
                        hits_for_handler.fetch_add(1, Ordering::SeqCst);
                        CommandResult::Ok(Some("7".to_owned()))
                    }),
                )
                .unwrap();
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "sunrise-sdk-bridge",
            Box::new(bridge),
        )]
        .into();
        mod_api::testing::with_mods(mods, || {
            let mut host = FakeHost::new();
            let mut commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
            mod_api::dispatch_register_commands(&mut host, &mut commands);
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0].mod_id, BRIDGE_MOD_ID);
            let (command, executor) = split_command_registration(commands.remove(0).answer);
            assert_eq!(command.usage, "sdkcmd <value>");
            let invocation = mod_api::CommandInvocation::new(
                vec!["sdkcmd".to_owned()],
                vec![mod_api::CommandArgument::new(
                    "value".to_owned(),
                    mod_api::CommandArgumentValue::String("hi".to_owned()),
                )],
                DimensionKey::OVERWORLD,
                [0.0, 0.0, 0.0],
                [0.0, 0.0],
            );
            let source = mod_api::CommandSource::Console {
                permission: PermissionLevel::Owners,
            };
            assert_eq!(executor(&mut host, &source, &invocation).unwrap(), 7);
            assert_eq!(hits.load(Ordering::SeqCst), 1);

            {
                let mut state = handle.state();
                let mut fake = FakeHost::new();
                let mut ctx = ActiveBridgeContext::new(&mut fake, &mut state);
                let native = mod_api::Command::new("nativecmd")
                    .executes(|_, _, _| Ok::<i32, Box<mod_api::Text>>(0));
                let (descriptor, native_executor) = split_command_registration(native);
                adapt_command(&mut ctx, BRIDGE_MOD_ID, descriptor, native_executor).unwrap();
            }

            let mut commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
            mod_api::dispatch_register_commands(&mut host, &mut commands);
            assert_eq!(commands.len(), 1);
            let (command, _) = split_command_registration(commands.remove(0).answer);
            assert_eq!(command.usage, "sdkcmd <value>");
            assert_eq!(hits.load(Ordering::SeqCst), 1);
        });
    }
}
