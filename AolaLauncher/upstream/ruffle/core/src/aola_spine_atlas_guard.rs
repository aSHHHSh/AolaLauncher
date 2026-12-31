//! Conservative Windows H5 battle atlas check. A PNG may decode at the correct
//! size while belonging to a different packing of the same animation.

use std::collections::VecDeque;
use std::sync::Mutex;

pub(crate) const MIN_REGIONS: usize = 32;
const CELL: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mismatch {
    opaque_samples: usize,
    outside_samples: usize,
    regions: usize,
    empty: usize,
}

/// Rectangles are packed, half-open pixel bounds. Require two independent
/// signals. Transparent effects and unused parts of a shared PNG are legal.
pub(crate) fn check(
    width: usize,
    height: usize,
    rgba: &[u8],
    rects: impl Iterator<Item = [usize; 4]> + Clone,
) -> Option<Mismatch> {
    let pixels = width.checked_mul(height)?;
    let cols = width.div_ceil(CELL);
    let cells = cols.checked_mul(height.div_ceil(CELL))?;
    if pixels.checked_mul(4)? != rgba.len() || !(128..=65_536).contains(&cells) {
        return None;
    }

    // A single touched pixel exempts the entire cell, including edge padding.
    // 16 KiB and at most 16,384 alpha samples for a 4096 x 4096 page.
    let mut covered = vec![false; cells];
    let mut regions = 0;
    let mut area = 0usize;
    for [x, y, right, bottom] in rects.clone() {
        if x >= right || y >= bottom || right > width || bottom > height {
            return None;
        }
        let size = (right - x) * (bottom - y);
        area = area.checked_add(size)?;
        if area > pixels * 2 {
            return None; // Bound work even for overlapping aliases.
        }
        regions += usize::from(size >= 256);
        for row in y / CELL..bottom.div_ceil(CELL) {
            let start = row * cols;
            covered[start + x / CELL..start + right.div_ceil(CELL)].fill(true);
        }
    }
    if regions < MIN_REGIONS {
        return None;
    }
    let mut opaque_samples = 0;
    let mut outside_samples = 0;
    for y in (CELL / 2..height).step_by(CELL) {
        for x in (CELL / 2..width).step_by(CELL) {
            if rgba[(y * width + x) * 4 + 3] >= 128 {
                opaque_samples += 1;
                outside_samples += usize::from(!covered[(y / CELL) * cols + x / CELL]);
            }
        }
    }
    if opaque_samples < 128 || outside_samples < 32 || outside_samples * 8 < opaque_samples {
        return None;
    }

    // Only a suspicious page reaches the exact check. Count a rectangle as
    // empty only if every alpha is zero, ignoring tiny placeholder regions.
    let empty = rects
        .filter(|&[x, y, right, bottom]| {
            (right - x) * (bottom - y) >= 256
                && (y..bottom).all(|row| {
                    let start = (row * width + x) * 4;
                    let end = (row * width + right) * 4;
                    rgba[start..end].chunks_exact(4).all(|px| px[3] == 0)
                })
        })
        .count();
    (empty >= 8 && empty * 6 >= regions).then_some(Mismatch {
        opaque_samples,
        outside_samples,
        regions,
        empty,
    })
}

// Bound the process-local negative cache. Never change the disk cache or
// retry the same bad association on every Flash animation request.
static REJECTED: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub(crate) fn suppressed(key: &str) -> bool {
    REJECTED.lock().is_ok_and(|keys| keys.iter().any(|k| k == key))
}

pub(crate) fn suppress(key: String) {
    if let Ok(mut keys) = REJECTED.lock() {
        keys.retain(|k| k != &key);
        if keys.len() >= 64 {
            keys.pop_front();
        }
        keys.push_back(key);
    }
}

pub(crate) fn forget(key: &str) {
    if let Ok(mut keys) = REJECTED.lock() {
        keys.retain(|k| k != key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rows: impl Fn(usize) -> u8) -> Vec<u8> {
        let mut rgba = vec![0; 512 * 512 * 4];
        for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
            pixel[3] = rows(i / 512 / CELL);
        }
        rgba
    }

    fn regions() -> impl Iterator<Item = [usize; 4]> + Clone {
        (0..192).map(|i| {
            let (x, y) = (i % 16 * CELL, i / 16 * CELL);
            [x, y, x + CELL, y + CELL]
        })
    }

    #[test]
    fn rejects_displaced_page_with_many_missing_parts() {
        let rgba = page(|row| if (8..12).contains(&row) { 0 } else { 255 });
        assert_eq!(
            check(512, 512, &rgba, regions()),
            Some(Mismatch { opaque_samples: 192, outside_samples: 64, regions: 192, empty: 64 })
        );
    }

    #[test]
    fn accepts_matching_page_and_single_signals() {
        for rgba in [
            page(|row| if row < 12 { 255 } else { 0 }),
            page(|row| if row < 8 { 255 } else { 0 }),
            page(|_| 255),
            page(|row| if (8..12).contains(&row) { 1 } else { 255 }),
        ] {
            assert_eq!(check(512, 512, &rgba, regions()), None);
        }
    }

    #[test]
    fn skips_small_and_incomplete_inputs() {
        let rgba = page(|row| if (8..12).contains(&row) { 0 } else { 255 });
        assert_eq!(check(512, 512, &rgba, regions().take(16)), None);
        assert_eq!(check(512, 512, &rgba[4..], regions()), None);
        assert_eq!(check(512, 512, &rgba, regions().chain([[0, 0, 513, 1]])), None);
        assert_eq!(check(usize::MAX, 2, &[], regions()), None);
    }

    #[test]
    fn negative_cache_is_exact_and_reversible() {
        let key = "fight:test-source:test-target";
        suppress(key.to_string());
        assert!(suppressed(key));
        assert!(!suppressed("fight:test-source:other-target"));
        forget(key);
        assert!(!suppressed(key));
    }
}
