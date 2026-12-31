//! Adaptive memory governor and Windows working-set policy.
//!
//! A large private commit can be stable while several GiB of RAM remain free.
//! Use it for routine pressure maintenance, not as a signal to repeatedly
//! finish the entire arena and evict scripts on the window thread.
//! Keep emergency work for system pressure, and trim hot pages only as a last
//! resort. Normal collection and incremental GPU sweeps continue during play.

use crate::player::PlayerController;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHECK_INTERVAL: Duration = Duration::from_secs(5);
const BASE_NORMAL_INTERVAL: Duration = Duration::from_secs(120);
const MAX_BACKOFF_INTERVAL: Duration = Duration::from_secs(480);
const PRESSURE_INTERVAL: Duration = Duration::from_secs(45);
const EMERGENCY_INTERVAL: Duration = Duration::from_secs(20);
const SCENE_SWITCH_GRACE_MS: u64 = 10_000;

// Hysteresis thresholds (in MB of private commit / % OS memory load)
const PRESSURE_ENTER_PM_MB: u64 = 3800;
const PRESSURE_EXIT_PM_MB: u64 = 3400;

const OS_PRESSURE_ENTER_LOAD: u32 = 82;
const OS_PRESSURE_EXIT_LOAD: u32 = 75;
// With several GiB still available, keep the interaction guard and incremental
// GC. Low physical or commit headroom still triggers emergency work at any load.
const OS_EMERGENCY_ENTER_LOAD: u32 = 95;
const COMMIT_RESERVE_MB: u64 = 1024;
const OS_EMERGENCY_AVAIL_MB: u64 = 1024;

// Do not page out the active scene on a map change or battle exit.
const MINIMIZED_TRIM_DELAY: Duration = Duration::from_secs(60);
const MINIMIZED_TRIM_COOLDOWN: Duration = Duration::from_secs(300);
const OS_PRESSURE_TRIM_LOAD: u32 = 95;
const OS_PRESSURE_TRIM_AVAIL_MB: u64 = 1024;
const INPUT_GRACE: Duration = Duration::from_secs(2);
const MAX_INPUT_DEFERRAL: Duration = Duration::from_secs(10);
const OS_PRESSURE_TRIM_COOLDOWN: Duration = Duration::from_secs(120);

thread_local! {
    static LAST_INTERACTION: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

pub fn note_interaction() {
    LAST_INTERACTION.set(Some(Instant::now()));
}

static WINDOW_MINIMIZED: AtomicBool = AtomicBool::new(false);
static SMART_WS_TRIM_ENABLED: AtomicBool = AtomicBool::new(true);
static MANUAL_TRIM_REQUESTED: AtomicBool = AtomicBool::new(false);
static MANUAL_RECLAIM_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn is_smart_ws_trim_enabled() -> bool {
    SMART_WS_TRIM_ENABLED.load(Ordering::Relaxed)
}

pub fn set_smart_ws_trim_enabled(enabled: bool) {
    SMART_WS_TRIM_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn set_window_minimized(minimized: bool) {
    WINDOW_MINIMIZED.store(minimized, Ordering::Relaxed);
}

pub fn request_manual_ws_trim() {
    MANUAL_TRIM_REQUESTED.store(true, Ordering::Relaxed);
}

pub fn request_manual_reclaim() {
    MANUAL_RECLAIM_REQUESTED.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GovernorState {
    Normal = 0,
    LowYieldBackoff = 1,
    Pressure = 2,
    Emergency = 3,
}

struct GovernorRuntime {
    state: GovernorState,
    last_check: Option<Instant>,
    last_reclaim: Option<Instant>,
    deferred_since: Option<Instant>,
    minimized_since: Option<Instant>,
    last_ws_trim: Option<Instant>,
    low_yield_streak: u32,
}

impl Default for GovernorRuntime {
    fn default() -> Self {
        Self {
            state: GovernorState::Normal,
            last_check: None,
            last_reclaim: None,
            deferred_since: None,
            minimized_since: None,
            last_ws_trim: None,
            low_yield_streak: 0,
        }
    }
}

#[cfg(all(windows, not(feature = "tracy")))]
unsafe extern "C" {
    fn mi_collect(force: bool);
}

/// Private commit size for an explicit benchmark. Never trim or reclaim here.
pub fn sample_private_bytes() -> u64 {
    #[cfg(windows)]
    {
        win_mem::process_memory_info().map_or(0, |(_, private, _)| private)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[cfg(windows)]
mod win_mem {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    #[repr(C)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            ppsmem_counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
        fn K32EmptyWorkingSet(process: *mut c_void) -> i32;
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    pub fn trim_cold_working_set() {
        let ok = unsafe { K32EmptyWorkingSet(GetCurrentProcess()) } != 0;
        tracing::info!(target: "aola_mem_summary", kind = "working_set_trim", ok, "working set trim");
    }

    /// Returns `(working_set_bytes, private_bytes, page_fault_count)`.
    pub fn process_memory_info() -> Option<(u64, u64, u64)> {
        let mut counters: ProcessMemoryCountersEx = unsafe { zeroed() };
        counters.cb = size_of::<ProcessMemoryCountersEx>() as u32;
        let ok =
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        if ok != 0 {
            Some((
                counters.working_set_size as u64,
                counters.private_usage as u64,
                u64::from(counters.page_fault_count),
            ))
        } else {
            None
        }
    }

    /// Physical load, free physical MiB and available process commit in MiB.
    pub fn system_memory_pressure() -> Option<(u32, u64, u64)> {
        let mut status: MemoryStatusEx = unsafe { zeroed() };
        status.dw_length = size_of::<MemoryStatusEx>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 {
            Some((
                status.dw_memory_load,
                status.ull_avail_phys / (1024 * 1024),
                status.ull_avail_page_file / (1024 * 1024),
            ))
        } else {
            None
        }
    }
}

fn purge_allocator() {
    #[cfg(all(windows, not(feature = "tracy")))]
    unsafe {
        mi_collect(true);
    }
}

fn next_state_with_hysteresis(
    prev: GovernorState,
    pm_mb: u64,
    os_load: u32,
    os_avail_mb: u64,
    commit_avail_mb: u64,
    low_yield_streak: u32,
) -> GovernorState {
    if os_load >= OS_EMERGENCY_ENTER_LOAD
        || os_avail_mb <= OS_EMERGENCY_AVAIL_MB
        || commit_avail_mb <= COMMIT_RESERVE_MB
    {
        return GovernorState::Emergency;
    }

    let enter_pressure = pm_mb >= PRESSURE_ENTER_PM_MB || os_load >= OS_PRESSURE_ENTER_LOAD;
    let stay_pressure = matches!(prev, GovernorState::Pressure | GovernorState::Emergency)
        && (pm_mb > PRESSURE_EXIT_PM_MB || os_load > OS_PRESSURE_EXIT_LOAD);
    if enter_pressure || stay_pressure {
        return GovernorState::Pressure;
    }

    if low_yield_streak >= 2 {
        GovernorState::LowYieldBackoff
    } else {
        GovernorState::Normal
    }
}

fn defer_for_input(idle: Option<Duration>, pending: Duration) -> bool {
    idle.is_some_and(|d| d < INPUT_GRACE) && pending < MAX_INPUT_DEFERRAL
}

fn auto_trim_due(
    enabled: bool,
    minimized_for: Option<Duration>,
    pressure: bool,
    since_trim: Option<Duration>,
) -> bool {
    let cooled = |cooldown| since_trim.is_none_or(|d| d >= cooldown);
    (pressure && cooled(OS_PRESSURE_TRIM_COOLDOWN))
        || (enabled && minimized_for.is_some_and(|d| d >= MINIMIZED_TRIM_DELAY)
            && cooled(MINIMIZED_TRIM_COOLDOWN))
}

#[cfg(test)]
mod working_set_tests {
    use super::*;

    #[test]
    fn stable_private_commit_does_not_restart_emergency_gc() {
        use GovernorState::*;
        let state = |prev, pm, load, free, commit| {
            next_state_with_hysteresis(prev, pm, load, free, commit, 0)
        };
        assert_eq!(state(Normal, 7646, 90, 3001, 4096), Pressure);
        assert_eq!(state(Emergency, 7768, 75, 7852, 4096), Pressure);
        assert_eq!(state(Pressure, 9728, 83, 5059, 4096), Pressure);
        assert_eq!(state(Pressure, 9728, 83, 5059, 512), Emergency);
        assert_eq!(state(Normal, 2000, 80, 800, 4096), Emergency);
        assert_eq!(state(Pressure, 3200, 70, 6000, 4096), Normal);
    }

    #[test]
    fn high_load_with_headroom_uses_pressure_mode() {
        use GovernorState::*;
        for load in 90..=94 {
            for previous in [Normal, Pressure, Emergency] {
                assert_eq!(
                    next_state_with_hysteresis(previous, 7646, load, 2600, 6800, 0),
                    Pressure
                );
            }
        }
    }

    #[test]
    fn emergency_triggers_at_each_reserve_boundary() {
        use GovernorState::*;
        let state = |load, free, commit| {
            next_state_with_hysteresis(Pressure, 4000, load, free, commit, 0)
        };
        assert_eq!(state(94, 1025, 1025), Pressure);
        assert_eq!(state(95, 2600, 6800), Emergency);
        assert_eq!(state(91, 1024, 6800), Emergency);
        assert_eq!(state(91, 2600, 1024), Emergency);
    }

    #[test]
    fn interaction_guard_is_bounded() {
        assert!(defer_for_input(Some(Duration::ZERO), Duration::ZERO));
        assert!(!defer_for_input(None, Duration::ZERO));
        assert!(!defer_for_input(Some(INPUT_GRACE), Duration::ZERO));
        assert!(!defer_for_input(Some(Duration::ZERO), MAX_INPUT_DEFERRAL));
    }

    #[test]
    fn normal_foreground_never_forces_out_active_pages() {
        assert!(!auto_trim_due(true, None, false, None));
        assert!(!auto_trim_due(true, None, false, Some(Duration::from_secs(3600))));
        assert!(!auto_trim_due(true, Some(Duration::from_secs(59)), false, None));
        assert!(auto_trim_due(true, Some(MINIMIZED_TRIM_DELAY), false, None));
        assert!(!auto_trim_due(false, Some(MINIMIZED_TRIM_DELAY), false, None));
        assert!(!auto_trim_due(true, Some(MINIMIZED_TRIM_DELAY), false, Some(Duration::ZERO)));
        assert!(auto_trim_due(false, None, true, None));
        assert!(!auto_trim_due(true, None, true, Some(Duration::from_secs(119))));
    }
}

pub fn tick(player_controller: &PlayerController) {
    thread_local! {
        static RUNTIME: RefCell<GovernorRuntime> = RefCell::new(GovernorRuntime::default());
    }

    let now = Instant::now();
    let manual_trim = MANUAL_TRIM_REQUESTED.swap(false, Ordering::Relaxed);
    let manual_reclaim = MANUAL_RECLAIM_REQUESTED.swap(false, Ordering::Relaxed);

    if manual_trim {
        #[cfg(windows)]
        {
            let _ = std::thread::Builder::new()
                .name("aola-ws-trim-manual".to_string())
                .spawn(win_mem::trim_cold_working_set);
        }
    }

    let should_check = RUNTIME.with_borrow_mut(|rt| {
        // Track continuous minimized duration.
        if WINDOW_MINIMIZED.load(Ordering::Relaxed) {
            rt.minimized_since.get_or_insert(now);
        } else {
            rt.minimized_since = None;
        }
        if manual_reclaim {
            rt.last_check = Some(now);
            return true;
        }
        match rt.last_check {
            None => {
                rt.last_check = Some(now);
                false
            }
            Some(prev) if now.duration_since(prev) >= CHECK_INTERVAL => {
                rt.last_check = Some(now);
                true
            }
            Some(_) => false,
        }
    });
    if !should_check {
        return;
    }
    ruffle_core::aola_h5_pet::schedule_safe_disk_cache_prune();

    #[cfg(windows)]
    let mem_before = win_mem::process_memory_info();
    #[cfg(not(windows))]
    let mem_before: Option<(u64, u64, u64)> = None;

    #[cfg(windows)]
    let (os_load, os_avail_mb, commit_avail_mb) =
        win_mem::system_memory_pressure().unwrap_or((0, u64::MAX, u64::MAX));
    #[cfg(not(windows))]
    let (os_load, os_avail_mb, commit_avail_mb) = (0u32, u64::MAX, u64::MAX);

    let (ws_before, pm_before, page_faults) = mem_before.unwrap_or((0, 0, 0));
    ruffle_core::aola_telemetry::update_process_memory(pm_before, ws_before, page_faults);

    let pm_before_mb = pm_before / (1024 * 1024);
    let ws_before_mb = ws_before / (1024 * 1024);

    // EmptyWorkingSet can remove hot pages too. Never trigger it merely
    // because a map changed, a battle ended or the game has been open a while.
    #[cfg(not(windows))]
    let trimmed_ws = false;
    #[cfg(windows)]
    let trimmed_ws = RUNTIME.with_borrow_mut(|rt| {
        let pressure = os_load >= OS_PRESSURE_TRIM_LOAD
            || os_avail_mb <= OS_PRESSURE_TRIM_AVAIL_MB;
        let minimized_for = rt.minimized_since.map(|t| now.saturating_duration_since(t));
        let since_trim = rt.last_ws_trim.map(|t| now.saturating_duration_since(t));
        if !auto_trim_due(is_smart_ws_trim_enabled(), minimized_for, pressure, since_trim) {
            return false;
        }
        let spawned = std::thread::Builder::new()
            .name("aola-ws-trim".to_owned())
            .spawn(move || {
                // The player might have returned while this worker was queued.
                if pressure || (WINDOW_MINIMIZED.load(Ordering::Relaxed) && is_smart_ws_trim_enabled()) {
                    win_mem::trim_cold_working_set();
                }
            })
            .is_ok();
        if spawned {
            rt.last_ws_trim = Some(now);
        }
        spawned
    });

    let (state, due) = RUNTIME.with_borrow_mut(|rt| {
        rt.state = next_state_with_hysteresis(
            rt.state,
            pm_before_mb,
            os_load,
            os_avail_mb,
            commit_avail_mb,
            rt.low_yield_streak,
        );
        let interval = match rt.state {
            GovernorState::Normal => BASE_NORMAL_INTERVAL,
            GovernorState::LowYieldBackoff => {
                let mult = (rt.low_yield_streak.saturating_sub(1)).min(4);
                (BASE_NORMAL_INTERVAL * (1 + mult)).min(MAX_BACKOFF_INTERVAL)
            }
            GovernorState::Pressure => PRESSURE_INTERVAL,
            GovernorState::Emergency => EMERGENCY_INTERVAL,
        };
        let is_due = manual_reclaim
            || rt
                .last_reclaim
                .is_none_or(|prev| now.duration_since(prev) >= interval);
        if !is_due {
            rt.deferred_since = None;
        } else if !manual_reclaim && rt.state != GovernorState::Emergency {
            let idle = LAST_INTERACTION.get().map(|t| now.saturating_duration_since(t));
            let pending = now.duration_since(*rt.deferred_since.get_or_insert(now));
            if defer_for_input(idle, pending) {
                return (rt.state, false);
            }
        }
        (rt.state, is_due)
    });

    if !due {
        ruffle_core::aola_telemetry::set_governor_state(state as u64);
        return;
    }

    // Avoid non-emergency centralized cleanup during active battle or right after scene switch.
    if !manual_reclaim && state != GovernorState::Emergency {
        let in_battle = ruffle_core::aola_telemetry::is_in_battle();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let last_scene_ms = ruffle_core::aola_telemetry::last_scene_switch_ms();
        let recent_scene = last_scene_ms > 0 && now_ms.saturating_sub(last_scene_ms) < SCENE_SWITCH_GRACE_MS;
        if in_battle || recent_scene {
            ruffle_core::aola_telemetry::set_governor_state(4);
            return;
        }
    }

    ruffle_core::aola_telemetry::set_governor_state(state as u64);
    let aggressive = state == GovernorState::Emergency;

    let Some(mut player) = player_controller.get() else {
        return;
    };
    let reclaim_start = Instant::now();
    let reclaim = player.run_memory_reclaim(aggressive);
    drop(player);

    // GC object counts are not cycle counts. Let normal allocator purging
    // handle routine maintenance instead of forcing collection on the UI thread.
    let allocator_purge_us = if aggressive || manual_reclaim {
        let start = Instant::now();
        purge_allocator();
        start.elapsed().as_micros() as u64
    } else {
        0
    };
    let elapsed = reclaim_start.elapsed();
    crate::perf::record_phase(crate::perf::Phase::Reclaim, elapsed);
    let reclaim_us = elapsed.as_micros() as u64;

    #[cfg(windows)]
    let mem_after = win_mem::process_memory_info();
    #[cfg(not(windows))]
    let mem_after: Option<(u64, u64, u64)> = None;

    let (ws_after, pm_after, pf_after) = mem_after.unwrap_or((ws_before, pm_before, page_faults));
    ruffle_core::aola_telemetry::update_process_memory(pm_after, ws_after, pf_after);

    let pm_after_mb = pm_after / (1024 * 1024);
    let ws_after_mb = ws_after / (1024 * 1024);
    let pm_reclaimed_mb = pm_before_mb.saturating_sub(pm_after_mb);

    RUNTIME.with_borrow_mut(|rt| {
        rt.last_reclaim = Some(now);
        rt.deferred_since = None;
        let evicted = reclaim.evicted_meshes + reclaim.evicted_bitmaps + reclaim.evicted_verified;
        if evicted == 0 && pm_reclaimed_mb < 32 {
            rt.low_yield_streak = rt.low_yield_streak.saturating_add(1).min(8);
        } else {
            rt.low_yield_streak = 0;
        }
    });

    tracing::info!(
        target: "aola_mem_summary",
        kind = "memory_governor",
        reclaim_us,
        cache_sweep_us = reclaim.cache_sweep_us,
        movie_stats_us = reclaim.movie_stats_us,
        gc_us = reclaim.gc_us,
        allocator_purge_us,
        state = ruffle_core::aola_telemetry::governor_state_label(state as u64),
        aggressive,
        trimmed_ws,
        os_load,
        os_avail_mb,
        commit_avail_mb,
        manual_reclaim,
        pm_before_mb,
        pm_after_mb,
        ws_before_mb,
        ws_after_mb,
        page_faults = pf_after,
        movies = reclaim.movies,
        swf_mb = reclaim.swf_bytes / (1024 * 1024),
        bmd_count = reclaim.bmd_count,
        bmd_heap_mb = reclaim.bmd_heap_bytes / (1024 * 1024),
        bmd_mapped_mb = reclaim.bmd_mapped_bytes / (1024 * 1024),
        evicted_meshes = reclaim.evicted_meshes,
        evicted_bitmaps = reclaim.evicted_bitmaps,
        evicted_verified = reclaim.evicted_verified,
        evicted_verified_bytes = reclaim.evicted_verified_bytes,
        gc_before = reclaim.gc_before,
        gc_after = reclaim.gc_after,
        "memory governor cycle"
    );
}
