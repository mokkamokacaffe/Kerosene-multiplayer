//! Native Kerosene pages. The node owns membership, all filters are local.
//! UI callbacks run on the Kerosene fiber. No network or clipboard reads here.
use super::*;
use crate::share::{
    Shared, Status,
    lobby::{Edit, Filters, Member, Panel},
};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::time::Duration;

const PER_PAGE: usize = 8;
static UI: Mutex<Option<Menus>> = Mutex::new(None);
static REVEALED: AtomicUsize = AtomicUsize::new(0);
static PROFILE_NAME: AtomicU32 = AtomicU32::new(0);
static ROOT_NAME: AtomicU32 = AtomicU32::new(0);
static CODE_ENTRY: AtomicU32 = AtomicU32::new(0);
static PENDING: Mutex<Option<(usize, Command, Instant)>> = Mutex::new(None);

fn message(text: &str) {
    unsafe { notify(text) }
}

fn active_session(shared: &Shared) -> usize {
    shared.panel().session
}

fn clear_pending() {
    if let Ok(mut p) = PENDING.lock() {
        *p = None;
    }
}

fn confirmed(
    slot: &mut Option<(usize, Command, Instant)>,
    session: usize,
    action: &Command,
    now: Instant,
) -> bool {
    let accept = slot.take().is_some_and(|(key, old, at)| {
        session == key && *action == old && now.saturating_duration_since(at) < Duration::from_secs(8)
    });
    if !accept {
        *slot = Some((session, action.clone(), now));
    }
    accept
}

/// The addon SDK has no modal confirmation primitive. Confirm the exact
/// choice twice. A different choice, closing the menu, or a new room cancels it.
pub(super) fn request(shared: &Shared, action: Command) {
    let session = active_session(shared);
    if session != 0 {
        let ok = PENDING.lock().is_ok_and(|mut p| confirmed(&mut p, session, &action, Instant::now()));
        if !ok {
            message(match action {
                Command::Leave => "Select Leave Lobby again within 8 seconds to leave.",
                Command::JoinCode(_) => "Select Confirm Code Join within 8 seconds to switch lobbies.",
                _ => "Select the same room or action again within 8 seconds to switch lobbies.",
            });
            return;
        }
    } else if action == Command::Leave {
        message("You are already outside a lobby.");
        return;
    }
    clear_pending();
    if action != Command::Leave && !shared.status().enabled {
        shared.ask(Command::Enabled(true));
    }
    shared.ask(action);
}

unsafe extern "C" fn confirm_code(_: *mut c_void) {
    let Some(shared) = crate::game::shared() else { return };
    let session = active_session(shared);
    let pending = PENDING.lock().ok().and_then(|mut p| p.take());
    if let Some((key, cmd @ Command::JoinCode(_), time)) = pending
        && key == session
        && session != 0
        && time.elapsed() < Duration::from_secs(8)
    {
        shared.ask(cmd);
    } else {
        message("Enter the six-character code again.");
    }
}

pub(super) fn clear_input() {
    let row = CODE_ENTRY.load(Ordering::Relaxed);
    if row != 0
        && let Some(api) = api()
        && api.size as usize >= field_end(offset_of!(ApiV1, item_set_text))
    {
        unsafe { (api.item_set_text)(ctx(api), row, c"".as_ptr()) };
    }
}

fn edit(key: *mut c_void, change: Edit) {
    let Some(s) = crate::game::shared() else { return };
    if !s.edit_local(key as usize, change) {
        message("That player or session is no longer here.");
    }
}

unsafe extern "C" fn voice(key: *mut c_void, value: i32) {
    edit(key, Edit::Voice(value != 0));
}
unsafe extern "C" fn chat(key: *mut c_void, value: i32) {
    edit(key, Edit::Chat(value != 0));
}
unsafe extern "C" fn hide(key: *mut c_void, value: i32) {
    edit(key, Edit::Visibility(value != 0));
}
unsafe extern "C" fn reset_one(key: *mut c_void) {
    edit(key, Edit::Reset);
}
unsafe extern "C" fn reset_all(key: *mut c_void) {
    let now = Instant::now();
    let accepted = UI.lock().ok().and_then(|mut ui| {
        let ui = ui.as_mut()?;
        if ui
            .reset
            .take()
            .is_some_and(|(k, t)| k == key as usize && now.duration_since(t) < Duration::from_secs(8))
        {
            Some(true)
        } else {
            ui.reset = Some((key as usize, now));
            Some(false)
        }
    });
    if accepted == Some(true) {
        edit(key, Edit::Reset);
    } else {
        message("Select Reset Local Controls again within 8 seconds to reset everyone.");
    }
}

unsafe extern "C" fn reveal(key: *mut c_void, on: i32) {
    REVEALED.store(if on != 0 { key as usize } else { 0 }, Ordering::Relaxed);
}

fn private_code(key: usize) -> Option<String> {
    let s = crate::game::shared()?;
    let (status, panel) = s.lobby_snapshot();
    (key != 0 && status.connected && !status.code.is_empty() && panel.session == key).then_some(status.code)
}

unsafe extern "C" fn code_text(key: *mut c_void, out: *mut c_char, capacity: u32) {
    let code =
        (REVEALED.load(Ordering::Relaxed) == key as usize).then(|| private_code(key as usize)).flatten();
    unsafe { put(out, capacity, code.as_deref().unwrap_or("******")) }
}

unsafe extern "C" fn copy_code(key: *mut c_void) {
    let Some(code) = private_code(key as usize) else {
        message("Join a private lobby first.");
        return;
    };
    match invite::copy(&code) {
        Ok(()) => message("Invite copied. Only share it with people you trust."),
        Err(why) => message(why),
    }
}

unsafe extern "C" fn page_change(direction: *mut c_void) {
    if let Ok(mut ui) = UI.lock()
        && let Some(m) = ui.as_mut()
    {
        m.start =
            if direction.is_null() { m.start.saturating_sub(m.pages.len()) } else { m.start + m.pages.len() };
        m.slots.clear();
        m.last = None;
    }
}

unsafe extern "C" fn refresh_players(_: *mut c_void) {
    if let Ok(mut ui) = UI.lock()
        && let Some(m) = ui.as_mut()
    {
        m.slots.clear();
        m.last = None;
    }
}

unsafe extern "C" fn info(field: *mut c_void, out: *mut c_char, capacity: u32) {
    let s = crate::game::shared().map(|s| s.status()).unwrap_or_default();
    let value = if !s.connected {
        "Out of lobby".to_owned()
    } else {
        match field as usize {
            1 => if s.code.is_empty() { "Public" } else { "Private" }.to_owned(),
            2 => if s.role == "host" { "Host" } else { "Guest" }.to_owned(),
            3 => s.occupancy(),
            4 => s.node,
            5 if s.ping_ms > 0 => format!("{} ms", s.ping_ms),
            6 => s.name,
            _ => "-".to_owned(),
        }
    };
    unsafe { put(out, capacity, &value) }
}

unsafe extern "C" fn unavailable(_: *mut c_void, out: *mut c_char, capacity: u32) {
    unsafe { put(out, capacity, "Unavailable") }
}

struct Page<'a>(&'a ApiV1, Menu);

impl Page<'_> {
    fn clear(&self) {
        unsafe { (self.0.menu_clear)(ctx(self.0), self.1) };
    }
    fn header(&self, name: &str) {
        unsafe { (self.0.add_header)(ctx(self.0), self.1, cstring(name).as_ptr()) };
    }
    fn link(&self, name: &str, desc: &str, target: Menu) -> Item {
        if target == 0 {
            return 0;
        }
        unsafe {
            (self.0.add_link)(ctx(self.0), self.1, cstring(name).as_ptr(), cstring(desc).as_ptr(), target)
        }
    }
    fn action(&self, name: &str, desc: &str, callback: ActionFn, key: usize) -> Item {
        unsafe {
            (self.0.add_action)(
                ctx(self.0),
                self.1,
                cstring(name).as_ptr(),
                cstring(desc).as_ptr(),
                callback,
                key as _,
            )
        }
    }
    fn toggle(&self, name: &str, desc: &str, on: bool, callback: ToggleFn, key: usize) {
        unsafe {
            (self.0.add_toggle)(
                ctx(self.0),
                self.1,
                cstring(name).as_ptr(),
                cstring(desc).as_ptr(),
                on as i32,
                callback,
                key as _,
            )
        };
    }
    fn info(&self, name: &str, desc: &str, callback: TextFn, key: usize) -> Item {
        unsafe {
            (self.0.add_info)(
                ctx(self.0),
                self.1,
                cstring(name).as_ptr(),
                cstring(desc).as_ptr(),
                callback,
                key as _,
            )
        }
    }
    fn locked(&self, name: &str) {
        let item = self.info(
            name,
            "Unavailable to lobby hosts. Local filters only change your own experience.",
            unavailable,
            0,
        );
        if item != 0 {
            unsafe { (self.0.item_set_badge)(ctx(self.0), item, 2) };
        }
    }
    fn controls(&self, key: usize, f: Filters, all: bool) {
        self.toggle(
            if all { "Mute All Voice" } else { "Mute Voice" },
            "Mute incoming voice locally. Your microphone settings stay unchanged.",
            f.mute,
            voice,
            key,
        );
        self.toggle(
            if all { "Hide All Chat" } else { "Hide Chat" },
            "Hide new incoming messages on your screen. Existing chat history stays visible.",
            f.chat,
            chat,
            key,
        );
        self.toggle(
            if all { "Hide Other Players" } else { "Hide Player" },
            "Hide characters on your screen. Vehicles, collisions and combat stay active.",
            f.hide,
            hide,
            key,
        );
        if all {
            self.action(
                "Reset Local Controls",
                "Select twice to clear global and individual filters.",
                reset_all,
                key,
            );
        } else {
            self.action(
                "Reset Player Controls",
                "Restore this player's settings. Room-wide filters still apply.",
                reset_one,
                key,
            );
            self.locked("Kick Player");
            self.locked("Ban Player");
        }
    }
}

fn new_page(api: &ApiV1, name: &str) -> Menu {
    unsafe { (api.menu_create)(ctx(api), cstring(name).as_ptr()) }
}

// Kerosene links point to fixed pages. Pin eight pages to member handles
// at a time so a departure never reassigns an open page to a different guest.
struct Menus {
    root: Menu,
    players: Menu,
    profile: Menu,
    controls: Menu,
    history: Menu,
    details: Menu,
    switch: Menu,
    invite: Menu,
    confirm: Item,
    pages: Vec<Menu>,
    start: usize,
    slots: Vec<usize>,
    last: Option<Panel>,
    reset: Option<(usize, Instant)>,
    confirmation_visible: bool,
}

fn assign(slots: &mut Vec<usize>, members: &[Member], limit: usize) {
    for player in members {
        if slots.len() == limit {
            break;
        }
        if !slots.contains(&player.key) {
            slots.push(player.key);
        }
    }
}

impl Menus {
    fn roster(&mut self, api: &ApiV1, panel: &Panel) {
        let players = Page(api, self.players);
        players.clear();
        let n = panel.members.len();
        let size = self.pages.len();
        if self.last.as_ref().is_some_and(|p| p.session != panel.session) {
            self.start = 0;
            self.slots.clear();
        }
        if panel.session == 0 {
            players.header("Out of lobby");
            for page in &self.pages {
                let p = Page(api, *page);
                p.clear();
                p.header("Out of lobby");
            }
            return;
        }
        players.link("You", "Your display name and lobby role.", self.profile);
        if size == 0 {
            players.header("Increase the addon page limit to see player controls.");
            return;
        }
        if self.start >= n {
            self.start = 0;
        }
        let desired = &panel.members[self.start..(self.start + size).min(n)];
        assign(&mut self.slots, desired, size);
        for (i, &page) in self.pages.iter().enumerate() {
            let p = Page(api, page);
            let Some(key) = self.slots.get(i).copied() else {
                p.clear();
                p.header("No player selected");
                continue;
            };
            let Some(member) = panel.members.iter().find(|m| m.key == key) else {
                p.clear();
                p.header("Player left this lobby");
                continue;
            };
            // Membership may resort after a rename or a departure. Keep
            // the open detail page pinned, but list each guest on one page.
            let f = member.filters;
            let mut label = member.name.clone();
            if member.host {
                label.push_str("  [Host]");
            }
            if f.mute {
                label.push_str("  [Muted]");
            }
            if f.chat {
                label.push_str("  [Chat off]");
            }
            if f.hide {
                label.push_str("  [Hidden]");
            }
            if desired.iter().any(|m| m.key == key) {
                players.link(&label, "Manage this player locally. Room-wide filters take priority.", page);
            }
            p.clear();
            p.header(&member.name);
            p.controls(member.key, f, false);
        }
        if desired.iter().any(|m| !self.slots.contains(&m.key)) {
            players.action(
                "Refresh Players",
                "Replace departed players with the current roster.",
                refresh_players,
                0,
            );
        }
        if self.start > 0 {
            players.action("Previous Players", "Show the previous set of players.", page_change, 0);
        }
        if self.start + size < n {
            players.action("More Players", "Show the next set of players.", page_change, 1);
        }
        if n == 0 {
            players.header("No other players yet");
        }
    }

    fn update(&mut self, api: &ApiV1, status: &Status, panel: Panel) {
        let session = panel.session;
        let confirm = PENDING.lock().is_ok_and(|mut p| {
            if p.as_ref().is_some_and(|(k, _, t)| *k != session || t.elapsed() >= Duration::from_secs(8)) {
                *p = None;
            }
            matches!(&*p, Some((_, Command::JoinCode(_), _)))
        });
        if self.confirmation_visible != confirm {
            self.confirmation_visible = confirm;
            unsafe { (api.item_set_visible)(ctx(api), self.confirm, confirm as i32) };
        }
        if self.last.as_ref() == Some(&panel) {
            return;
        }
        let joined = session != 0 && status.connected;
        if self.last.as_ref().map(|p| p.session) != Some(session) {
            self.reset = None;
            REVEALED.store(0, Ordering::Relaxed);
            let root = Page(api, self.root);
            root.clear();
            if joined {
                root.link(
                    "Players",
                    "Choose a member. Local settings never affect other devices.",
                    self.players,
                );
                if !status.code.is_empty() {
                    root.link(
                        "Invite Code",
                        "Show or copy the private invite. Hidden by default.",
                        self.invite,
                    );
                }
                root.link(
                    "Local Controls",
                    "Filter incoming chat, voice and visibility on this device.",
                    self.controls,
                );
            } else {
                root.info("State", "Create or join a lobby below.", state_text, 0);
            }
            root.link("Session History", "Recent membership events for this session.", self.history);
            if joined {
                root.link("Lobby Details", "Your role, server, capacity and ping.", self.details);
            }
            root.link(
                if joined { "Switch Lobby" } else { "Create or Join" },
                "Start a lobby or join one. This enables multiplayer.",
                self.switch,
            );
            if joined {
                root.action(
                    "Leave Lobby",
                    "Select twice to disconnect and stay outside the lobby.",
                    leave,
                    0,
                );
            }
            let invite = Page(api, self.invite);
            invite.clear();
            if joined && !status.code.is_empty() {
                invite.toggle(
                    "Show Invite Code",
                    "Reveal here only. Closing the menu hides it again.",
                    false,
                    reveal,
                    session,
                );
                invite.info("Private Code", "Share only with people you trust.", code_text, session);
                invite.action(
                    "Copy Invite Code",
                    "Copy to the Windows clipboard without showing the code.",
                    copy_code,
                    session,
                );
            } else {
                invite.header("No private invite available");
            }
        }
        self.roster(api, &panel);
        let local = Page(api, self.controls);
        local.clear();
        if joined {
            local.controls(session, panel.all, true);
        } else {
            local.header("Join a lobby first");
        }
        let history = Page(api, self.history);
        history.clear();
        if panel.events.is_empty() {
            history.header("No events yet");
        }
        for (i, line) in panel.events.iter().enumerate() {
            history.info(line, "Newest events first. Only the last 25 are held in memory.", history_line, i);
        }
        self.last = Some(panel);
    }
}

unsafe extern "C" fn history_line(order: *mut c_void, out: *mut c_char, capacity: u32) {
    unsafe { put(out, capacity, if order.is_null() { "Latest" } else { "" }) }
}

pub(super) fn build(api: &ApiV1, parent: Menu, cfg: &crate::config::Config) -> Menu {
    if (api.size as usize) < field_end(offset_of!(ApiV1, item_set_text)) {
        return parent;
    }
    let root = new_page(api, "Lobby Management");
    let players = new_page(api, "Players");
    let profile = new_page(api, "My Player");
    let controls = new_page(api, "Local Controls");
    let invite = new_page(api, "Invite Code");
    let details = new_page(api, "Lobby Details");
    let history = new_page(api, "Session History");
    let switch = new_page(api, "Switch Lobby");
    if [root, players, profile, controls, invite, details, history, switch].contains(&0) {
        message("Lobby Management needs a higher addon page limit.");
        return parent;
    }
    Page(api, parent).link("Lobby Management", "Players, invites, local controls and lobby actions.", root);
    let my = Page(api, profile);
    my.info("Name", "Your name in this lobby.", info, 6);
    my.info("Your Role", "Hosting supplies the shared world, not administrator rights.", info, 2);
    let display_name = unsafe {
        (api.add_text_input)(
            ctx(api),
            profile,
            c"Change Display Name".as_ptr(),
            c"Changing your name reconnects to the lobby.".as_ptr(),
            c"2-20 letters, digits or _ . -".as_ptr(),
            cstring(&cfg.name).as_ptr(),
            on_name,
            null_mut(),
        )
    };
    PROFILE_NAME.store(display_name, Ordering::Relaxed);
    my.link("Local Controls", "Set room-wide filters on your device.", controls);
    let room = Page(api, details);
    for (i, label) in ["Lobby Type", "Your Role", "Players", "Server", "Ping"].iter().enumerate() {
        room.info(label, "Current lobby information from the node.", info, i + 1);
    }
    room.locked("Close Lobby");
    let confirm = Page(api, switch).action(
        "Confirm Code Join",
        "Leave this room and join the private lobby you entered.",
        confirm_code,
        0,
    );
    unsafe { (api.item_set_visible)(ctx(api), confirm, 0) };
    let pages = (0..PER_PAGE).map(|_| new_page(api, "Player Options")).take_while(|&id| id != 0).collect();
    let mut ui = Menus {
        root,
        players,
        profile,
        controls,
        history,
        details,
        switch,
        invite,
        confirm,
        pages,
        start: 0,
        slots: Vec::new(),
        last: None,
        reset: None,
        confirmation_visible: false,
    };
    if let Some(shared) = crate::game::shared() {
        let (status, panel) = shared.lobby_snapshot();
        ui.update(api, &status, panel);
    } else {
        ui.update(api, &Status::default(), Panel::default());
    }
    if let Ok(mut menus) = UI.lock() {
        *menus = Some(ui);
    }
    switch
}

pub(super) fn track_name(row: Item) {
    ROOT_NAME.store(row, Ordering::Relaxed);
}

pub(super) fn sync_name(name: &str) {
    if let Some(api) = api()
        && api.size as usize >= field_end(offset_of!(ApiV1, item_set_text))
    {
        for field in [&PROFILE_NAME, &ROOT_NAME] {
            let id = field.load(Ordering::Relaxed);
            if id != 0 {
                unsafe { (api.item_set_text)(ctx(api), id, cstring(name).as_ptr()) };
            }
        }
    }
}

pub(super) fn track_input(row: Item) {
    CODE_ENTRY.store(row, Ordering::Relaxed);
}

pub(super) fn tick(api: &ApiV1, shared: &Shared, open: bool) {
    let Ok(mut menus) = UI.lock() else { return };
    let Some(m) = menus.as_mut() else { return };
    if !open {
        m.last = None;
        m.start = 0;
        m.slots.clear();
        m.reset = None;
        REVEALED.store(0, Ordering::Relaxed);
        clear_pending();
        return;
    }
    let (status, panel) = shared.lobby_snapshot();
    m.update(api, &status, panel);
}

pub(super) fn shutdown() {
    clear_pending();
    REVEALED.store(0, Ordering::Relaxed);
    CODE_ENTRY.store(0, Ordering::Relaxed);
    PROFILE_NAME.store(0, Ordering::Relaxed);
    ROOT_NAME.store(0, Ordering::Relaxed);
    if let Ok(mut menus) = UI.lock() {
        *menus = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_is_short_lived_and_scoped_to_one_destination_and_session() {
        let mut p = None;
        let now = Instant::now();
        assert!(!confirmed(&mut p, 1, &Command::Leave, now));
        assert!(!confirmed(&mut p, 2, &Command::Leave, now));
        let cmd = Command::Create { public: true };
        assert!(!confirmed(&mut p, 2, &cmd, now));
        assert!(!confirmed(&mut p, 2, &cmd, now + Duration::from_secs(9)));
        assert!(confirmed(&mut p, 2, &cmd, now + Duration::from_secs(10)));
        assert!(p.is_none());
    }

    #[test]
    fn an_open_page_never_silently_changes_target() {
        let guest = |key| Member { key, name: "Sky".into(), host: false, filters: Filters::default() };
        let mut slots = vec![];
        assign(&mut slots, &[guest(1), guest(2)], 2);
        assign(&mut slots, &[guest(2), guest(3)], 2);
        assert_eq!(slots, [1, 2]);
        slots.clear(); // deliberate page change or refresh
        assign(&mut slots, &[guest(2), guest(3)], 2);
        assert_eq!(slots, [2, 3]);
    }
}
