//! Opt-in local profiling. No model, clothing IDs or lobby data in timing lines.
use super::{Appearance, Duration, Hook, Instant, log_line};
use std::sync::atomic::{AtomicBool, Ordering};

static REQUEST: AtomicBool = AtomicBool::new(false);

pub(crate) fn request_outfit_sample() -> bool {
    crate::game::shared().is_some_and(|shared| {
        shared.connected_since().is_none() && !REQUEST.swap(true, Ordering::Relaxed)
    })
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct Native {
    frequency: u64,
    resolve: u64,
    walk: u64,
    pack: u64,
    query_time: u64,
    queries: u64,
    hits: u64,
}

unsafe extern "C" {
    fn km_last_read(out: *mut Native);
}

impl Native {
    fn micros(self, ticks: u64) -> u128 {
        (u128::from(ticks) * 1_000_000)
            .checked_div(self.frequency.into())
            .unwrap_or(0)
    }
}

#[derive(Default)]
struct Timing {
    total: u128,
    model: u128,
    native: Native,
    complete: bool,
}

impl Timing {
    fn report(&self, hook: &Hook, source: &str) {
        let n = self.native;
        log_line(
            hook,
            &format!(
                "MULTI LOOK {source} ok={} total_us={} model_us={} resolve_us={} walk_us={} pack_us={} query_us={} queries={} reused={}",
                u8::from(self.complete),
                self.total,
                self.model,
                n.micros(n.resolve),
                n.micros(n.walk),
                n.micros(n.pack),
                n.micros(n.query_time),
                n.queries,
                n.hits,
            ),
        );
    }
}

#[derive(Default)]
pub(super) struct Counters {
    next: Option<Instant>,
    session: Option<Instant>,
    ticks: u32,
    automatic: u32,
    manual: u32,
    worst: Option<Timing>,
    previous: Option<Appearance>,
}

impl Counters {
    pub(super) fn tick(
        &mut self,
        hook: &Hook,
        joined: Option<Instant>,
        valid: bool,
        now: Instant,
    ) -> bool {
        if self.session != joined || self.next.is_none_or(|t| now >= t) {
            if self.ticks != 0 {
                log_line(
                    hook,
                    &format!(
                        "MULTI LOOK window connected={} ticks={} automatic={} manual={}",
                        u8::from(self.session.is_some()),
                        self.ticks,
                        self.automatic,
                        self.manual,
                    ),
                );
                if let Some(peak) = self.worst.take() {
                    peak.report(hook, "peak");
                }
            }
            if self.session != joined {
                self.previous = None;
            }
            self.session = joined;
            self.ticks = 0;
            self.automatic = 0;
            self.manual = 0;
            self.next = Some(now + Duration::from_secs(10));
        }
        self.ticks += 1;
        if !REQUEST.swap(false, Ordering::Relaxed) {
            return false;
        }
        if joined.is_some() || !valid {
            log_line(
                hook,
                "MULTI LOOK manual skipped: join in progress or no active character",
            );
            return false;
        }
        true
    }

    fn difference(&mut self, fresh: Option<Appearance>) -> &'static str {
        let Some(current) = fresh.filter(|a| a.outfit.is_some()) else {
            return "unavailable";
        };
        match self.previous.replace(current) {
            None => "first",
            Some(prev) if prev == current => "same",
            Some(_) => "changed",
        }
    }

    pub(super) fn record(
        &mut self,
        hook: &Hook,
        manual: bool,
        fresh: Option<Appearance>,
        start: Instant,
        after_model: Instant,
        called: bool,
    ) {
        let total = start.elapsed().as_micros();
        let mut native = Native::default();
        if called {
            // Same script thread, immediately after km_worn. No pointer is retained.
            unsafe { km_last_read(&mut native) };
        }
        let timing = Timing {
            total,
            model: after_model.duration_since(start).as_micros(),
            native,
            complete: fresh.is_some_and(|a| a.outfit.is_some()),
        };
        if manual {
            self.manual += 1;
            let change = self.difference(fresh);
            timing.report(
                hook,
                &format!("manual sample={} comparison={change}", self.manual),
            );
        } else {
            self.automatic += 1;
            if self.worst.as_ref().is_none_or(|peak| total > peak.total) {
                self.worst = Some(timing);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_request_is_one_shot_and_cannot_prime_a_lobby() {
        use crate::game::{Entity, Module, ScriptMain, Vec3};
        use std::sync::atomic::AtomicU32;

        static READS: AtomicU32 = AtomicU32::new(0);
        static MODEL: u64 = 17;
        unsafe extern "system" fn register(_: Module, _: ScriptMain) {}
        unsafe extern "system" fn wait(_: u32) {}
        unsafe extern "system" fn arg(_: u64) {}
        unsafe extern "system" fn model() -> *mut u64 {
            READS.fetch_add(1, Ordering::Relaxed);
            (&raw const MODEL).cast_mut()
        }
        unsafe extern "system" fn spawn(_: u64, _: Vec3, _: f32, _: *mut Entity) -> i32 {
            0
        }
        unsafe extern "system" fn draw(_: *const u8, _: f32, _: f32, _: f32, _: u32, _: i32) {}
        let hook = Hook {
            script_register: register,
            script_unregister: None,
            script_wait: wait,
            native_init: arg,
            native_exists: None,
            native_push: arg,
            native_call: model,
            spawn_ped: spawn,
            draw_text: draw,
            draw_rect: None,
            notify: None,
            log: None,
            keyboard_register: None,
        };
        let t = Instant::now();
        // No clothing adapter in this fixture. Count actual model calls instead.
        let mut w = unsafe { super::super::Wardrobe::new(&hook, t) };
        let ped = Entity { a: 1, b: 2 };
        assert_eq!(unsafe { w.capture(&hook, None, ped, t) }, None);
        assert_eq!(READS.load(Ordering::Relaxed), 0);
        REQUEST.store(true, Ordering::Relaxed);
        for second in 1..=12 {
            let now = t + Duration::from_secs(second);
            assert_eq!(unsafe { w.capture(&hook, None, ped, now) }, None);
        }
        assert_eq!(READS.load(Ordering::Relaxed), 1);
        assert_eq!(w.profile.automatic, 0);
        let join = t + Duration::from_secs(13);
        REQUEST.store(true, Ordering::Relaxed);
        let first = unsafe { w.capture(&hook, Some(join), ped, join) };
        assert_eq!(first.unwrap().model, MODEL);
        assert_eq!(READS.load(Ordering::Relaxed), 2);
        assert_eq!((w.profile.automatic, w.profile.manual), (1, 0));
        assert_eq!(unsafe { w.capture(&hook, None, ped, join) }, None);
        assert_eq!(READS.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn manual_comparison_ignores_unavailable_outfits() {
        let mut c = Counters::default();
        let mut look = Appearance {
            model: 1,
            outfit: Some(Default::default()),
        };
        assert_eq!(c.difference(Some(look)), "first");
        assert_eq!(c.difference(None), "unavailable");
        assert_eq!(c.difference(Some(look)), "same");
        look.outfit.as_mut().unwrap().0[0] = 42;
        assert_eq!(c.difference(Some(look)), "changed");
        assert_eq!(c.difference(Some(look)), "same");
    }

    #[test]
    fn native_clock_units_and_unsupported_adapter() {
        let mut n = Native::default();
        assert_eq!(n.micros(200), 0);
        n.frequency = 10_000_000;
        assert_eq!(n.micros(1234), 123);
        assert_eq!(std::mem::size_of::<Native>(), 7 * 8);
    }
}
