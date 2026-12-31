use super::{Input, Launch, Shared, Size, Work, scene, ui::MobileUi};
use ruffle_core::{
    FloatDuration, Player, PlayerBuilder, PlayerEvent, ViewportDimensions,
    backend::navigator::NullExecutor,
    events::{
        ImeEvent, KeyDescriptor, KeyLocation, LogicalKey, MouseButton, NamedKey, PhysicalKey,
    },
};
use ruffle_render_wgpu::{
    backend::{WgpuRenderBackend, request_adapter_and_device},
    descriptors::Descriptors,
    target::SwapChainTarget,
    wgpu,
};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::{Duration, Instant};

type Surface = (wgpu::Instance, wgpu::Surface<'static>);

// Create the surface on UIKit's main thread. Only the Send wgpu wrappers
// cross to the render thread. xq_destroy joins it before the UIView is freed.
#[cfg(target_os = "ios")]
pub(super) unsafe fn surface(layer: *mut c_void) -> Option<Surface> {
    let instance = ruffle_render_wgpu::backend::create_wgpu_instance(
        wgpu::Backends::METAL,
        Default::default(),
        None,
    );
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer))
    }
    .ok()?;
    Some((instance, surface))
}

#[cfg(not(target_os = "ios"))]
pub(super) unsafe fn surface(_: *mut c_void) -> Option<Surface> {
    None
}

fn renderer(
    (instance, surface): Surface,
    size: Size,
) -> Result<WgpuRenderBackend<SwapChainTarget>, i32> {
    let (adapter, device, queue) = futures::executor::block_on(request_adapter_and_device(
        wgpu::Backends::METAL,
        &instance,
        Some(&surface),
        wgpu::PowerPreference::LowPower,
    ))
    .map_err(|_| -2)?;
    let target = SwapChainTarget::new(surface, &adapter, size, &device);
    let descriptors = Descriptors::new(instance, adapter, device, queue);
    WgpuRenderBackend::new(Arc::new(descriptors), target).map_err(|_| -2)
}

#[derive(Default)]
struct Clock(Option<Instant>);

impl Clock {
    fn elapsed(&mut self, now: Instant) -> FloatDuration {
        // Drop suspended time and limit catch-up after a single slow frame.
        let dt = self
            .0
            .replace(now)
            .map_or(Duration::ZERO, |prev| now.saturating_duration_since(prev));
        FloatDuration::from_std(dt.min(Duration::from_millis(100)))
    }
}

#[derive(Default)]
struct Pointer {
    down: bool,
}

impl Pointer {
    fn event(&mut self, player: &mut Player, input: Input, offline: bool) {
        match input {
            Input::Commit(text, enter) => {
                if !text.is_empty() {
                    player.handle_event(PlayerEvent::Ime(ImeEvent::Commit(text)));
                }
                if enter {
                    let key = KeyDescriptor {
                        physical_key: PhysicalKey::Enter,
                        logical_key: LogicalKey::Named(NamedKey::Enter),
                        key_location: KeyLocation::Standard,
                    };
                    player.handle_event(PlayerEvent::KeyDown { key });
                    player.handle_event(PlayerEvent::TextInput { codepoint: '\r' });
                    player.handle_event(PlayerEvent::KeyUp { key });
                }
            }
            Input::Pointer(phase, x, y) => {
                let button = MouseButton::Left;
                let area = player.viewport_dimensions();
                let inside = x >= 0. && y >= 0. && x < area.width as f64 && y < area.height as f64;
                if phase == 3 || !inside {
                    if self.down {
                        // Releasing outside the stage avoids activating the button
                        // under the last valid point on a system cancellation.
                        player.handle_event(PlayerEvent::MouseMove { x: -1., y: -1. });
                        player.handle_event(PlayerEvent::MouseUp {
                            x: -1.,
                            y: -1.,
                            button,
                        });
                    }
                    self.down = false;
                    player.handle_event(PlayerEvent::MouseLeave);
                } else if phase == 0 && !self.down {
                    player.handle_event(PlayerEvent::MouseMove { x, y });
                    player.handle_event(PlayerEvent::MouseDown {
                        x,
                        y,
                        button,
                        index: None,
                    });
                    self.down = true;
                } else if self.down {
                    player.handle_event(PlayerEvent::MouseMove { x, y });
                    if phase == 2 {
                        player.handle_event(PlayerEvent::MouseUp { x, y, button });
                        self.down = false;
                    }
                }
                if offline {
                    player.set_background_color(Some(if self.down {
                        scene::TOUCH
                    } else {
                        scene::NIGHT
                    }));
                }
            }
        }
    }
}

struct Session {
    player: Arc<Mutex<Player>>,
    executor: NullExecutor,
    pointer: Pointer,
    clock: Clock,
    offline: bool,
    paused: bool,
    redraw: bool,
    #[cfg(feature = "online")]
    relogin: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Session {
    fn step(&mut self, work: Work) -> Result<bool, i32> {
        let mut player = self.player.lock().map_err(|_| -2)?;
        let mut redraw = self.redraw;
        if let Some((width, height)) = work.resize {
            self.pointer
                .event(&mut player, Input::Pointer(3, 0., 0.), self.offline);
            player.set_viewport_dimensions(ViewportDimensions {
                width,
                height,
                scale_factor: 1.0,
            });
            redraw = true;
        }
        if let Some(paused) = work.pause {
            self.paused = paused;
            self.clock = Clock::default();
            player.set_is_playing(!paused);
            player.handle_event(if paused {
                PlayerEvent::FocusLost
            } else {
                PlayerEvent::FocusGained
            });
            redraw = true;
        }
        for event in work.inputs {
            self.pointer.event(&mut player, event, self.offline);
            redraw = true;
        }
        self.redraw = redraw;
        drop(player);
        if self.paused || !work.frame {
            return Ok(false);
        }
        // Future callbacks can acquire Player. Never run them with the lock held.
        self.executor.run();
        let mut player = self.player.lock().map_err(|_| -2)?;
        player.tick(self.clock.elapsed(Instant::now()));
        #[cfg(feature = "online")]
        if self
            .relogin
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(-3);
        }
        if self.redraw || player.needs_render() {
            player.render();
            self.redraw = false;
        }
        Ok(player.current_frame().is_some_and(|frame| frame > 0))
    }
}

#[cfg(feature = "online")]
fn resolve(
    shared: &Shared,
    callback: String,
    cookies: String,
    script: String,
) -> Result<crate::online::Entry, i32> {
    // Network requests have bounded timeouts but must never block exit or
    // keep the Metal layer alive. A late result belongs only to this channel.
    use std::sync::mpsc::{RecvTimeoutError, sync_channel};
    let (tx, rx) = sync_channel(1);
    std::thread::Builder::new()
        .name("xingqi-entry".into())
        .spawn(move || {
            let _ = tx.send(crate::online::resolve(&callback, &cookies, &script));
        })
        .map_err(|_| -1)?;
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return result.map_err(|_| -1),
            Err(RecvTimeoutError::Timeout) if !shared.pending.lock().map_err(|_| -2)?.stop => (),
            _ => return Err(-1),
        }
    }
}

pub(super) fn run(
    shared: Arc<Shared>,
    launch: Launch,
    surface: Surface,
    size: Size,
) -> Result<(), i32> {
    let offline = matches!(launch, Launch::Offline);
    #[cfg(feature = "online")]
    let runtime = if offline {
        None
    } else {
        Some(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|_| -2)?,
        )
    };
    #[cfg(feature = "online")]
    let _guard = runtime.as_ref().map(|r| r.enter());
    let executor = NullExecutor::new();
    let builder = PlayerBuilder::new()
        .with_viewport_dimensions(size.0, size.1, 1.)
        .with_ui(MobileUi::new(shared.clone()))
        .with_autoplay(true)
        .with_max_execution_duration(Duration::from_secs(5));
    #[cfg(feature = "online")]
    let mut relogin = None;
    let builder = match launch {
        Launch::Offline => builder.with_movie(scene::movie().map_err(|_| -2)?),
        #[cfg(feature = "online")]
        Launch::Web {
            callback,
            cookies,
            script,
        } => {
            use ruffle_core::tag_utils::SwfMovieData;
            use ruffle_frontend_utils::backends::audio::CpalAudioBackend;
            let entry = resolve(&shared, callback, cookies, script)?;
            let mut movie =
                SwfMovieData::from_data(&entry.bytes, entry.swf_url.to_string(), None, None)
                    .map_err(|_| -1)?;
            movie.append_parameters(entry.flashvars);
            relogin = Some(entry.bridge.relogin.clone());
            let nav = crate::navigator::new(entry.swf_url, &executor).map_err(|_| -1)?;
            let mut builder = builder
                .with_movie(movie)
                .with_navigator(nav)
                .with_page_url(Some("https://aola.100bt.com/play/play.html".to_owned()))
                .with_external_interface(Box::new(entry.bridge))
                .with_video(ruffle_video_software::backend::SoftwareVideoBackend::new());
            if let Ok(audio) = CpalAudioBackend::new(None) {
                builder = builder.with_audio(audio);
            }
            builder
        }
    };
    if shared.pending.lock().map_err(|_| -2)?.stop {
        return Ok(());
    }
    let player = builder.with_renderer(renderer(surface, size)?).build();
    let mut session = Session {
        player,
        executor,
        pointer: Pointer::default(),
        clock: Clock::default(),
        offline,
        paused: false,
        redraw: true,
        #[cfg(feature = "online")]
        relogin,
    };
    while let Some(work) = shared.next() {
        #[cfg(target_os = "ios")]
        let ready = objc2::rc::autoreleasepool(|_| session.step(work))?;
        #[cfg(not(target_os = "ios"))]
        let ready = session.step(work)?;
        if ready {
            let _ = shared
                .state
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_excludes_background_and_clamps_stalls() {
        let now = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.elapsed(now).as_millis(), 0.);
        assert_eq!(
            clock.elapsed(now + Duration::from_millis(16)).as_millis(),
            16.
        );
        assert_eq!(
            clock.elapsed(now + Duration::from_secs(1)).as_millis(),
            100.
        );
        clock = Clock::default();
        assert_eq!(
            clock.elapsed(now + Duration::from_secs(300)).as_millis(),
            0.
        );
    }

    fn example() -> PlayerBuilder {
        PlayerBuilder::new()
            .with_movie(scene::movie().unwrap())
            .with_viewport_dimensions(960, 560, 1.)
            .with_autoplay(true)
    }

    #[test]
    fn pause_resize_and_resume_reset_the_player_clock_and_pointer() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let mut session = Session {
                    player: example().build(),
                    executor: NullExecutor::new(),
                    pointer: Pointer::default(),
                    clock: Clock::default(),
                    offline: true,
                    paused: false,
                    redraw: true,
                    #[cfg(feature = "online")]
                    relogin: None,
                };
                session
                    .step(Work {
                        frame: true,
                        inputs: vec![Input::Pointer(0, 15., 20.)],
                        ..Work::default()
                    })
                    .unwrap();
                assert!(session.pointer.down);
                session
                    .step(Work {
                        frame: true,
                        resize: Some((1200, 700)),
                        ..Work::default()
                    })
                    .unwrap();
                assert!(!session.pointer.down);
                assert_eq!(
                    session.player.lock().unwrap().viewport_dimensions().width,
                    1200
                );
                assert!(
                    !session
                        .step(Work {
                            pause: Some(true),
                            frame: true,
                            ..Work::default()
                        })
                        .unwrap()
                );
                assert!(session.clock.0.is_none());
                assert!(!session.player.lock().unwrap().is_playing());
                session
                    .step(Work {
                        pause: Some(false),
                        frame: true,
                        ..Work::default()
                    })
                    .unwrap();
                assert!(session.player.lock().unwrap().is_playing());
                assert!(session.clock.0.is_some());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn offline_movie_advances_at_its_own_rate_and_releases_touch() {
        // Match the actual engine stack even on Windows test runners.
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let player = example().build();
                let mut p = player.lock().unwrap();
                assert_eq!(p.logic_frame_rate(), 30.);
                for _ in 0..60 {
                    p.tick(FloatDuration::from_secs(1. / 60.));
                    if p.needs_render() {
                        p.render();
                    }
                }
                assert!((29..=31).contains(&p.current_frame().unwrap()));
                let mut pointer = Pointer::default();
                pointer.event(&mut p, Input::Pointer(0, 960., 300.), true);
                assert!(!pointer.down);
                pointer.event(&mut p, Input::Pointer(0, 200., 300.), true);
                assert!(pointer.down);
                assert_eq!(p.background_color(), Some(scene::TOUCH));
                pointer.event(&mut p, Input::Pointer(3, 200., 300.), true);
                assert!(!pointer.down);
                assert_eq!(p.background_color(), Some(scene::NIGHT));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    #[ignore = "requires a hardware or software graphics adapter"]
    fn render_offscreen() {
        use ruffle_render_wgpu::target::TextureTarget;
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let backend = WgpuRenderBackend::for_offscreen(
                    (960, 560),
                    wgpu::Backends::PRIMARY,
                    wgpu::PowerPreference::LowPower,
                )
                .unwrap();
                let player = example().with_renderer(backend).build();
                let mut p = player.lock().unwrap();
                for frame in 1..=12 {
                    p.tick(FloatDuration::from_millis(34.));
                    p.render();
                    if frame != 12 {
                        continue;
                    }
                    let gpu =
                        <dyn std::any::Any>::downcast_ref::<WgpuRenderBackend<TextureTarget>>(
                            p.renderer_mut(),
                        )
                        .unwrap();
                    let rgba = gpu.capture_frame().unwrap();
                    assert_ne!(rgba.get_pixel(480, 280), rgba.get_pixel(1, 1));
                    if let Some(path) = std::env::var_os("XINGQI_PREVIEW") {
                        rgba.save(path).unwrap();
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
