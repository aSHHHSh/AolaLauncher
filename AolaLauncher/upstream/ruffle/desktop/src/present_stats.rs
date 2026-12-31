//! Main-window timings. One completed interval is kept for the HUD. Avoid
//! sorting, heap work or file output on the normal per-frame path.
use std::cell::RefCell;
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy)]
pub struct Recent {
    pub fps: f64,
    pub max_frame_ms: f64,
    pub max_surface_ms: f64,
}

#[derive(Default)]
struct WindowStats {
    last: Option<Instant>,
    elapsed: Duration,
    count: u32,
    slow: u32,
    max_frame: Duration,
    max_before_draw: Duration,
    max_movie: Duration,
    max_acquire: Duration,
    max_gui: Duration,
    max_submit: Duration,
    max_surface: Duration,
    recent: Option<Recent>,
}

#[derive(Clone, Copy)]
pub struct PresentTimes {
    pub redraw: Instant,
    pub acquire: Instant,
    pub acquired: Instant,
    pub submit: Instant,
    pub presented: Instant,
}

thread_local! {
    static WINDOW: RefCell<WindowStats> = RefCell::new(WindowStats::default());
}

pub fn recent() -> Option<Recent> {
    WINDOW.with_borrow(|s| s.recent)
}

pub fn reset() {
    WINDOW.with_borrow_mut(|s| *s = WindowStats::default());
}

fn ms(d: Duration) -> f64 {
    d.as_micros() as f64 / 1_000.0
}

impl WindowStats {
    fn observe(&mut self, t: PresentTimes) -> bool {
        let Some(prev) = self.last.replace(t.presented) else { return false };
        let interval = t.presented.saturating_duration_since(prev);
        self.elapsed += interval;
        self.count += 1;
        self.slow += u32::from(interval >= Duration::from_millis(50));
        self.max_frame = self.max_frame.max(interval);
        self.max_before_draw = self.max_before_draw.max(t.redraw.saturating_duration_since(prev));
        self.max_movie = self.max_movie.max(t.acquire.saturating_duration_since(t.redraw));
        let acquire = t.acquired.saturating_duration_since(t.acquire);
        let submit = t.presented.saturating_duration_since(t.submit);
        self.max_acquire = self.max_acquire.max(acquire);
        self.max_gui = self.max_gui.max(t.submit.saturating_duration_since(t.acquired));
        self.max_submit = self.max_submit.max(submit);
        self.max_surface = self.max_surface.max(acquire + submit);
        self.elapsed >= Duration::from_secs(1)
    }

    fn finish(&mut self) -> Recent {
        let recent = Recent {
            fps: f64::from(self.count) / self.elapsed.as_secs_f64(),
            max_frame_ms: ms(self.max_frame),
            max_surface_ms: ms(self.max_surface),
        };
        *self = Self { last: self.last, recent: Some(recent), ..Self::default() };
        recent
    }
}

pub fn record(t: PresentTimes, target: u16) {
    WINDOW.with_borrow_mut(|s| {
        if !s.observe(t) {
            return;
        }
        // Independent maxima, not components to add together. No content, URLs or input.
        if s.slow > 0 || (target >= 50 && f64::from(s.count) < 0.85 * f64::from(target) * s.elapsed.as_secs_f64()) {
            tracing::info!(
                target: "aola_perf",
                kind = "present_window",
                target_fps = target,
                frames = s.count,
                elapsed_ms = ms(s.elapsed),
                slow_50 = s.slow,
                max_frame_ms = ms(s.max_frame),
                before_redraw_ms = ms(s.max_before_draw),
                redraw_to_surface_ms = ms(s.max_movie),
                acquire_ms = ms(s.max_acquire),
                gui_ms = ms(s.max_gui),
                submit_present_ms = ms(s.max_submit),
                "main window frame timings"
            );
        }
        s.finish();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(start: Instant, dt: u64) -> PresentTimes {
        let at = |ms| start + Duration::from_millis(ms);
        PresentTimes {
            redraw: at(dt - 7), acquire: at(dt - 6), acquired: at(dt - 4),
            submit: at(dt - 1), presented: at(dt),
        }
    }

    #[test]
    fn load_stall_does_not_pollute_the_next_second() {
        let t = Instant::now();
        let mut s = WindowStats { last: Some(t), ..Default::default() };
        assert!(s.observe(timing(t, 1200)));
        assert_eq!(s.slow, 1);
        assert_eq!(s.max_before_draw, Duration::from_millis(1193));
        assert_eq!(s.max_gui, Duration::from_millis(3));
        assert_eq!(s.finish().max_frame_ms, 1200.0);
        for i in 1..=50 {
            assert_eq!(s.observe(timing(t, 1200 + 20*i)), i == 50);
        }
        assert_eq!(s.slow, 0);
        let reading = s.finish();
        assert_eq!(reading.fps, 50.0);
        assert_eq!(reading.max_frame_ms, 20.0);
        assert_eq!(reading.max_surface_ms, 3.0);
    }

    #[test]
    fn reset_discards_pause_and_stale_values() {
        let t = Instant::now();
        record(timing(t, 20), 60);
        record(timing(t, 1020), 60);
        assert!(recent().is_some());
        reset();
        record(timing(t, 80_000), 60);
        assert!(recent().is_none());
    }
}
