//! Actor provenance host with explicit default-deny classification.

use std::collections::{BTreeSet, HashMap};

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::events::ActionSource;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::provenance::{ActorProvenance, ActorProvenanceHost};

/// Classification result for a player-like actor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeActorKind {
    Player(PlayerId),
    FakePlayer {
        name: String,
        owner: Option<PlayerId>,
    },
    Machine {
        id: String,
        owner: Option<PlayerId>,
    },
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub struct BridgeActorProvenanceHost {
    current: Option<ActorProvenance>,
    entities: HashMap<EntityId, ActorProvenance>,
    known_players: BTreeSet<PlayerId>,
    fake_players_by_uuid: HashMap<PlayerId, (String, Option<PlayerId>)>,
    fake_player_names: HashMap<String, Option<PlayerId>>,
    fake_player_patterns: Vec<(String, Option<PlayerId>)>,
    machines_by_uuid: HashMap<PlayerId, (String, Option<PlayerId>)>,
    machines_by_id: HashMap<String, Option<PlayerId>>,
    machine_patterns: Vec<(String, Option<PlayerId>)>,
}

impl BridgeActorProvenanceHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_player(&mut self, id: PlayerId) -> &mut Self {
        self.known_players.insert(id);
        self
    }

    pub fn register_known_player(&mut self, id: PlayerId) -> &mut Self {
        self.register_player(id)
    }

    pub fn register_fake_player(
        &mut self,
        id: PlayerId,
        name: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        let name = name.into();
        self.fake_player_names.insert(name.clone(), owner);
        self.fake_players_by_uuid.insert(id, (name, owner));
        self
    }

    pub fn register_fake_player_name(
        &mut self,
        name: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        self.fake_player_names.insert(name.into(), owner);
        self
    }

    pub fn register_fake_player_pattern(
        &mut self,
        pattern: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        self.fake_player_patterns.push((pattern.into(), owner));
        self
    }

    pub fn register_machine(
        &mut self,
        id: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        self.machines_by_id.insert(id.into(), owner);
        self
    }

    pub fn register_machine_pattern(
        &mut self,
        pattern: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        self.machine_patterns.push((pattern.into(), owner));
        self
    }

    pub fn register_machine_uuid(
        &mut self,
        id: PlayerId,
        machine_id: impl Into<String>,
        owner: Option<PlayerId>,
    ) -> &mut Self {
        let machine_id = machine_id.into();
        self.machines_by_id.insert(machine_id.clone(), owner);
        self.machines_by_uuid.insert(id, (machine_id, owner));
        self
    }

    pub fn classify_player(&self, id: PlayerId) -> BridgeActorKind {
        if let Some((name, owner)) = self.fake_players_by_uuid.get(&id) {
            return BridgeActorKind::FakePlayer {
                name: name.clone(),
                owner: *owner,
            };
        }
        if let Some((machine, owner)) = self.machines_by_uuid.get(&id) {
            return BridgeActorKind::Machine {
                id: machine.clone(),
                owner: *owner,
            };
        }
        if self.known_players.contains(&id) {
            BridgeActorKind::Player(id)
        } else {
            BridgeActorKind::Unknown
        }
    }

    pub fn classify_player_name(&self, id: PlayerId, name: &str) -> BridgeActorKind {
        if let Some(owner) = self.fake_player_names.get(name) {
            return BridgeActorKind::FakePlayer {
                name: name.to_owned(),
                owner: *owner,
            };
        }
        if let Some((pattern, owner)) = self
            .fake_player_patterns
            .iter()
            .find(|(pattern, _)| pattern_matches(pattern, name))
        {
            return BridgeActorKind::FakePlayer {
                name: pattern.strip_suffix('*').unwrap_or(pattern).to_owned(),
                owner: *owner,
            };
        }
        if let Some(owner) = self.machines_by_id.get(name) {
            return BridgeActorKind::Machine {
                id: name.to_owned(),
                owner: *owner,
            };
        }
        if let Some((pattern, owner)) = self
            .machine_patterns
            .iter()
            .find(|(pattern, _)| pattern_matches(pattern, name))
        {
            return BridgeActorKind::Machine {
                id: pattern.strip_suffix('*').unwrap_or(pattern).to_owned(),
                owner: *owner,
            };
        }
        let _ = id;
        BridgeActorKind::Unknown
    }

    pub fn classify_machine(&self, id: &str) -> BridgeActorKind {
        if let Some(owner) = self.machines_by_id.get(id) {
            return BridgeActorKind::Machine {
                id: id.to_owned(),
                owner: *owner,
            };
        }
        if let Some((pattern, owner)) = self
            .machine_patterns
            .iter()
            .find(|(pattern, _)| pattern_matches(pattern, id))
        {
            return BridgeActorKind::Machine {
                id: pattern.strip_suffix('*').unwrap_or(pattern).to_owned(),
                owner: *owner,
            };
        }
        if let Some(owner) = self.fake_player_names.get(id) {
            return BridgeActorKind::FakePlayer {
                name: id.to_owned(),
                owner: *owner,
            };
        }
        if let Some((pattern, owner)) = self
            .fake_player_patterns
            .iter()
            .find(|(pattern, _)| pattern_matches(pattern, id))
        {
            return BridgeActorKind::FakePlayer {
                name: pattern.strip_suffix('*').unwrap_or(pattern).to_owned(),
                owner: *owner,
            };
        }
        BridgeActorKind::Unknown
    }

    pub fn classify_actor(&self, actor: &ActionSource) -> BridgeActorKind {
        match actor {
            ActionSource::Player(id) => self.classify_player(*id),
            ActionSource::Plugin(name) => {
                if let Some(raw) = name.strip_prefix("fake_player:") {
                    return match self.fake_player_names.get(raw).copied() {
                        Some(owner) => BridgeActorKind::FakePlayer {
                            name: raw.to_owned(),
                            owner,
                        },
                        None => BridgeActorKind::Unknown,
                    };
                }
                if let Some(raw) = name.strip_prefix("machine:") {
                    return self.classify_machine(raw);
                }
                self.classify_machine(name)
            }
            _ => BridgeActorKind::Unknown,
        }
    }

    pub fn normalize_actor(&self, actor: ActionSource) -> (ActionSource, Option<PlayerId>) {
        match actor {
            ActionSource::Player(id) => match self.classify_player(id) {
                BridgeActorKind::Player(id) => (ActionSource::Player(id), None),
                BridgeActorKind::FakePlayer { name, owner } => match owner {
                    Some(owner) => (
                        ActionSource::Plugin(format!("fake_player:{name}")),
                        Some(owner),
                    ),
                    None => (ActionSource::Unknown, None),
                },
                BridgeActorKind::Machine { id, owner } => match owner {
                    Some(owner) => (ActionSource::Plugin(format!("machine:{id}")), Some(owner)),
                    None => (ActionSource::Unknown, None),
                },
                BridgeActorKind::Unknown => (ActionSource::Unknown, None),
            },
            ActionSource::Plugin(name) => {
                if let Some(raw) = name.strip_prefix("fake_player:") {
                    return match self.fake_player_names.get(raw).copied() {
                        Some(Some(owner)) => (
                            ActionSource::Plugin(format!("fake_player:{raw}")),
                            Some(owner),
                        ),
                        _ => (ActionSource::Unknown, None),
                    };
                }
                if let Some(raw) = name.strip_prefix("machine:") {
                    return match self.classify_machine(raw) {
                        BridgeActorKind::Machine {
                            id,
                            owner: Some(owner),
                        } => (ActionSource::Plugin(format!("machine:{id}")), Some(owner)),
                        _ => (ActionSource::Unknown, None),
                    };
                }
                (ActionSource::Plugin(name), None)
            }
            other => (other, None),
        }
    }

    pub fn classify_provenance(&self, mut provenance: ActorProvenance) -> ActorProvenance {
        let (actor, owner) = self.normalize_actor(provenance.actor.clone());
        provenance.actor = actor;
        if let Some(owner) = owner {
            provenance.detail = Some(match provenance.detail {
                Some(detail) => format!("{detail};owner={owner}"),
                None => format!("owner={owner}"),
            });
        }
        provenance
    }
}

fn pattern_matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        Some((prefix, suffix)) => {
            name.len() >= prefix.len() + suffix.len()
                && name.starts_with(prefix)
                && name.ends_with(suffix)
        }
        None => pattern == name,
    }
}

impl ActorProvenanceHost for BridgeActorProvenanceHost {
    fn current_provenance(&self) -> Option<ActorProvenance> {
        self.current.clone()
    }

    fn record_provenance(&mut self, provenance: ActorProvenance) -> SdkResult<()> {
        let provenance = self.classify_provenance(provenance);
        if let ActionSource::Entity(id) = &provenance.actor {
            self.entities.insert(*id, provenance.clone());
        }
        self.current = Some(provenance);
        Ok(())
    }

    fn clear_provenance(&mut self) {
        self.current = None;
    }

    fn entity_provenance(&self, entity: EntityId) -> Option<ActorProvenance> {
        self.entities.get(&entity).cloned()
    }
}
