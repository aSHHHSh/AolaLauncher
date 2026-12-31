//! Custom battle background renderer (supports static PNG/JPG and animated GIF / PNG-sequence wallpapers).
//! Renders directly into `FightPanel`'s `backgroundLayer` (`960x560` logical stage) with aspect-fill cover.

use crate::context::RenderContext;
use crate::display_object::{DisplayObject, TDisplayObject};
use ruffle_render::bitmap::{Bitmap, BitmapFormat, BitmapHandle, PixelRegion, PixelSnapping};
use ruffle_render::commands::CommandHandler;
use ruffle_render::matrix::Matrix;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

struct DecodedFrame {
    width: u32,
    height: u32,
    // Only touched on a texture miss. Uploaded animation frames retain timing
    // and geometry but no longer need a second copy of their pixels on the CPU.
    rgba: Mutex<Option<Vec<u8>>>,
    delay: Duration,
}

struct BgState {
    enabled: bool,
    path: String,
    generation: u64,
    loading: bool,
    status: String,
    frames: Arc<Vec<DecodedFrame>>,
    total_duration: Duration,
    started_at: Instant,
}

impl Default for BgState {
    fn default() -> Self {
        Self {
            enabled: false,
            path: String::new(),
            generation: 0,
            loading: false,
            status: String::new(),
            frames: Arc::new(Vec::new()),
            total_duration: Duration::ZERO,
            started_at: Instant::now(),
        }
    }
}

static ENABLED_FAST: AtomicBool = AtomicBool::new(false);
static LOADED_CONFIG: AtomicBool = AtomicBool::new(false);
static CURRENT_GENERATION: AtomicU64 = AtomicU64::new(0);
static STATE: LazyLock<Mutex<BgState>> = LazyLock::new(|| Mutex::new(BgState::default()));

struct GpuBgCache {
    generation: u64,
    handles: Vec<Option<BitmapHandle>>,
    last_frame_idx: usize,
}

impl GpuBgCache {
    fn resolve(
        &mut self,
        generation: u64,
        frames: &[DecodedFrame],
        index: usize,
        upload: impl FnOnce(&[u8]) -> Option<BitmapHandle>,
    ) -> Option<(BitmapHandle, bool)> {
        if self.generation != generation {
            self.generation = generation;
            self.handles = vec![None; frames.len()];
            self.last_frame_idx = usize::MAX;
        }
        let slot = self.handles.get_mut(index)?;
        let handle = if let Some(existing) = slot {
            existing.clone()
        } else {
            let mut pixels = frames[index].rgba.lock().ok()?;
            // Borrow until registration returns. On failure both the full pixel
            // buffer and the previous frame index remain available for retry.
            let handle = upload(pixels.as_deref()?)?;
            *slot = Some(handle.clone());
            // The render thread keeps every handle until configure() changes
            // the generation. Keep the single static image as a fallback.
            if frames.len() > 1 {
                *pixels = None;
            }
            handle
        };
        let advanced = frames.len() > 1 && self.last_frame_idx != index;
        self.last_frame_idx = index;
        Some((handle, advanced))
    }
}

thread_local! {
    static GPU_CACHE: RefCell<GpuBgCache> = const {
        RefCell::new(GpuBgCache {
            generation: 0,
            handles: Vec::new(),
            last_frame_idx: usize::MAX,
        })
    };
}

fn config_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join("AolaLauncherDev/BattleBg.json"))
}

fn cache_frames_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join("AolaLauncherDev/battle-bg-frames"))
}

pub fn ensure_loaded() {
    if LOADED_CONFIG.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(path) = config_path() else {
        return;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return;
    };
    let enabled = val["enabled"].as_bool().unwrap_or(false);
    let img_path = val["path"].as_str().unwrap_or_default().to_owned();
    if !img_path.is_empty() && Path::new(&img_path).exists() {
        apply_config(enabled, img_path, false);
    } else if let Ok(mut st) = STATE.lock() {
        st.enabled = false;
        ENABLED_FAST.store(false, Ordering::Relaxed);
    }
}

fn save_config(enabled: bool, path: &str) {
    let Some(cfg) = config_path() else {
        return;
    };
    if let Some(parent) = cfg.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::json!({
        "enabled": enabled,
        "path": path,
    });
    let _ = std::fs::write(cfg, json.to_string());
}

pub fn is_enabled() -> bool {
    ensure_loaded();
    ENABLED_FAST.load(Ordering::Relaxed)
}

pub fn current_config() -> (bool, String, String) {
    ensure_loaded();
    if let Ok(st) = STATE.lock() {
        (st.enabled, st.path.clone(), st.status.clone())
    } else {
        (false, String::new(), String::new())
    }
}

pub fn set_enabled(enabled: bool) {
    ensure_loaded();
    let path = if let Ok(st) = STATE.lock() {
        if st.enabled == enabled {
            return;
        }
        st.path.clone()
    } else {
        return;
    };
    apply_config(enabled, path, true);
}

pub fn set_background_path(path: String) {
    ensure_loaded();
    apply_config(!path.is_empty(), path, true);
}

pub fn clear_background() {
    ensure_loaded();
    apply_config(false, String::new(), true);
}

impl BgState {
    fn configure(&mut self, enabled: bool, path: &str) {
        let loading = enabled && !path.is_empty();
        *self = Self {
            enabled,
            path: path.to_owned(),
            generation: self.generation.wrapping_add(1),
            loading,
            status: if loading {
                "正在解码背景壁纸...".to_owned()
            } else if path.is_empty() {
                String::new()
            } else {
                "已停用".to_owned()
            },
            ..Self::default()
        };
        // The desktop control panel and the movie share the winit event loop.
        // Once disabled, render_if_active returns before it can retire old handles.
        GPU_CACHE.with_borrow_mut(|cache| {
            cache.handles.clear();
            cache.last_frame_idx = usize::MAX;
        });
    }

    fn finish_decode(&mut self, generation: u64, decoded: Result<Vec<DecodedFrame>, String>) {
        if self.generation != generation || !self.loading {
            return;
        }
        self.loading = false;
        self.status = match decoded {
            Ok(frames) if !frames.is_empty() => {
                let count = frames.len();
                self.total_duration = frames.iter().map(|f| f.delay).sum();
                self.started_at = Instant::now();
                self.frames = Arc::new(frames);
                if count == 1 {
                    "已就绪（静态壁纸）".to_owned()
                } else {
                    format!("已就绪（{count} 帧动态壁纸）")
                }
            }
            Ok(_) => "解码失败：未找到有效图像帧".to_owned(),
            Err(err) => format!("解码失败：{err}"),
        };
    }
}

fn apply_config(enabled: bool, path: String, persist: bool) {
    let (generation, loading) = {
        let Ok(mut st) = STATE.lock() else {
            return;
        };
        st.configure(enabled, &path);
        CURRENT_GENERATION.store(st.generation, Ordering::Release);
        ENABLED_FAST.store(st.loading, Ordering::Relaxed);
        (st.generation, st.loading)
    };
    if persist {
        save_config(enabled, &path);
    }
    if !loading {
        return;
    }
    let spawn = std::thread::Builder::new()
        .name("aola-battle-bg-decode".to_owned())
        .spawn(move || {
            let decoded = decode_background_frames(Path::new(&path), generation);
            if let Ok(mut st) = STATE.lock() {
                st.finish_decode(generation, decoded);
            }
        });
    if let Err(err) = spawn
        && let Ok(mut st) = STATE.lock()
    {
        st.finish_decode(generation, Err(err.to_string()));
    }
}

fn check_generation(generation: u64) -> Result<(), String> {
    if CURRENT_GENERATION.load(Ordering::Acquire) != generation {
        return Err("已取消".to_owned());
    }
    Ok(())
}

fn downscale_rgba(img: image::DynamicImage) -> (u32, u32, Vec<u8>) {
    let (w, h) = (img.width(), img.height());
    let resized = if w > 1280 || h > 720 {
        img.resize(1280, 720, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.into_rgba8();
    (rgba.width(), rgba.height(), rgba.into_raw())
}

fn decode_background_frames(path: &Path, generation: u64) -> Result<Vec<DecodedFrame>, String> {
    check_generation(generation)?;
    if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
            })
            .collect();
        files.sort();
        let mut out = Vec::new();
        for f in files.into_iter().take(180) {
            check_generation(generation)?;
            if let Ok(bytes) = std::fs::read(&f)
                && let Ok(img) = image::load_from_memory(&bytes)
            {
                let (w, h, rgba) = downscale_rgba(img);
                out.push(DecodedFrame {
                    width: w,
                    height: h,
                    rgba: Mutex::new(Some(rgba)),
                    delay: Duration::from_millis(40),
                });
            }
        }
        return Ok(out);
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "gif" {
        return decode_gif_via_windows(path, generation);
    }

    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let (w, h, rgba) = downscale_rgba(img);
    Ok(vec![DecodedFrame {
        width: w,
        height: h,
        rgba: Mutex::new(Some(rgba)),
        delay: Duration::from_secs(1),
    }])
}

fn hash_path_and_len(path: &Path) -> u64 {
    let meta_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ meta_len
}

#[cfg(windows)]
fn decode_gif_via_windows(path: &Path, generation: u64) -> Result<Vec<DecodedFrame>, String> {
    use std::os::windows::process::CommandExt;
    let cache_dir = cache_frames_root()
        .ok_or_else(|| "缺少本地缓存目录".to_owned())?
        .join(format!("{:016x}", hash_path_and_len(path)));
    let delays_file = cache_dir.join("delays.txt");

    // Rapid disable/re-enable must not run two exporters in the same cache directory.
    static EXPORT: Mutex<()> = Mutex::new(());
    let guard = EXPORT.lock().map_err(|e| e.to_string())?;
    check_generation(generation)?;
    if !delays_file.exists() {
        let _ = std::fs::create_dir_all(&cache_dir);
        let gif_escaped = path.to_string_lossy().replace('\'', "''");
        let out_escaped = cache_dir.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Drawing; \
             $img = [System.Drawing.Image]::FromFile('{gif_escaped}'); \
             $dim = New-Object System.Drawing.Imaging.FrameDimension($img.FrameDimensionsList[0]); \
             $cnt = [Math]::Min($img.GetFrameCount($dim), 120); \
             $delays = @(); \
             try {{ $prop = $img.GetPropertyItem(0x5100).Value }} catch {{ $prop = $null }}; \
             for ($i=0; $i -lt $cnt; $i++) {{ \
               $img.SelectActiveFrame($dim, $i) | Out-Null; \
               $ms = 50; \
               if ($prop -ne $null -and ($i*4 + 3) -lt $prop.Length) {{ \
                 $d = [BitConverter]::ToInt32($prop, $i*4) * 10; \
                 if ($d -ge 20) {{ $ms = $d }} \
               }}; \
               $delays += $ms; \
               $bmp = New-Object System.Drawing.Bitmap($img); \
               $bmp.Save((Join-Path '{out_escaped}' ('f_' + $i.ToString('D4') + '.png')), [System.Drawing.Imaging.ImageFormat]::Png); \
               $bmp.Dispose(); \
             }}; \
             $img.Dispose(); \
             Set-Content -Path (Join-Path '{out_escaped}' 'delays.txt') -Value ($delays -join ',') -Encoding ASCII"
        );
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let status = cmd.status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("GIF 解码失败".to_owned());
        }
    }

    drop(guard);
    check_generation(generation)?;
    let delays_str = std::fs::read_to_string(&delays_file).map_err(|e| e.to_string())?;
    let delays: Vec<u64> = delays_str
        .trim()
        .split(',')
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect();
    let mut frames = Vec::with_capacity(delays.len());
    for (i, ms) in delays.into_iter().enumerate() {
        check_generation(generation)?;
        let fpath = cache_dir.join(format!("f_{i:04}.png"));
        if let Ok(bytes) = std::fs::read(&fpath)
            && let Ok(img) = image::load_from_memory(&bytes)
        {
            let (w, h, rgba) = downscale_rgba(img);
            frames.push(DecodedFrame {
                width: w,
                height: h,
                rgba: Mutex::new(Some(rgba)),
                delay: Duration::from_millis(ms.clamp(20, 2000)),
            });
        }
    }
    Ok(frames)
}

#[cfg(not(windows))]
fn decode_gif_via_windows(_path: &Path, _generation: u64) -> Result<Vec<DecodedFrame>, String> {
    Err("仅支持 Windows GIF 动态壁纸".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct TestTexture;
    impl ruffle_render::bitmap::BitmapHandleImpl for TestTexture {}

    fn frame(value: u8) -> DecodedFrame {
        DecodedFrame {
            width: 1,
            height: 1,
            rgba: Mutex::new(Some(vec![value; 4])),
            delay: Duration::from_millis(40),
        }
    }

    #[test]
    fn disabled_path_is_remembered_and_only_loaded_when_enabled() {
        let mut st = BgState::default();
        st.configure(false, "wallpaper.gif");
        assert!(!st.loading);
        assert_eq!(st.path, "wallpaper.gif");
        let path = st.path.clone();
        st.configure(true, &path);
        assert!(st.loading);
        st.finish_decode(st.generation, Ok(vec![frame(1), frame(2)]));
        assert_eq!(st.total_duration, Duration::from_millis(80));
        assert_eq!(st.frames.len(), 2);
        assert!(!st.loading);
    }

    #[test]
    fn disable_clear_and_replace_release_pixels_and_cached_textures() {
        for (enabled, next_path) in [(false, "a.gif"), (false, ""), (true, "b.png")] {
            let mut st = BgState::default();
            st.configure(true, "a.gif");
            st.finish_decode(st.generation, Ok(vec![frame(1), frame(2)]));
            let pixels = Arc::downgrade(&st.frames);
            let texture = Arc::new(TestTexture);
            let weak = Arc::downgrade(&texture);
            GPU_CACHE.with_borrow_mut(|cache| {
                cache.generation = st.generation;
                cache.handles = vec![Some(BitmapHandle(texture)); 2];
                cache.last_frame_idx = 1;
            });
            st.configure(enabled, next_path);
            assert!(pixels.upgrade().is_none());
            assert!(weak.upgrade().is_none());
            assert!(st.frames.is_empty());
            assert_eq!(st.path, next_path);
            assert_eq!(st.loading, enabled);
            assert_eq!(st.total_duration, Duration::ZERO);
        }
    }

    #[test]
    fn late_decode_cannot_replace_the_current_background_or_its_status() {
        let mut st = BgState::default();
        st.configure(true, "a.gif");
        let old = st.generation;
        st.configure(false, "a.gif");
        st.finish_decode(old, Ok(vec![frame(1)]));
        assert!(st.frames.is_empty());
        st.configure(true, "a.gif");
        st.finish_decode(old, Err("obsolete".to_owned()));
        assert!(st.loading);
        st.finish_decode(st.generation, Ok(vec![frame(2)]));
        st.finish_decode(old, Ok(vec![frame(1)]));
        assert_eq!(st.frames[0].rgba.lock().unwrap().as_deref().unwrap(), [2; 4]);
    }

    #[test]
    fn cancelled_job_returns_before_accessing_the_path() {
        let expired = CURRENT_GENERATION.load(Ordering::Acquire).wrapping_sub(1);
        let result = decode_background_frames(Path::new("unused.png"), expired);
        assert_eq!(result.err().as_deref(), Some("已取消"));
    }

    #[test]
    fn small_rgba_background_reuses_decoded_pixels() {
        let image = image::RgbaImage::from_raw(1, 1, vec![1, 2, 3, 4]).unwrap();
        let original = image.as_raw().as_ptr();
        let (w, h, pixels) = downscale_rgba(image::DynamicImage::ImageRgba8(image));
        assert_eq!((w, h), (1, 1));
        assert_eq!(pixels.as_ptr(), original);
        assert_eq!(pixels, [1, 2, 3, 4]);
    }

    fn empty_cache() -> GpuBgCache {
        GpuBgCache {
            generation: 0,
            handles: Vec::new(),
            last_frame_idx: usize::MAX,
        }
    }

    #[test]
    fn animation_retires_only_uploaded_pixels_and_reuses_handles_across_loops() {
        const BYTES: usize = 320 * 180 * 4;
        let frames: Vec<_> = (0..180u8)
            .map(|i| DecodedFrame {
                width: 320,
                height: 180,
                rgba: Mutex::new(Some(vec![i; BYTES])),
                delay: Duration::from_millis(40),
            })
            .collect();
        let remaining = || -> usize {
            frames
                .iter()
                .map(|f| f.rgba.lock().unwrap().as_ref().map_or(0, Vec::len))
                .sum()
        };
        let mut cache = empty_cache();
        let mut uploads = 0;
        let initial = remaining();
        assert_eq!(initial, 41_472_000);
        for cycle in 0..3 {
            for i in 0..frames.len() {
                let (_, advanced) = cache
                    .resolve(1, &frames, i, |rgba| {
                        assert_eq!(rgba.len(), BYTES);
                        assert_eq!(rgba[0], i as u8);
                        uploads += 1;
                        Some(BitmapHandle(Arc::new(TestTexture)))
                    })
                    .unwrap();
                assert!(advanced);
                if cycle == 0 && i == 89 {
                    assert_eq!(remaining(), initial / 2);
                }
            }
            assert_eq!(remaining(), 0);
            assert_eq!(uploads, frames.len());
        }
        println!("animation CPU RGBA bytes {initial} -> 0, uploads {uploads} over 3 loops");
    }

    #[test]
    fn failed_upload_keeps_the_same_pixels_for_retry_and_does_not_advance() {
        let frames = [frame(11), frame(22)];
        let mut cache = empty_cache();
        let original = frames[1].rgba.lock().unwrap().as_ref().unwrap().as_ptr();
        let first = cache.resolve(1, &frames, 1, |rgba| {
            assert_eq!(rgba.as_ptr(), original);
            None
        });
        assert!(first.is_none());
        assert_eq!(cache.last_frame_idx, usize::MAX);
        assert!(cache.handles[1].is_none());
        let (handle, advanced) = cache
            .resolve(1, &frames, 1, |rgba| {
                assert_eq!(rgba.as_ptr(), original);
                assert_eq!(rgba, [22; 4]);
                Some(BitmapHandle(Arc::new(TestTexture)))
            })
            .unwrap();
        assert!(advanced);
        assert!(frames[1].rgba.lock().unwrap().is_none());
        assert!(frames[0].rgba.lock().unwrap().is_some());
        let (again, advanced) = cache.resolve(1, &frames, 1, |_| unreachable!()).unwrap();
        assert!(Arc::ptr_eq(&handle.0, &again.0));
        assert!(!advanced);
    }

    #[test]
    fn static_image_keeps_its_pixels_and_a_new_generation_replaces_the_handle() {
        let mut cache = empty_cache();
        let frames = [frame(17)];
        let (old, advanced) = cache
            .resolve(1, &frames, 0, |rgba| {
                assert_eq!(rgba, [17; 4]);
                Some(BitmapHandle(Arc::new(TestTexture)))
            })
            .unwrap();
        assert!(!advanced);
        assert!(frames[0].rgba.lock().unwrap().is_some());
        let (next, advanced) = cache
            .resolve(2, &[frame(33)], 0, |rgba| {
                assert_eq!(rgba, [33; 4]);
                Some(BitmapHandle(Arc::new(TestTexture)))
            })
            .unwrap();
        assert!(!advanced);
        assert!(!Arc::ptr_eq(&old.0, &next.0));
    }
}

/// Called from `MovieClip::render_self` on `backgroundLayer` inside Aola Star battle.
/// Returns `true` if a custom background frame was drawn (caller should skip default background).
pub fn render_if_active<'gc>(
    clip: DisplayObject<'gc>,
    context: &mut RenderContext<'_, 'gc>,
) -> bool {
    if !ENABLED_FAST.load(Ordering::Relaxed) {
        return false;
    }
    let Some(name) = clip.name() else {
        return false;
    };
    if name != ruffle_wstr::WStr::from_units(b"backgroundLayer") {
        return false;
    }
    if !context
        .stage
        .root_clip()
        .is_some_and(|r| r.movie().url().starts_with("https://aola.100bt.com/play/"))
    {
        return false;
    }

    let (generation, frames, total_dur, started_at) = {
        let Ok(st) = STATE.lock() else {
            return false;
        };
        if !st.enabled || st.frames.is_empty() {
            return false;
        }
        (st.generation, Arc::clone(&st.frames), st.total_duration, st.started_at)
    };

    let frame_idx = if frames.len() == 1 || total_dur.is_zero() {
        0
    } else {
        let elapsed_ms = started_at.elapsed().as_millis() as u64 % (total_dur.as_millis().max(1) as u64);
        let mut acc = 0u64;
        let mut picked = 0usize;
        for (i, f) in frames.iter().enumerate() {
            acc += f.delay.as_millis().max(1) as u64;
            if elapsed_ms < acc {
                picked = i;
                break;
            }
        }
        picked
    };

    let frame = &frames[frame_idx];
    let Some((handle, advanced)) = GPU_CACHE.with_borrow_mut(|cache| {
        cache.resolve(generation, &frames, frame_idx, |rgba| {
            let bmp = Bitmap::new(frame.width, frame.height, BitmapFormat::Rgba, rgba);
            context.renderer.register_bitmap(bmp).ok()
        })
    }) else {
        return false;
    };
    if advanced {
        clip.invalidate_cached_bitmap();
    }

    // Cover-fit into the 960x560 logical Flash battle stage.
    let target_w = 960.0f32;
    let target_h = 560.0f32;
    let src_w = frame.width.max(1) as f32;
    let src_h = frame.height.max(1) as f32;
    let scale = (target_w / src_w).max(target_h / src_h);
    let draw_w = src_w * scale;
    let draw_h = src_h * scale;
    let dx = (target_w - draw_w) * 0.5;
    let dy = (target_h - draw_h) * 0.5;

    let mut tf = context.transform_stack.transform();
    tf.matrix *= Matrix {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: scale,
        tx: swf::Twips::from_pixels(f64::from(dx)),
        ty: swf::Twips::from_pixels(f64::from(dy)),
    };
    context.commands.render_bitmap(
        handle,
        tf,
        true,
        PixelSnapping::Never,
        PixelRegion::for_whole_size(frame.width, frame.height),
    );
    true
}
