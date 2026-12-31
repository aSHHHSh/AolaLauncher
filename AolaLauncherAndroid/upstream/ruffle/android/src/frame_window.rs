//! 主窗口的帧间隔。每帧只写一个样本，显示统计最多每 250 ms 刷新一次。
use std::time::{Duration, Instant};

const KEEP: usize = 180;
const REFRESH: Duration = Duration::from_millis(250);

pub struct FrameWindow {
    samples: [u64; KEEP],
    len: usize,
    cursor: usize,
    previous: Option<Instant>,
    last_report: Option<Instant>,
}

#[derive(Debug, PartialEq)]
pub struct FrameStats {
    pub mean_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
}

impl Default for FrameWindow {
    fn default() -> Self {
        Self {
            samples: [0; KEEP],
            len: 0,
            cursor: 0,
            previous: None,
            last_report: None,
        }
    }
}

impl FrameWindow {
    pub fn observe(&mut self, now: Instant) -> Option<(u64, Option<FrameStats>)> {
        let previous = self.previous.replace(now)?;
        let us = now.saturating_duration_since(previous).as_micros() as u64;
        self.samples[self.cursor] = us;
        self.cursor = (self.cursor + 1) % KEEP;
        self.len = (self.len + 1).min(KEEP);
        let report = if self.last_report.is_none_or(|t| now.saturating_duration_since(t) >= REFRESH) {
            self.last_report = Some(now);
            Some(self.summary())
        } else {
            None
        };
        Some((us, report))
    }

    fn summary(&self) -> FrameStats {
        let mut scratch = self.samples;
        let sorted = &mut scratch[..self.len];
        sorted.sort_unstable();
        let ms = |us: u64| us as f64 / 1000.0;
        FrameStats {
            mean_ms: sorted.iter().copied().map(ms).sum::<f64>() / self.len as f64,
            p95_ms: ms(sorted[self.len * 95 / 100]),
            p99_ms: ms(sorted[self.len * 99 / 100]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_matches_last_180_intervals_across_wraps() {
        let mut window = FrameWindow::default();
        let mut now = Instant::now();
        let mut reference = Vec::new();
        assert!(window.observe(now).is_none());
        for i in 0..600 {
            let us = 2000 + i * 1777 % 37_000;
            now += Duration::from_micros(us);
            assert_eq!(window.observe(now).unwrap().0, us);
            reference.push(us as f64 / 1000.0);
            let mut expected = reference[reference.len().saturating_sub(180)..].to_vec();
            expected.sort_by(f64::total_cmp);
            let n = expected.len();
            assert_eq!(window.summary(), FrameStats {
                mean_ms: expected.iter().sum::<f64>() / n as f64,
                p95_ms: expected[(n as f64 * 0.95) as usize],
                p99_ms: expected[(n as f64 * 0.99) as usize],
            });
        }
    }

    #[test]
    fn throttles_reports_without_dropping_samples_and_skips_pause() {
        let mut window = FrameWindow::default();
        let t = Instant::now();
        window.observe(t);
        let mut reports = 0;
        for ms in 1..=1000 {
            let (dt, stats) = window.observe(t + Duration::from_millis(ms)).unwrap();
            assert_eq!(dt, 1000);
            reports += usize::from(stats.is_some());
        }
        assert_eq!(reports, 4);
        assert_eq!(window.len, KEEP);
        window = FrameWindow::default();
        let resumed = t + Duration::from_secs(90);
        assert_eq!(window.observe(resumed), None);
        let (_, report) = window.observe(resumed + Duration::from_millis(16)).unwrap();
        assert_eq!(report.unwrap().p99_ms, 16.0);
    }
}
