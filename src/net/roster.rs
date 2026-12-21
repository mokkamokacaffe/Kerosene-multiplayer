//! The node owns lobby membership. A gameplay packet can expire while its
//! sender is still in the room, and more than one player can use the same name.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{Log, short};
use crate::proto::Message;
use crate::share::{Shared, Status};

pub(super) struct Roster {
    pub lobby: String,
    local: String,
    names: BTreeMap<String, String>,
    capacity: u32,
}

fn id(value: &Value) -> Option<&str> {
    value["player_uid"].as_str().filter(|s| !s.trim().is_empty())
}

fn member(value: &Value) -> Option<(String, String)> {
    let uid = id(value)?;
    let name = value["username"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| short(uid), str::to_owned);
    Some((uid.to_owned(), name))
}

impl Roster {
    pub fn from_info(info: &Value) -> Option<Self> {
        let lobby = info["lobby_id"].as_str().filter(|s| !s.is_empty())?;
        let local = id(info)?;
        // Reject a partial snapshot instead of treating malformed entries as departures.
        let names = info["players"].as_array()?.iter().map(member)
            .collect::<Option<BTreeMap<_, _>>>()?;
        if !names.contains_key(local) {
            return None;
        }
        let capacity = info["max_players"].as_u64().and_then(|n| n.try_into().ok()).unwrap_or(0);
        Some(Self { lobby: lobby.into(), local: local.into(), names, capacity })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn local_name(&self) -> &str {
        &self.names[&self.local]
    }

    pub fn is_peer(&self, uid: &str) -> bool {
        uid != self.local && self.names.contains_key(uid)
    }

    pub fn publish(&self, status: &mut Status) {
        status.name = self.local_name().to_owned();
        status.players.clear();
        status.players.push(status.name.clone());
        for (uid, name) in &self.names {
            if uid != &self.local {
                status.players.push(name.clone());
            }
        }
        status.players[1..].sort_unstable();
        status.max_players = self.capacity;
    }

    pub fn sync(&self, shared: &Shared, status: &mut Status) {
        self.publish(status);
        shared.reconcile_members(&self.names, &self.local);
    }

    pub fn update(&mut self, event: &Message, shared: &Shared, log: &Log) {
        let data = &event.payload;
        match event.op.as_str() {
            "player_joined" => {
                let Some((uid, name)) = member(&data["player"]) else { return };
                if uid == self.local || self.names.get(&uid) == Some(&name) {
                    return;
                }
                if !self.names.contains_key(&uid) {
                    log(&format!("multi: {name} joined"));
                }
                self.names.insert(uid, name);
            }
            "player_left" => {
                // ROCKNITE sends the UID directly, unlike player_joined.
                let Some(uid) = id(data).or_else(|| id(&data["player"])) else { return };
                if !self.is_peer(uid) {
                    return;
                }
                if let Some(name) = self.names.remove(uid) {
                    shared.drop_peer(uid);
                    log(&format!("multi: {name} left"));
                }
            }
            "lobby_info" => {
                let Some(next) = Self::from_info(data) else { return };
                if next.local != self.local || next.lobby != self.lobby {
                    return;
                }
                for uid in self.names.keys() {
                    if !next.names.contains_key(uid) {
                        shared.drop_peer(uid);
                    }
                }
                *self = next;
            }
            _ => return,
        }
        shared.update(|status| self.sync(shared, status));
    }
}
