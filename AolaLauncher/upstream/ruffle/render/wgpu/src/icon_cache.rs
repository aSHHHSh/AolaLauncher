//! Share only finished, read-only icon upscales within one render backend.
//! The caller always uploads a separate, writable source bitmap.
use lru::LruCache;
use std::num::NonZeroUsize;

const CAPACITY: usize = 224;
const MAX_BYTES: usize = 18 * 1024 * 1024;
const IDLE_FRAMES: u64 = 360;
const EVICTIONS_PER_FRAME: usize = 4;

struct Entry<T> {
    size: (u32, u32),
    last_frame: u64,
    output: T,
}

pub(crate) struct IconCache<T> {
    // Borrowed slice lookup compares the entire RGBA image, including alpha.
    // The same byte stream can also be reshaped, so check dimensions on hits.
    entries: LruCache<Box<[u8]>, Entry<T>>,
    bytes: usize,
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
            frame: 0,
        }
    }
}

impl<T> IconCache<T> {
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn get(&mut self, size: (u32, u32), pixels: &[u8]) -> Option<&T> {
        let entry = self.entries.get_mut(pixels)?;
        if entry.size != size {
            return None;
        }
        entry.last_frame = self.frame;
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
            last_frame: self.frame,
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
        self.frame = self.frame.wrapping_add(1);
        for _ in 0..EVICTIONS_PER_FRAME {
            let Some((_, oldest)) = self.entries.peek_lru() else {
                break;
            };
            if self.frame.wrapping_sub(oldest.last_frame) < IDLE_FRAMES {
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
        for _ in 0..IDLE_FRAMES {
            c.end_frame();
        }
        assert_eq!(c.entries.len(), 216 - EVICTIONS_PER_FRAME);
        for _ in 0..CAPACITY {
            c.end_frame();
        }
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
