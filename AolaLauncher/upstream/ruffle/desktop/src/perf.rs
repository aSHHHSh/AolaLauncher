use serde_json::json;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};
use winit::window::Window;

const WARMUP: Duration = Duration::from_secs(2);
const MEASURE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
pub enum Phase {
    Input,
    Task,
    Reclaim,
}

#[derive(Default)]
struct Sample {
    path: Option<PathBuf>,
    first: Option<Instant>,
    first_unix_us: u128,
    last: Option<Instant>,
    intervals_us: Vec<u64>,
    max_private: u64,
    max_input: Duration,
    max_task: Duration,
    max_reclaim: Duration,
    last_memory_sample: Option<Instant>,
}

thread_local! {
    static SAMPLE: RefCell<Option<Sample>> = const { RefCell::new(None) };
    static REPORT: RefCell<Option<String>> = const { RefCell::new(None) };
    static LAST_PRESENT: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn start(path: Option<PathBuf>) {
    SAMPLE.with_borrow_mut(|s| {
        *s = Some(Sample {
            path,
            intervals_us: Vec::with_capacity(3600),
            ..Sample::default()
        })
    });
    REPORT.with_borrow_mut(|s| *s = None);
}

pub fn reset_live() {
    LAST_PRESENT.set(None);
    crate::present_stats::reset();
}

pub fn metadata() {
    reset_live();
    if let Some(path) = std::env::var_os("AOLA_BENCH_OUTPUT") {
        start(Some(path.into()));
    }
}

// The overlay and control panel share a copy on the UI thread. Snapshot sorts
// the interval ring, so keep it out of the per-present path. Raw samples are
// still recorded for each main-window present.
pub fn display_snapshot() -> ruffle_core::aola_telemetry::TelemetrySnapshot {
    type Snapshot = ruffle_core::aola_telemetry::TelemetrySnapshot;
    thread_local! {
        static DISPLAY: RefCell<Option<(Instant, Snapshot)>> = const { RefCell::new(None) };
    }
    DISPLAY.with_borrow_mut(|slot| {
        if let Some((time, snapshot)) = slot.as_ref()
            && time.elapsed() < Duration::from_millis(200)
        {
            return snapshot.clone();
        }
        let snapshot = ruffle_core::aola_telemetry::snapshot();
        *slot = Some((Instant::now(), snapshot.clone()));
        snapshot
    })
}

// Track only elapsed time. No input, asset names or task payloads are stored.
pub fn record_phase(phase: Phase, elapsed: Duration) {
    SAMPLE.with_borrow_mut(|state| {
        if let Some(sample) = state {
            sample.record_phase(phase, elapsed);
        }
    });
}

impl Sample {
    fn record_phase(&mut self, phase: Phase, elapsed: Duration) {
        if self.last.is_none() {
            return; // The first post-warmup presentation anchors the interval data.
        }
        let peak = match phase {
            Phase::Input => &mut self.max_input,
            Phase::Task => &mut self.max_task,
            Phase::Reclaim => &mut self.max_reclaim,
        };
        *peak = (*peak).max(elapsed);
    }

    // Only main-window presents enter this clock. The first frame after warmup
    // anchors the measured intervals, so no warmup time enters the percentiles.
    fn observe(&mut self, now: Instant, private_bytes: impl FnOnce() -> u64) -> bool {
        let first = *self.first.get_or_insert_with(|| {
            self.first_unix_us = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros();
            now
        });
        if now - first < WARMUP {
            return false;
        }
        if self
            .last_memory_sample
            .is_none_or(|last| now - last >= Duration::from_secs(1))
        {
            self.last_memory_sample = Some(now);
            self.max_private = self.max_private.max(private_bytes());
        }
        if let Some(last) = self.last.replace(now) {
            self.intervals_us.push((now - last).as_micros() as u64);
        }
        now - first >= WARMUP + MEASURE
    }

    fn report(&self) -> String {
        let mut sorted = self.intervals_us.clone();
        let n = sorted.len();
        let elapsed: u64 = sorted.iter().sum();
        if elapsed == 0 {
            return "样本不足，请保持游戏在前台后重试".to_owned();
        }
        sorted.sort_unstable();
        let ms = |p: usize| sorted[(n * p).div_ceil(100) - 1] as f64 / 1000.0;
        let count = |us| n - sorted.partition_point(|&v| v < us);
        let memory = if self.max_private == 0 {
            "暂无读数".to_owned()
        } else {
            format!("{:.1} MiB", self.max_private as f64 / 1_048_576.0)
        };
        format!(
            "主窗口  {:.1} FPS  ·  {:.1} 秒\n帧间隔  P95 {:.1} ms  /  P99 {:.1} ms\n≥50 ms  {} 次  ·  ≥100 ms  {} 次\n私有内存采样最大值  {}\n单次耗时峰值  输入 {:.1} ms  ·  异步回调 {:.1} ms  ·  内存维护 {:.1} ms",
            n as f64 * 1_000_000.0 / elapsed as f64,
            elapsed as f64 / 1_000_000.0,
            ms(95),
            ms(99),
            count(50_000),
            count(100_000),
            memory,
            self.max_input.as_secs_f64() * 1000.0,
            self.max_task.as_secs_f64() * 1000.0,
            self.max_reclaim.as_secs_f64() * 1000.0,
        )
    }
}

pub fn show_sample_menu(ui: &mut egui::Ui) {
    ui.separator();
    sample_controls(ui, true);
}

pub fn sample_controls(ui: &mut egui::Ui, in_menu: bool) {
    let elapsed = SAMPLE.with_borrow(|s| {
        s.as_ref()
            .map(|s| s.first.map_or(Duration::ZERO, |t| t.elapsed()))
    });
    if let Some(elapsed) = elapsed {
        if elapsed < WARMUP {
            ui.label("性能采样预热中…");
        } else {
            ui.label(format!(
                "正在采样，还剩 {} 秒",
                (WARMUP + MEASURE)
                    .as_secs()
                    .saturating_sub(elapsed.as_secs())
            ));
        }
        return;
    }
    if ui
        .button("记录 15 秒游戏性能")
        .on_hover_text("预热 2 秒，保持游戏在前台。完成后在此查看结果。")
        .clicked()
    {
        start(None);
        if in_menu {
            ui.close();
        }
    }
    REPORT.with_borrow(|s| {
        if let Some(text) = s {
            ui.label(text.as_str());
            if ui.button("复制性能结果").clicked() {
                ui.ctx().copy_text(text.clone());
            }
        }
    });
}

pub fn presented(window: &Window, now: Instant) {
    if let Some(prev) = LAST_PRESENT.replace(Some(now)) {
        ruffle_core::aola_telemetry::record_frame_interval_us(
            now.saturating_duration_since(prev).as_micros() as u64,
        );
    }
    let finished = SAMPLE.with_borrow_mut(|state| {
        let sample = state.as_mut()?;
        if sample.observe(now, crate::aola_memory_governor::sample_private_bytes) {
            state.take()
        } else {
            None
        }
    });
    let Some(sample) = finished else { return };
    REPORT.with_borrow_mut(|s| *s = Some(sample.report()));
    // Manual samples stay in memory. Preserve the original opt-in JSON export.
    let Some(path) = sample.path else { return };
    let size = window.inner_size();
    let monitor = window.current_monitor().map(|m| {
        json!({"name":m.name(), "width":m.size().width, "height":m.size().height,
               "refresh_mHz":m.refresh_rate_millihertz()})
    });
    let result = json!({"first_present_unix_us":sample.first_unix_us as u64,
        "player_pid":std::process::id(), "intervals_us":sample.intervals_us,
        "max_sampled_private_bytes":sample.max_private,
        "max_input_us":sample.max_input.as_micros() as u64,
        "max_task_us":sample.max_task.as_micros() as u64,
        "max_reclaim_us":sample.max_reclaim.as_micros() as u64,
        "width":size.width, "height":size.height, "scale":window.scale_factor(), "monitor":monitor});
    let staged = path.with_extension("tmp");
    if let Err(err) =
        std::fs::write(&staged, result.to_string()).and_then(|_| std::fs::rename(staged, &path))
    {
        eprintln!("写入本地基准结果失败 {err}");
    }
}

#[cfg(test)]
mod sample_tests {
    use super::*;

    #[test]
    fn warmup_is_excluded_and_memory_is_sampled_at_most_once_per_second() {
        let mut s = Sample::default();
        let t = Instant::now();
        assert!(!s.observe(t, || panic!()));
        assert!(!s.observe(t + Duration::from_millis(1999), || panic!()));
        assert!(!s.observe(t + WARMUP, || 3 << 20));
        for ms in [2016, 2032] {
            assert!(!s.observe(t + Duration::from_millis(ms), || panic!()));
        }
        assert_eq!(s.intervals_us, [16000, 16000]);
        assert!(s.observe(t + WARMUP + MEASURE, || 1 << 20));
        assert_eq!(s.max_private, 3 << 20);
    }

    #[test]
    fn phase_peaks_ignore_warmup_and_stay_independent() {
        let mut s = Sample::default();
        let t = Instant::now();
        s.observe(t, || 0);
        s.record_phase(Phase::Reclaim, Duration::from_secs(1));
        s.observe(t + WARMUP, || 0);
        s.record_phase(Phase::Input, Duration::from_millis(35));
        s.record_phase(Phase::Input, Duration::from_millis(2));
        s.record_phase(Phase::Task, Duration::from_millis(5));
        s.record_phase(Phase::Reclaim, Duration::from_millis(8));
        s.observe(t + WARMUP + MEASURE, || 0);
        assert!(s.report().contains("输入 35.0 ms  ·  异步回调 5.0 ms  ·  内存维护 8.0 ms"));
    }

    #[test]
    fn counts_inclusive_thresholds_and_preserves_raw_order() {
        let mut s = Sample::default();
        assert!(s.report().contains("样本不足"));
        s.intervals_us = vec![100_000, 50_000, 99_999, 49_999];
        let text = s.report();
        assert!(text.contains("≥50 ms  3 次  ·  ≥100 ms  1 次"));
        assert!(text.contains("P99 100.0 ms"));
        assert!(text.contains("暂无读数"));
        assert_eq!(s.intervals_us[0], 100_000);
    }
}
