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
    measurement_start: Option<Instant>,
    last: Option<Instant>,
    intervals_us: Vec<u64>,
    max_private: u64,
    max_input: Duration,
    max_task: Duration,
    max_reclaim: Duration,
    last_memory_sample: Option<Instant>,
    #[cfg(windows)]
    first_mode: Option<u8>,
    #[cfg(windows)]
    mode_changed: bool,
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
        } else {
            self.measurement_start = Some(now);
        }
        now - first >= WARMUP + MEASURE
    }

    // Map actual presentation timestamps to one wall-clock anchor. A late
    // warmup frame and rounding each interval to microseconds both matter.
    fn measurement_bounds(&self) -> Option<(u64, u64)> {
        let first = self.first?;
        let unix_us = |t: Instant| (self.first_unix_us + (t - first).as_micros()) as u64;
        Some((unix_us(self.measurement_start?), unix_us(self.last?)))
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
            "主窗口  {:.1} FPS  ·  {:.1} 秒\n帧间隔  P95 {:.1} ms  /  P99 {:.1} ms  /  最长 {:.1} ms\n≥50 ms  {} 次  ·  ≥100 ms  {} 次\n私有内存采样最大值  {}\n单次耗时峰值  输入 {:.1} ms  ·  异步回调 {:.1} ms  ·  内存维护 {:.1} ms",
            n as f64 * 1_000_000.0 / elapsed as f64,
            elapsed as f64 / 1_000_000.0,
            ms(95),
            ms(99),
            ms(100),
            count(50_000),
            count(100_000),
            memory,
            self.max_input.as_secs_f64() * 1000.0,
            self.max_task.as_secs_f64() * 1000.0,
            self.max_reclaim.as_secs_f64() * 1000.0,
        )
    }
}

// Match gui::movie::movie_top_px and gui::controller::MovieViewport::new.
fn output_height(height: u32, menu_height: u32, dpi: f64) -> u32 {
    let top = (f64::from(menu_height) * dpi).round() as u32;
    height.saturating_sub(top).max(1)
}

fn render_dimension(pixels: u32, scale: f64) -> u32 {
    (f64::from(pixels) * scale).round().max(1.0) as u32
}

fn write_manual(dir: &std::path::Path, start_us: u64, data: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    std::fs::create_dir_all(dir)?;
    let pid = std::process::id();
    for index in 0..1000 {
        let path = dir.join(format!("manual-{pid}-{start_us}-{index}.json"));
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(data)?;
                return Ok(path);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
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

// Snapshot session state on the renderer thread. Keep all legacy JSON fields
// unchanged outside an explicitly requested DLSS session.
#[cfg(windows)]
fn dlss_fields(sample: &Sample) -> Option<serde_json::Value> {
    if !crate::aola_window::dlss_session() {
        return None;
    }
    let mode = crate::aola_window::super_res_mode();
    let input = if mode == crate::aola_window::DLSS_MODE {
        crate::gui::dlss::input_size()
    } else {
        None
    };
    Some(json!({
        "super_res_mode": mode,
        "super_res_mode_start": sample.first_mode,
        "super_res_mode_changed": sample.mode_changed,
        "dlss_available": crate::gui::dlss::available(),
        "dlss_input_width": input.map(|s| s.0),
        "dlss_input_height": input.map(|s| s.1),
    }))
}

#[cfg(windows)]
fn with_dlss_fields(
    mut base: serde_json::Value,
    extra: Option<serde_json::Value>,
) -> serde_json::Value {
    if let (Some(fields), Some(serde_json::Value::Object(extra))) = (base.as_object_mut(), extra) {
        fields.extend(extra);
    }
    base
}

fn export_manual(window: &Window, sample: Sample) {
    let Some(dir) = std::env::var_os("AOLA_PERF_DIR").filter(|path| !path.is_empty()) else {
        return;
    };
    let Some((start_us, end_us)) = sample.measurement_bounds() else {
        return;
    };
    // Only read the window and session's thread-local choices on the UI thread.
    // No window titles, monitor names, paths, input data or movie URLs in JSON.
    let size = window.inner_size();
    let dpi = window.scale_factor();
    let menu = if window.fullscreen().is_none()
        && !std::env::args_os().take_while(|v| v != "--").any(|v| v == "--no-gui")
    {
        crate::gui::MENU_HEIGHT
    } else {
        0
    };
    let width = size.width.max(1);
    let height = output_height(size.height, menu, dpi);
    let scale = crate::aola_window::render_scale(width, height);
    let mode = crate::aola_window::super_res_mode();
    let target = crate::aola_window::target_fps();
    let speed = crate::aola_window::speed_multiplier();
    let vsync = crate::aola_window::vsync_enabled();
    let refresh = window.current_monitor().and_then(|m| m.refresh_rate_millihertz());
    let fullscreen = window.fullscreen().is_some();
    let fullscreen_sharpening = crate::aola_window::fullscreen_sharpening();
    #[cfg(windows)]
    let dlss = dlss_fields(&sample);
    let result = std::thread::Builder::new()
        .name("aola-perf-write".into())
        .spawn(move || {
            let json = json!({
                "player_pid": std::process::id(),
                "first_present_unix_us": sample.first_unix_us as u64,
                "measurement_start_unix_us": start_us,
                "measurement_end_unix_us": end_us,
                "intervals_us": sample.intervals_us,
                "max_interval_us": sample.intervals_us.iter().max(),
                "max_sampled_private_bytes": sample.max_private,
                "max_input_us": sample.max_input.as_micros() as u64,
                "max_task_us": sample.max_task.as_micros() as u64,
                "max_reclaim_us": sample.max_reclaim.as_micros() as u64,
                "output_width": width, "output_height": height, "scale": dpi,
                "render_width": render_dimension(width, scale),
                "render_height": render_dimension(height, scale),
                "render_scale": scale, "super_res_mode": mode, "target_fps": target,
                "fullscreen": fullscreen, "fullscreen_sharpening": fullscreen_sharpening,
                "speed_multiplier": speed, "vsync": vsync, "refresh_mHz": refresh,
            });
            #[cfg(windows)]
            let json = with_dlss_fields(json, dlss);
            if let Err(err) = write_manual(&PathBuf::from(dir), start_us, json.to_string().as_bytes()) {
                eprintln!("写入手动性能采样失败 {err}");
            }
        });
    if let Err(err) = result {
        eprintln!("启动性能采样导出失败 {err}");
    }
}

pub fn presented(window: &Window, now: Instant) {
    if let Some(prev) = LAST_PRESENT.replace(Some(now)) {
        ruffle_core::aola_telemetry::record_frame_interval_us(
            now.saturating_duration_since(prev).as_micros() as u64,
        );
    }
    let finished = SAMPLE.with_borrow_mut(|state| {
        let sample = state.as_mut()?;
        let done = sample.observe(now, crate::aola_memory_governor::sample_private_bytes);
        #[cfg(windows)]
        if sample.last.is_some() && crate::aola_window::dlss_session() {
            let mode = crate::aola_window::super_res_mode();
            sample.mode_changed |= *sample.first_mode.get_or_insert(mode) != mode;
        }
        if done {
            state.take()
        } else {
            None
        }
    });
    let Some(sample) = finished else { return };
    let report = sample.report();
    #[cfg(windows)]
    let report = if sample.mode_changed {
        format!("{report}\n采样中画面处理模式发生变化，请保持同一模式重新记录。")
    } else {
        report
    };
    REPORT.with_borrow_mut(|s| *s = Some(report));
    // Manual exports are independent of the original one-shot benchmark path.
    let Some(path) = sample.path.as_ref() else {
        export_manual(window, sample);
        return;
    };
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
    #[cfg(windows)]
    let result = with_dlss_fields(result, dlss_fields(&sample));
    let staged = path.with_extension("tmp");
    if let Err(err) =
        std::fs::write(&staged, result.to_string()).and_then(|_| std::fs::rename(staged, path))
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
        assert!(text.contains("最长 100.0 ms"));
        assert!(text.contains("暂无读数"));
        assert_eq!(s.intervals_us[0], 100_000);
    }

    #[test]
    fn manual_bounds_use_the_first_post_warmup_present_and_actual_end() {
        let mut sample = Sample::default();
        let t = Instant::now();
        sample.observe(t, || 0);
        assert_eq!(sample.measurement_bounds(), None);
        sample.first_unix_us = 1_000_000;
        let start = t + WARMUP + Duration::from_millis(40);
        sample.observe(start, || 0);
        sample.observe(start + Duration::from_nanos(16_666_800), || 0);
        assert!(sample.observe(t + WARMUP + MEASURE + Duration::from_nanos(1_000_300), || 0));
        assert_eq!(sample.measurement_bounds(), Some((3_040_000, 18_001_000)));
        assert_eq!(sample.intervals_us.iter().sum::<u64>(), 14_960_999);
    }

    #[test]
    fn manual_dimensions_exclude_only_the_visible_menu() {
        assert_eq!(output_height(1080, 24, 1.25), 1050);
        assert_eq!(output_height(592, 24, 115.0 / 96.0), 563);
        assert_eq!(output_height(1080, 0, 1.25), 1080);
        assert_eq!(render_dimension(1050, 2.0 / 3.0), 700);
        assert_eq!(render_dimension(961, 2.0 / 3.0), 641);
    }

    #[test]
    fn manual_exports_do_not_replace_existing_files() {
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("aola-perf-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let first = write_manual(&dir, 123, b"1").unwrap();
        let second = write_manual(&dir, 123, b"2").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"1");
        assert_eq!(std::fs::read(&second).unwrap(), b"2");
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
