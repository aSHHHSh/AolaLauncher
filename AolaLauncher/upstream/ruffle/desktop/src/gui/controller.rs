use super::dialogs::export_bundle_dialog::ExportBundleDialogConfiguration;
use super::{DialogDescriptor, FilePicker};
use crate::backends::DesktopUiBackend;
use crate::custom_event::RuffleEvent;
use crate::gui::movie::{FsrTarget, MovieView, MovieViewRenderer, movie_top_px};
use crate::gui::theme::ThemeController;
use crate::gui::RuffleGui;
use crate::player::{LaunchOptions, PlayerController};
use crate::preferences::GlobalPreferences;
use anyhow::anyhow;
use egui::{Context, FontData, FontDefinitions, ViewportId};
use fontdb::{Database, Family, Query, Source};
use ruffle_core::events::{ImeCursorArea, ImePurpose};
use ruffle_core::{Player, PlayerEvent};
use ruffle_frontend_utils::content::ContentDescriptor;
use ruffle_render_wgpu::backend::{
    WgpuRenderBackend, create_wgpu_instance, request_adapter_and_device,
};
use ruffle_render_wgpu::descriptors::Descriptors;
use ruffle_render_wgpu::utils::{format_list, get_backend_names};
use std::any::Any;
use std::fs::File;
use std::path::Path;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};
use url::Url;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, NamedKey};
use winit::window::{ImePurpose as WinitImePurpose, Theme, Window};

// The display and texture both have integer dimensions. At 75%, 150% or
// the texture-size limit, their X and Y ratios can differ after rounding.
struct MovieViewport {
    top: u32,
    width: u32,
    height: u32,
    texture_width: u32,
    texture_height: u32,
    render_scale: f64,
}

impl MovieViewport {
    fn new(
        width: u32,
        window_height: u32,
        top: u32,
        choose_scale: impl FnOnce(u32, u32) -> f64,
    ) -> Self {
        let height = window_height.saturating_sub(top);
        let render_scale = choose_scale(width, height);
        let scaled = |px| (f64::from(px) * render_scale).round().max(1.0) as u32;
        Self {
            top,
            width: width.max(1),
            height: height.max(1),
            texture_width: scaled(width),
            texture_height: scaled(height),
            render_scale,
        }
    }

    fn to_movie(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x * f64::from(self.texture_width) / f64::from(self.width),
            (y - f64::from(self.top)) * f64::from(self.texture_height) / f64::from(self.height),
        )
    }

    fn to_window(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x * f64::from(self.width) / f64::from(self.texture_width),
            y * f64::from(self.height) / f64::from(self.texture_height) + f64::from(self.top),
        )
    }

    fn ime_rect(&self, x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
        let (left, top) = self.to_window(x, y);
        let (right, bottom) = self.to_window(x + w, y + h);
        (left, top, (right - left).max(4.0), (bottom - top).max(16.0))
    }
}

#[cfg(test)]
mod viewport_tests {
    use super::{MovieViewport, movie_top_px};

    #[test]
    fn odd_sizes_use_the_rounded_texture_edges() {
        let top = movie_top_px(true, 115.0 / 96.0);
        let view = MovieViewport::new(961, 592, top, |_, _| 1.5);
        assert_eq!(view.render_scale, 1.5);
        assert_eq!((view.texture_width, view.texture_height), (1442, 845));
        assert_eq!(view.to_movie(0.0, 29.0), (0.0, 0.0));
        assert_eq!(view.to_movie(961.0, 592.0), (1442.0, 845.0));
        assert_eq!(view.to_window(1442.0, 845.0), (961.0, 592.0));
        assert!(view.to_movie(0.0, 28.0).1 < 0.0);
    }

    #[test]
    fn fsr_uses_output_edges_even_when_adjacent_widths_share_a_texture_size() {
        let top = movie_top_px(true, 115.0 / 96.0);
        for width in [961, 962] {
            let view = MovieViewport::new(width, 592, top, |_, _| 2.0 / 3.0);
            assert_eq!((view.texture_width, view.texture_height), (641, 375));
            assert_eq!((view.width, view.height), (width, 563));
            assert_eq!(view.to_movie(0.0, 29.0), (0.0, 0.0));
            let (x, y) = view.to_window(641.0, 375.0);
            assert!((x - f64::from(width)).abs() < 1e-9);
            assert!((y - 592.0).abs() < 1e-9);
        }
    }

    #[test]
    fn pointer_and_ime_round_trip_at_fractional_scales() {
        for (w, h, scale) in [(961, 563, 0.75), (961, 563, 1.5), (5120, 2881, 4096.0 / 5120.0)] {
            let view = MovieViewport::new(w, h, 0, |_, _| scale);
            let (x, y) = view.to_movie(931.25, 497.125);
            let (x, y) = view.to_window(x, y);
            assert!((x - 931.25).abs() < 1e-9);
            assert!((y - 497.125).abs() < 1e-9);
        }
        for menu in [true, false] {
            let top = movie_top_px(menu, 1.25);
            let view = MovieViewport::new(961, 593, top, |_, _| 2.0 / 3.0);
            let (x, y) = view.to_movie(100.0, 90.0);
            let (right, bottom) = view.to_movie(180.0, 122.0);
            let (left, top, w, h) = view.ime_rect(x, y, right - x, bottom - y);
            assert!((left - 100.0).abs() < 1e-9 && (top - 90.0).abs() < 1e-9);
            assert!((w - 80.0).abs() < 1e-9 && (h - 32.0).abs() < 1e-9);
        }
    }

    #[test]
    fn collapsed_window_keeps_coordinates_finite() {
        let view = MovieViewport::new(0, 10, 30, |_, _| 2.0);
        assert_eq!((view.texture_width, view.texture_height), (1, 1));
        assert_eq!(view.to_movie(0.0, 30.0), (0.0, 0.0));
        assert_eq!(view.to_window(0.0, 0.0), (0.0, 30.0));
    }
}

/// Integration layer connecting wgpu+winit to egui.
pub struct GuiController {
    descriptors: Arc<Descriptors>,
    system_fonts: FontDefinitions,
    egui_winit: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    gui: RuffleGui,
    window: Arc<Window>,
    last_update: Instant,
    repaint_after: Duration,
    surface: wgpu::Surface<'static>,
    surface_format: wgpu::TextureFormat,
    present_mode: wgpu::PresentMode,
    movie_view_renderer: Arc<MovieViewRenderer>,
    fsr_target: Option<FsrTarget>,
    #[cfg(windows)]
    dlss_target: Option<super::dlss::Target>,
    // Note that `window.get_inner_size` can change at any point on x11, even between two lines of code.
    // Use this instead.
    size: PhysicalSize<u32>,
    // Only the Windows game window owns the fullscreen and DPI state.
    // The control panel and workshop share the GPU, but have their own display.
    #[cfg(windows)]
    aola_layout: Option<(bool, f64)>,
    /// If this is set, we should not render the main menu.
    appearance_window: bool,
    no_gui: bool,
    theme_controller: ThemeController,
    #[cfg(feature = "tracy_images")]
    tracy_frame_captures: crate::tracy::FrameCapturesHolder,
}

impl GuiController {
    pub fn new(
        window: Arc<Window>,
        event_loop: EventLoopProxy<RuffleEvent>,
        preferences: GlobalPreferences,
        font_database: &Database,
        initial_movie_url: Option<Url>,
        no_gui: bool,
        shared: Option<&Self>,
    ) -> anyhow::Result<Self> {
        let (surface, descriptors) = if let Some(main) = shared {
            let descriptors = main.descriptors.clone();
            let surface = descriptors.wgpu_instance.create_surface(window.clone())?;
            (surface, descriptors)
        } else {
            let (instance, backend) =
                select_wgpu_backend(preferences.graphics_backends().into(), &window)?;
            let surface = instance.create_surface(window.clone())?;
            let (adapter, device, queue) = futures::executor::block_on(request_adapter_and_device(
                backend,
                &instance,
                Some(&surface),
                preferences.graphics_power_preference().into(),
            ))
            .map_err(|e| anyhow!(e.to_string()))?;
            let adapter_info = adapter.get_info();
            #[cfg(windows)]
            super::dlss::attach(&device, &queue, &adapter_info);
            tracing::info!(
                "Using graphics API {} on {} (type: {:?})",
                adapter_info.backend.to_str(),
                adapter_info.name,
                adapter_info.device_type
            );
            let descriptors = Arc::new(Descriptors::new(instance, adapter, device, queue));
            (surface, descriptors)
        };
        let device = &descriptors.device;
        let preferred_formats = [
            // by egui
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8Unorm,
        ];
        let caps = surface.get_capabilities(&descriptors.adapter);
        let supported_formats = caps.formats;
        let surface_format = preferred_formats
            .iter()
            .find(|format| supported_formats.contains(format))
            .copied()
            .unwrap_or_else(|| {
                supported_formats
                    .first()
                    .copied()
                    .expect("At least one format should be supported")
            });
        // Secondary windows (F1 control panel / mod workshop) share the main event loop & GPU queue.
        // Using blocking Fifo VSync on the secondary window stalls the main game window on every scroll/redraw.
        // Prefer non-blocking Mailbox/Immediate for secondary windows while keeping main window default.
        let present_mode = if shared.is_some() || !crate::aola_window::vsync_enabled() {
            if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
                wgpu::PresentMode::Immediate
            } else {
                wgpu::PresentMode::Fifo
            }
        } else {
            wgpu::PresentMode::Fifo
        };
        tracing::info!("Using surface format {:?} present_mode {:?}", surface_format, present_mode);
        let size = window.inner_size();
        surface.configure(
            device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: surface_format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width: size.width,
                height: size.height,
                present_mode,
                desired_maximum_frame_latency: 2,
                alpha_mode: Default::default(),
                view_formats: Default::default(),
            },
        );
        // Each window keeps its own egui context.
        let egui_ctx = Context::default();
        // The rest of the desktop UI (menu bar offset, movie viewport, egui-wgpu
        // screen descriptor) assumes egui's pixels_per_point equals the window
        // scale factor, so egui's own UI zoom would break the layout.
        egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);

        let theme_controller = futures::executor::block_on(ThemeController::new(
            window.clone(),
            preferences.clone(),
            egui_ctx.clone(),
        ));
        let mut egui_winit = egui_winit::State::new(
            egui_ctx,
            ViewportId::ROOT,
            window.as_ref(),
            None,
            None,
            None,
        );
        egui_winit.set_max_texture_side(descriptors.limits.max_texture_dimension_2d as usize);

        #[cfg(windows)]
        let aola_layout = (shared.is_none() && crate::aola_window::enabled()).then(|| {
            let fullscreen = window.fullscreen().is_some();
            crate::aola_window::set_fullscreen_active(fullscreen.then_some((size.width, size.height)));
            (fullscreen, window.scale_factor())
        });
        let movie_view_renderer = Arc::new(MovieViewRenderer::new(
            &descriptors.device,
            surface_format,
            window.fullscreen().is_none() && !no_gui,
            size.height,
            window.scale_factor(),
        ));
        let egui_renderer = egui_wgpu::Renderer::new(
            &descriptors.device,
            surface_format,
            egui_wgpu::RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                dithering: false,
                predictable_texture_filtering: false,
            },
        );
        // Surface resources belong to this window.
        let gui = RuffleGui::new(
            Arc::downgrade(&window),
            event_loop,
            initial_movie_url.map(|url| ContentDescriptor {
                url,
                root_content_path: None,
            }),
            LaunchOptions::from(&preferences),
            preferences.clone(),
        );
        let system_fonts = shared.map_or_else(
            || load_system_fonts(font_database, preferences.language()),
            |main| main.system_fonts.clone(),
        );
        egui_winit.egui_ctx().set_fonts(system_fonts.clone());

        egui_extras::install_image_loaders(egui_winit.egui_ctx());

        #[cfg(feature = "tracy_images")]
        let tracy_frame_captures = crate::tracy::FrameCapturesHolder::new(&descriptors.device);

        Ok(Self {
            descriptors,
            system_fonts,
            egui_winit,
            egui_renderer,
            gui,
            window,
            last_update: Instant::now(),
            repaint_after: Duration::ZERO,
            surface,
            surface_format,
            present_mode,
            movie_view_renderer,
            fsr_target: None,
            #[cfg(windows)]
            dlss_target: None,
            size,
            #[cfg(windows)]
            aola_layout,
            appearance_window: false,
            no_gui,
            theme_controller,
            #[cfg(feature = "tracy_images")]
            tracy_frame_captures,
        })
    }

    pub fn set_theme(&self, theme: Theme) {
        self.theme_controller.set_theme(theme);
    }

    pub fn descriptors(&self) -> &Arc<Descriptors> {
        &self.descriptors
    }

    pub fn file_picker(&self) -> FilePicker {
        self.gui.dialogs.file_picker()
    }

    pub fn use_for_appearance(&mut self) {
        self.appearance_window = true;
        let window = Arc::downgrade(&self.window);
        self.egui_winit.egui_ctx().set_request_repaint_callback(move |request| {
            if request.delay.is_zero() && let Some(window) = window.upgrade() {
                window.request_redraw();
            }
        });
    }

    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }

    pub(crate) fn is_aola_main(&self) -> bool {
        #[cfg(windows)]
        return self.aola_layout.is_some();
        #[cfg(not(windows))]
        false
    }

    #[cfg(windows)]
    pub(crate) fn aola_layout_changed(&self) -> bool {
        self.aola_layout.is_some_and(|old| {
            old != (self.window.fullscreen().is_some(), self.window.scale_factor())
        })
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width > 0 && size.height > 0 {
            #[cfg(windows)]
            if let Some(old) = self.aola_layout {
                let fullscreen = self.window.fullscreen().is_some();
                let layout = (fullscreen, self.window.scale_factor());
                if self.size == size && old == layout {
                    return;
                }
                self.aola_layout = Some(layout);
                crate::aola_window::set_fullscreen_active(fullscreen.then_some((size.width, size.height)));
                if self.size == size {
                    // A different menu offset only needs new blit vertices.
                    self.update_movie_resolution();
                    return;
                }
            }
            self.size = size;
            self.reconfigure_surface();
        }
    }

    pub fn reconfigure_surface(&self) {
        self.surface.configure(
            &self.descriptors.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.surface_format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width: self.size.width,
                height: self.size.height,
                present_mode: self.present_mode,
                desired_maximum_frame_latency: 2,
                alpha_mode: Default::default(),
                view_formats: Default::default(),
            },
        );
        self.update_movie_resolution();
    }

    fn update_movie_resolution(&self) {
        self.movie_view_renderer.update_resolution(
            &self.descriptors,
            self.window.fullscreen().is_none() && !self.no_gui,
            self.size.height,
            self.window.scale_factor(),
        );
    }

    #[must_use]
    pub fn handle_event(&mut self, event: &WindowEvent) -> bool {
        self.handle_main_event(event, None)
    }

    #[must_use]
    pub fn handle_main_event(&mut self, event: &WindowEvent, deferred: Option<&mut bool>) -> bool {
        if let WindowEvent::Resized(size) = &event {
            self.resize(*size);
        }

        if let WindowEvent::ThemeChanged(theme) = &event {
            self.set_theme(*theme);
        }

        if matches!(
            &event,
            WindowEvent::KeyboardInput {
                event: winit::event::KeyEvent {
                    logical_key: Key::Named(NamedKey::Tab),
                    ..
                },
                ..
            }
        ) {
            // Prevent egui from consuming the Tab key.
            return false;
        }

        let response = self.egui_winit.on_window_event(&self.window, event);
        if response.repaint {
            if let Some(pending) = deferred && !response.consumed {
                *pending = true;
            } else {
                self.window.request_redraw();
            }
        }
        response.consumed
    }

    pub fn close_movie(&mut self, player: &mut PlayerController) {
        player.destroy();
        self.gui.on_player_destroyed();
    }

    pub fn create_movie(
        &mut self,
        player: &mut PlayerController,
        opt: LaunchOptions,
        content_descriptor: ContentDescriptor,
    ) {
        tracing::info!("Opening {}", content_descriptor.describe());

        self.close_movie(player);
        let movie_view = MovieView::new(
            self.movie_view_renderer.clone(),
            &self.descriptors.device,
            self.size.width,
            self.size.height,
            #[cfg(feature = "tracy_images")]
            self.tracy_frame_captures.clone(),
        );
        player.create(&opt, &content_descriptor, movie_view);
        self.gui.on_player_created(
            opt,
            content_descriptor,
            player
                .get()
                .expect("Player must exist after being created."),
        );
    }

    pub fn reload_movie(&mut self) {
        self.gui.reload_current_movie();
    }

    fn movie_viewport(&self, size: PhysicalSize<u32>) -> MovieViewport {
        let fullscreen = self.window.fullscreen().is_some();
        #[cfg(windows)]
        if self.is_aola_main() {
            crate::aola_window::set_fullscreen_active(fullscreen.then_some((size.width, size.height)));
        }
        let has_menu = !fullscreen && !self.no_gui;
        MovieViewport::new(
            size.width,
            size.height,
            movie_top_px(has_menu, self.window.scale_factor()),
            crate::aola_window::render_scale,
        )
    }

    pub fn render_dimensions(&self, size: PhysicalSize<u32>) -> ruffle_render::backend::ViewportDimensions {
        let view = self.movie_viewport(size);
        ruffle_render::backend::ViewportDimensions {
            width: view.texture_width,
            height: view.texture_height,
            scale_factor: self.window.scale_factor() * view.render_scale,
        }
    }

    pub fn window_to_movie_position(&self, position: PhysicalPosition<f64>) -> (f64, f64) {
        self.movie_viewport(self.size).to_movie(position.x, position.y)
    }

    pub fn movie_to_window_position(&self, x: f64, y: f64) -> PhysicalPosition<f64> {
        let (x, y) = self.movie_viewport(self.size).to_window(x, y);
        PhysicalPosition::new(x, y)
    }

    pub fn set_vsync(&mut self, enabled: bool) {
        let caps = self.surface.get_capabilities(&self.descriptors.adapter);
        let desired = if enabled {
            wgpu::PresentMode::Fifo
        } else if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            wgpu::PresentMode::Immediate
        } else {
            wgpu::PresentMode::Fifo
        };
        if self.present_mode == desired {
            return;
        }
        self.present_mode = desired;
        if self.size.width > 0 && self.size.height > 0 {
            self.surface.configure(
                &self.descriptors.device,
                &wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format: self.surface_format,
                    color_space: wgpu::SurfaceColorSpace::Auto,
                    width: self.size.width,
                    height: self.size.height,
                    present_mode: self.present_mode,
                    desired_maximum_frame_latency: 2,
                    alpha_mode: Default::default(),
                    view_formats: Default::default(),
                },
            );
        }
    }

    pub fn render(&mut self, player: Option<MutexGuard<Player>>, redraw: Instant, fps: u16) {
        #[cfg(windows)]
        if player.is_some(){crate::aola_mod_ui::play_cutin(&self.window);}
        self.render_window(player, None, Some((redraw, fps)));
    }

    pub fn render_control_panel(&mut self, events: &EventLoopProxy<RuffleEvent>) {
        self.render_window(None, Some(events), None);
    }

    fn render_window(
        &mut self,
        mut player: Option<MutexGuard<Player>>,
        panel_events: Option<&EventLoopProxy<RuffleEvent>>,
        main_timing: Option<(Instant, u16)>,
    ) {
        let acquire = Instant::now();
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(surface_texture) => surface_texture,
            wgpu::CurrentSurfaceTexture::Suboptimal(surface_texture) => {
                // The acquired texture is still usable - no reason to waste
                // this frame. The surface should ideally be reconfigured
                // before the next acquire; usually a resize event arrives and
                // does that, but not always (e.g. on a display transform
                // change) - we accept staying suboptimal in that case for now.
                surface_texture
            }
            state @ (wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated) => {
                // Reconfigure the surface if lost or outdated.
                // Some sources suggest ignoring `Outdated` and waiting for the next frame,
                // but I suspect this advice is related explicitly to resizing,
                // because the future resize event will reconfigure the surface.
                // However, resizing is not the only possible reason for the surface
                // to become outdated (resolution / refresh rate change, some internal
                // platform-specific reasons, wgpu bugs?).
                // Testing on Vulkan shows that reconfiguring the surface works in that case.
                tracing::warn!("Surface became unavailable: {:?}, reconfiguring", state);
                self.reconfigure_surface();
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                // Acquiring the frame took too long (a full second, as of wgpu 29).
                // The best thing we can do is skip a frame and wait.
                tracing::warn!("Surface acquisition timed out, skipping a frame");
                return;
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                // The window is occluded (e.g. minimized or fully covered by
                // another window), so there is no point in drawing anything.
                // We normally don't even get here, as `WindowEvent::Occluded`
                // makes us skip rendering entirely - but the two can race, and
                // not every platform reports occlusion through winit.
                // Unlike `Timeout`, this returns immediately, so it would repeat
                // at the movie's frame rate: keep it quiet, it's not an error.
                tracing::trace!("Surface is occluded, skipping a frame");
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                // Generic error, not much we can do.
                panic!("wgpu: Acquiring a texture failed with a validation error");
            }
        };

        #[cfg(feature = "tracy_images")]
        if player.is_none() {
            self.tracy_frame_captures
                .set_target(&self.descriptors.device, None);
        }

        let acquired = Instant::now();
        let raw_input = self.egui_winit.take_egui_input(&self.window);
        let show_menu = self.window.fullscreen().is_none() && !self.no_gui;
        let mut full_output = self.egui_winit.egui_ctx().run_ui(raw_input, |ui| {
            if self.appearance_window {
                crate::aola_mod_ui::show(ui);
                return;
            }
            if let Some(events) = panel_events {
                crate::insight_panel::control_panel(ui, events, &self.gui.preferences, self.descriptors.backend);
                return;
            }
            self.gui.update(
                self.egui_winit.egui_ctx(),
                ui,
                show_menu,
                player.as_deref_mut(),
                f64::from(movie_top_px(show_menu, self.window.scale_factor())),
            );
            crate::aola_window::show_perf_overlay(self.egui_winit.egui_ctx(), &self.window);
        });
        self.repaint_after = full_output
            .viewport_output
            .get(&ViewportId::ROOT)
            .expect("Root viewport must exist")
            .repaint_delay;

        // If we're not in a UI, tell egui which cursor we prefer to use instead
        if !self.egui_winit.egui_ctx().egui_wants_pointer_input()
            && let Some(player) = player.as_deref()
        {
            full_output.platform_output.cursor_icon =
                <dyn Any>::downcast_ref::<DesktopUiBackend>(player.ui())
                    .unwrap_or_else(|| panic!("UI Backend should be DesktopUiBackend"))
                    .cursor();
        }
        self.egui_winit
            .handle_platform_output(&self.window, full_output.platform_output);

        let clipped_primitives = self
            .egui_winit
            .egui_ctx()
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let scale_factor = self.window.scale_factor() as f32;
        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.size.width, self.size.height],
            pixels_per_point: scale_factor,
        };

        let mut encoder =
            self.descriptors
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("egui encoder"),
                });

        for (id, image_deltas) in full_output.textures_delta.set.drain() {
            for image_delta in &image_deltas {
                self.egui_renderer.update_texture(
                    &self.descriptors.device,
                    &self.descriptors.queue,
                    id,
                    image_delta,
                );
            }
        }

        let mut command_buffers = self.egui_renderer.update_buffers(
            &self.descriptors.device,
            &self.descriptors.queue,
            &mut encoder,
            &clipped_primitives,
            &screen_descriptor,
        );

        // Debug tools draw over the movie and can modify it. While any of them
        // is open, show that right away, instead of waiting for the movie to
        // render on its own. This happens after updating the GUI, so that
        // the changes made in this pass are visible.
        //
        // TODO This does not match how Flash renders the movie, maybe put that
        //      behind a setting?
        if let Some(player) = player.as_deref_mut()
            && player.debug_ui().has_open_windows()
        {
            player.render();
        }

        let movie_view = if let Some(player) = player.as_deref_mut() {
            let renderer =
                <dyn Any>::downcast_ref::<WgpuRenderBackend<MovieView>>(player.renderer_mut())
                    .expect("Renderer must be correct type");
            Some(renderer.target())
        } else {
            None
        };

        let mode = crate::aola_window::super_res_mode();
        let upscale = (mode == crate::aola_window::FSR1_MODE)
            .then(|| self.movie_viewport(self.size))
            .filter(|viewport| viewport.render_scale < 1.0);
        #[cfg(windows)]
        let dlss = if main_timing.is_some() && mode == crate::aola_window::DLSS_MODE {
            let viewport = self.movie_viewport(self.size);
            movie_view.and_then(|movie| super::dlss::render(
                &mut self.dlss_target, movie, &self.descriptors.device, &self.descriptors.queue,
                (viewport.width, viewport.height),
            ))
        } else {
            super::dlss::retire(&mut self.dlss_target);
            None
        };
        #[cfg(not(windows))]
        let dlss = None;
        if let (Some(movie), Some(viewport)) = (movie_view, upscale) {
            movie.upscale(
                &self.descriptors.device,
                &mut encoder,
                &mut self.fsr_target,
                (viewport.width, viewport.height),
            );
        } else {
            self.fsr_target = None;
        }

        {
            let surface_view = surface_texture.texture.create_view(&Default::default());

            let mut render_pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &surface_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    label: Some("egui_render"),
                    ..Default::default()
                })
                .forget_lifetime();

            if let Some(movie_view) = movie_view {
                movie_view.render(mode, self.fsr_target.as_ref(), dlss, &mut render_pass);
            }

            self.egui_renderer
                .render(&mut render_pass, &clipped_primitives, &screen_descriptor);

            #[cfg(feature = "tracy_images")]
            {
                drop(render_pass);
                self.tracy_frame_captures
                    .capture_frame(&self.descriptors.device, &mut encoder);
            }
        }

        let submit = Instant::now();
        command_buffers.push(encoder.finish());
        self.descriptors.queue.submit(command_buffers);

        // Free textures only after submitting the command buffer that may still
        // reference them.  Destroying a texture before its usage is submitted
        // causes a wgpu validation panic.
        for id in full_output.textures_delta.free.drain() {
            self.egui_renderer.free_texture(&id);
        }

        self.window.pre_present_notify();
        self.descriptors.queue.present(surface_texture);
        if let Some((redraw, fps)) = main_timing {
            let presented = Instant::now();
            crate::present_stats::record(crate::present_stats::PresentTimes {
                redraw, acquire, acquired, submit, presented,
            }, fps);
            crate::perf::presented(&self.window, presented);
        }
        #[cfg(feature = "tracy")]
        tracing_tracy::client::frame_mark();
        #[cfg(feature = "tracy_images")]
        self.tracy_frame_captures.finish_frame();
    }

    pub fn show_context_menu(
        &mut self,
        menu: Vec<ruffle_core::ContextMenuItem>,
        close_event: PlayerEvent,
    ) {
        self.gui.show_context_menu(menu, close_event);
    }

    pub fn is_context_menu_visible(&self) -> bool {
        self.gui.is_context_menu_visible()
    }

    pub fn needs_render(&self) -> bool {
        Instant::now().duration_since(self.last_update) >= self.repaint_after
    }

    pub fn show_open_dialog(&mut self) {
        self.gui.dialogs.open_file_advanced()
    }

    pub fn open_dialog(&mut self, dialog_event: DialogDescriptor) {
        self.gui.dialogs.open_dialog(dialog_event);
    }

    pub fn set_ime_allowed(&self, allowed: bool) {
        self.window.set_ime_allowed(allowed);
    }

    pub fn set_ime_purpose(&self, purpose: ImePurpose) {
        self.window.set_ime_purpose(match purpose {
            ImePurpose::Standard => WinitImePurpose::Normal,
            ImePurpose::Password => WinitImePurpose::Password,
        });
    }

    pub(crate) fn sync_movie_ime_area(&self, x: f64, y: f64, w: f64, h: f64) {
        let (x, y, w, h) = self.movie_viewport(self.size).ime_rect(x, y, w, h);
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(x, y),
            PhysicalSize::new(w, h),
        );
    }

    pub fn set_ime_cursor_area(&self, cursor_area: ImeCursorArea) {
        if self.is_aola_main() {
            self.sync_movie_ime_area(cursor_area.x, cursor_area.y, cursor_area.width, cursor_area.height);
            return;
        }
        self.window.set_ime_cursor_area(
            self.movie_to_window_position(cursor_area.x, cursor_area.y),
            PhysicalSize::new(cursor_area.width, cursor_area.height),
        );
    }

    pub fn export_bundle(&mut self) {
        let Some(content_descriptor) = self.gui.dialogs.saved_content_descriptor() else {
            return;
        };

        let launch_options = self.gui.dialogs.saved_launch_options();
        let player_options = launch_options.player.clone();
        self.gui
            .dialogs
            .open_dialog(DialogDescriptor::ExportBundle(Box::new(
                ExportBundleDialogConfiguration::new(content_descriptor, player_options),
            )));
        self.gui.on_player_destroyed();
    }
}

fn select_wgpu_backend(
    preferred_backends: wgpu::Backends,
    window: &Arc<Window>,
) -> anyhow::Result<(wgpu::Instance, wgpu::Backends)> {
    for backend in preferred_backends.iter() {
        if let Some(instance) = try_wgpu_backend(backend, window.clone()) {
            tracing::info!(
                "Using preferred backend {}",
                format_list(&get_backend_names(backend), "and")
            );
            return Ok((instance, backend));
        }
    }

    tracing::warn!(
        "Preferred backend(s) of {} not available; falling back to any",
        format_list(&get_backend_names(preferred_backends), "or")
    );

    for backend in wgpu::Backends::all() - preferred_backends {
        if let Some(instance) = try_wgpu_backend(backend, window.clone()) {
            tracing::info!(
                "Using fallback backend {}",
                format_list(&get_backend_names(backend), "and")
            );
            return Ok((instance, backend));
        }
    }

    Err(anyhow!(
        "No compatible graphics backends of any kind were available"
    ))
}

fn try_wgpu_backend(backend: wgpu::Backends, window: Arc<Window>) -> Option<wgpu::Instance> {
    let instance = create_wgpu_instance(
        backend,
        wgpu::BackendOptions::default(),
        Some(Box::new(window)),
    );
    if futures::executor::block_on(instance.enumerate_adapters(backend)).is_empty() {
        None
    } else {
        Some(instance)
    }
}

// Load fallback fonts
fn load_system_fonts(
    font_database: &Database,
    locale: unic_langid::LanguageIdentifier,
) -> egui::FontDefinitions {
    let mut fd: FontDefinitions = egui::FontDefinitions::default();

    let lang = locale.language.as_str();
    let is_ja = lang == "ja";
    let is_ko = lang == "ko";
    let is_zh = lang == "zh";
    let is_sc = is_zh && locale.to_string().as_str() == "zh-CN";
    let is_tc = is_zh && !is_sc;

    let mut queries: PrioritizedQueries = Vec::new();

    // The main font
    queries.push((1, vec![Family::SansSerif]));

    // Pan-CJK fonts
    queries.push((
        2,
        vec![
            Family::Name("Noto Sans CJK"),     // Open font
            Family::Name("Source Han Sans"),   // Open font, same as Noto Sans CJK
            Family::Name("WenQuanYi Zen Hei"), // Open font
            Family::Name("Arial Unicode MS"),  // MacOS
        ],
    ));

    // Korean
    queries.push((
        3 + if is_ko { 0 } else { 1 },
        vec![
            Family::Name("Noto Sans CJK KR"), // Open font
            Family::Name("Malgun Gothic"),    // Windows
        ],
    ));

    // Japanese
    queries.push((
        3 + if is_ja { 0 } else { 1 },
        vec![
            Family::Name("Noto Sans CJK JP"), // Open font
            Family::Name("MS UI Gothic"),     // Windows
        ],
    ));

    // Chinese Simplified
    queries.push((
        3 + if is_sc { 0 } else { 1 },
        vec![
            Family::Name("Noto Sans CJK SC"), // Open font
            Family::Name("Microsoft YaHei"),  // Windows
        ],
    ));

    // Chinese Traditional
    queries.push((
        3 + if is_tc { 0 } else { 1 },
        vec![
            Family::Name("Noto Sans CJK TC"),   // Open font
            Family::Name("Microsoft JhengHei"), // Windows
        ],
    ));

    // Hebrew
    queries.push((
        4,
        vec![
            Family::Name("Noto Sans Hebrew"), // Open font
            Family::Name("Tahoma"),           // Windows
        ],
    ));

    // Arabic
    queries.push((
        5,
        vec![
            Family::Name("Noto Sans Arabic"), // Open font
            Family::Name("Tahoma"),           // Windows
        ],
    ));

    // Thai
    queries.push((
        6,
        vec![
            Family::Name("Noto Sans Thai"), // Open font
            Family::Name("Tahoma"),         // Windows
        ],
    ));

    register_family(
        font_database,
        &mut fd,
        egui::FontFamily::Proportional,
        queries,
    );

    // Ensure Monospace (used in JSON/hex inspectors and stat tables) inherits the same
    // CJK system font fallbacks so Chinese text never renders as missing-glyph boxes (`□□□`).
    if let Some(prop) = fd.families.get(&egui::FontFamily::Proportional).cloned()
        && let Some(mono) = fd.families.get_mut(&egui::FontFamily::Monospace)
    {
        for name in prop {
            if !mono.contains(&name) {
                mono.push(name);
            }
        }
    }

    fd
}

type FamilyQuery<'a> = Vec<Family<'a>>;
type PrioritizedQueries<'a> = Vec<(usize, FamilyQuery<'a>)>;

fn register_family(
    font_database: &Database,
    fd: &mut FontDefinitions,
    family: egui::FontFamily,
    mut queries: PrioritizedQueries<'_>,
) {
    queries.sort_by_key(|(priority, _)| *priority);
    for (_, query) in queries {
        register_family_font(font_database, fd, family.clone(), &query);
    }
}

fn register_family_font(
    font_database: &Database,
    fd: &mut FontDefinitions,
    family: egui::FontFamily,
    query: &FamilyQuery<'_>,
) {
    let (name, fontdata) = match load_system_font(font_database, query) {
        Ok((name, fontdata)) => (name, fontdata),
        Err(e) => {
            tracing::warn!("Failed to register {query:?} as {family}: {e}");
            return;
        }
    };

    tracing::debug!("Registering font {name} as {family}");

    fd.font_data.insert(name.clone(), fontdata.into());
    fd.families.entry(family).or_default().push(name);
}

fn load_system_font(
    font_database: &Database,
    families: &Vec<Family<'_>>,
) -> anyhow::Result<(String, FontData)> {
    let system_unicode_fonts = Query {
        families,
        ..Query::default()
    };

    let id = font_database
        .query(&system_unicode_fonts)
        .ok_or(anyhow!("no unicode fonts found!"))?;
    let (name, src, index) = font_database
        .face(id)
        .map(|f| (f.post_script_name.clone(), f.source.clone(), f.index))
        .expect("id not found in font database");

    let mut fontdata = match src {
        Source::File(path) | Source::SharedFile(path, _) => {
            let data = mmap_system_font(&path)?;

            // egui accepts only static data, so we have to leak mmapped fonts.
            // This is acceptable, as we're doing it only once.
            let data = Box::leak(Box::new(data));

            egui::FontData::from_static(data)
        }
        Source::Binary(bin) => {
            let data = bin.as_ref().as_ref().to_vec();
            egui::FontData::from_owned(data)
        }
    };
    fontdata.index = index;

    Ok((name, fontdata))
}

fn mmap_system_font(path: &Path) -> anyhow::Result<memmap2::Mmap> {
    let file = File::open(path).map_err(|e| anyhow!("Couldn't open font file at {path:?}: {e}"))?;

    // SAFETY: We have to assume that the font file won't change.
    // This assumption is realistic, as we're using system fonts only.
    let mmap = unsafe { memmap2::Mmap::map(&file) };

    let mmap = mmap.map_err(|e| anyhow!("Failed to mmap font file at {path:?}: {e}"))?;
    Ok(mmap)
}
