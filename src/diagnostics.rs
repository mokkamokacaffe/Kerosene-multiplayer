//! Single-player measurements, compiled only with offline-diagnostics.
//! No per-frame file writes, identifiers, locations or lobby information.

use crate::config::Config;
use crate::game::Section;
use crate::live::Live;
use crate::share::Shared;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(crate) fn offline(cfg: Config) -> Config {
    Config {
        enabled: false,
        legs_test: 0,
        hud: false,
        voice: crate::voice::Mode::Off,
        discord_rpc: false,
        ..cfg
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Mode {
    Control,
    PauseScript,
    Player,
    Appearance,
    Equipment,
    Files,
    Both,
}

impl Mode {
    pub const ALL: [Self; 7] = [
        Self::Control,
        Self::PauseScript,
        Self::Player,
        Self::Appearance,
        Self::Equipment,
        Self::Files,
        Self::Both,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Control => "Control",
            Self::PauseScript => "Pause script",
            Self::Player => "Skip player & world",
            Self::Appearance => "Skip appearance",
            Self::Equipment => "Skip weapons & vehicles",
            Self::Files => "Pause file I/O",
            Self::Both => "Pause both",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Control => {
                "Run the usual offline reads and status writes. Start here and repeat after each test."
            }
            Self::PauseScript => {
                "Skip gameplay processing. Keep reading settings and writing status once a second."
            }
            Self::Player => {
                "Skip position, heading, health, clock, weather and wanted level. Keep the other reads."
            }
            Self::Appearance => {
                "Skip model and outfit capture. Leave player and vehicle reads running."
            }
            Self::Equipment => {
                "Skip weapon and vehicle polling, including the second vehicle check."
            }
            Self::Files => {
                "Pause the background settings and status files. Keep the game script running."
            }
            Self::Both => {
                "Pause gameplay processing and background file updates together. The menu stays available."
            }
        }
    }

    fn runs_script(self) -> bool {
        !matches!(self, Self::PauseScript | Self::Both)
    }

    fn runs_files(self) -> bool {
        !matches!(self, Self::Files | Self::Both)
    }

    fn reads(self, section: Section) -> bool {
        self.runs_script()
            && !matches!(
                (self, section),
                (Self::Player, Section::Player)
                    | (Self::Appearance, Section::Appearance)
                    | (Self::Equipment, Section::Equipment)
            )
    }
}

// The low byte identifies the mode. Reselecting even the same action starts
// a new window; an in-flight file operation belongs to the old window.
static SELECTION: AtomicUsize = AtomicUsize::new(0);
const MASK: usize = 0xff;

fn mode(token: usize) -> Mode {
    Mode::ALL[token & MASK]
}

pub(crate) fn selected() -> Mode {
    mode(SELECTION.load(Ordering::Relaxed))
}

pub(crate) fn select(next: Mode) {
    // Only Kerosene's menu fiber writes the selection.
    let old = SELECTION.load(Ordering::Relaxed);
    let serial = old.wrapping_add(MASK + 1) & !MASK;
    SELECTION.store(serial | next as usize, Ordering::Relaxed);
}

#[derive(Default, Clone, Copy)]
struct Samples {
    count: u64,
    total: Duration,
    max: Duration,
}

impl Samples {
    fn record(&mut self, elapsed: Duration) {
        self.count += 1;
        self.total += elapsed;
        self.max = self.max.max(elapsed);
    }

    fn mean_us(self) -> u128 {
        self.total.as_micros() / u128::from(self.count.max(1))
    }
}

static FILES: Mutex<Option<(usize, Samples)>> = Mutex::new(None);

pub(crate) fn file_cycle(live: &Live, shared: &Shared) {
    let token = SELECTION.load(Ordering::Relaxed);
    if !mode(token).runs_files() {
        return;
    }
    let start = Instant::now();
    live.reload_with(offline);
    live.publish(&shared.status(), shared.peers().len());
    let elapsed = start.elapsed();
    if let Ok(mut slot) = FILES.lock() {
        let mut samples = slot
            .take()
            .filter(|(t, _)| *t == token)
            .unwrap_or_default()
            .1;
        samples.record(elapsed);
        *slot = Some((token, samples));
    }
}

fn take_files(token: usize) -> Samples {
    // Never wait on the disk worker from the game's script fiber.
    FILES
        .try_lock()
        .ok()
        .and_then(|mut slot| {
            if slot.as_ref()?.0 == token {
                slot.take()
            } else {
                None
            }
        })
        .unwrap_or_default()
        .1
}

const WINDOW: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_secs(2);

pub(crate) struct Profiler {
    token: Option<usize>,
    since: Instant,
    previous: Option<Instant>,
    gaps: Samples,
    over_50ms: u64,
    work: Samples,
    sections: [Samples; 3],
}

impl Profiler {
    pub fn new(now: Instant) -> Self {
        Self {
            token: None,
            since: now,
            previous: None,
            gaps: Samples::default(),
            over_50ms: 0,
            work: Samples::default(),
            sections: [Samples::default(); 3],
        }
    }

    pub fn begin(&mut self, now: Instant, log: impl FnOnce(&str)) -> bool {
        let token = SELECTION.load(Ordering::Relaxed);
        self.begin_window(now, token, log)
    }

    fn begin_window(&mut self, now: Instant, token: usize, log: impl FnOnce(&str)) -> bool {
        if self.token != Some(token) {
            *self = Self::new(now + SETTLE);
            self.token = Some(token);
            log(&format!(
                "MULTI DIAG start={} mode={:?}",
                token >> 8,
                mode(token)
            ));
        }
        if now < self.since {
            return mode(token).runs_script();
        }
        if let Some(last) = self.previous.replace(now) {
            let gap = now.saturating_duration_since(last);
            self.gaps.record(gap);
            self.over_50ms += u64::from(gap > Duration::from_millis(50));
        } else {
            // Drop samples collected while closing the menu.
            let _ = take_files(token);
        }
        mode(token).runs_script()
    }

    pub fn measure<T: Default>(&mut self, section: Section, read: impl FnOnce() -> T) -> T {
        if !mode(self.token.unwrap_or_default()).reads(section) {
            return T::default();
        }
        let start = Instant::now();
        let value = read();
        self.sections[section as usize].record(start.elapsed());
        value
    }

    pub fn finish(&mut self, now: Instant, log: impl FnOnce(&str)) {
        let token = self.token.unwrap_or_default();
        // Exclude the first pass and its menu/transition marker from timings.
        if self.gaps.count == 0 {
            self.sections = [Samples::default(); 3];
            return;
        }
        if mode(token).runs_script() {
            self.work.record(now.elapsed());
        }
        if now.saturating_duration_since(self.since) < WINDOW {
            return;
        }
        let files = take_files(token);
        let [player, appearance, equipment] = self.sections;
        log(&format!(
            "MULTI DIAG run={} mode={:?} gaps={} mean_us={} max_us={} over50ms={} \
             work_us[n,mean,max]={},{},{} [n,total,max] player={},{},{} appearance={},{},{} \
             equipment={},{},{} files={},{},{}",
            token >> 8,
            mode(token),
            self.gaps.count,
            self.gaps.mean_us(),
            self.gaps.max.as_micros(),
            self.over_50ms,
            self.work.count,
            self.work.mean_us(),
            self.work.max.as_micros(),
            player.count,
            player.total.as_micros(),
            player.max.as_micros(),
            appearance.count,
            appearance.total.as_micros(),
            appearance.max.as_micros(),
            equipment.count,
            equipment.total.as_micros(),
            equipment.max.as_micros(),
            files.count,
            files.total.as_micros(),
            files.max.as_micros(),
        ));
        // Do not charge the log write itself to the next scheduling gap.
        *self = Self::new(now);
        self.token = Some(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_players_settings_cannot_start_a_session_or_a_legs_test() {
        let cfg = offline(Config {
            enabled: true,
            hud: true,
            legs_test: 3,
            voice: crate::voice::Mode::Open,
            ..Default::default()
        });
        assert!(!cfg.enabled && !cfg.hud && !cfg.discord_rpc);
        assert_eq!(cfg.voice, crate::voice::Mode::Off);
        assert_eq!(cfg.legs_test, 0);
    }

    #[test]
    fn each_button_selects_exactly_one_experiment() {
        let now = Instant::now();
        let mut probe = Profiler::new(now);
        for (index, expected) in [
            // tick, player, appearance, equipment, file updates
            [true, true, true, true, true],
            [false, false, false, false, true],
            [true, false, true, true, true],
            [true, true, false, true, true],
            [true, true, true, false, true],
            [true, true, true, true, false],
            [false, false, false, false, false],
        ]
        .into_iter()
        .enumerate()
        {
            let token = (7 << 8) | index;
            assert_eq!(mode(token) as usize, index);
            let run = probe.begin_window(now, token, |_| {});
            let mut called = [false; 3];
            for section in [Section::Player, Section::Appearance, Section::Equipment] {
                probe.measure(section, || called[section as usize] = true);
            }
            assert_eq!(
                [
                    run,
                    called[0],
                    called[1],
                    called[2],
                    mode(token).runs_files()
                ],
                expected
            );
        }
    }

    #[test]
    fn changes_drop_transition_gaps_and_keep_real_gaps_unclamped() {
        let t = Instant::now();
        let mut probe = Profiler::new(t);
        probe.begin_window(t, 0, |_| {});
        probe.begin_window(t + SETTLE, 0, |_| {});
        assert_eq!(probe.gaps.count, 0);
        probe.begin_window(t + SETTLE + Duration::from_millis(410), 0, |_| {});
        assert_eq!(probe.gaps.max.as_millis(), 410);
        assert_eq!(probe.over_50ms, 1);
        probe.measure(Section::Player, || true);
        probe.begin_window(t + SETTLE + Duration::from_secs(2), 256, |_| {});
        assert_eq!(probe.gaps.count, 0);
        assert_eq!(probe.over_50ms, 0);
        assert_eq!(probe.sections[0].count, 0);
    }

    #[test]
    fn script_pause_still_reports_gaps_without_claiming_game_work() {
        let t = Instant::now();
        let mut probe = Profiler::new(t);
        let token = (73 << 8) | Mode::PauseScript as usize;
        let mut lines = Vec::new();
        for now in [t, t + SETTLE, t + SETTLE + WINDOW] {
            assert!(!probe.begin_window(now, token, |msg| lines.push(msg.to_owned())));
            probe.finish(now, |msg| lines.push(msg.to_owned()));
        }
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("run=73 mode=PauseScript gaps=1"));
        assert!(lines[1].contains("work_us[n,mean,max]=0,0,0"));
        assert!(probe.previous.is_none());
    }

    #[test]
    fn file_switch_stops_real_reads_and_writes_and_recovers() {
        // This is the only test that changes the UI selection.
        let dir = std::env::temp_dir().join(format!("multi-diag-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let settings = dir.join("settings.ini");
        let status = dir.join("status.ini");
        let shared = Shared::new();
        let live = Live::new(settings.clone(), status.clone(), Config::default());
        for choice in [Mode::Files, Mode::Both, Mode::PauseScript, Mode::Control] {
            select(choice);
            let id = SELECTION.load(Ordering::Relaxed);
            assert_eq!(selected(), choice);
            let requested = format!("enabled=1\nvoice=open\nhud=1\nlegs_test=1\nname=test{id}\n");
            std::fs::write(&settings, &requested).unwrap();
            std::fs::write(&status, "unchanged").unwrap();
            let before = live.version();
            file_cycle(&live, &shared);
            let report = std::fs::read_to_string(&status).unwrap();
            assert_eq!(std::fs::read_to_string(&settings).unwrap(), requested);
            if choice.runs_files() {
                assert!(live.version() > before);
                assert!(!live.config().enabled && !live.config().hud);
                assert!(report.contains("state=off\n") && report.contains("discord_rpc=0\n"));
            } else {
                assert_eq!(live.version(), before);
                assert_eq!(report, "unchanged");
            }
            assert_eq!(take_files(id).count, u64::from(choice.runs_files()));
        }
        std::fs::remove_file(settings).unwrap();
        std::fs::remove_file(status).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
