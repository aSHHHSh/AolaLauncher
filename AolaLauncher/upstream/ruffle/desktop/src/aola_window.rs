use crate::custom_event::RuffleEvent;
use std::cell::Cell;
use std::time::{Duration, Instant};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::EventLoopProxy,
    window::Window,
};

pub const BASE_WIDTH: u32 = 960;
pub const BASE_HEIGHT: u32 = 560;

/// Resolution presets as exact multiples of Aola Star's native 960x560 stage.
pub const RESOLUTION_PRESETS: [(u16, u32, u32, &str); 7] = [
    (100, 960, 560, "960×560 (1x)"),
    (125, 1200, 700, "1200×700 (1.25x)"),
    (150, 1440, 840, "1440×840 (1.5x)"),
    (175, 1680, 980, "1680×980 (1.75x)"),
    (200, 1920, 1120, "1920×1120 (2x)"),
    (250, 2400, 1400, "2400×1400 (2.5x)"),
    (300, 2880, 1680, "2880×1680 (3x)"),
];

/// Special sentinel value for following the current monitor's refresh rate.
pub const FOLLOW_MONITOR_FPS: u16 = 999;

/// Display render frame rate presets (`0` = native SWF render cadence, `999` = follow monitor).
/// NOTE: Display render FPS is strictly decoupled from Flash SWF logic FPS.
pub const FPS_PRESETS: [(u16, &str); 7] = [
    (0, "原生模式"),
    (30, "30 FPS"),
    (60, "60 FPS"),
    (90, "90 FPS"),
    (120, "120 FPS"),
    (144, "144 FPS"),
    (FOLLOW_MONITOR_FPS, "跟随显示器"),
];

/// Background render FPS cap presets (`0` = follow foreground).
pub const BG_FPS_PRESETS: [(u16, &str); 4] = [
    (10, "10 FPS"),
    (15, "15 FPS"),
    (30, "30 FPS"),
    (0, "跟随前台"),
];

/// Motion interpolation presets.
pub const INTERP_PRESETS: [(u8, &str); 3] = [
    (0, "关闭"),
    (1, "标准"),
    (2, "增强"),
];

/// Game speed multiplier presets in percent (`100` = 1.0x).
pub const SPEED_PRESETS: [(u16, &str); 7] = [
    (50, "0.5x"),
    (100, "1.0x (原速)"),
    (125, "1.25x"),
    (150, "1.5x"),
    (200, "2.0x"),
    (300, "3.0x"),
    (400, "4.0x"),
];

/// Modes 0–4 are the complete on-disk format. DLSS never enters SUPER_RES_MODE.
pub const FSR1_MODE: u8 = 4;
#[cfg(windows)]
pub const DLSS_MODE: u8 = 5;
#[cfg(windows)]
const RCAS_MODE: u8 = 1;

/// Override only the final movie viewport. Never replace the windowed filter,
/// scale or the temporary FSR / DLSS selection when entering fullscreen.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FullscreenClarity {
    Follow,
    Native,
    Dlss,
}
pub const SUPER_RES_PRESETS: [(u8, &str, &str); 5] = [
    (0, "关闭", "超分 关"),
    (1, "RCAS 锐化", "RCAS 锐化"),
    (2, "Anime4K", "超分 Anime4K"),
    (3, "Anime4K 强力", "超分 Anime4K+"),
    (FSR1_MODE, "FSR 1 质量 (1.5×)", "FSR 1 质量"),
];

#[cfg(windows)]
#[derive(Clone, Copy)]
struct DlssSession {
    selected: bool,
    fallback_mode: Option<u8>,
    fallback_scale: Option<u16>,
}

#[cfg(windows)]
impl DlssSession {
    fn effective(self, saved: u8, available: impl FnOnce() -> bool) -> u8 {
        if self.selected && available() {
            DLSS_MODE
        } else {
            self.fallback_mode.unwrap_or(saved)
        }
    }

    fn select(&mut self, mode: u8, available: impl FnOnce() -> bool) {
        if mode <= FSR1_MODE {
            self.selected = false;
            self.fallback_mode = Some(mode);
        } else if mode == DLSS_MODE && available() {
            self.selected = true;
        }
    }
}

thread_local! {
    static MOVIE_SIZE: Cell<(f64, f64)> = const { Cell::new((BASE_WIDTH as f64, BASE_HEIGHT as f64)) };
    static SCALE: Cell<Option<u16>> = const { Cell::new(None) };
    static PREFS_LOADED: Cell<bool> = const { Cell::new(false) };
    static RENDER_SCALE: Cell<u16> = const { Cell::new(100) };
    static SUPER_RES_MODE: Cell<u8> = const { Cell::new(1) };
    // Test entries override only this session. save_prefs always writes the saved choices.
    static SESSION_FSR1: Cell<bool> = const { Cell::new(false) };
    #[cfg(windows)]
    static FULLSCREEN_SIZE: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
    static FULLSCREEN_NATIVE: Cell<bool> = const { Cell::new(true) };
    #[cfg(windows)]
    static SESSION_CLARITY: Cell<Option<FullscreenClarity>> = const { Cell::new(None) };
    #[cfg(windows)]
    static SESSION_DLSS: Cell<Option<DlssSession>> = const { Cell::new(None) };
    static SESSION_FPS: Cell<Option<u16>> = const { Cell::new(None) };
    static TARGET_FPS: Cell<u16> = const { Cell::new(0) };
    static SPEED_PERCENT: Cell<u16> = const { Cell::new(100) };
    static MUTED: Cell<bool> = const { Cell::new(false) };
    static MOTION_INTERP: Cell<u8> = const { Cell::new(1) };
    static SPINE_HIGH_FPS: Cell<bool> = const { Cell::new(true) };
    static VSYNC_ENABLED: Cell<bool> = const { Cell::new(true) };
    static BG_FPS_CAP: Cell<u16> = const { Cell::new(0) };
    static PERF_OVERLAY: Cell<bool> = const { Cell::new(false) };
    static LAST_EFFECTIVE_RENDER_FPS: Cell<u16> = const { Cell::new(0) };
}

fn prefs_file() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| std::path::PathBuf::from(root).join("AolaLauncherDev/aola-prefs.ini"))
}

pub fn init_prefs() {
    if PREFS_LOADED.get() {
        return;
    }
    PREFS_LOADED.set(true);
    SESSION_FSR1.set(std::env::var_os("XINGQI_SESSION_FSR1").is_some_and(|v| v == "1"));
    #[cfg(windows)]
    if std::env::var_os("XINGQI_SESSION_DLSS").is_some_and(|v| v == "1") {
        SESSION_DLSS.set(Some(DlssSession {
            selected: true,
            fallback_mode: None,
            fallback_scale: None,
        }));
    }
    if std::env::var_os("XINGQI_SESSION_FPS").is_some_and(|v| v == "60") {
        SESSION_FPS.set(Some(60));
    }
    let Some(path) = prefs_file() else {
        return;
    };
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    for line in content.lines() {
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let val = val.trim();
        match key.trim() {
            "fps" => {
                if let Ok(fps) = val.parse::<u16>()
                    && FPS_PRESETS.iter().any(|(v, _)| *v == fps)
                {
                    TARGET_FPS.set(fps);
                }
            }
            "speed" => {
                if let Ok(pct) = val.parse::<u16>()
                    && SPEED_PRESETS.iter().any(|(v, _)| *v == pct)
                {
                    SPEED_PERCENT.set(pct);
                }
            }
            "super_res" => {
                if let Ok(mode) = val.parse::<u8>()
                    && mode <= FSR1_MODE
                {
                    SUPER_RES_MODE.set(mode);
                }
            }
            "render_scale" => {
                if let Ok(scale) = val.parse::<u16>()
                    && [75, 100, 150, 200].contains(&scale)
                {
                    RENDER_SCALE.set(scale);
                }
            }
            "h5_pet_hd" => {
                if let Ok(v) = val.parse::<u8>() {
                    ruffle_core::aola_h5_pet::set_enabled(v != 0);
                }
            }
            "h5_act_icon" => {
                if let Ok(v) = val.parse::<u8>() {
                    ruffle_core::aola_h5_pet::set_act_icon_enabled(v != 0);
                }
            }
            "ai_sr" => {
                if let Ok(v) = val.parse::<u8>() {
                    ruffle_render_wgpu::aola_sr::set_enabled(v != 0);
                }
            }
            "muted" => {
                if let Ok(v) = val.parse::<u8>() {
                    MUTED.set(v != 0);
                }
            }
            "motion_interp" => {
                if let Ok(v) = val.parse::<u8>() && v <= 2 {
                    MOTION_INTERP.set(v);
                }
            }
            "spine_high_fps" => {
                if let Ok(v) = val.parse::<u8>() {
                    SPINE_HIGH_FPS.set(v != 0);
                }
            }
            "vsync" => {
                if let Ok(v) = val.parse::<u8>() {
                    VSYNC_ENABLED.set(v != 0);
                }
            }
            "bg_fps" => {
                if let Ok(v) = val.parse::<u16>()
                    && BG_FPS_PRESETS.iter().any(|(p, _)| *p == v)
                {
                    BG_FPS_CAP.set(v);
                }
            }
            "fullscreen_native" => match val {
                "0" => FULLSCREEN_NATIVE.set(false),
                "1" => FULLSCREEN_NATIVE.set(true),
                _ => {}
            },
            "perf_overlay" => {
                if let Ok(v) = val.parse::<u8>() {
                    PERF_OVERLAY.set(v != 0);
                }
            }
            _ => {}
        }
    }
    sync_core_motion_settings();
}

fn sync_core_motion_settings() {
    ruffle_core::aola_motion_interp::set_interp_mode(MOTION_INTERP.get());
    ruffle_core::aola_motion_interp::set_spine_high_fps(SPINE_HIGH_FPS.get());
    ruffle_core::aola_motion_interp::set_speed_multiplier(
        f64::from(SPEED_PERCENT.get().max(25)) / 100.0,
    );
}

fn save_prefs() {
    let Some(path) = prefs_file() else {
        return;
    };
    let h5_hd = if ruffle_core::aola_h5_pet::is_enabled() { 1 } else { 0 };
    let h5_act = if ruffle_core::aola_h5_pet::is_act_icon_enabled() { 1 } else { 0 };
    let ai_sr = if ruffle_render_wgpu::aola_sr::is_enabled() { 1 } else { 0 };
    let muted = if MUTED.get() { 1 } else { 0 };
    let spine_hf = if SPINE_HIGH_FPS.get() { 1 } else { 0 };
    let vsync = if VSYNC_ENABLED.get() { 1 } else { 0 };
    let perf_ov = if PERF_OVERLAY.get() { 1 } else { 0 };
    let body = format!(
        "fps={}\nspeed={}\nsuper_res={}\nrender_scale={}\nh5_pet_hd={}\nh5_act_icon={}\nai_sr={}\nmuted={}\nmotion_interp={}\nspine_high_fps={}\nvsync={}\nbg_fps={}\nperf_overlay={}\nfullscreen_native={}\n",
        TARGET_FPS.get(),
        SPEED_PERCENT.get(),
        SUPER_RES_MODE.get(),
        RENDER_SCALE.get(),
        h5_hd,
        h5_act,
        ai_sr,
        muted,
        MOTION_INTERP.get(),
        spine_hf,
        vsync,
        BG_FPS_CAP.get(),
        perf_ov,
        u8::from(FULLSCREEN_NATIVE.get()),
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = std::fs::write(&path, body) {
        tracing::warn!("Could not save Aola preferences: {error}");
    }
}

pub fn set_h5_pet_hd(enabled: bool) {
    init_prefs();
    ruffle_core::aola_h5_pet::set_enabled(enabled);
    save_prefs();
}

pub fn set_h5_act_icon(enabled: bool) {
    init_prefs();
    ruffle_core::aola_h5_pet::set_act_icon_enabled(enabled);
    save_prefs();
}

pub fn set_ai_sr(enabled: bool) {
    init_prefs();
    ruffle_render_wgpu::aola_sr::set_enabled(enabled);
    save_prefs();
}

pub fn is_muted() -> bool {
    init_prefs();
    MUTED.get()
}

pub fn set_muted(muted: bool) {
    init_prefs();
    MUTED.set(muted);
    save_prefs();
}

#[cfg(windows)]
pub(crate) fn set_fullscreen_active(size: Option<(u32, u32)>) {
    // GuiController only calls this for the main Windows launcher viewport.
    let size = size.filter(|&(w, h)| w != 0 && h != 0);
    if FULLSCREEN_SIZE.replace(size) != size {
        log_fullscreen_mode();
    }
}

#[cfg(windows)]
fn log_fullscreen_mode() {
    if let Some((w, h)) = FULLSCREEN_SIZE.get() {
        let scale = configured_render_scale(w, h);
        tracing::info!(target: "aola_perf", mode = super_res_mode(), clarity = ?fullscreen_choice(),
            "Fullscreen {}x{} -> {}x{}", (f64::from(w)*scale).round() as u32,
            (f64::from(h)*scale).round() as u32, w, h);
    }
}

#[cfg(windows)]
fn fullscreen_choice() -> FullscreenClarity {
    init_prefs();
    SESSION_CLARITY.get().unwrap_or(if FULLSCREEN_NATIVE.get() {
        FullscreenClarity::Native
    } else {
        FullscreenClarity::Follow
    })
}

#[cfg(windows)]
pub(crate) fn set_fullscreen_clarity(choice: FullscreenClarity) {
    init_prefs();
    if dlss_session() || SESSION_FSR1.get() {
        SESSION_CLARITY.set(Some(choice));
    } else if choice != FullscreenClarity::Dlss {
        SESSION_CLARITY.set(None);
        FULLSCREEN_NATIVE.set(choice == FullscreenClarity::Native);
        save_prefs();
    }
    log_fullscreen_mode();
}

pub(crate) fn fullscreen_sharpening() -> bool {
    #[cfg(windows)]
    return FULLSCREEN_SIZE.get().is_some() && fullscreen_choice() != FullscreenClarity::Follow;
    #[cfg(not(windows))]
    false
}

pub(crate) fn fullscreen_active() -> bool {
    #[cfg(windows)]
    return FULLSCREEN_SIZE.get().is_some();
    #[cfg(not(windows))]
    false
}

pub fn super_res_mode() -> u8 {
    #[cfg(windows)]
    if fullscreen_sharpening() {
        return if fullscreen_choice() == FullscreenClarity::Dlss
            && dlss_session() && crate::gui::dlss::available()
        {
            DLSS_MODE
        } else {
            RCAS_MODE
        };
    }
    windowed_mode()
}

fn windowed_mode() -> u8 {
    init_prefs();
    let saved = if SESSION_FSR1.get() {
        FSR1_MODE
    } else {
        SUPER_RES_MODE.get()
    };
    #[cfg(windows)]
    if let Some(session) = SESSION_DLSS.get() {
        return session.effective(saved, crate::gui::dlss::available);
    }
    saved
}

#[cfg(windows)]
pub(crate) fn dlss_session() -> bool {
    init_prefs();
    SESSION_DLSS.get().is_some()
}

pub fn set_super_res_mode(mode: u8) {
    init_prefs();
    #[cfg(windows)]
    if let Some(mut session) = SESSION_DLSS.get() {
        session.select(mode, crate::gui::dlss::available);
        SESSION_DLSS.set(Some(session));
        return;
    }
    if mode <= FSR1_MODE {
        SESSION_FSR1.set(false);
        SUPER_RES_MODE.set(mode);
        save_prefs();
    }
}

#[allow(dead_code)]
pub fn spatial_scale() -> bool {
    super_res_mode() != 0
}

#[allow(dead_code)]
pub fn set_spatial_scale(active: bool) {
    set_super_res_mode(u8::from(active));
}

pub fn set_render_scale(scale: u16) {
    init_prefs();
    if [75, 100, 150, 200].contains(&scale) {
        #[cfg(windows)]
        if let Some(mut session) = SESSION_DLSS.get() {
            session.fallback_scale = Some(scale);
            SESSION_DLSS.set(Some(session));
            return;
        }
        RENDER_SCALE.set(scale);
        save_prefs();
    }
}

fn selected_render_scale() -> u16 {
    #[cfg(windows)]
    if let Some(scale) = SESSION_DLSS.get().and_then(|s| s.fallback_scale) {
        return scale;
    }
    RENDER_SCALE.get()
}

pub fn render_scale(width: u32, height: u32) -> f64 {
    if !enabled() {
        return 1.0;
    }
    configured_render_scale(width, height)
}

fn configured_render_scale(width: u32, height: u32) -> f64 {
    if fullscreen_sharpening() {
        return 1.0_f64.min(4096.0 / f64::from(width.max(height).max(1)));
    }
    scale_for_mode(super_res_mode(), width, height)
}

fn scale_for_mode(mode: u8, width: u32, height: u32) -> f64 {
    let scale = match mode {
        FSR1_MODE => 2.0 / 3.0,
        #[cfg(windows)]
        DLSS_MODE => 1.0,
        _ => f64::from(selected_render_scale()) / 100.0,
    };
    scale.min(4096.0 / f64::from(width.max(height).max(1)))
}

pub fn target_fps() -> u16 {
    init_prefs();
    SESSION_FPS.get().unwrap_or_else(|| TARGET_FPS.get())
}

pub fn set_target_fps(fps: u16) {
    init_prefs();
    if FPS_PRESETS.iter().any(|(v, _)| *v == fps) {
        SESSION_FPS.set(None);
        TARGET_FPS.set(fps);
        save_prefs();
    }
}

pub fn speed_percent() -> u16 {
    init_prefs();
    SPEED_PERCENT.get()
}

pub fn set_speed_percent(pct: u16) {
    init_prefs();
    if SPEED_PRESETS.iter().any(|(v, _)| *v == pct) {
        SPEED_PERCENT.set(pct);
        sync_core_motion_settings();
        save_prefs();
    }
}

pub fn motion_interp_mode() -> u8 {
    init_prefs();
    MOTION_INTERP.get()
}

pub fn set_motion_interp_mode(mode: u8) {
    init_prefs();
    let clamped = mode.min(2);
    MOTION_INTERP.set(clamped);
    sync_core_motion_settings();
    save_prefs();
}

pub fn spine_high_fps() -> bool {
    init_prefs();
    SPINE_HIGH_FPS.get()
}

pub fn set_spine_high_fps(enabled: bool) {
    init_prefs();
    SPINE_HIGH_FPS.set(enabled);
    sync_core_motion_settings();
    save_prefs();
}

pub fn vsync_enabled() -> bool {
    init_prefs();
    VSYNC_ENABLED.get()
}

pub fn set_vsync_enabled(enabled: bool) {
    init_prefs();
    VSYNC_ENABLED.set(enabled);
    save_prefs();
}

pub fn bg_fps_cap() -> u16 {
    init_prefs();
    BG_FPS_CAP.get()
}

pub fn set_bg_fps_cap(fps: u16) {
    init_prefs();
    if BG_FPS_PRESETS.iter().any(|(v, _)| *v == fps) {
        BG_FPS_CAP.set(fps);
        save_prefs();
    }
}

pub fn perf_overlay_enabled() -> bool {
    init_prefs();
    PERF_OVERLAY.get()
}

pub fn set_perf_overlay_enabled(enabled: bool) {
    init_prefs();
    PERF_OVERLAY.set(enabled);
    save_prefs();
}

// Native cadence and caps at or below the monitor floor do not need a display query.
fn effective_render_fps(
    target: u16,
    vsync: bool,
    focused: bool,
    background_cap: u16,
    refresh_millihertz: impl FnOnce() -> Option<u32>,
) -> u16 {
    const MIN_HZ: u16 = 30;
    let cap = if focused { 0 } else { background_cap };
    if target == 0 {
        return cap;
    }
    // FOLLOW_MONITOR_FPS exceeds every supported refresh rate, so the cap can go first.
    let requested = if cap == 0 { target } else { target.min(cap) };
    if requested <= MIN_HZ || (!vsync && target != FOLLOW_MONITOR_FPS) {
        return requested;
    }
    let monitor_hz = refresh_millihertz()
        .map(|mhz| ((mhz + 500) / 1000).clamp(u32::from(MIN_HZ), 240) as u16)
        .unwrap_or(60);
    requested.min(monitor_hz)
}

// Winit calls EnumDisplaySettingsExW on Windows. Do not query it once per
// input event and again for every redraw. Mode-only changes expire in 1 s.
thread_local! {
    static REFRESH: Cell<Option<(Instant, Option<u32>)>> = const { Cell::new(None) };
}

pub fn invalidate_refresh_rate() {
    REFRESH.set(None);
}

fn cached_refresh(now: Instant, read: impl FnOnce() -> Option<u32>) -> Option<u32> {
    if let Some((sampled, hz)) = REFRESH.get()
        && now.saturating_duration_since(sampled) < Duration::from_secs(1)
    {
        return hz;
    }
    let hz = read();
    REFRESH.set(Some((now, hz)));
    hz
}

/// Resolves the active display render FPS target (`0` = native SWF render cadence).
pub fn resolve_effective_render_fps(window: &Window, focused: bool, minimized: bool) -> u16 {
    if minimized {
        LAST_EFFECTIVE_RENDER_FPS.set(0);
        return 0;
    }
    let effective = effective_render_fps(target_fps(), vsync_enabled(), focused, bg_fps_cap(), || {
        cached_refresh(Instant::now(), || {
            window.current_monitor()
                .or_else(|| window.primary_monitor())
                .and_then(|m| m.refresh_rate_millihertz())
        })
    });
    LAST_EFFECTIVE_RENDER_FPS.set(effective);
    effective
}

pub fn speed_multiplier() -> f64 {
    init_prefs();
    f64::from(SPEED_PERCENT.get().max(25)) / 100.0
}

pub fn enabled() -> bool {
    std::env::var_os("AOLA_START_URL").is_some() || std::env::var_os("AOLA_LOCAL_UI").is_some()
}

fn scale_file() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| std::path::PathBuf::from(root).join("AolaLauncherDev/window-scale.txt"))
}

pub fn preferred_scale() -> u16 {
    if let Some(scale) = SCALE.get() {
        return scale;
    }
    let scale = scale_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|value| value.trim().parse().ok())
        .filter(|scale| RESOLUTION_PRESETS.iter().any(|(s, _, _, _)| s == scale))
        .unwrap_or(150);
    SCALE.set(Some(scale));
    scale
}

pub fn show_scale_menu(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    if !enabled() {
        return;
    }
    let current = preferred_scale();
    let current_label = RESOLUTION_PRESETS
        .iter()
        .find(|(s, _, _, _)| *s == current)
        .map_or("分辨率", |(_, w, h, _)| {
            match (*w, *h) {
                (960, 560) => "960×560",
                (1200, 700) => "1200×700",
                (1440, 840) => "1440×840",
                (1680, 980) => "1680×980",
                (1920, 1120) => "1920×1120",
                (2400, 1400) => "2400×1400",
                (2880, 1680) => "2880×1680",
                _ => "分辨率",
            }
        });
    ui.menu_button(format!("分辨率 {current_label}"), |ui| {
        for (scale, _, _, label) in RESOLUTION_PRESETS {
            if ui.selectable_label(scale == current, label).clicked() {
                let _ = events.send_event(RuffleEvent::AolaWindowScale(scale));
                ui.close();
            }
        }
    });
}

pub fn show_fps_menu(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    if !enabled() {
        return;
    }
    let current = target_fps();
    let effective = LAST_EFFECTIVE_RENDER_FPS.get();
    let title = match current {
        0 => "帧率 原生".to_string(),
        FOLLOW_MONITOR_FPS => "帧率 跟随".to_string(),
        v if effective > 0 && effective < v => format!("帧率 {v}→{effective}"),
        v => format!("帧率 {v}"),
    };
    ui.menu_button(title, |ui| {
        if SESSION_FPS.get().is_some() {
            ui.label("本次以 60 FPS 启动。手动选档后才保存新设置。");
        }
        for (fps, label) in FPS_PRESETS {
            if ui.selectable_label(fps == current, label).clicked() {
                let _ = events.send_event(RuffleEvent::AolaFrameRate(fps));
                ui.close();
            }
        }
        ui.separator();
        let cur_interp = motion_interp_mode();
        let interp_label = INTERP_PRESETS
            .iter()
            .find(|(m, _)| *m == cur_interp)
            .map_or("标准", |(_, l)| *l);
        ui.menu_button(format!("运动插值：{interp_label}"), |ui| {
            for (mode, label) in INTERP_PRESETS {
                if ui.selectable_label(mode == cur_interp, label).clicked() {
                    set_motion_interp_mode(mode);
                    ui.close();
                }
            }
        });
        let mut spine_hf = spine_high_fps();
        if ui
            .checkbox(&mut spine_hf, "Spine 高帧率")
            .on_hover_text("允许 Spine 骨骼按实际渲染帧率独立采样（不加速逻辑）")
            .changed()
        {
            set_spine_high_fps(spine_hf);
        }
        let mut vsync = vsync_enabled();
        if ui.checkbox(&mut vsync, "垂直同步").changed() {
            set_vsync_enabled(vsync);
            let _ = events.send_event(RuffleEvent::AolaVsync(vsync));
        }
        let cur_bg = bg_fps_cap();
        let bg_label = BG_FPS_PRESETS
            .iter()
            .find(|(v, _)| *v == cur_bg)
            .map_or("15 FPS", |(_, l)| *l);
        ui.menu_button(format!("后台帧率限制：{bg_label}"), |ui| {
            for (cap, label) in BG_FPS_PRESETS {
                if ui.selectable_label(cap == cur_bg, label).clicked() {
                    set_bg_fps_cap(cap);
                    ui.close();
                }
            }
        });
        let mut perf_ov = perf_overlay_enabled();
        if ui.checkbox(&mut perf_ov, "性能监视器").changed() {
            set_perf_overlay_enabled(perf_ov);
        }
        crate::perf::show_sample_menu(ui);
    });
}

#[cfg(windows)]
fn sample_process_cpu_percent() -> Option<f64> {
    use std::cell::RefCell;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        fn as_u64(self) -> u64 {
            ((self.high as u64) << 32) | (self.low as u64)
        }
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    thread_local! {
        static STATE: RefCell<Option<(Instant, u64, f64)>> = const { RefCell::new(None) };
    }
    let now = Instant::now();
    if let Some((then, _, cached)) = STATE.with_borrow(|s| *s)
        && now.saturating_duration_since(then) < Duration::from_millis(500)
    {
        return Some(cached);
    }
    let mut c = FileTime::default();
    let mut e = FileTime::default();
    let mut k = FileTime::default();
    let mut u = FileTime::default();
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    if ok == 0 {
        return None;
    }
    let total_100ns = k.as_u64().saturating_add(u.as_u64());
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0)
        .max(1.0);
    STATE.with(|s| {
        let mut guard = s.borrow_mut();
        match *guard {
            None => {
                *guard = Some((now, total_100ns, 0.0));
                Some(0.0)
            }
            Some((prev_t, prev_cpu, cached_pct)) => {
                let dt = now.saturating_duration_since(prev_t).as_secs_f64();
                if dt >= 0.5 {
                    let delta_secs = total_100ns.saturating_sub(prev_cpu) as f64 * 1e-7;
                    let pct = ((delta_secs / (dt * cpus)) * 100.0).clamp(0.0, 100.0);
                    *guard = Some((now, total_100ns, pct));
                    Some(pct)
                } else {
                    Some(cached_pct)
                }
            }
        }
    })
}

#[cfg(not(windows))]
fn sample_process_cpu_percent() -> Option<f64> {
    None
}

/// Renders a real-time measured performance monitor overlay in the top-right corner.
pub fn show_perf_overlay(ctx: &egui::Context, window: &Window) {
    if !enabled() || !perf_overlay_enabled() {
        return;
    }
    let tel = crate::perf::display_snapshot();
    let recent = crate::present_stats::recent();
    let mot = ruffle_core::aola_motion_interp::perf_snapshot();
    let eff_fps = LAST_EFFECTIVE_RENDER_FPS.get();
    let target_str = if eff_fps == 0 {
        format!("原生 ({:.0} FPS)", mot.swf_logic_fps)
    } else {
        format!("{eff_fps} FPS")
    };
    let cpu_str = match sample_process_cpu_percent() {
        Some(pct) => format!("{pct:.1}%"),
        None => "暂不可用".to_string(),
    };
    let mem_str = if tel.private_bytes > 0 {
        format!("{:.0} MB", tel.private_bytes as f64 / (1024.0 * 1024.0))
    } else {
        "暂不可用".to_string()
    };
    let _ = window;
    egui::Area::new(egui::Id::new("aola_perf_overlay"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-10.0, 32.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .fill(egui::Color32::from_rgba_unmultiplied(12, 18, 26, 205))
                .stroke(egui::Stroke::new(
                    1.0,
                    egui::Color32::from_rgba_unmultiplied(80, 140, 180, 120),
                ))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);
                    ui.visuals_mut().override_text_color = Some(egui::Color32::from_rgb(234, 242, 248));
                    egui::Grid::new("aola_perf_grid")
                        .num_columns(2)
                        .spacing([12.0, 2.0])
                        .show(ui, |ui| {
                            ui.label("逻辑帧率");
                            ui.label(format!(
                                "{:.1} / {:.0} FPS",
                                mot.measured_logic_fps, mot.swf_logic_fps
                            ));
                            ui.end_row();

                            ui.label("目标渲染");
                            ui.label(target_str);
                            ui.end_row();

                            ui.label("最近 1 秒");
                            ui.label(recent.map_or_else(|| "采样中".into(), |s| format!("{:.1} FPS", s.fps)));
                            ui.end_row();

                            ui.label("近 1 秒最长帧");
                            ui.label(recent.map_or_else(|| "采样中".into(), |s| format!("{:.2} ms", s.max_frame_ms)));
                            ui.end_row();

                            ui.label("取帧与提交峰值");
                            ui.label(recent.map_or_else(|| "采样中".into(), |s| format!("{:.2} ms", s.max_surface_ms)));
                            ui.end_row();

                            ui.label("近 512 帧平均");
                            ui.label(format!("{:.1} FPS", tel.actual_fps));
                            ui.end_row();

                            ui.label("插值对象");
                            ui.label(format!("{}", mot.active_interp_objects));
                            ui.end_row();

                            ui.label("逻辑耗时");
                            ui.label(format!("{:.2} ms", mot.last_logic_us as f64 / 1000.0));
                            ui.end_row();

                            ui.label("游戏绘制耗时");
                            ui.label(format!("{:.2} ms", tel.last_render_us as f64 / 1000.0));
                            ui.end_row();

                            ui.label("近 512 帧 P99");
                            ui.label(format!("{:.2} ms", tel.p99_frame_ms));
                            ui.end_row();

                            ui.label("CPU 占用");
                            ui.label(cpu_str);
                            ui.end_row();

                            ui.label("私有提交内存");
                            ui.label(mem_str);
                            ui.end_row();

                            ui.label("插值缓存");
                            ui.label(format!(
                                "{} 项 ({:.1} KB)",
                                mot.cache_entries,
                                mot.cache_bytes as f64 / 1024.0
                            ));
                            ui.end_row();
                        });
                });
        });
}

#[cfg(windows)]
fn dlss_button(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>, current: u8) -> bool {
    if dlss_session()
        && ui.add_enabled(
            crate::gui::dlss::available(),
            egui::Button::selectable(current == DLSS_MODE, "DLSS 超分辨率（实验）"),
        ).clicked()
    {
        let _ = events.send_event(RuffleEvent::AolaSuperRes(DLSS_MODE));
        return true;
    }
    false
}

#[cfg(windows)]
fn fullscreen_controls(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    use FullscreenClarity::{Dlss, Follow, Native};
    let choice = fullscreen_choice();
    let available = dlss_session() && crate::gui::dlss::available();
    ui.horizontal_wrapped(|ui| {
        ui.label("全屏画质");
        for (preset, label) in [(Native, "原生 + 锐化"), (Follow, "跟随窗口"), (Dlss, "DLSS + 锐化")] {
            if preset == Dlss && !dlss_session() {
                continue;
            }
            if ui.add_enabled(preset != Dlss || available,
                egui::Button::selectable(choice == preset, label)).clicked()
            {
                let _ = events.send_event(RuffleEvent::AolaFullscreenClarity(preset));
            }
        }
    });
    if let Some((w, h)) = FULLSCREEN_SIZE.get() {
        let scale = configured_render_scale(w, h);
        let render_w = (f64::from(w) * scale).round() as u32;
        let render_h = (f64::from(h) * scale).round() as u32;
        ui.label(format!("游戏渲染 {render_w}×{render_h}　全屏输出 {w}×{h}"));
        if fullscreen_sharpening() {
            if super_res_mode() == DLSS_MODE {
                ui.label(crate::gui::dlss::status());
                if let Some((iw, ih)) = crate::gui::dlss::input_size() {
                    ui.weak(format!("DLSS 输入 {iw}×{ih}，重建后进行一次 RCAS 锐化。"));
                }
            } else {
                if choice == Dlss {
                    ui.colored_label(ui.visuals().warn_fg_color, crate::gui::dlss::status());
                }
                ui.weak("当前使用 RCAS 锐化，未启用 DLSS 或 FSR 放大。");
            }
            ui.weak("退出全屏自动恢复窗口画质。要在全屏使用窗口设置，请选「跟随窗口」。");
        }
    } else {
        ui.weak("全屏匹配当前屏幕的桌面分辨率，渲染长边上限 4096。退出后恢复窗口画质。");
    }
    if dlss_session() || SESSION_FSR1.get() {
        ui.weak("本次全屏选择仅在测试会话中生效。");
    }
}

pub fn show_image_controls(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    #[cfg(windows)]
    {
        fullscreen_controls(ui, events);
        if fullscreen_sharpening() {
            return;
        }
    }
    let current = super_res_mode();
    let scale = selected_render_scale();
    ui.label("画面处理");
    ui.horizontal_wrapped(|ui| {
        for (mode, label, _) in SUPER_RES_PRESETS {
            if ui.selectable_label(mode == current, label).clicked() {
                let _ = events.send_event(RuffleEvent::AolaSuperRes(mode));
            }
        }
        #[cfg(windows)]
        dlss_button(ui, events, current);
    });
    #[cfg(windows)]
    if dlss_session() {
        ui.weak("本次画面处理和渲染比例仅用于测试，退出后恢复原设置。");
        if current == DLSS_MODE {
            ui.label(crate::gui::dlss::status());
            if let Some((width, height)) = crate::gui::dlss::input_size() {
                ui.label(format!("原图按 100% 渲染（长边上限 4096），抖动采样至 {width}×{height} 后输入 DLSS。"));
            }
            ui.weak("需要额外显存。二维运动由画面估算，文字和快速移动的物体可能出现拖影。");
            return;
        }
        if !crate::gui::dlss::available() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("DLSS 未启用。{}", crate::gui::dlss::status()),
            );
        } else {
            ui.weak("DLSS 已暂停。重新选择后会重建画面历史。");
        }
    }
    if current == FSR1_MODE {
        ui.weak(format!("内部宽高按 2/3 渲染，经 EASU 放大、RCAS 锐化。切回其他模式恢复 {scale}%。"));
        let temporary = SESSION_FSR1.get();
        #[cfg(windows)]
        let temporary = temporary && !dlss_session();
        if temporary {
            ui.label("仅本次启用 FSR 1。点击上方画面处理选项可保存选择。");
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label("内部渲染比例");
            for pct in [75, 100, 150, 200] {
                if ui.selectable_label(pct == scale, format!("{pct}%")).clicked() {
                    let _ = events.send_event(RuffleEvent::AolaRenderScale(pct));
                }
            }
        });
    }
}

pub fn show_super_res_menu(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    if !enabled() {
        return;
    }
    let current = super_res_mode();
    let title = SUPER_RES_PRESETS
        .iter()
        .find(|(m, _, _)| *m == current)
        .map_or("超分", |(_, _, short)| *short);
    #[cfg(windows)]
    let title = if current == DLSS_MODE { "DLSS 实验" } else { title };
    ui.menu_button(title, |ui| {
        if fullscreen_sharpening() {
            #[cfg(windows)]
            fullscreen_controls(ui, events);
        } else {
            for (mode, label, _) in SUPER_RES_PRESETS {
                if ui.selectable_label(mode == current, label).clicked() {
                    let _ = events.send_event(RuffleEvent::AolaSuperRes(mode));
                    ui.close();
                }
            }
            #[cfg(windows)]
            if dlss_button(ui, events, current) {
                ui.close();
            }
        }
        ui.separator();
        let mut h5_hd = ruffle_core::aola_h5_pet::is_enabled();
        if ui
            .checkbox(&mut h5_hd, "亚比高清立绘 (H5高清)")
            .changed()
        {
            set_h5_pet_hd(h5_hd);
        }
        let mut h5_act = ruffle_core::aola_h5_pet::is_act_icon_enabled();
        if ui
            .checkbox(&mut h5_act, "活动图标高清 (H5)")
            .changed()
        {
            set_h5_act_icon(h5_act);
        }
        let mut ai_sr = ruffle_render_wgpu::aola_sr::is_enabled();
        if ui
            .checkbox(&mut ai_sr, "显卡图标超分 (Compute 2x)")
            .changed()
        {
            set_ai_sr(ai_sr);
        }
    });
}

pub fn show_speed_menu(ui: &mut egui::Ui, events: &EventLoopProxy<RuffleEvent>) {
    if !enabled() {
        return;
    }
    let current = speed_percent();
    let title = if current == 100 {
        "变速 1x".to_string()
    } else {
        let num = format!("{:.2}", f64::from(current) / 100.0);
        format!("变速 {}x", num.trim_end_matches('0').trim_end_matches('.'))
    };
    ui.menu_button(title, |ui| {
        for (pct, label) in SPEED_PRESETS {
            if ui.selectable_label(pct == current, label).clicked() {
                let _ = events.send_event(RuffleEvent::AolaSpeed(pct));
                ui.close();
            }
        }
    });
    if ui
        .button("清转圈/提示")
        .on_hover_text("一键消除卡住的加载转圈与残留悬浮提示框")
        .clicked()
    {
        ruffle_core::aola_packet_tap::request_clear_loading();
    }
    if ui
        .button("释放内存")
        .on_hover_text("回收闲置缓存与贴图，保留当前画面使用的内存页")
        .clicked()
    {
        crate::aola_memory_governor::request_manual_reclaim();
    }
}

pub fn set_movie_size(width: f64, height: f64) {
    if width > 0.0 && height > 0.0 {
        MOVIE_SIZE.set((width, height));
    }
}

pub fn centered_size(window: &Window, menu_height: f64) -> PhysicalSize<u32> {
    let scale = preferred_scale();
    let (target_w, target_h) = RESOLUTION_PRESETS
        .iter()
        .find(|(s, _, _, _)| *s == scale)
        .map(|(_, w, h, _)| (f64::from(*w), f64::from(*h)))
        .unwrap_or_else(|| {
            let (mw, mh) = MOVIE_SIZE.get();
            (mw * f64::from(scale) / 100.0, mh * f64::from(scale) / 100.0)
        });
    let menu = menu_height * window.scale_factor();
    let mut fit: f64 = 1.0;
    let outer = window.outer_size();
    let inner = window.inner_size();
    let border_width = outer.width.saturating_sub(inner.width);
    let border_height = outer.height.saturating_sub(inner.height);
    let monitor = window.current_monitor().or_else(|| window.primary_monitor());
    if let Some(monitor) = monitor.as_ref() {
        let screen = monitor.size();
        let available_width = (f64::from(screen.width) * 0.98 - f64::from(border_width)).max(1.0);
        let available_height =
            (f64::from(screen.height) * 0.94 - f64::from(border_height) - menu).max(1.0);
        fit = fit
            .min(available_width / target_w)
            .min(available_height / target_h);
    }
    let size = PhysicalSize::new(
        (target_w * fit).round().max(1.0) as u32,
        (target_h * fit + menu).round().max(1.0) as u32,
    );
    if let Some(monitor) = monitor {
        let origin = monitor.position();
        let screen = monitor.size();
        window.set_outer_position(PhysicalPosition::new(
            origin.x + screen.width.saturating_sub(size.width + border_width) as i32 / 2,
            origin.y + screen.height.saturating_sub(size.height + border_height) as i32 / 2,
        ));
    }
    size
}

pub fn apply_scale(window: &Window, scale: u16, menu_height: f64) -> Option<PhysicalSize<u32>> {
    if !RESOLUTION_PRESETS.iter().any(|(s, _, _, _)| *s == scale) || window.fullscreen().is_some() {
        return None;
    }
    SCALE.set(Some(scale));
    if let Some(path) = scale_file() {
        let result = std::fs::create_dir_all(path.parent().expect("scale path has a directory"))
            .and_then(|()| std::fs::write(&path, format!("{scale}\n")));
        if let Err(error) = result {
            tracing::warn!("Could not save window resolution scale: {error}");
        }
    }
    let size = centered_size(window, menu_height);
    let _ = window.request_inner_size(size);
    Some(size)
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn fullscreen_preserves_windowed_settings_and_obeys_the_texture_limit() {
        PREFS_LOADED.set(true);
        FULLSCREEN_NATIVE.set(true);
        SESSION_CLARITY.set(None);
        SESSION_DLSS.set(None);
        for mode in 0..=FSR1_MODE {
            SUPER_RES_MODE.set(mode);
            for pct in [75, 100, 150, 200] {
                RENDER_SCALE.set(pct);
                let before = configured_render_scale(1920, 1120);
                set_fullscreen_active(Some((2560, 1440)));
                assert_eq!(super_res_mode(), RCAS_MODE);
                assert_eq!(configured_render_scale(2560, 1440), 1.0);
                assert_eq!(configured_render_scale(8192, 4608), 0.5);
                set_fullscreen_active(None);
                assert_eq!(super_res_mode(), mode);
                assert_eq!(configured_render_scale(1920, 1120), before);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn fullscreen_can_follow_a_temporary_fsr_session_without_saving_it() {
        PREFS_LOADED.set(true);
        SESSION_FSR1.set(true);
        FULLSCREEN_NATIVE.set(true);
        set_fullscreen_active(Some((2560, 1440)));
        set_fullscreen_clarity(FullscreenClarity::Follow);
        assert_eq!(super_res_mode(), FSR1_MODE);
        assert_eq!(configured_render_scale(2560, 1440), 2.0 / 3.0);
        assert!(FULLSCREEN_NATIVE.get());
        set_fullscreen_clarity(FullscreenClarity::Native);
        assert_eq!(super_res_mode(), RCAS_MODE);
        set_fullscreen_active(None);
        assert_eq!(super_res_mode(), FSR1_MODE);
        SESSION_FSR1.set(false);
        SESSION_CLARITY.set(None);
    }

    #[cfg(windows)]
    #[test]
    fn dlss_requires_both_selection_and_availability_and_restores_the_last_choice() {
        for saved in 0..=FSR1_MODE {
            let mut session = DlssSession {
                selected: true,
                fallback_mode: None,
                fallback_scale: None,
            };
            assert_eq!(session.effective(saved, || false), saved);
            assert_eq!(session.effective(saved, || true), DLSS_MODE);
            for other in 0..=FSR1_MODE {
                session.select(other, || panic!());
                assert_eq!(session.effective(saved, || panic!()), other);
                session.select(DLSS_MODE, || false);
                assert_eq!(session.effective(saved, || true), other);
                session.select(DLSS_MODE, || true);
                assert_eq!(session.effective(saved, || true), DLSS_MODE);
                assert_eq!(session.effective(saved, || false), other);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn dlss_comparisons_do_not_replace_saved_mode_or_scale() {
        PREFS_LOADED.set(true);
        SESSION_FSR1.set(false);
        SUPER_RES_MODE.set(FSR1_MODE);
        RENDER_SCALE.set(150);
        SESSION_DLSS.set(Some(DlssSession {
            selected: true,
            fallback_mode: None,
            fallback_scale: None,
        }));
        set_super_res_mode(0);
        set_render_scale(75);
        assert_eq!(super_res_mode(), 0);
        assert_eq!(configured_render_scale(1440, 840), 0.75);
        assert_eq!(scale_for_mode(DLSS_MODE, 1440, 840), 1.0);
        assert_eq!(scale_for_mode(DLSS_MODE, 8192, 4608), 0.5);
        assert_eq!(SUPER_RES_MODE.get(), FSR1_MODE);
        assert_eq!(RENDER_SCALE.get(), 150);
        SESSION_DLSS.set(None);
        assert_eq!(super_res_mode(), FSR1_MODE);
        assert_eq!(configured_render_scale(1440, 840), 2.0 / 3.0);
        assert_eq!(selected_render_scale(), 150);
    }

    #[test]
    fn temporary_fsr_preserves_each_saved_filter_and_scale() {
        PREFS_LOADED.set(true); // Never load or write the player's profile in this test.
        for mode in 0..FSR1_MODE {
            SUPER_RES_MODE.set(mode);
            for scale in [75, 100, 150, 200] {
                RENDER_SCALE.set(scale);
                SESSION_FSR1.set(true);
                assert_eq!(super_res_mode(), FSR1_MODE);
                assert_eq!(configured_render_scale(1440, 840), 2.0 / 3.0);
                assert_eq!(configured_render_scale(8192, 4608), 0.5);
                SESSION_FSR1.set(false);
                assert_eq!(super_res_mode(), mode);
                assert_eq!(configured_render_scale(1440, 840), f64::from(scale) / 100.0);
            }
        }
        SUPER_RES_MODE.set(FSR1_MODE);
        assert_eq!(configured_render_scale(1440, 840), 2.0 / 3.0);
    }
}

#[cfg(test)]
mod render_fps_tests {
    use super::*;

    #[test]
    fn monitor_query_is_shared_until_expiry_or_a_window_change() {
        invalidate_refresh_rate();
        let t = Instant::now();
        let fps = effective_render_fps(120, true, true, 0, || cached_refresh(t, || Some(60_000)));
        assert_eq!(fps, 60);
        assert_eq!(cached_refresh(t + Duration::from_millis(999), || panic!()), Some(60_000));
        assert_eq!(cached_refresh(t + Duration::from_secs(1), || Some(100_000)), Some(100_000));
        invalidate_refresh_rate();
        assert_eq!(cached_refresh(t + Duration::from_secs(1), || None), None);
        assert_eq!(cached_refresh(t + Duration::from_secs(1), || panic!()), None);
        invalidate_refresh_rate();
    }

    fn check_profile(target: u16, vsync: bool, focused: bool, cap: u16) {
        let eager = |hz: u16| {
            let mut fps = if target == FOLLOW_MONITOR_FPS { hz } else { target };
            if vsync {
                fps = fps.min(hz);
            }
            if !focused && cap != 0 {
                fps = if fps == 0 { cap } else { fps.min(cap) };
            }
            fps
        };
        let needs_hz = eager(30) != eager(240);
        for (mhz, hz) in [
            (None, 60),
            (Some(24_000), 30),
            (Some(30_000), 30),
            (Some(59_499), 59),
            (Some(59_500), 60),
            (Some(90_000), 90),
            (Some(144_000), 144),
            (Some(360_000), 240),
        ] {
            let mut calls = 0u8;
            let fps = effective_render_fps(target, vsync, focused, cap, || {
                calls += 1;
                mhz
            });
            assert_eq!(
                (fps, calls),
                (eager(hz), u8::from(needs_hz)),
                "target={target} cap={cap} focused={focused} vsync={vsync} mhz={mhz:?}"
            );
        }
    }

    #[test]
    fn matches_eager_policy_and_only_queries_when_hz_matters() {
        for (target, _) in FPS_PRESETS {
            for (cap, _) in BG_FPS_PRESETS {
                for focused in [false, true] {
                    for vsync in [false, true] {
                        check_profile(target, vsync, focused, cap);
                    }
                }
            }
        }
    }
}
