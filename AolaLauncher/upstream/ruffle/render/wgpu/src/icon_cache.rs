//! Share only finished, read-only icon upscales within one render backend.
//! The caller always uploads a separate, writable source bitmap.
use lru::LruCache;
use std::num::NonZeroUsize;

const CAPACITY: usize = 224;
const MAX_BYTES: usize = 18 * 1024 * 1024;
const EVICTIONS_PER_FRAME: usize = 4;

// The Windows idle budget is independent of display refresh. Other platforms
// keep their existing frame counter and do not need a monotonic clock here.
#[cfg(windows)]
type IconStamp = std::time::Instant;
#[cfg(windows)]
const ICON_IDLE: std::time::Duration = std::time::Duration::from_secs(6);
#[cfg(not(windows))]
type IconStamp = u64;
#[cfg(not(windows))]
const IDLE_FRAMES: u64 = 360;

struct Entry<T> {
    size: (u32, u32),
    last_used: IconStamp,
    output: T,
}

pub(crate) struct IconCache<T> {
    // Borrowed slice lookup compares the entire RGBA image, including alpha.
    // The same byte stream can also be reshaped, so check dimensions on hits.
    entries: LruCache<Box<[u8]>, Entry<T>>,
    bytes: usize,
    #[cfg(not(windows))]
    frame: u64,
}

// Charge for the CPU key and the 2x RGBA output. Allow for a minimum GPU
// allocation even for tiny icons. This is an estimate, not total device usage.
fn charge(len: usize) -> usize {
    len + (len * 4).max(64 * 1024)
}

impl<T> Default for IconCache<T> {
    fn default() -> Self {
        Self {
            entries: LruCache::new(NonZeroUsize::new(CAPACITY).unwrap()),
            bytes: 0,
            #[cfg(not(windows))]
            frame: 0,
        }
    }
}

impl<T> IconCache<T> {
    fn stamp(&self) -> IconStamp {
        #[cfg(windows)]
        {
            std::time::Instant::now()
        }
        #[cfg(not(windows))]
        {
            self.frame
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn get(&mut self, size: (u32, u32), pixels: &[u8]) -> Option<&T> {
        self.get_at(size, pixels, self.stamp())
    }

    fn get_at(&mut self, size: (u32, u32), pixels: &[u8], now: IconStamp) -> Option<&T> {
        let entry = self.entries.get_mut(pixels)?;
        if entry.size != size {
            return None;
        }
        entry.last_used = now;
        Some(&entry.output)
    }

    pub(crate) fn insert(&mut self, size: (u32, u32), pixels: &[u8], output: T) {
        let cost = charge(pixels.len());
        if cost > MAX_BYTES {
            return;
        }
        let entry = Entry {
            size,
            output,
            last_used: self.stamp(),
        };
        if let Some((removed, _)) = self.entries.push(pixels.into(), entry) {
            self.bytes -= charge(removed.len());
        }
        self.bytes += cost;
        while self.bytes > MAX_BYTES {
            self.remove_oldest();
        }
    }

    fn remove_oldest(&mut self) {
        if let Some((removed, _)) = self.entries.pop_lru() {
            self.bytes -= charge(removed.len());
        }
    }

    pub(crate) fn end_frame(&mut self) {
        #[cfg(not(windows))]
        {
            self.frame = self.frame.wrapping_add(1);
        }
        self.expire_idle(self.stamp());
    }

    fn expire_idle(&mut self, now: IconStamp) {
        for _ in 0..EVICTIONS_PER_FRAME {
            let Some((_, oldest)) = self.entries.peek_lru() else {
                break;
            };
            #[cfg(windows)]
            let keep = now.saturating_duration_since(oldest.last_used) < ICON_IDLE;
            #[cfg(not(windows))]
            let keep = now.wrapping_sub(oldest.last_used) < IDLE_FRAMES;
            if keep {
                break;
            }
            self.remove_oldest();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_requires_identical_pixels_alpha_and_dimensions() {
        let mut c = IconCache::default();
        let mut pixels = vec![23; 24 * 48 * 4];
        c.insert((24, 48), &pixels, 3);
        assert_eq!(c.get((24, 48), &pixels), Some(&3));
        assert!(c.get((48, 24), &pixels).is_none());
        pixels[3] = 0;
        assert!(c.get((24, 48), &pixels).is_none());
        pixels[3] = 23;
        c.insert((48, 24), &pixels, 7);
        assert_eq!(c.bytes(), charge(pixels.len()));
        assert!(c.get((24, 48), &pixels).is_none());
        assert_eq!(c.get((48, 24), &pixels), Some(&7));
    }

    #[test]
    fn keeps_three_pages_and_releases_idle_entries_in_batches() {
        let mut c = IconCache::default();
        for i in 0..216u8 {
            c.insert((64, 64), &vec![i; 64 * 64 * 4], i);
        }
        for i in 0..216u8 {
            assert_eq!(c.get((64, 64), &vec![i; 64 * 64 * 4]), Some(&i));
        }
        #[cfg(not(windows))]
        for _ in 1..IDLE_FRAMES {
            c.end_frame();
        }
        let finish = |cache: &mut IconCache<u8>| {
            #[cfg(windows)]
            cache.expire_idle(std::time::Instant::now() + ICON_IDLE);
            #[cfg(not(windows))]
            cache.end_frame();
        };
        finish(&mut c);
        assert_eq!(c.entries.len(), 216 - EVICTIONS_PER_FRAME);
        for _ in 0..CAPACITY {
            finish(&mut c);
        }
        assert_eq!(c.bytes(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn icon_idle_budget_is_six_seconds_at_every_refresh_rate() {
        use std::time::Duration;
        for hz in [30, 60, 90, 120, 144, 240] {
            let mut c = IconCache::default();
            let pixels = vec![7; 24 * 24 * 4];
            c.insert((24, 24), &pixels, 1);
            let start = c.entries.peek_lru().unwrap().1.last_used;
            for frame in 1..6 * hz {
                c.expire_idle(start + Duration::from_secs_f64(f64::from(frame) / f64::from(hz)));
            }
            assert_eq!(c.entries.len(), 1, "early eviction at {hz} Hz");
            c.expire_idle(start + Duration::from_secs(6));
            assert_eq!(c.bytes(), 0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_matching_icon_hits_restart_the_idle_budget() {
        use std::time::Duration;
        let mut c = IconCache::default();
        let pixels = vec![9; 24 * 48 * 4];
        c.insert((24, 48), &pixels, 1);
        let start = c.entries.peek_lru().unwrap().1.last_used;
        let hit = start + Duration::from_secs(5);
        assert_eq!(c.get_at((24, 48), &pixels, hit), Some(&1));
        c.expire_idle(start + ICON_IDLE);
        assert_eq!(c.entries.len(), 1);
        let later = hit + Duration::from_millis(5999);
        assert!(c.get_at((48, 24), &pixels, later).is_none());
        c.expire_idle(later);
        assert_eq!(c.entries.len(), 1);
        c.expire_idle(hit + ICON_IDLE);
        assert_eq!(c.bytes(), 0);
    }

    #[test]
    fn count_byte_limit_and_in_use_output_are_independent() {
        use std::rc::Rc;
        let mut c = IconCache::default();
        for i in 0..=CAPACITY {
            c.insert((24, 24), &vec![i as u8; 24 * 24 * 4], Rc::new(i));
        }
        assert_eq!(c.entries.len(), CAPACITY);
        assert_eq!(c.bytes(), CAPACITY * charge(24 * 24 * 4));
        let visible = c.get((24, 24), &vec![1; 24 * 24 * 4]).unwrap().clone();
        for i in 0..100 {
            c.insert((128, 128), &vec![i; 128 * 128 * 4], Rc::new(0));
            assert!(c.bytes() <= MAX_BYTES);
        }
        assert_eq!(c.entries.len(), MAX_BYTES / charge(128 * 128 * 4));
        assert_eq!(*visible, 1);
    }
}
