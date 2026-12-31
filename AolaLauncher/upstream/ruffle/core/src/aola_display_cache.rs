//! Limits rebuildable GPU copies. Original pixel buffers remain owned by
//! ActionScript, and pending GPU writes keep their copy pinned.

use ruffle_render::bitmap::BitmapInfo;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use web_time::Instant;

const DEFAULT_BUDGET_MB: u64 = 384;
// Preserve the former 60 Hz retention times at any display refresh rate.
const EXPIRY_MS: u64 = 6_000;
const RECENT_MS: u64 = 3_000;
const SWEEP_INTERVAL_MS: u64 = 250;

static BUDGET: LazyLock<u64> = LazyLock::new(|| {
    let mb = std::env::var("AOLA_DISPLAY_CACHE_MB")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&mb| mb > 0)
        .unwrap_or(DEFAULT_BUDGET_MB);
    mb.saturating_mul(1024 * 1024)
});

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("AOLA_DISPLAY_CACHE").is_none_or(|value| value != "0")
});

#[derive(Clone, Debug)]
pub(crate) enum CachedImage {
    Unmanaged(BitmapInfo),
    Managed(Arc<Mutex<Entry>>),
}

#[derive(Debug)]
pub(crate) struct Entry {
    image: Option<BitmapInfo>,
    used_at: u64,
    cpu_backed: bool,
    pinned: bool,
}

#[derive(Default)]
struct Cache {
    last_sweep_ms: u64,
    entries: Vec<Weak<Mutex<Entry>>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
    static ORIGIN: Instant = Instant::now();
    // Zero means "never used" in the shape caches.
    static CLOCK_MS: Cell<u64> = const { Cell::new(1) };
}

/// Sample once per tick/draw, never once per bitmap, shape or script call.
/// This clock is independent of SWF time, playback speed and display FPS.
pub(crate) fn sample_clock() -> u64 {
    let now = ORIGIN.with(|start| start.elapsed().as_millis() as u64 + 1);
    CLOCK_MS.set(now);
    now
}

#[inline]
pub(crate) fn current_ms() -> u64 {
    CLOCK_MS.get()
}

/// Per-player progress only. Movie IDs do not pin movies or GC objects.
/// Each slice visits at most 8 movies and 256 GPU-capable characters.
#[derive(Default)]
pub(crate) struct IdleSweep {
    movies: Vec<usize>,
    offset: usize,
    next_ms: u64,
    last_scene: u64,
    next_prune_ms: u64,
}

impl IdleSweep {
    pub fn prune_due(&mut self, now: u64) -> bool {
        if now < self.next_prune_ms {
            return false;
        }
        self.next_prune_ms = now + 100;
        true
    }

    pub fn visit(
        &mut self,
        now: u64,
        in_battle: bool,
        scene: u64,
        movies: impl Iterator<Item = usize>,
        mut trim: impl FnMut(usize, usize, usize) -> (usize, bool),
    ) {
        if self.last_scene != scene {
            self.last_scene = scene;
            self.movies.clear();
            self.offset = 0;
            self.next_ms = now + 10_000;
        }
        if in_battle || now < self.next_ms {
            return;
        }
        if self.movies.is_empty() {
            self.movies.extend(movies);
        }
        let mut remaining = 256;
        for _ in 0..8 {
            let Some(&key) = self.movies.last() else { break };
            let (visited, finished) = trim(key, self.offset, remaining);
            if finished {
                self.movies.pop();
                self.offset = 0;
            } else {
                self.offset += visited;
            }
            remaining -= visited;
            if remaining == 0 {
                break;
            }
        }
        // No bursts after a stall or a battle. Space slices even on faster displays.
        self.next_ms = now + if self.movies.is_empty() { 2_000 } else { 16 };
    }
}

impl CachedImage {
    pub(crate) fn new(image: BitmapInfo) -> Self {
        Self::register(image, false)
    }

    pub(crate) fn new_cpu_backed(image: BitmapInfo) -> Self {
        Self::register(image, true)
    }

    fn register(image: BitmapInfo, cpu_backed: bool) -> Self {
        if !*ENABLED {
            return Self::Unmanaged(image);
        }
        CACHE.with_borrow_mut(|cache| {
            let entry = Arc::new(Mutex::new(Entry {
                image: Some(image),
                used_at: current_ms(),
                cpu_backed,
                pinned: false,
            }));
            cache.entries.push(Arc::downgrade(&entry));
            Self::Managed(entry)
        })
    }

    pub(crate) fn set_gpu_authoritative(&self, pinned: bool) {
        if let Self::Managed(entry) = self
            && let Ok(mut entry) = entry.lock()
        {
            entry.pinned = pinned;
        }
    }

    pub(crate) fn is_available(&self) -> bool {
        match self {
            Self::Unmanaged(_) => true,
            Self::Managed(entry) => entry.lock().is_ok_and(|entry| entry.image.is_some()),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn matches_dimensions(&self, width: u32, height: u32) -> bool {
        let matches = |image: &BitmapInfo| image.width == width && image.height == height;
        match self {
            Self::Unmanaged(image) => matches(image),
            Self::Managed(entry) => entry.lock().is_ok_and(|entry| entry.image.as_ref().is_some_and(matches)),
        }
    }

    pub(crate) fn get(&self) -> Option<BitmapInfo> {
        match self {
            Self::Unmanaged(image) => Some(image.clone()),
            Self::Managed(entry) => {
                let mut entry = entry.lock().ok()?;
                entry.used_at = current_ms();
                entry.image.clone()
            }
        }
    }
}

pub(crate) struct Frame(bool);

impl Frame {
    pub(crate) fn start(drawing: bool) -> Self {
        if drawing {
            sample_clock();
        }
        Self(drawing && *ENABLED)
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if self.0 {
            CACHE.with_borrow_mut(|cache| cache.sweep_if_due(current_ms()));
        }
    }
}

impl Cache {
    fn sweep_if_due(&mut self, now_ms: u64) {
        if now_ms.saturating_sub(self.last_sweep_ms) >= SWEEP_INTERVAL_MS {
            self.last_sweep_ms = now_ms;
            self.sweep(now_ms, *BUDGET);
        }
    }

    fn sweep(&mut self, now_ms: u64, budget: u64) {
        let mut live_bytes = 0;
        let mut released_bytes = 0;
        let mut released_cpu_backed_bytes = 0;
        let mut older = Vec::new();
        self.entries.retain(|weak| {
            let Some(entry) = weak.upgrade() else { return false };
            let Ok(mut state) = entry.lock() else { return false };
            let Some(image) = &state.image else { return false };
            let bytes = u64::from(image.width) * u64::from(image.height) * 4;
            let age = now_ms.saturating_sub(state.used_at);
            // Shapes and other callers can retain BitmapHandle independently.
            // Such callers must continue seeing later updates to this handle.
            let evictable = !state.pinned
                && (!state.cpu_backed || Arc::strong_count(&image.handle.0) == 1);
            if evictable && age >= EXPIRY_MS {
                state.image = None;
                released_bytes += bytes;
                if state.cpu_backed {
                    released_cpu_backed_bytes += bytes;
                }
                return false;
            }
            live_bytes += bytes;
            if evictable && age >= RECENT_MS {
                older.push((state.used_at, bytes, weak.clone()));
            }
            true
        });
        if live_bytes > budget {
            older.sort_unstable_by_key(|(last_used, _, _)| *last_used);
            for (_, bytes, entry) in older {
                if live_bytes <= budget {
                    break;
                }
                if let Some(entry) = entry.upgrade()
                    && let Ok(mut entry) = entry.lock()
                    && !entry.pinned
                    && now_ms.saturating_sub(entry.used_at) >= RECENT_MS
                    && entry.image.as_ref().is_some_and(|image| {
                        !entry.cpu_backed || Arc::strong_count(&image.handle.0) == 1
                    })
                {
                    entry.image = None;
                    live_bytes -= bytes;
                    released_bytes += bytes;
                    if entry.cpu_backed {
                        released_cpu_backed_bytes += bytes;
                    }
                }
            }
        }
        if released_bytes > 0 {
            tracing::info!(
                target: "aola_memory", kind = "display_cache_evict",
                released_bytes, released_cpu_backed_bytes, live_bytes, "released rebuildable GPU caches"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruffle_render::bitmap::{BitmapHandle, BitmapHandleImpl};

    #[derive(Debug)]
    struct Texture;
    impl BitmapHandleImpl for Texture {}

    fn texture(cache: &mut Cache, used_at: u64) -> CachedImage {
        let entry = Arc::new(Mutex::new(Entry {
            image: Some(BitmapInfo {
                width: 128,
                height: 128,
                handle: BitmapHandle(Arc::new(Texture)),
            }),
            used_at,
            cpu_backed: true,
            pinned: false,
        }));
        cache.entries.push(Arc::downgrade(&entry));
        CachedImage::Managed(entry)
    }

    #[test]
    fn retention_is_independent_of_display_frequency() {
        for hz in [30, 60, 90, 120, 144, 240] {
            for phase in 0..16 {
                let start = 1_000 + phase * 1_000 / hz;
                let mut cache = Cache {
                    last_sweep_ms: start - phase * SWEEP_INTERVAL_MS / 16,
                    ..Cache::default()
                };
                let idle = texture(&mut cache, start);
                let reused = texture(&mut cache, start);
                for i in 0..=7 * hz {
                    let now = start + i * 1_000 / hz;
                    CLOCK_MS.set(now);
                    if i == 3 * hz {
                        assert!(reused.get().is_some(), "{hz} Hz, phase {phase}");
                    }
                    cache.sweep_if_due(now);
                    if i < 6 * hz {
                        assert!(idle.is_available());
                    }
                }
                assert!(!idle.is_available());
                assert!(reused.is_available());
            }
        }
    }

    #[test]
    fn pressure_evicts_oldest_first_but_respects_live_and_recent_handles() {
        let mut cache = Cache::default();
        let old = texture(&mut cache, 1);
        let warm = texture(&mut cache, 900);
        let recent = texture(&mut cache, 2_000);
        let pinned = texture(&mut cache, 1);
        pinned.set_gpu_authoritative(true);
        let shared = texture(&mut cache, 1);
        CLOCK_MS.set(1);
        let handle = shared.get().unwrap();
        cache.sweep(4_000, 4 * 128 * 128 * 4);
        assert!(!old.is_available() && warm.is_available());
        cache.sweep(4_000, 0);
        assert!(!warm.is_available() && recent.is_available());
        cache.sweep(9_000, 0);
        assert!(shared.is_available() && pinned.is_available());
        drop(handle);
        pinned.set_gpu_authoritative(false);
        cache.sweep(9_001, 0);
        assert!(!shared.is_available() && !pinned.is_available());
    }

    #[test]
    fn bounded_slices_resume_after_battle_and_reset_on_scene_change() {
        let mut plan = IdleSweep::default();
        let mut seen = Vec::new();
        let mut visit = |plan: &mut IdleSweep, ms, battle, scene| {
            let mut count = 0;
            plan.visit(ms, battle, scene, [42].into_iter(), |id, offset, limit| {
                seen.push((id, offset));
                count = limit.min(600 - offset);
                (count, offset + count == 600)
            });
            count
        };
        assert_eq!(visit(&mut plan, 1, false, 0), 256);
        assert_eq!(visit(&mut plan, 2, false, 0), 0);
        assert_eq!(visit(&mut plan, 50, true, 0), 0);
        assert_eq!(visit(&mut plan, 70, false, 0), 256);
        assert_eq!(visit(&mut plan, 90, false, 0), 88);
        assert_eq!(visit(&mut plan, 1000, false, 0), 0);
        assert_eq!(visit(&mut plan, 3000, false, 0), 256);
        assert_eq!(visit(&mut plan, 3100, false, 1), 0);
        assert_eq!(visit(&mut plan, 13099, false, 1), 0);
        assert_eq!(visit(&mut plan, 13100, false, 1), 256);
        assert_eq!(seen, [(42, 0), (42, 256), (42, 512), (42, 0), (42, 0)]);
    }

    #[test]
    fn vanished_movies_do_not_exhaust_a_frame_or_block_future_batches() {
        let mut plan = IdleSweep::default();
        let mut seen = vec![];
        for (now, expected) in [(1, 8), (18, 16), (35, 19)] {
            plan.visit(now, false, 0, 0..19, |key, _, _| {
                seen.push(key);
                (0, true)
            });
            assert_eq!(seen.len(), expected);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..19).collect::<Vec<_>>());
    }
}
