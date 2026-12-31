use crate::custom_event::{OpenType, RuffleEvent};
use crate::gui::{GuiController, MENU_HEIGHT};
use crate::player::{LaunchOptions, PlayerController};
use crate::preferences::GlobalPreferences;
use crate::util::{
    get_screen_size, gilrs_button_to_gamepad_button, winit_input_to_ruffle_key_descriptor,
    winit_to_ruffle_text_control,
};
use anyhow::Error;
use gilrs::{Event, EventType, Gilrs};
use ruffle_core::FloatDuration;
use ruffle_core::PlayerEvent;
use ruffle_core::events::{ImeEvent, ImeNotification, PlayerNotification};
use ruffle_core::swf::HeaderExt;
use ruffle_frontend_utils::content::ContentDescriptor;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize, Size};
use winit::event::{ElementState, Ime, KeyEvent, Modifiers, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Icon, WindowAttributes, WindowId};

struct MainWindow {
    preferences: GlobalPreferences,
    gui: GuiController,
    player: PlayerController,
    minimized: bool,
    focused: bool,
    /// Set from `WindowEvent::Occluded`, which winit only reports on macOS and X11
    /// (and on X11 only without a compositor). Always false elsewhere.
    occluded: bool,
    mouse_pos: PhysicalPosition<f64>,

    /// Whether `mouse_pos` changed since the last `MouseMove` sent to the player.
    /// Moves are coalesced, so that a movie with slow mouse handlers sees only
    /// the latest position instead of every move queued while it was busy.
    mouse_move_pending: bool,
    cursor_repaint_pending: bool,
    ime_composing: bool,
    last_key_text: Option<(char, Instant)>,

    modifiers: Modifiers,
    min_window_size: LogicalSize<u32>,
    max_window_size: PhysicalSize<u32>,
    no_gui: bool,
    preferred_width: Option<f64>,
    preferred_height: Option<f64>,
    start_fullscreen: bool,
    loaded: LoadingState,
    last_logic_tick: Option<Instant>,
    next_frame_time: Option<Instant>,
    next_render_time: Instant,
    redraw_pending: bool,
    movie_render_due: bool,
    event_loop_proxy: EventLoopProxy<RuffleEvent>,
}

// The display clock may wake us more often than Flash. A redraw must not
// service timers, audio sync, or scripts early. Only a playback-rate change
// explicitly settles a partial interval at the old rate.
fn logic_step(
    last: Instant,
    now: Instant,
    wait: Duration,
    rate: f64,
    force: bool,
) -> Option<FloatDuration> {
    let elapsed = now.saturating_duration_since(last);
    if elapsed.is_zero() || (!force && elapsed < wait.div_f64(rate)) {
        return None;
    }
    Some(FloatDuration::from_millis(elapsed.as_secs_f64() * 1000.0 * rate))
}

// Anchor to frame start so rendering and waiting for VSync consume the same budget.
// Keep phase through small wake-up jitter. After a missed slot (or an early UI
// repaint), restart at the actual start instead of queuing catch-up frames.
fn next_render_deadline(due: Instant, started: Instant, fps: u16) -> Instant {
    let period = Duration::from_secs_f64(1.0 / f64::from(fps));
    if started < due || started - due > period / 2 {
        started + period
    } else {
        due + period
    }
}

// An outstanding redraw will arrive as a window event. Only an unsent future
// redraw needs a timer, and it must never postpone an earlier logic tick.
fn plan_redraw(
    now: Instant,
    logic: Option<Instant>,
    due: Instant,
    fps: u16,
    ready: bool,
) -> (bool, Option<Instant>) {
    if !ready {
        (false, logic)
    } else if fps == 0 || now >= due {
        (true, logic)
    } else {
        (false, Some(logic.map_or(due, |tick| tick.min(due))))
    }
}

impl MainWindow {
    fn advance_player(
        player: &mut ruffle_core::Player,
        last: &mut Option<Instant>,
        now: Instant,
        force: bool,
    ) -> Option<Instant> {
        let rate = crate::aola_window::speed_multiplier();
        player.set_local_playback_rate(rate);
        if !player.is_playing() {
            *last = None;
            return None;
        }
        let anchor = last.get_or_insert(now);
        if let Some(dt) = logic_step(*anchor, now, player.time_til_next_frame(), rate, force) {
            *anchor = now;
            player.tick(dt);
        }
        // Keep the absolute deadline when servicing an early display event.
        // Ruffle includes the earliest pending script timer in this duration.
        Some(*anchor + player.time_til_next_frame().div_f64(rate))
    }

    fn begin_movie_load(&mut self, mut options: LaunchOptions, content: ContentDescriptor) {
        self.loaded = LoadingState::Loading;
        self.last_logic_tick = None;
        self.next_frame_time = None;
        self.next_render_time = Instant::now();
        if self.gui.is_aola_main() {
            // F5 reuses the original launch options, even after Alt+Enter.
            // Start the new Flash stage in the actual state of the host window.
            options.fullscreen = self.start_fullscreen || self.gui.window().fullscreen().is_some();
        }
        self.gui.create_movie(&mut self.player, options, content);
    }

    pub fn window_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        if tracing::enabled!(target: "aola_memory", tracing::Level::INFO)
            && matches!(&event, WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key: Key::Named(NamedKey::F8),
                    state: ElementState::Pressed, repeat: false, .. },
                is_synthetic: false, ..
            })
        {
            static MARKER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let step = MARKER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            tracing::info!(target: "aola_memory", kind = "marker", step, "manual marker");
            return;
        }
        if tracing::enabled!(target: "aola_memory", tracing::Level::INFO)
            && matches!(&event, WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key: Key::Named(NamedKey::F9),
                    state: ElementState::Pressed, repeat: false, .. },
                is_synthetic: false, ..
            })
        {
            if let Some(player) = self.player.get() {
                player.aola_compare_gc();
            }
            return;
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            self.redraw_pending = false;
            self.cursor_repaint_pending = false;
            // Don't render when nobody can see the result: while minimized, the
            // surface also keeps the size it had before, as `GuiController::resize`
            // refuses to reconfigure it to a zero size.
            if !self.minimized && !self.occluded {
                #[cfg(windows)]
                if self.gui.aola_layout_changed() {
                    // InvalidateRgn also fires when entering or leaving borderless
                    // at the same pixel size, with no corresponding WM_SIZE.
                    let size = self.gui.window().inner_size();
                    if size.width == 0 || size.height == 0 {
                        return;
                    }
                    self.gui.resize(size);
                    self.update_movie_viewport(size);
                }
                let redraw = Instant::now();
                let effective_fps = crate::aola_window::resolve_effective_render_fps(
                    self.gui.window(),
                    self.focused,
                    false,
                );
                let mut player_guard = self.player.get();
                let started = Instant::now();
                if matches!(self.loaded, LoadingState::Loaded)
                    && let Some(player) = player_guard.as_deref_mut()
                {
                    self.next_frame_time = Self::advance_player(
                        player, &mut self.last_logic_tick, started, false,
                    );
                }
                // Background UI repaints must not bypass the movie's frame cap.
                // Foreground input can still present a dirty frame immediately.
                let should_render_movie = std::mem::take(&mut self.movie_render_due)
                    || ((self.focused || effective_fps == 0 || started >= self.next_render_time)
                        && player_guard.as_ref().is_some_and(|p| p.needs_render()));
                if should_render_movie && let Some(player) = player_guard.as_deref_mut() {
                    // Interpolate the unconsumed fraction for display only. The next
                    // logic step still owns that time, including on a speed change.
                    let extra_ms = self.last_logic_tick.map_or(0.0, |last| {
                        started.saturating_duration_since(last).as_secs_f64()
                            * 1000.0 * crate::aola_window::speed_multiplier()
                    });
                    ruffle_core::aola_motion_interp::set_render_virtual_time_ms(
                        player.virtual_time_ms() + extra_ms,
                    );
                    let alpha = if effective_fps == 0
                        || crate::aola_window::motion_interp_mode() == 0
                        || f64::from(effective_fps) <= player.logic_frame_rate() + 1.0
                    {
                        1.0
                    } else {
                        player.interpolation_alpha_with_extra_ms(extra_ms)
                    };
                    ruffle_core::aola_motion_interp::set_render_alpha(alpha);
                    let t0 = Instant::now();
                    player.render();
                    ruffle_core::aola_telemetry::record_render_us(t0.elapsed().as_micros() as u64);
                }
                self.gui.render(player_guard, redraw, effective_fps);
                if effective_fps > 0 && should_render_movie {
                    self.next_render_time =
                        next_render_deadline(self.next_render_time, started, effective_fps);
                }
            }

            // Important that we return here, or we'll get a feedback loop with egui
            // (winit says redraw, egui hears redraw and says redraw, we hear redraw and tell winit to redraw...)
            return;
        }

        if let WindowEvent::KeyboardInput {
            event: KeyEvent {
                logical_key,
                physical_key,
                state,
                repeat,
                ..
            },
            ..
        } = &event
            && (matches!(logical_key, Key::Named(NamedKey::F1))
                || matches!(physical_key, winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::F1)))
        {
            if *state == ElementState::Pressed && !*repeat {
                let _ = self.event_loop_proxy.send_event(RuffleEvent::AolaPanel);
            }
            return;
        }

        if matches!(event, WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Focused(true) | WindowEvent::Resized(_)) {
            crate::aola_window::invalidate_refresh_rate();
        }
        if matches!(event, WindowEvent::Focused(_) | WindowEvent::Occluded(_)) {
            crate::perf::reset_live();
        }
        // A stream of pointer motion over the movie must not submit extra
        // FIFO frames between movie deadlines. UI controls still repaint immediately.
        let defer_cursor = matches!(event, WindowEvent::CursorMoved { .. })
            && self.focused && self.last_logic_tick.is_some()
            && crate::aola_window::target_fps() > 0;
        if self.gui.handle_main_event(&event, defer_cursor.then_some(&mut self.cursor_repaint_pending)) {
            // Event consumed by GUI.
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                // How minimizing shows up on Windows; winit still has no
                // `WindowEvent::Minimize`. (`Window::is_minimized` does exist by
                // now, but it has to be polled, and it wouldn't tell us anything
                // new: macOS reports minimized windows as occluded instead, and
                // on Wayland it always returns `None`.)
                let minimized = if self.gui.is_aola_main() {
                    size.width == 0 || size.height == 0
                } else {
                    size.width == 0 && size.height == 0
                };
                if minimized != self.minimized {
                    crate::perf::reset_live();
                }
                self.minimized = minimized;
                crate::aola_memory_governor::set_window_minimized(self.minimized);

                if self.gui.is_aola_main() {
                    if minimized {
                        return;
                    }
                    self.update_movie_viewport(size);
                } else if let Some(mut player) = self.player.get() {
                    player.set_viewport_dimensions(self.gui.render_dimensions(size));
                }
                self.gui.window().request_redraw();
                if matches!(self.loaded, LoadingState::WaitingForResize) {
                    self.loaded = LoadingState::Loaded;
                }
            }
            #[cfg(windows)]
            WindowEvent::ScaleFactorChanged { .. } if self.gui.is_aola_main() => {
                // Let winit finish applying the DPI change first. A pending
                // Resized will update both the surface and stage in one pass.
                self.gui.window().request_redraw();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded {
                    // Nothing repaints us on its own if the movie is paused.
                    self.gui.window().request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.gui.is_context_menu_visible() {
                    return;
                }

                // This is needed because some platforms (like macOS)
                // will fire this event at the same time as WindowEvent::MouseInput,
                // which may cause inaccurate behavior in the movie
                if position == self.mouse_pos {
                    return;
                }

                self.mouse_pos = position;

                // We can't handle mouse move here, doing so would put Ruffle in
                // a busy loop processing every queued CursorMoved event. Flash
                // Player does not queue mouse moves and instead skips them
                // if they happen when the movie is busy.
                self.mouse_move_pending = true;
            }
            WindowEvent::DroppedFile(file) => {
                if let Some(content_descriptor) = ContentDescriptor::new_local(&file, None) {
                    self.begin_movie_load(LaunchOptions::from(&self.preferences), content_descriptor);
                }
            }
            WindowEvent::Focused(true) => {
                self.focused = true;
                self.next_render_time = Instant::now();
                self.handle_player_event(PlayerEvent::FocusGained);
            }
            WindowEvent::Focused(false) => {
                self.focused = false;
                // On Windows 10/11, Microsoft Pinyin candidate window updates can briefly
                // trigger Focused(false). Do not reset Flash focus while IME is composing,
                // otherwise EditText::ensure_ime_committed() commits every intermediate preedit
                // ("n" + "n'n" + "n'n'k" -> "nn'nn'n'k").
                if !self.ime_composing {
                    self.handle_player_event(PlayerEvent::FocusLost);
                }
            }
            WindowEvent::MouseInput { button, state, .. } => {
                if self.gui.is_context_menu_visible() {
                    return;
                }

                use ruffle_core::events::MouseButton as RuffleMouseButton;
                use winit::event::MouseButton;
                let (x, y) = self.gui.window_to_movie_position(self.mouse_pos);
                let button = match button {
                    MouseButton::Left => RuffleMouseButton::Left,
                    MouseButton::Right => RuffleMouseButton::Right,
                    MouseButton::Middle => RuffleMouseButton::Middle,
                    _ => RuffleMouseButton::Unknown,
                };
                let event = match state {
                    // TODO We should get information about click index from the OS,
                    //   but winit does not support that yet.
                    ElementState::Pressed => PlayerEvent::MouseDown {
                        x,
                        y,
                        button,
                        index: None,
                    },
                    ElementState::Released => PlayerEvent::MouseUp { x, y, button },
                };
                let handled = self.handle_player_event(event);
                if !handled && state == ElementState::Pressed && button == RuffleMouseButton::Right
                {
                    // Show context menu.
                    if let Some(mut player) = self.player.get() {
                        let context_menu = player.prepare_context_menu();

                        // MouseUp event will be ignored when the context menu is shown,
                        // but it has to be dispatched when the menu closes.
                        let close_event = PlayerEvent::MouseUp {
                            x,
                            y,
                            button: RuffleMouseButton::Right,
                        };
                        self.gui.show_context_menu(context_menu, close_event);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.gui.is_context_menu_visible() {
                    return;
                }

                use ruffle_core::events::MouseWheelDelta;
                use winit::event::MouseScrollDelta;
                let delta = match delta {
                    MouseScrollDelta::LineDelta(_, dy) => MouseWheelDelta::Lines(dy.into()),
                    MouseScrollDelta::PixelDelta(pos) => MouseWheelDelta::Pixels(pos.y),
                };
                let event = PlayerEvent::MouseWheel { delta };
                self.handle_player_event(event);
            }
            WindowEvent::CursorEntered { .. } => {
                if let Some(mut player) = self.player.get() {
                    player.set_mouse_in_stage(true);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                // The movie has to see the latest position while the mouse
                // is still in the stage.
                self.flush_mouse_move();
                if let Some(mut player) = self.player.get() {
                    player.set_mouse_in_stage(false);
                }
                self.handle_player_event(PlayerEvent::MouseLeave);
            }
            WindowEvent::ModifiersChanged(new_modifiers) => {
                self.modifiers = new_modifiers;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.gui.is_context_menu_visible() {
                    return;
                }

                // Handle escaping from fullscreen.
                if let KeyEvent {
                    state: ElementState::Pressed,
                    logical_key: Key::Named(NamedKey::Escape),
                    ..
                } = event
                {
                    let _ = self
                        .event_loop_proxy
                        .send_event(RuffleEvent::ExitFullScreen);
                }

                // Handle F5 reload shortcut in Aola mode.
                if crate::aola_window::enabled()
                    && let KeyEvent {
                        state: ElementState::Pressed,
                        logical_key: Key::Named(NamedKey::F5),
                        repeat: false,
                        ..
                    } = event
                {
                    let _ = self.event_loop_proxy.send_event(RuffleEvent::AolaReload);
                    return;
                }

                // While Windows IME is composing (or on VK_PROCESSKEY), suppress raw
                // KeyboardInput TextInput/TextControl so pinyin keystrokes never double-insert
                // alongside Ime::Preedit (fixing e.g. "kkakao's").
                if matches!(event.logical_key, Key::Named(NamedKey::Process)) {
                    if event.state == ElementState::Pressed {
                        self.ime_composing = true;
                    }
                    return;
                }
                if self.ime_composing {
                    return;
                }

                let key = winit_input_to_ruffle_key_descriptor(&event);
                match event.state {
                    ElementState::Pressed => {
                        self.handle_player_event(PlayerEvent::KeyDown { key });
                        if let Some(control_code) =
                            winit_to_ruffle_text_control(&event, self.modifiers)
                        {
                            self.handle_player_event(PlayerEvent::TextControl {
                                code: control_code,
                            });
                        } else if let Some(text) = event.text {
                            let mut chars = text.chars();
                            if let (Some(ch), None) = (chars.next(), chars.next())
                                && ch.is_ascii_alphabetic()
                            {
                                self.last_key_text = Some((ch, Instant::now()));
                            } else {
                                self.last_key_text = None;
                            }
                            for codepoint in text.chars() {
                                self.handle_player_event(PlayerEvent::TextInput { codepoint });
                            }
                        }
                    }
                    ElementState::Released => {
                        self.handle_player_event(PlayerEvent::KeyUp { key });
                    }
                };
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Enabled => {
                    self.sync_ime_cursor_area();
                }
                Ime::Preedit(text, cursor) => {
                    // Only reposition the OS IME candidate box once when composition begins.
                    // Calling set_ime_cursor_area on every Preedit keystroke can cause Windows
                    // TSF/Microsoft Pinyin to re-emit or corrupt active composition state.
                    if !self.ime_composing && !text.is_empty() {
                        self.sync_ime_cursor_area();
                    }
                    // On Windows, the 1st keystroke of an IME composition can fire a regular
                    // `KeyboardInput` before `Ime::Preedit` arrives. Erase that leaked char
                    // atomically before forwarding `Ime::Preedit` so pinyin displays cleanly
                    // inside the Flash box without ever duplicating ("k" -> "kka").
                    if !self.ime_composing
                        && !text.is_empty()
                        && let Some((ch, ts)) = self.last_key_text.take()
                        && ts.elapsed() < std::time::Duration::from_millis(500)
                        && text
                            .chars()
                            .next()
                            .is_some_and(|first| first.eq_ignore_ascii_case(&ch))
                    {
                        self.handle_player_event(PlayerEvent::TextControl {
                            code: ruffle_core::events::TextControlCode::Backspace,
                        });
                    }
                    self.ime_composing = !text.is_empty();
                    self.handle_player_event(PlayerEvent::Ime(ImeEvent::Preedit(text, cursor)));
                }
                Ime::Commit(text) => {
                    self.ime_composing = false;
                    self.last_key_text = None;
                    self.handle_player_event(PlayerEvent::Ime(ImeEvent::Commit(text)));
                    self.sync_ime_cursor_area();
                }
                Ime::Disabled => {
                    self.ime_composing = false;
                    self.last_key_text = None;
                }
            },
            _ => (),
        }
    }

    fn on_metadata(&mut self, swf_header: HeaderExt) {
        let fullscreen = self.gui.window().fullscreen().is_some();
        let keep_fullscreen = self.gui.is_aola_main() && fullscreen;
        let height_offset = if fullscreen || self.no_gui {
            0.0
        } else {
            MENU_HEIGHT as f64
        };

        // To prevent issues like waiting on resize indefinitely (#11364) or desyncing the window state on Windows,
        // do not resize while window is maximized.
        let should_resize = !keep_fullscreen && !self.gui.window().is_maximized();
        let movie_width = swf_header.stage_size().width().to_pixels();
        let movie_height = swf_header.stage_size().height().to_pixels();
        if should_resize || self.gui.is_aola_main() {
            crate::aola_window::set_movie_size(movie_width, movie_height);
        }

        let (viewport_size, state) = if should_resize {
            let window_size: Size = match (self.preferred_width, self.preferred_height) {
                (None, None) => LogicalSize::new(movie_width, movie_height + height_offset).into(),
                (Some(width), None) => {
                    let scale = width / movie_width;
                    let height = movie_height * scale;
                    PhysicalSize::new(
                        width.max(1.0),
                        height.max(1.0) + height_offset * self.gui.window().scale_factor(),
                    )
                    .into()
                }
                (None, Some(height)) => {
                    let scale = height / movie_height;
                    let width = movie_width * scale;
                    PhysicalSize::new(
                        width.max(1.0),
                        height.max(1.0) + height_offset * self.gui.window().scale_factor(),
                    )
                    .into()
                }
                (Some(width), Some(height)) => PhysicalSize::new(
                    width.max(1.0),
                    height.max(1.0) + height_offset * self.gui.window().scale_factor(),
                )
                .into(),
            };

            let window_size = if crate::aola_window::enabled()
                && self.preferred_width.is_none()
                && self.preferred_height.is_none()
                && !self.start_fullscreen
            {
                crate::aola_window::centered_size(self.gui.window(), height_offset).into()
            } else {
                window_size
            };
            let window_size = Size::clamp(
                window_size,
                self.min_window_size.into(),
                self.max_window_size.into(),
                self.gui.window().scale_factor(),
            );

            let viewport_size = self.gui.window().inner_size();
            let mut window_resize_denied = false;

            if let Some(new_viewport_size) = self.gui.window().request_inner_size(window_size) {
                if new_viewport_size != viewport_size {
                    self.gui.resize(new_viewport_size);
                } else {
                    tracing::warn!("Unable to resize window");
                    window_resize_denied = true;
                }
            }

            let viewport_size = self.gui.window().inner_size();

            // On X11 (and possibly other platforms), the window size is not updated immediately.
            // On a successful resize request, wait for the window to be resized to the requested size
            // before we start running the SWF (which can observe the viewport size in "noScale" mode)
            let state = if !window_resize_denied && window_size != viewport_size.into() {
                LoadingState::WaitingForResize
            } else {
                LoadingState::Loaded
            };

            (viewport_size, state)
        } else {
            (self.gui.window().inner_size(), LoadingState::Loaded)
        };

        self.loaded = state;

        if !keep_fullscreen {
            self.gui.window().set_fullscreen(if self.start_fullscreen {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
        }
        self.gui.window().set_visible(true);

        let viewport_size = if self.gui.is_aola_main() {
            // --fullscreen is a startup request only. On later loads preserve
            // both a manually entered fullscreen and a manually restored window.
            self.start_fullscreen = false;
            if self.gui.window().fullscreen().is_some() {
                self.loaded = LoadingState::Loaded;
            }
            let size = self.gui.window().inner_size();
            if size.width == 0 || size.height == 0 {
                return;
            }
            self.gui.resize(size);
            size
        } else {
            viewport_size
        };
        if let Some(mut player) = self.player.get() {
            player.set_viewport_dimensions(self.gui.render_dimensions(viewport_size));
        }
    }

    fn about_to_wait(&mut self, gilrs: Option<&mut Gilrs>) {
        // When we don't have any more pending events, flush any pending mouse
        // moves, so that they can get coalesced properly.
        self.flush_mouse_move();

        if let Some(Event { event, .. }) = gilrs.and_then(|gilrs| gilrs.next_event()) {
            match event {
                EventType::ButtonPressed(button, _) => {
                    if let Some(button) = gilrs_button_to_gamepad_button(button) {
                        self.handle_player_event(PlayerEvent::GamepadButtonDown { button });
                    }
                }
                EventType::ButtonReleased(button, _) => {
                    if let Some(button) = gilrs_button_to_gamepad_button(button) {
                        self.handle_player_event(PlayerEvent::GamepadButtonUp { button });
                    }
                }
                _ => {}
            }
        }

        // Core loop: strictly decoupled logic scheduler (native SWF FPS * speed)
        // and display render scheduler (user display FPS + engine-level motion interpolation).
        let now = Instant::now();
        let (next_logic_time, dirty, playing) = if let Some(mut player) = self.player.get() {
            let next = if matches!(self.loaded, LoadingState::Loaded) {
                Self::advance_player(&mut player, &mut self.last_logic_tick, now, false)
            } else {
                None
            };
            (next, player.needs_render(), player.is_playing())
        } else {
            (None, false, false)
        };

        let effective_fps = crate::aola_window::resolve_effective_render_fps(
            self.gui.window(),
            self.focused,
            self.minimized || self.occluded,
        );

        let ready = !self.minimized && !self.occluded && !self.redraw_pending
            && (dirty || self.cursor_repaint_pending || (playing && effective_fps > 0
                && ruffle_core::aola_motion_interp::has_active_motion_or_spine()));
        // Logic can consume most of a frame. Recheck the clock after ticking,
        // and leave expired slots alone while idle so the next input can draw.
        let (request, next_wakeup) = plan_redraw(
            Instant::now(), next_logic_time, self.next_render_time, effective_fps, ready,
        );
        if request {
            self.movie_render_due = true;
            self.redraw_pending = true;
            self.gui.window().request_redraw();
        }
        self.next_frame_time = next_wakeup;
    }

    fn refresh_movie_viewport(&mut self) {
        let size = self.gui.window().inner_size();
        self.update_movie_viewport(size);
        if size.width != 0 && size.height != 0 {
            self.gui.window().request_redraw();
        }
    }

    fn update_movie_viewport(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return; // Restoring the window will update the viewport.
        }
        if let Some(mut player) = self.player.get() {
            let old = player.viewport_dimensions();
            let new = self.gui.render_dimensions(size);
            // Switching between filters at the same scale needs only a new blit.
            if (old.width, old.height, old.scale_factor) != (new.width, new.height, new.scale_factor) {
                player.set_viewport_dimensions(new);
                // The F1 panel can have focus. Populate the new texture even under the background cap.
                self.movie_render_due = true;
            }
        }
        self.sync_ime_cursor_area();
    }

    fn sync_ime_cursor_area(&self) {
        if let Some(player) = self.player.get()
            && let Some((x, y, w, h)) = player.ime_cursor_area()
        {
            self.gui.sync_movie_ime_area(x, y, w, h);
        }
    }

    fn handle_player_event(&mut self, event: PlayerEvent) -> bool {
        // Apply any pending mouse moves, so that the movie sees the latest
        // position before e.g. a click.
        self.flush_mouse_move();
        let is_mouse_up = matches!(event, PlayerEvent::MouseUp { .. });
        let timed = matches!(
            event,
            PlayerEvent::MouseDown { .. }
                | PlayerEvent::MouseUp { .. }
                | PlayerEvent::MouseWheel { .. }
        );
        let start = timed.then(Instant::now);
        let handled = self.player.handle_event(event);
        if let Some(start) = start {
            crate::aola_memory_governor::note_interaction();
            crate::perf::record_phase(crate::perf::Phase::Input, start.elapsed());
        }
        if is_mouse_up {
            self.sync_ime_cursor_area();
        }

        // Handling an event may have made the movie need rendering (on demand).
        // When decoupled high-FPS rendering is active, let the steady display cadence
        // present it (avoids off-cadence renders with stale interpolation alpha).
        if !self.minimized && !self.occluded && crate::aola_window::target_fps() == 0
            && (self.focused || crate::aola_window::bg_fps_cap() == 0)
        {
            ruffle_core::aola_motion_interp::set_render_alpha(1.0);
            self.render_movie_if_needed();
        }
        handled
    }

    fn flush_mouse_move(&mut self) {
        if !std::mem::take(&mut self.mouse_move_pending) {
            return;
        }

        let (x, y) = self.gui.window_to_movie_position(self.mouse_pos);
        self.player.handle_event(PlayerEvent::MouseMove { x, y });
    }

    fn render_movie_if_needed(&self) {
        let mut player = self.player.get();
        let player_needs_render = player.as_ref().is_some_and(|p| p.needs_render());
        if player_needs_render
            && !self.minimized
            && !self.occluded
            && let Some(player) = player.as_deref_mut()
        {
            let t0 = Instant::now();
            player.render();
            ruffle_core::aola_telemetry::record_render_us(t0.elapsed().as_micros() as u64);
        }
        if player_needs_render || self.gui.needs_render() {
            self.gui.window().request_redraw();
        }
    }
}

pub struct App {
    main_window: Option<MainWindow>,
    control_panel: Option<GuiController>,
    previous_volume: f32,
    appearance: Option<GuiController>,
    appearance_visible: bool,
    control_panel_visible: bool,
    next_panel_refresh: Instant,
    last_panel_toggle: Option<std::time::Instant>,
    runtime: Option<tokio::runtime::Runtime>,
    gilrs: Option<Gilrs>,
    event_loop_proxy: EventLoopProxy<RuffleEvent>,
    preferences: GlobalPreferences,
    font_database: fontdb::Database,
}

/// Enters the tokio runtime context.
/// This cannot be a method, as the borrow-checker would complain.
macro_rules! enter_runtime {
    ($this:expr) => {
        let _guard = $this.runtime.as_ref().map(|runtime| runtime.enter());
    };
}

impl App {
    pub fn new(preferences: GlobalPreferences) -> Result<(Self, EventLoop<RuffleEvent>), Error> {
        let event_loop = EventLoop::with_user_event().build()?;

        let mut font_database = fontdb::Database::default();
        font_database.load_system_fonts();

        let gilrs = Gilrs::new()
            .inspect_err(|err| {
                tracing::warn!("Gamepad support could not be initialized: {err}");
            })
            .ok();
        let event_loop_proxy = event_loop.create_proxy();
        let runtime = tokio::runtime::Runtime::new()?;

        Ok((
            Self {
                main_window: None,
                control_panel: None,
                previous_volume: 1.0,
                appearance: None,
                appearance_visible: false,
                control_panel_visible: false,
                next_panel_refresh: Instant::now(),
                last_panel_toggle: None,
                runtime: Some(runtime),
                gilrs,
                event_loop_proxy,
                font_database,
                preferences,
            },
            event_loop,
        ))
    }
}

impl ApplicationHandler<RuffleEvent> for App {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        enter_runtime!(self);

        if cause == StartCause::Init {
            let movie_url = self.preferences.cli.movie_url.clone();
            let icon_bytes = include_bytes!("../assets/aola-32.rgba");
            let icon =
                Icon::from_rgba(icon_bytes.to_vec(), 32, 32).expect("App icon should be correct");

            let no_gui = self.preferences.cli.no_gui;
            let min_window_size = if no_gui {
                (16, 16)
            } else {
                (350, MENU_HEIGHT + 16)
            }
            .into();
            let preferred_width = self.preferences.cli.width;
            let preferred_height = self.preferences.cli.height;
            let start_fullscreen = self.preferences.cli.fullscreen;

            #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
            let mut window_attributes = WindowAttributes::default()
                .with_visible(false)
                .with_title(crate::default_window_title())
                .with_window_icon(Some(icon))
                .with_min_inner_size(min_window_size);

            #[cfg(target_os = "linux")]
            {
                use winit::platform::startup_notify::{
                    self, EventLoopExtStartupNotify, WindowAttributesExtStartupNotify,
                };
                use winit::platform::wayland::WindowAttributesExtWayland;
                window_attributes = window_attributes.with_name("rs.ruffle.Ruffle", "main");
                if let Some(token) = event_loop.read_token_from_env() {
                    startup_notify::reset_activation_token_env();
                    window_attributes = window_attributes.with_activation_token(token);
                }
            }

            let event_loop_proxy = self.event_loop_proxy.clone();
            let preferences = self.preferences.clone();
            let window = event_loop
                .create_window(window_attributes)
                .expect("Window should be created");
            let max_window_size = get_screen_size(&window);
            window.set_max_inner_size(Some(max_window_size));
            let window = Arc::new(window);
            let font_database = self.font_database.clone();

            let mut gui = GuiController::new(
                window.clone(),
                event_loop_proxy.clone(),
                preferences.clone(),
                &font_database,
                movie_url.clone(),
                no_gui,
                None,
            )
            .expect("GUI controller should be created");

            let mut player = PlayerController::new(
                event_loop_proxy.clone(),
                window.clone(),
                gui.descriptors().clone(),
                font_database,
                preferences.clone(),
                gui.file_picker(),
            );

            if let Some(movie_url) = &movie_url {
                gui.create_movie(
                    &mut player,
                    LaunchOptions::from(&preferences),
                    ContentDescriptor {
                        url: movie_url.clone(),
                        root_content_path: None,
                    },
                );
            } else {
                gui.show_open_dialog();
            }

            let mut loaded = LoadingState::Loading;

            if movie_url.is_none() {
                // No SWF provided on command line; show window with dummy movie immediately.
                window.set_visible(true);
                loaded = LoadingState::Loaded;
            }

            self.main_window = Some(MainWindow {
                preferences,
                gui,
                player,
                min_window_size,
                max_window_size,
                no_gui,
                preferred_width,
                preferred_height,
                start_fullscreen,
                loaded,
                minimized: false,
                focused: true,
                occluded: false,
                mouse_pos: PhysicalPosition::new(0.0, 0.0),
                mouse_move_pending: false,
                cursor_repaint_pending: false,
                ime_composing: false,
                last_key_text: None,
                modifiers: Modifiers::default(),
                last_logic_tick: None,
                next_frame_time: None,
                next_render_time: Instant::now(),
                redraw_pending: false,
                movie_render_due: false,
                event_loop_proxy,
            });
        }
    }

    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: RuffleEvent) {
        enter_runtime!(self);

        match (&mut self.main_window, event) {
            (Some(main_window), RuffleEvent::TaskPoll(task)) => {
                let start = Instant::now();
                main_window.player.poll(task);
                crate::perf::record_phase(crate::perf::Phase::Task, start.elapsed());
            }

            (Some(main_window), RuffleEvent::OnMetadata(swf_header)) => {
                crate::perf::metadata();
                main_window.on_metadata(swf_header)
            }

            (Some(main_window), RuffleEvent::ContextMenuItemClicked(index)) => {
                if let Some(mut player) = main_window.player.get() {
                    player.run_context_menu_callback(index);
                }
            }

            (Some(main_window), RuffleEvent::BrowseAndOpen(options, open_type)) => {
                let event_loop = main_window.event_loop_proxy.clone();
                let picker = main_window.gui.file_picker();
                tokio::spawn(async move {
                    let picked = match open_type {
                        OpenType::File => {
                            picker.pick_ruffle_file(None).await.map(|file| (file, None))
                        }
                        OpenType::Directory => picker
                            .pick_ruffle_directory_and_content(None)
                            .await
                            .map(|(dir, file)| (file, Some(dir))),
                    };

                    if let Some(desc) =
                        picked.and_then(|(file, dir)| ContentDescriptor::new_local(&file, dir))
                    {
                        let _ = event_loop.send_event(RuffleEvent::Open(desc, options));
                    }
                });
            }

            (Some(_), RuffleEvent::AolaReplay(path)) => {
                crate::insight_panel::load_replay(&path);
            }
            (Some(main_window), RuffleEvent::AolaRenderScale(scale)) => {
                crate::aola_window::set_render_scale(scale);
                main_window.refresh_movie_viewport();
            }
            (Some(main_window), RuffleEvent::AolaSpatialScale(active)) => {
                crate::aola_window::set_spatial_scale(active);
                main_window.refresh_movie_viewport();
            }
            (Some(main_window), RuffleEvent::AolaPanel) => {
                let now = std::time::Instant::now();
                if self
                    .last_panel_toggle
                    .is_some_and(|prev| now.duration_since(prev) < std::time::Duration::from_millis(150))
                {
                    return;
                }
                self.last_panel_toggle = Some(now);
                if let Some(panel) = &self.control_panel {
                    self.control_panel_visible = !self.control_panel_visible;
                    if self.control_panel_visible {
                        panel.window().set_minimized(false);
                        panel.window().set_visible(true);
                        panel.window().focus_window();
                        panel.window().request_redraw();
                    } else {
                        panel.window().set_visible(false);
                        main_window.gui.window().focus_window();
                    }
                } else {
                    let attributes = WindowAttributes::default()
                        .with_title("星启 · 控制面板 (F1)")
                        .with_window_icon(Icon::from_rgba(include_bytes!("../assets/aola-32.rgba").to_vec(), 32, 32).ok())
                        .with_inner_size(LogicalSize::new(820, 640))
                        .with_min_inner_size(LogicalSize::new(560, 420));
                    let result = (|| -> anyhow::Result<_> {
                        let window = Arc::new(event_loop.create_window(attributes)?);
                        let gui = GuiController::new(
                            window.clone(), self.event_loop_proxy.clone(), self.preferences.clone(),
                            &self.font_database, None, true, Some(&main_window.gui),
                        )?;
                        crate::insight_panel::attach_window(&window);
                        window.request_redraw();
                        Ok(gui)
                    })();
                    match result {
                        Ok(panel) => {
                            self.control_panel = Some(panel);
                            self.control_panel_visible = true;
                        }
                        Err(error) => tracing::error!("Could not open control panel: {error}"),
                    }
                }
            }
            (Some(main_window), RuffleEvent::AolaMute) => {
                if let Some(mut player) = main_window.player.get() {
                    if player.volume() > 0.0 {
                        self.previous_volume = player.volume();
                        player.set_volume(0.0);
                        crate::aola_window::set_muted(true);
                    } else {
                        player.set_volume(self.previous_volume);
                        crate::aola_window::set_muted(false);
                    }
                }
                main_window.gui.window().request_redraw();
            }
            (Some(main_window), RuffleEvent::AolaQuality(quality)) => {
                if let Some(mut player) = main_window.player.get()
                    && let Ok(quality) = quality.parse()
                {
                    player.set_quality(quality);
                }
                main_window.gui.window().request_redraw();
            }
            (Some(main_window), RuffleEvent::AolaWindowScale(scale)) => {
                let menu = if main_window.no_gui { 0.0 } else { MENU_HEIGHT as f64 };
                if let Some(size) = crate::aola_window::apply_scale(main_window.gui.window(), scale, menu) {
                    main_window.window_event(event_loop, WindowEvent::Resized(size));
                }
            }
            (Some(main_window), RuffleEvent::AolaFrameRate(fps)) => {
                crate::aola_window::set_target_fps(fps);
                main_window.next_render_time = Instant::now();
                // The game may have changed stage.frameRate since loading.
                ruffle_core::aola_motion_interp::mark_scene_cut();
                main_window.movie_render_due = true;
                main_window.gui.window().request_redraw();
            }
            (Some(main_window), RuffleEvent::AolaSpeed(pct)) => {
                if matches!(main_window.loaded, LoadingState::Loaded)
                    && let Some(mut player) = main_window.player.get()
                {
                    MainWindow::advance_player(
                        &mut player, &mut main_window.last_logic_tick, Instant::now(), true,
                    );
                    crate::aola_window::set_speed_percent(pct);
                    player.set_local_playback_rate(crate::aola_window::speed_multiplier());
                } else {
                    crate::aola_window::set_speed_percent(pct);
                }
            }
            (Some(main_window), RuffleEvent::AolaVsync(enabled)) => {
                main_window.gui.set_vsync(enabled);
            }
            (Some(main_window), RuffleEvent::AolaSuperRes(mode)) => {
                crate::aola_window::set_super_res_mode(mode);
                main_window.refresh_movie_viewport();
            }
            #[cfg(windows)]
            (Some(main_window), RuffleEvent::AolaFullscreenClarity(choice)) => {
                crate::aola_window::set_fullscreen_clarity(choice);
                main_window.refresh_movie_viewport();
            }

            (Some(main_window), RuffleEvent::AolaReload) => {
                ruffle_core::aola_motion_interp::mark_scene_cut();
                main_window.gui.reload_movie();
            }

            (Some(main_window), RuffleEvent::AolaLogin(desc, options, session)) => {
                crate::login_bridge::accept(session);
                main_window.begin_movie_load(*options, desc);
            }

            (Some(main_window), RuffleEvent::Open(desc, options)) => {
                main_window.begin_movie_load(*options, desc);
            }

            (Some(main_window), RuffleEvent::OpenDialog(descriptor)) => {
                main_window.gui.open_dialog(descriptor);
            }

            (Some(main_window), RuffleEvent::CloseFile) => {
                main_window.gui.window().set_title(crate::default_window_title());
                main_window.gui.close_movie(&mut main_window.player);
            }

            (Some(main_window), RuffleEvent::ExportBundle) => {
                main_window.gui.export_bundle();
            }

            (Some(main_window), RuffleEvent::EnterFullScreen) => {
                if let Some(mut player) = main_window.player.get()
                    && player.is_playing()
                {
                    player.set_fullscreen(true);
                }
            }

            (Some(main_window), RuffleEvent::ExitFullScreen) => {
                if let Some(mut player) = main_window.player.get()
                    && player.is_playing()
                {
                    player.set_fullscreen(false);
                }
            }

            (Some(main_window), RuffleEvent::PlayerNotification(notification)) => {
                match notification {
                    PlayerNotification::ImeNotification(ImeNotification::ImeReady {
                        purpose,
                        cursor_area,
                    }) => {
                        let ime_enabled = main_window.preferences.ime_enabled()
                            .unwrap_or_else(crate::aola_window::enabled);
                        main_window.gui.set_ime_allowed(ime_enabled);
                        main_window.gui.set_ime_purpose(purpose);
                        main_window.gui.set_ime_cursor_area(cursor_area);
                    }
                    PlayerNotification::ImeNotification(ImeNotification::ImePurposeUpdated(
                        purpose,
                    )) => {
                        main_window.gui.set_ime_purpose(purpose);
                    }
                    PlayerNotification::ImeNotification(ImeNotification::ImeCursorAreaUpdated(
                        cursor_area,
                    )) => {
                        main_window.gui.set_ime_cursor_area(cursor_area);
                    }
                    PlayerNotification::ImeNotification(ImeNotification::ImeNotReady) => {
                        main_window.gui.set_ime_allowed(false);
                    }
                }
            }

            (_, RuffleEvent::ExitRequested) => {
                event_loop.exit();
            }

            _ => {}
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        enter_runtime!(self);

        if let Some(panel) = &mut self.appearance && panel.window().id() == window_id {
            match event {
                WindowEvent::CloseRequested => crate::aola_mod_ui::set_open(false),
                WindowEvent::RedrawRequested if self.appearance_visible => {
                    panel.render_control_panel(&self.event_loop_proxy);
                    self.next_panel_refresh = Instant::now() + Duration::from_millis(250);
                }
                WindowEvent::RedrawRequested => {}
                _ => {
                    if self.appearance_visible {
                        let _ = panel.handle_event(&event);
                    }
                }
            }
            return;
        }
        if let Some(panel) = &mut self.control_panel && panel.window().id() == window_id {
            let is_close_key = matches!(
                &event,
                WindowEvent::KeyboardInput {
                    event: KeyEvent {
                        logical_key,
                        physical_key,
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                    ..
                } if matches!(logical_key, Key::Named(NamedKey::Escape | NamedKey::F1))
                    || matches!(physical_key, winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::F1))
            );
            if matches!(event, WindowEvent::CloseRequested) || is_close_key {
                let now = std::time::Instant::now();
                if self
                    .last_panel_toggle
                    .is_some_and(|prev| now.duration_since(prev) < std::time::Duration::from_millis(150))
                {
                    return;
                }
                self.last_panel_toggle = Some(now);
                self.control_panel_visible = false;
                panel.window().set_visible(false);
                if let Some(main) = &self.main_window {
                    main.gui.window().focus_window();
                }
                return;
            }
            match event {
                WindowEvent::RedrawRequested if self.control_panel_visible => {
                    panel.render_control_panel(&self.event_loop_proxy);
                    self.next_panel_refresh = Instant::now() + Duration::from_millis(250);
                }
                WindowEvent::RedrawRequested => {}
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    let _ = panel.handle_event(&event);
                }
                _ => {
                    if self.control_panel_visible {
                        let _ = panel.handle_event(&event);
                    }
                }
            }
            return;
        }
        if let Some(main_window) = &mut self.main_window {
            main_window.window_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(all(feature = "aola-native-memory-probe", not(feature = "tracy")))]
        crate::aola_native_memory::sample();
        enter_runtime!(self);

        if let Some(main_window) = &mut self.main_window {
            let open = crate::aola_mod_ui::is_open();
            if open && self.appearance.is_none() {
                let result = (|| -> anyhow::Result<_> {
                    let attributes = WindowAttributes::default()
                        .with_title("星启 · 形象改模")
                        .with_visible(false)
                        .with_window_icon(Icon::from_rgba(include_bytes!("../assets/aola-32.rgba").to_vec(), 32, 32).ok())
                        .with_inner_size(LogicalSize::new(1040, 680))
                        .with_min_inner_size(LogicalSize::new(720, 440));
                    let window = Arc::new(event_loop.create_window(attributes)?);
                    let mut panel = GuiController::new(window, self.event_loop_proxy.clone(),
                        self.preferences.clone(), &self.font_database, None, true, Some(&main_window.gui))?;
                    panel.use_for_appearance();
                    Ok(panel)
                })();
                match result {
                    Ok(panel) => self.appearance = Some(panel),
                    Err(error) => {
                        crate::aola_mod_ui::set_open(false);
                        tracing::error!("Could not open appearance window: {error}");
                    }
                }
            }
            if open != self.appearance_visible && let Some(panel) = &self.appearance {
                self.appearance_visible = open;
                panel.window().set_visible(open);
                if open {
                    panel.window().set_minimized(false);
                    panel.window().focus_window();
                    panel.window().request_redraw();
                }
            }
            ruffle_render_wgpu::aola_sr::set_in_battle(ruffle_core::aola_telemetry::is_in_battle());
            crate::aola_bgm::tick(&main_window.player, self.previous_volume);
            crate::aola_memory_governor::tick(&main_window.player);
            #[cfg(windows)]
            if crate::gui::dlss::take_viewport_change() {
                main_window.refresh_movie_viewport();
            }
            main_window.about_to_wait(self.gilrs.as_mut());

            // The event loop is finished; let's find out how long we need to wait for.
            // We don't need to worry about earlier update requests, as it's the
            // only place where we're setting control flow, and events cancel wait.
            // Note: the control flow might be set to `ControlFlow::WaitUntil` with a
            // timestamp in the past! Take that into consideration when changing this code.
            // Do not retain a stale WaitUntil after the player closes.
            let mut wake = main_window.next_frame_time;
            // Run pending maintenance even for a paused movie. Never delay a frame.
            if let Some(next) = crate::aola_memory_governor::next_wake() {
                wake = Some(wake.map_or(next, |t| t.min(next)));
            }
            // egui's delayed repaint does not drive this secondary winit window.
            // Only live pages need a clock. Never postpone the movie's next tick.
            if self.control_panel_visible && crate::insight_panel::live_page()
                && let Some(panel) = &self.control_panel
            {
                let now = Instant::now();
                if now >= self.next_panel_refresh {
                    if panel.window().is_minimized() != Some(true) {
                        panel.window().request_redraw();
                    }
                    self.next_panel_refresh = now + Duration::from_millis(250);
                }
                wake = Some(wake.map_or(self.next_panel_refresh, |t| t.min(self.next_panel_refresh)));
            }
            event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        #[cfg(windows)]
        crate::gui::dlss::shutdown(
            self.main_window.as_ref().map(|window| &window.gui.descriptors().device),
        );
        crate::aola_bgm::shutdown();
        // `MainWindow` needs a tokio context to properly drop.
        {
            enter_runtime!(self);
            let _ = self.main_window.take();
        }

        // Manually stop the tokio runtime: this makes sure that any pending Player-bound futures
        // are properly cancelled and put back on the winit event loop before it closes, preventing
        // them from being dropped on the wrong thread and causing a panic.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(1));
        }
    }
}

enum LoadingState {
    Loading,
    WaitingForResize,
    Loaded,
}

#[cfg(test)]
mod logic_pacing_tests {
    use super::{Duration, Instant, logic_step};

    #[test]
    fn display_wakeups_never_create_extra_logic_steps() {
        let start = Instant::now();
        for hz in [30, 60, 90, 120, 144, 240] {
            // Merge 25 Hz movie deadlines with a faster 10 ms script timer,
            // independent redraws and the second event path at the same time.
            let mut events = (1..=hz)
                .map(|k| Duration::from_secs_f64(f64::from(k) / f64::from(hz)))
                .chain((1..=100).map(|k| Duration::from_millis(10 * k)))
                .chain((1..=25).map(|k| Duration::from_millis(40 * k)))
                .collect::<Vec<_>>();
            events.sort_unstable();
            let mut last = start;
            let mut calls = 0;
            let mut elapsed = 0.0;
            for offset in events {
                let now = start + offset;
                if let Some(dt) = logic_step(last, now, Duration::from_millis(10), 1.0, false) {
                    calls += 1;
                    elapsed += dt.as_millis();
                    last = now;
                }
            }
            assert_eq!(calls, 100, "{hz} Hz");
            assert_eq!(elapsed, 1000.0, "{hz} Hz");
        }
    }

    #[test]
    fn partial_step_is_settled_only_at_an_explicit_speed_change() {
        let t = Instant::now();
        let ms = |n| Duration::from_millis(n);
        assert!(logic_step(t, t, ms(0), 1.0, true).is_none());
        assert!(logic_step(t, t + ms(12), ms(40), 1.0, false).is_none());
        let before = logic_step(t, t + ms(12), ms(40), 1.0, true).unwrap();
        let last = t + ms(12);
        assert!(logic_step(last, t + ms(25), ms(28), 2.0, false).is_none());
        let after = logic_step(last, t + ms(26), ms(28), 2.0, false).unwrap();
        assert_eq!(before.as_millis() + after.as_millis(), 40.0);
    }

    #[test]
    fn a_stall_consumes_elapsed_time_once_without_rounding_to_display_frames() {
        let t = Instant::now();
        let wait = Duration::from_millis(40);
        let now = t + Duration::from_micros(91_250);
        let step = logic_step(t, now, wait, 0.5, false).unwrap();
        assert_eq!(step.as_millis(), 45.625);
        assert!(logic_step(now, now, wait, 0.5, false).is_none());
        assert!(logic_step(now, t, wait, 0.5, true).is_none());
    }
}

#[cfg(test)]
mod render_pacing_tests {
    use super::{Duration, Instant, next_render_deadline, plan_redraw};

    #[test]
    fn jitter_stays_on_phase_and_stalls_do_not_trigger_catch_up() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut due = t;
        // 50 Hz: a 20 ms period. A stall moves the origin once. A subsequent
        // early input repaint must not push the deadline two periods away.
        for (started, expected) in [(0, 20), (21, 40), (43, 60), (79, 99), (214, 234), (220, 240)] {
            due = next_render_deadline(due, ms(started), 50);
            assert_eq!(due, ms(expected));
        }
    }

    #[test]
    fn render_cost_is_inside_the_period_and_logic_keeps_priority() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let due = next_render_deadline(t, t, 50);
        // 14 ms spent rendering leaves 6 ms until the next slot.
        assert_eq!(plan_redraw(ms(14), None, due, 50, true), (false, Some(ms(20))));
        let tick = Some(ms(16));
        assert_eq!(plan_redraw(ms(14), tick, due, 50, true), (false, tick));
        // Logic ran past the deadline: request once now, without another timer.
        assert_eq!(plan_redraw(ms(24), None, due, 50, true), (true, None));
        assert_eq!(plan_redraw(ms(24), None, due, 50, false), (false, None));
    }

    #[test]
    fn idle_wakes_do_not_delay_input_and_native_mode_never_waits_on_display() {
        let t = Instant::now();
        let tick = Some(t + Duration::from_millis(40));
        for fps in [10, 15, 30, 60, 90, 120, 144, 240] {
            let due = next_render_deadline(t, t, fps);
            assert_eq!(plan_redraw(t, tick, due, 0, true), (true, tick));
            assert_eq!(plan_redraw(t, tick, due, fps, false), (false, tick));
            assert_eq!(plan_redraw(due, None, due, fps, false), (false, None));
            assert_eq!(plan_redraw(due, None, due, fps, true), (true, None));
        }
    }
}
