//! Optional Windows-only DLSS SR experiment. Only the dedicated local launch
//! loads the bridge. Never send the GUI or a duplicate presentation to DLSS.
use super::movie::MovieView;
use sha2::{Digest, Sha256};
use libloading::os::windows::{
    Library, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};
use wgpu::hal::api::Dx12;
use wgpu::{TextureFormat as Format, TextureUsages as Usage, TextureUses as State};
use windows_core::Interface;

type Raw = *mut c_void;
type Init = unsafe extern "C" fn(*const u16) -> i32;
type Attach = unsafe extern "C" fn(Raw, Raw, u64) -> i32;
type Size = unsafe extern "C" fn(u32, u32, *mut u32, *mut u32) -> i32;
type Evaluate = unsafe extern "C" fn(
    Raw, Raw, Raw, Raw, u32, u32, u32, u32, f32, f32, u32,
) -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;

struct Bridge {
    attach: Attach,
    size: Size,
    evaluate: Evaluate,
    release: Shutdown,
    shutdown: Shutdown,
    _library: Library,
}

thread_local! {
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
    static AVAILABLE: Cell<bool> = const { Cell::new(false) };
    static VIEWPORT_CHANGE: Cell<bool> = const { Cell::new(false) };
    static STATUS: Cell<&'static str> = const { Cell::new("") };
    static INPUT: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
}

pub(crate) fn available() -> bool { AVAILABLE.get() }
pub(crate) fn status() -> &'static str { STATUS.get() }
pub(crate) fn input_size() -> Option<(u32, u32)> { INPUT.get() }
pub(crate) fn take_viewport_change() -> bool { VIEWPORT_CHANGE.replace(false) }

fn disable(reason: &'static str, code: i32) {
    tracing::info!(target: "aola_perf", reason, code, "DLSS SR fallback");
    STATUS.set(reason);
    if AVAILABLE.replace(false) {
        VIEWPORT_CHANGE.set(true);
    }
    INPUT.set(None);
}

impl Bridge {
    // The local build script checks the NVIDIA signatures. Never search the
    // working directory, PATH, the account profile or a movie-supplied path.
    fn load() -> Result<Self, i32> {
        let exe = std::env::current_exe().map_err(|_| -1)?;
        let dir = exe.parent().ok_or(-1)?.join("dlss-local");
        let path = dir.join("ash10_dlss.dll");
        let expected = option_env!("AOLA_DLSS_BRIDGE_SHA256").ok_or(-14)?;
        let hash = Sha256::digest(std::fs::read(&path).map_err(|_| -2)?);
        if !format!("{hash:x}").eq_ignore_ascii_case(expected) {
            return Err(-15);
        }
        let wide: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: this DLL and the C signatures are built together. Retain
        // the module until all device and feature work has been shut down.
        unsafe {
            let lib = Library::load_with_flags(
                &path,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            ).map_err(|_| -2)?;
            let init: Init = *lib.get(b"ash10_sl_init\0").map_err(|_| -3)?;
            let bridge = Self {
                attach: *lib.get(b"ash10_sl_device\0").map_err(|_| -4)?,
                size: *lib.get(b"ash10_sl_size\0").map_err(|_| -5)?,
                evaluate: *lib.get(b"ash10_sl_eval\0").map_err(|_| -6)?,
                release: *lib.get(b"ash10_sl_release\0").map_err(|_| -16)?,
                shutdown: *lib.get(b"ash10_sl_shutdown\0").map_err(|_| -7)?,
                _library: lib,
            };
            let result = init(wide.as_ptr());
            if result == 0 { Ok(bridge) } else { Err(result) }
        }
    }
}

pub(crate) struct Session;
impl Session {
    pub(crate) fn start() -> Option<Self> {
        if std::env::var_os("XINGQI_SESSION_DLSS").is_none_or(|s| s != "1") {
            return None;
        }
        match Bridge::load() {
            Ok(bridge) => {
                BRIDGE.set(Some(bridge));
                Some(Self)
            }
            Err(code) => {
                disable("DLSS 组件缺失或初始化失败，已恢复原画质", code);
                None
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Fallback for early startup failures before the window exists.
        shutdown(None);
    }
}

/// Streamline requires shutdown before destroying the engine's DXGI and D3D
/// objects. On a normal exit keep the main window and all movie targets alive
/// until both the last wgpu blit and native feature work have been drained.
pub(crate) fn shutdown(device: Option<&wgpu::Device>) {
    let Some(bridge) = BRIDGE.take() else { return };
    AVAILABLE.set(false);
    INPUT.set(None);
    tracing::info!(target: "aola_perf", "DLSS SR shutdown starting");
    if let Some(device) = device {
        let wait = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(5)),
        });
        tracing::info!(target: "aola_perf", drained = wait.is_ok(), "DLSS SR queue idle");
    }
    // SAFETY: the event loop has stopped all new rendering. The bridge
    // retains the native queue and waits for its own outstanding fence.
    let code = unsafe { (bridge.shutdown)() };
    tracing::info!(target: "aola_perf", code, "DLSS SR shutdown");
    if code != 0 {
        // A hung queue may still hold references into the module. On this
        // final process-exit path let Windows reclaim it after teardown.
        std::mem::forget(bridge);
    }
}

pub(super) fn attach(device: &wgpu::Device, queue: &wgpu::Queue, info: &wgpu::AdapterInfo) {
    BRIDGE.with_borrow(|slot| {
        let Some(bridge) = slot else { return };
        if info.backend != wgpu::Backend::Dx12 || info.vendor != 0x10de {
            return disable("DLSS 需要 NVIDIA RTX 和 DX12，已恢复原画质", -8);
        }
        // SAFETY: use the actual device and queue owned by this wgpu instance.
        // The bridge gets the LUID from the device and checks feature support.
        let result = unsafe {
            let Some(d) = device.as_hal::<Dx12>() else { return disable("无法取得 DX12 设备", -9) };
            let native = d.raw_device().clone();
            drop(d);
            let Some(q) = queue.as_hal::<Dx12>() else { return disable("无法取得 DX12 队列", -10) };
            (bridge.attach)(native.as_raw(), q.as_raw().as_raw(), 0)
        };
        if result != 0 {
            return disable("当前设备未通过 DLSS 支持检查，已恢复原画质", result);
        }
        AVAILABLE.set(true);
        STATUS.set("DLSS 设备就绪，等待首帧");
        tracing::info!(target: "aola_perf", "DLSS SR device ready");
    });
}

pub(super) fn release() {
    INPUT.set(None);
    BRIDGE.with_borrow(|slot| {
        if let Some(bridge) = slot {
            // SAFETY: no feature evaluation in progress on this thread.
            let result = unsafe { (bridge.release)() };
            if result != 0 {
                disable("DLSS 无法释放资源，已恢复原画质", result);
            } else if available() {
                STATUS.set("DLSS 设备就绪，等待首帧");
            }
        }
    });
}

pub(super) fn retire(slot: &mut Option<Target>) {
    if slot.is_some() {
        // Keep the wgpu allocations (including suballocated textures) alive
        // until the native fence has completed and SL has released the tags.
        release();
        *slot = None;
    }
}

struct Image {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
}

fn image(
    device: &wgpu::Device, size: (u32, u32), format: Format, usage: Usage, label: &'static str,
) -> Image {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | Usage::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    Image { tex, view }
}

pub(super) struct Target {
    original: wgpu::Texture,
    history: Image,
    inputs: [Image; 3],
    output: Image,
    blit: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    sampling: wgpu::BindGroup,
    parameters: wgpu::Buffer,
    last_render: Option<(u64, Instant, u64)>,
    sequence: u32,
    phases: u32,
    evaluations: u64,
    resets: u64,
    last_report: Instant,
}

impl Target {
    fn new(
        movie: &MovieView, device: &wgpu::Device, size: (u32, u32), bridge: &Bridge,
    ) -> Result<Self, i32> {
        let (source, _) = movie.dlss_source();
        let mut w = 0;
        let mut h = 0;
        // SAFETY: the bridge writes the two dimensions for this quality preset.
        let code = unsafe { (bridge.size)(size.0, size.1, &mut w, &mut h) };
        if code != 0 { return Err(code); }
        if w == 0 || h == 0 || w > size.0 || h > size.1 || !source.usage().contains(Usage::COPY_SRC) {
            return Err(-11);
        }
        let src_size = (source.width(), source.height());
        let history = image(device, src_size, Format::Rgba8Unorm, Usage::COPY_DST, "Previous movie");
        let inputs = [
            image(device, (w,h), Format::Rgba8Unorm, Usage::RENDER_ATTACHMENT, "DLSS color"),
            image(device, (w,h), Format::Rg16Float, Usage::RENDER_ATTACHMENT, "DLSS motion"),
            image(device, (w,h), Format::R32Float, Usage::RENDER_ATTACHMENT, "DLSS depth"),
        ];
        let output = image(device, size, Format::Rgba8Unorm,
            Usage::STORAGE_BINDING | Usage::RENDER_ATTACHMENT, "DLSS output");
        let blit = movie.dlss_binding(device, &output.view);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("DLSS 2D inputs"),
            source: wgpu::ShaderSource::Wgsl(include_str!("dlss_inputs.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("DLSS 2D inputs"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[
                    Some(Format::Rgba8Unorm.into()),
                    Some(Format::Rg16Float.into()),
                    Some(Format::R32Float.into()),
                ],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let parameters = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("DLSS jitter"), size: 32, usage: wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        });
        let current = source.create_view(&Default::default());
        let sampling = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("DLSS 2D sampling"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&current) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&history.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: parameters.as_entire_binding() },
            ],
        });
        let phases = (8.0 * (size.0 as f64 / w as f64).powi(2)).ceil().clamp(8.0, 64.0) as u32;
        Ok(Self {
            original: source.clone(), history, inputs, output, blit, pipeline, sampling, parameters,
            last_render: None, sequence: 0, phases,
            evaluations: 0, resets: 0, last_report: Instant::now(),
        })
    }
}

fn halton(mut index: u32, base: u32) -> f32 {
    let mut v = 0.0;
    let mut scale = 1.0;
    while index > 0 {
        scale /= base as f32;
        v += scale * (index % base) as f32;
        index /= base;
    }
    v - 0.5
}

fn clear(view: &wgpu::TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            store: wgpu::StoreOp::Store,
        },
        depth_slice: None,
    })
}

impl Target {
    fn evaluate(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue, serial: u64, bridge: &Bridge,
    ) -> Result<(), i32> {
        if self.last_render.is_some_and(|(last, _, _)| last == serial) {
            return Ok(());
        }
        let scene = ruffle_core::aola_telemetry::last_scene_switch_ms();
        let now = Instant::now();
        let reset = self.last_render.is_none_or(|(last, time, cut)| {
            scene != cut || now.duration_since(time) > Duration::from_millis(250)
                || last.wrapping_add(1) != serial
        });
        if reset { self.sequence = 0; }
        let i = self.sequence % self.phases + 1;
        let (x, y) = (halton(i, 2), halton(i, 3));
        let (w, h) = (self.inputs[0].tex.width(), self.inputs[0].tex.height());
        let (ow, oh) = (self.output.tex.width(), self.output.tex.height());
        let params = [x, y, u32::from(reset) as f32, 0.0, w as f32, h as f32, 0.0, 0.0];
        queue.write_buffer(&self.parameters, 0, bytemuck::cast_slice(&params));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("DLSS 2D prepare"),
        });
        if self.last_render.is_none() {
            // Initialize the external destination in wgpu's own tracker before
            // handing it off, so the first sampled draw will not clear it.
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("DLSS initialize output"),
                color_attachments: &[clear(&self.output.view)],
                ..Default::default()
            }));
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("DLSS 2D color, motion, depth"),
                color_attachments: &self.inputs.each_ref().map(|tex| clear(&tex.view)),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.sampling, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_texture(
            self.original.as_image_copy(), self.history.tex.as_image_copy(), self.original.size(),
        );
        let transition = |tex, state| wgpu::TextureTransition { texture: tex, selector: None, state };
        encoder.transition_resources(std::iter::empty(), [
            transition(&self.inputs[0].tex, State::RESOURCE),
            transition(&self.inputs[1].tex, State::RESOURCE),
            transition(&self.inputs[2].tex, State::RESOURCE),
            transition(&self.output.tex, State::STORAGE_WRITE_ONLY),
        ].into_iter());
        queue.submit([encoder.finish()]);
        // SAFETY: the native command list uses the same DIRECT queue, consumes
        // these SRVs and UAV, and restores those states. Target owns the textures
        // through the following wgpu submission. No CPU readback on the live path.
        let code = unsafe {
            let resource = |image: &Image| {
                image.tex.as_hal::<Dx12>().map(|tex| tex.raw_resource().clone()).ok_or(-12)
            };
            let a = resource(&self.inputs[0])?;
            let b = resource(&self.inputs[1])?;
            let c = resource(&self.inputs[2])?;
            let d = resource(&self.output)?;
            (bridge.evaluate)(a.as_raw(), b.as_raw(), c.as_raw(), d.as_raw(),
                w, h, ow, oh, x, y, u32::from(reset))
        };
        if code != 0 { return Err(code); }
        self.evaluations += 1;
        self.resets += u64::from(reset);
        if now.duration_since(self.last_report) >= Duration::from_secs(15) {
            tracing::info!(target: "aola_perf", evaluations = self.evaluations, resets = self.resets,
                "DLSS SR movie frames");
            self.last_report = now;
        }
        if self.last_render.is_none() {
            tracing::info!(target: "aola_perf",
                "DLSS SR evaluated {}x{} -> {}x{} (2D motion estimate)", w, h, ow, oh);
            STATUS.set("DLSS SR 已执行 · 2D 实验");
            INPUT.set(Some((w, h)));
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.last_render = Some((serial, now, scene));
        Ok(())
    }
}

pub(super) fn render<'a>(
    slot: &'a mut Option<Target>, movie: &MovieView, device: &wgpu::Device,
    queue: &wgpu::Queue, size: (u32, u32),
) -> Option<&'a wgpu::BindGroup> {
    let (source, serial) = movie.dlss_source();
    if serial == 0 || size.0 < 64 || size.1 < 64 || size.0.max(size.1) > device.limits().max_texture_dimension_2d {
        retire(slot);
        return None;
    }
    if slot.as_ref().is_some_and(|t| {
        t.original != *source || (t.output.tex.width(), t.output.tex.height()) != size
    }) {
        retire(slot);
        if !available() { return None; }
    }
    let result = BRIDGE.with_borrow(|bridge| {
        let bridge = bridge.as_ref().ok_or(-13)?;
        if slot.is_none() {
            *slot = Some(Target::new(movie, device, size, bridge)?);
        }
        slot.as_mut().unwrap().evaluate(device, queue, serial, bridge)
    });
    if let Err(code) = result {
        disable("DLSS SR 执行失败，已恢复原画质", code);
        release();
        *slot = None;
        return None;
    }
    slot.as_ref().map(|t| &t.blit)
}
