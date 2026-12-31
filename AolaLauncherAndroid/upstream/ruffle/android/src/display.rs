//! Physical pixel geometry shared by the Android blit and touch handlers.

/// A half-pixel origin causes linear filtering to mix adjacent texels even at
/// 1:1 resolution. Put the spare pixel of odd letterboxing on the right/bottom.
pub(crate) fn movie_rect_px(width: u32, height: u32, fill: bool) -> [f32; 4] {
    let (sw, sh) = (u64::from(width.max(1)), u64::from(height.max(1)));
    // The 960 x 560 stage is 12:7. Round the fitted dimension to the nearest pixel.
    let (w, h) = if fill {
        (sw, sh)
    } else if sw * 7 > sh * 12 {
        ((sh * 12 + 3) / 7, sh)
    } else {
        (sw, (sw * 7 + 6) / 12)
    };
    [((sw - w) / 2) as f32, ((sh - h) / 2) as f32, w as f32, h as f32]
}

/// Return radius and horizontal/vertical center insets. During a resize the
/// surface can briefly be smaller than the usual minimum loupe diameter.
pub(crate) fn loupe_bounds(sw: f32, sh: f32, size: f32, circle: bool) -> (f32, f32, f32) {
    let half_width = if circle { 1.0 } else { 1.15 };
    let radius = (size * 0.5)
        .max(40.0)
        .min(sh * 0.34)
        .min(sw * 0.5 / half_width);
    let margin_x = (radius * half_width + 14.0).min(sw * 0.5);
    let margin_y = (radius + 14.0).min(sh * 0.5);
    (radius, margin_x, margin_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_keeps_native_texel_centers_aligned() {
        assert_eq!(movie_rect_px(1601, 840, false), [80.0, 0.0, 1440.0, 840.0]);
        assert_eq!(movie_rect_px(960, 601, false), [0.0, 20.0, 960.0, 560.0]);
        assert_eq!(movie_rect_px(1920, 1080, false), [34.0, 0.0, 1851.0, 1080.0]);
        assert_eq!(movie_rect_px(1080, 2400, false), [0.0, 885.0, 1080.0, 630.0]);
    }

    #[test]
    fn fill_and_tiny_surfaces_have_no_empty_axes() {
        assert_eq!(movie_rect_px(1601, 840, true), [0.0, 0.0, 1601.0, 840.0]);
        assert_eq!(movie_rect_px(0, 0, false), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn loupe_fits_during_resize() {
        assert_eq!(loupe_bounds(1920.0, 1080.0, 300.0, true), (150.0, 164.0, 164.0));
        for (sw, sh) in [(1.0, 1.0), (640.0, 117.0), (96.0, 960.0)] {
            for circle in [false, true] {
                let (r, x, y) = loupe_bounds(sw, sh, 300.0, circle);
                let rx = if circle { r } else { r * 1.15 };
                assert!(r > 0.0 && rx <= x + 1e-5 && r <= y);
                assert!(x <= sw - x && y <= sh - y);
            }
        }
    }
}
