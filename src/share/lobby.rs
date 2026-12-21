//! Session-local controls. Menu handles are opaque, never player names or
//! indexes into a changing roster. Rejoining always gets a fresh handle.

use super::Shared;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filters {
    pub mute: bool,
    pub chat: bool,
    pub hide: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Edit {
    Voice(bool),
    Chat(bool),
    Visibility(bool),
    Reset,
}

impl Filters {
    fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Voice(on) => self.mute = on,
            Edit::Chat(on) => self.chat = on,
            Edit::Visibility(on) => self.hide = on,
            Edit::Reset => *self = Self::default(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Member {
    pub key: usize,
    pub name: String,
    pub filters: Filters,
    pub host: bool,
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(crate) struct Panel {
    pub session: usize,
    pub members: Vec<Member>,
    pub all: Filters,
    pub events: VecDeque<String>,
}

#[derive(Default)]
pub(super) struct Controls {
    next: usize,
    session: usize,
    guests: BTreeMap<String, Member>,
    all: Filters,
    history: VecDeque<String>,
}

impl Controls {
    fn record(&mut self, event: String) {
        self.history.push_front(event);
        self.history.truncate(25);
    }

    fn issue_key(&mut self) -> usize {
        self.next = self.next.wrapping_add(1).max(1);
        self.next
    }
}

impl Shared {
    /// Called while publishing the node roster. Gameplay inactivity alone
    /// never ends a member's filters. Never acquire status under this lock.
    pub(crate) fn reconcile_members(&self, names: &BTreeMap<String, String>, local: &str) {
        let Ok(mut c) = self.controls.lock() else { return };
        let initial = c.session == 0;
        if initial {
            c.session = c.issue_key();
            c.history.clear();
            let n = names.len();
            let noun = if n == 1 { "player" } else { "players" };
            c.record(format!("Joined lobby with {n} {noun}"));
        }
        let gone: Vec<_> = c.guests.keys().filter(|id| !names.contains_key(*id)).cloned().collect();
        for uid in gone {
            if let Some(member) = c.guests.remove(&uid) {
                self.chat.clear_local_filter(&uid);
                self.voice.clear_local_filter(&uid);
                c.record(format!("{} left", member.name));
            }
        }
        for (uid, name) in names {
            if uid == local {
                continue;
            }
            if let Some(player) = c.guests.get_mut(uid) {
                player.name.clone_from(name);
            } else {
                let key = c.issue_key();
                c.guests.insert(
                    uid.clone(),
                    Member { key, name: name.clone(), filters: Filters::default(), host: false },
                );
                if !initial {
                    c.record(format!("{name} joined"));
                }
            }
        }
    }

    pub(super) fn clear_controls(&self) {
        if let Ok(mut c) = self.controls.lock() {
            if c.session != 0 {
                c.record("Left the lobby".into());
            }
            c.session = 0;
            c.guests.clear();
            c.all = Filters::default();
            self.voice.reset_local_filters();
            self.chat.reset_local_filters();
        }
    }

    /// The UI sees no node identifiers, even for equal names.
    pub(crate) fn panel(&self) -> Panel {
        let Ok(c) = self.controls.lock() else { return Panel::default() };
        let mut members: Vec<_> = c.guests.values().cloned().collect();
        // Use the same recent world-owner signal as the game. This badge
        // never grants privileges, nor do we infer a host from list order.
        if let Ok(peers) = self.peers.lock() {
            for ((id, _), member) in c.guests.iter().zip(&mut members) {
                member.host = peers.get(id).is_some_and(|p| p.is_host && p.seen.elapsed().as_secs() < 15);
            }
        }
        members.sort_by(|a, b| a.name.cmp(&b.name).then(a.key.cmp(&b.key)));
        let mut first = 0;
        while first < members.len() {
            let mut end = first + 1;
            while end < members.len() && members[first].name == members[end].name {
                end += 1;
            }
            if end - first > 1 {
                for (index, member) in members[first..end].iter_mut().enumerate() {
                    member.name.push_str(&format!(" · {}", index + 1));
                }
            }
            first = end;
        }
        Panel { session: c.session, members, all: c.all, events: c.history.clone() }
    }

    /// Pair the UI roster with the exact status that published it.
    pub(crate) fn lobby_snapshot(&self) -> (super::Status, Panel) {
        let Ok(status) = self.status.lock() else { return Default::default() };
        (status.clone(), self.panel())
    }

    pub(crate) fn player_hidden(&self, uid: &str) -> bool {
        self.controls.lock().is_ok_and(|c| c.guests.get(uid).is_some_and(|m| c.all.hide || m.filters.hide))
    }

    /// The session's own key addresses all incoming players. Controls do
    /// not affect the user's microphone, outgoing chat, or anyone else's game.
    pub(crate) fn edit_local(&self, key: usize, edit: Edit) -> bool {
        let Ok(mut c) = self.controls.lock() else { return false };
        if key == 0 || c.session == 0 {
            return false;
        }
        let uid = if key == c.session {
            c.all.apply(edit);
            if matches!(edit, Edit::Reset) {
                for m in c.guests.values_mut() {
                    m.filters = Filters::default();
                }
                self.chat.reset_local_filters();
                self.voice.reset_local_filters();
                return true;
            }
            None
        } else {
            let Some((uid, player)) = c.guests.iter_mut().find(|(_, m)| m.key == key) else {
                return false;
            };
            player.filters.apply(edit);
            Some(uid.as_str())
        };
        match edit {
            Edit::Voice(on) => self.voice.mute_local(uid, on),
            Edit::Chat(on) => self.chat.hide_local(uid, on),
            Edit::Visibility(_) => {}
            Edit::Reset => {
                self.voice.mute_local(uid, false);
                self.chat.hide_local(uid, false);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(s: &Shared, guests: &[(&str, &str)]) {
        let mut map = BTreeMap::from([("me".into(), "Sky".into())]);
        map.extend(guests.iter().map(|(id, name)| (id.to_string(), name.to_string())));
        s.reconcile_members(&map, "me");
    }

    #[test]
    fn same_names_keep_independent_targets_when_the_list_moves() {
        let s = Shared::new();
        room(&s, &[("a", "Lou"), ("b", "Lou")]);
        let before = s.panel();
        assert_eq!(before.members[1].name, "Lou · 2");
        let target = before.members[1].key;
        assert!(s.edit_local(target, Edit::Visibility(true)));
        room(&s, &[("a", "Lou"), ("b", "Ada"), ("z", "Zee")]);
        assert_eq!(s.panel().members[0].key, target);
        assert!(s.player_hidden("b"));
        assert!(!s.player_hidden("a"));
        assert!(!s.player_hidden("me"));
        assert_eq!(s.panel().events[0], "Zee joined");
        room(&s, &[("a", "Lou")]);
        assert!(!s.edit_local(target, Edit::Reset));
        room(&s, &[("a", "Lou"), ("b", "Ada")]);
        assert!(!s.player_hidden("b"));
        assert!(!s.edit_local(target, Edit::Visibility(true)));
    }

    #[test]
    fn local_and_room_filters_stack_and_reset_on_switch() {
        let s = Shared::new();
        s.voice.session(true);
        s.chat.session(true, true);
        room(&s, &[("a", "Ada"), ("b", "Ben")]);
        let view = s.panel();
        let a = view.members[0].key;
        assert!(s.edit_local(a, Edit::Visibility(true)));
        assert!(s.edit_local(a, Edit::Chat(true)));
        assert!(s.edit_local(a, Edit::Voice(true)));
        assert!(s.edit_local(view.session, Edit::Visibility(true)));
        assert!(s.player_hidden("b"));
        assert!(s.edit_local(view.session, Edit::Visibility(false)));
        assert!(s.player_hidden("a") && !s.player_hidden("b"));
        s.chat.receive("a", "Ada", "filtered");
        s.chat.receive("b", "Ben", "visible");
        assert_eq!(s.chat.lines(false), ["Ben: visible"]);
        assert!(s.edit_local(view.session, Edit::Reset));
        assert_eq!(s.panel().members[0].filters, Filters::default());
        assert!(s.edit_local(a, Edit::Visibility(true)));
        s.end_session();
        assert!(s.panel().members.is_empty());
        room(&s, &[("a", "Ada")]);
        assert!(!s.edit_local(a, Edit::Voice(true)));
        assert!(!s.edit_local(view.session, Edit::Visibility(true)));
        assert!(!s.player_hidden("a"));
        assert_eq!(s.panel().events.len(), 1);
    }

    #[test]
    fn history_is_bounded_and_duplicates_are_ignored() {
        let s = Shared::new();
        for _ in 0..30 {
            room(&s, &[("b", "Bee")]);
            room(&s, &[("b", "Bee")]);
            room(&s, &[]);
        }
        let panel = s.panel();
        assert_eq!(panel.events.len(), 25);
        assert_eq!(panel.events[0], "Bee left");
        assert_eq!(panel.events[1], "Bee joined");
    }
}
