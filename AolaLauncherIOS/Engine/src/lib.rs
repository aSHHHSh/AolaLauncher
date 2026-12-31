//! Native iOS embedding of the shared Ruffle engine.

mod engine;
#[cfg(feature = "online")]
mod login_bridge;
#[cfg(feature = "online")]
mod navigator;
#[cfg(feature = "online")]
mod online;
mod scene;
mod ui;

use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc, Condvar, Mutex, OnceLock,
    atomic::{AtomicI32, Ordering},
};
use std::thread::{Builder, JoinHandle};

type Size = (u32, u32);

enum Launch {
    Offline,
    #[cfg(feature = "online")]
    Web {
        callback: String,
        cookies: String,
        script: String,
    },
}

impl Launch {
    fn parse(callback: &str, cookies: &str, script: &str) -> Option<Self> {
        if callback.is_empty() {
            return (cookies.is_empty() && script.is_empty()).then_some(Self::Offline);
        }
        #[cfg(feature = "online")]
        if callback.len() <= 8192 && cookies.len() <= 16384 && script.len() <= 16384 {
            return Some(Self::Web {
                callback: callback.into(),
                cookies: cookies.into(),
                script: script.into(),
            });
        }
        None
    }
}

enum Input {
    Pointer(u8, f64, f64),
    Commit(String, bool),
}

#[derive(Default)]
struct Work {
    frame: bool,
    resize: Option<Size>,
    pause: Option<bool>,
    inputs: Vec<Input>,
    stop: bool,
}

impl Work {
    fn push(&mut self, event: Input) {
        if matches!(
            (&event, self.inputs.last()),
            (Input::Pointer(1, ..), Some(Input::Pointer(1, ..)))
        ) {
            self.inputs.pop();
        }
        // A stalled GPU must never cause accumulating vsync ticks or a stuck
        // button. When overloaded, explicitly release the old gesture.
        if self.inputs.len() >= 128 {
            self.inputs.clear();
            self.inputs.push(Input::Pointer(3, 0., 0.));
        }
        self.inputs.push(event);
    }
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Work>,
    wake: Condvar,
    state: AtomicI32,
    keyboard: AtomicI32,
    font: OnceLock<String>,
}

impl Shared {
    fn update(&self, write: impl FnOnce(&mut Work)) {
        if let Ok(mut work) = self.pending.lock() {
            write(&mut work);
            self.wake.notify_one();
        }
    }
    fn next(&self) -> Option<Work> {
        let work = self.pending.lock().ok()?;
        let mut work = self
            .wake
            .wait_while(work, |w| !w.stop && !w.frame && w.pause.is_none())
            .ok()?;
        if work.stop {
            return None;
        }
        Some(std::mem::take(&mut *work))
    }
}

struct Handle {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

fn valid_size((w, h): Size) -> bool {
    (1..=4096).contains(&w) && (1..=4096).contains(&h)
}

// ABI safety contract in include/XingQi.h. Swift owns exactly one Box and a
// live layer. No borrowed C strings or UIKit objects are sent to the worker.
unsafe fn string<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_create(
    layer: *mut c_void,
    w: u32,
    h: u32,
    callback: *const c_char,
    cookies: *const c_char,
    script: *const c_char,
) -> *mut Handle {
    catch_unwind(|| {
        if layer.is_null() || !valid_size((w, h)) {
            return None;
        }
        let launch =
            unsafe { Launch::parse(string(callback)?, string(cookies)?, string(script)?)? };
        let surface = unsafe { engine::surface(layer)? };
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let thread = Builder::new()
            .name("xingqi-player".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    engine::run(worker.clone(), launch, surface, (w, h))
                }));
                if let Err(status) = result.unwrap_or(Err(-2)) {
                    worker.state.store(status, Ordering::Release);
                }
            })
            .ok()?;
        Some(Box::into_raw(Box::new(Handle { shared, thread })))
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_frame(handle: &Handle) -> i32 {
    let shared = &handle.shared;
    let state = shared.state.load(Ordering::Acquire);
    if state < 0 {
        return state;
    }
    shared.update(|w| w.frame = true);
    if state == 1 {
        let request = shared.keyboard.swap(0, Ordering::AcqRel);
        if request != 0 {
            return request;
        }
    }
    state
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_font(handle: &Handle, path: *const c_char) {
    if let Some(path) = unsafe { string(path) }
        && path.starts_with('/')
    {
        let _ = handle.shared.font.set(path.into());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_resize(handle: &Handle, width: u32, height: u32) {
    if valid_size((width, height)) {
        handle.shared.update(|w| {
            w.inputs.clear();
            w.resize = Some((width, height));
        });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_touch(handle: &Handle, phase: u8, x: f64, y: f64) {
    if phase <= 3 && x.is_finite() && y.is_finite() {
        handle
            .shared
            .update(|w| w.push(Input::Pointer(phase, x, y)));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_text(handle: &Handle, text: *const c_char, enter: bool) {
    if let Some(text) = unsafe { string(text) }
        && text.len() <= 16384
    {
        handle
            .shared
            .update(|w| w.push(Input::Commit(text.to_owned(), enter)));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_pause(handle: &Handle, paused: bool) {
    handle.shared.update(|w| {
        if paused {
            w.frame = false;
            w.inputs.clear();
            w.push(Input::Pointer(3, 0., 0.));
        }
        w.pause = Some(paused);
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xq_destroy(handle: *mut Handle) {
    if handle.is_null() {
        return;
    }
    let handle = unsafe { Box::from_raw(handle) };
    handle.shared.update(|w| w.stop = true);
    let _ = handle.thread.join();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_rejects_session_material() {
        assert!(matches!(Launch::parse("", "", ""), Some(Launch::Offline)));
        assert!(Launch::parse("", "private=value", "").is_none());
        assert!(Launch::parse("", "", "a=b").is_none());
        #[cfg(not(feature = "online"))]
        assert!(Launch::parse("https://aola.100bt.com/play/", "", "").is_none());
    }

    #[test]
    fn coalesces_vsync_and_motion_without_losing_release() {
        let shared = Shared::default();
        shared.update(|w| w.push(Input::Pointer(0, 0., 0.)));
        for x in 0..1000 {
            shared.update(|w| {
                w.frame = true;
                w.push(Input::Pointer(1, x as f64, 1.));
            });
        }
        shared.update(|w| w.push(Input::Pointer(2, 2., 1.)));
        let batch = shared.next().unwrap();
        assert!(matches!(
            batch.inputs.as_slice(),
            [
                Input::Pointer(0, ..),
                Input::Pointer(1, 999., _),
                Input::Pointer(2, ..)
            ]
        ));
        assert!(!shared.pending.lock().unwrap().frame);
        shared.update(|w| w.stop = true);
        assert!(shared.next().is_none());
    }

    #[test]
    fn overload_cancels_old_pointer_and_limits_memory() {
        let mut w = Work::default();
        for _ in 0..1000 {
            w.push(Input::Pointer(0, 0., 0.));
        }
        assert!(w.inputs.len() <= 128);
        assert!(matches!(w.inputs[0], Input::Pointer(3, ..)));
        assert!(!valid_size((0, 560)));
        assert!(valid_size((2880, 1680)));
        assert!(!valid_size((u32::MAX, 560)));
    }
}
