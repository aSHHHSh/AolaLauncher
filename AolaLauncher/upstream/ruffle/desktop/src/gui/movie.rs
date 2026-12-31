use crate::gui::MENU_HEIGHT;
use ruffle_render_wgpu::descriptors::Descriptors;
use ruffle_render_wgpu::target::{RenderTarget, RenderTargetFrame};
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};
use wgpu::util::DeviceExt;

#[derive(Debug)]
pub struct MovieViewRenderer {
    bind_group_layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 4],
    easu: OnceLock<wgpu::RenderPipeline>,
    sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
}

// A fractional top edge makes a native-resolution blit interpolate adjacent
// rows. Share this physical pixel boundary with the viewport and pointer map.
pub(super) fn movie_top_px(has_menu: bool, scale_factor: f64) -> u32 {
    if has_menu {
        (f64::from(MENU_HEIGHT) * scale_factor).round() as u32
    } else {
        0
    }
}

fn get_vertices(has_menu: bool, height: u32, scale_factor: f64) -> [[f32; 4]; 6] {
    let menu_height = f64::from(movie_top_px(has_menu, scale_factor));
    let top = (1.0 - 2.0 * menu_height / f64::from(height.max(1))) as f32;
    // x y u v
    [
        [-1.0, top, 0.0, 0.0],  // tl
        [1.0, top, 1.0, 0.0],   // tr
        [1.0, -1.0, 1.0, 1.0],  // br
        [1.0, -1.0, 1.0, 1.0],  // br
        [-1.0, -1.0, 0.0, 1.0], // bl
        [-1.0, top, 0.0, 0.0],  // tl
    ]
}

#[cfg(test)]
mod blit_tests {
    use super::get_vertices;

    #[test]
    fn blit_starts_on_physical_pixel_boundaries() {
        for (menu, dpi, expected) in [
            (true, 115.0 / 96.0, 29.0),
            (true, 1.25, 30.0),
            (true, 1.5, 36.0),
            (false, 1.25, 0.0),
        ] {
            let vertices = get_vertices(menu, 593, dpi);
            for index in [0, 1, 5] {
                let top = (1.0 - f64::from(vertices[index][1])) * 593.0 / 2.0;
                assert!((top - expected).abs() < 0.001);
            }
        }
    }
}

impl MovieViewRenderer {
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        has_menu: bool,
        height: u32,
        scale_factor: f64,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("aola-blit.wgsl"))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let create_pipeline = |sr_mode: u32| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                entry_point: Some("vs_main"),
                module: &module,
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 4 * 4,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    // 0: vec2 position
                    // 1: vec2 texture coordinates
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2],
                })],
                compilation_options: Default::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                unclipped_depth: false,
                conservative: false,
                cull_mode: None,
                front_face: wgpu::FrontFace::default(),
                polygon_mode: wgpu::PolygonMode::default(),
                strip_index_format: None,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                alpha_to_coverage_enabled: false,
                count: 1,
                mask: !0,
            },

            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(if surface_format.is_srgb() {
                    "fs_main_srgb_framebuffer"
                } else {
                    "fs_main_linear_framebuffer"
                }),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("sr_mode", f64::from(sr_mode))],
                    ..Default::default()
                },
            }),
            multiview_mask: None,
            cache: None,
        });
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&get_vertices(has_menu, height, scale_factor)),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        Self {
            bind_group_layout,
            pipelines: [
                create_pipeline(0),
                create_pipeline(1),
                create_pipeline(2),
                create_pipeline(3),
            ],
            easu: OnceLock::new(),
            sampler,
            vertices,
        }
    }

    fn movie_target(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView, wgpu::BindGroup) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                | {
                    #[cfg(windows)]
                    if super::dlss::available() {
                        wgpu::TextureUsages::COPY_SRC
                    } else {
                        wgpu::TextureUsages::empty()
                    }
                    #[cfg(not(windows))]
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        (texture, view, bind_group)
    }

    fn easu_pipeline(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        // Normal launches do not compile a second shader or allocate an extra image.
        self.easu.get_or_init(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("FSR 1 EASU"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("fsr1-easu.wgsl"))),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("FSR 1 EASU"),
                bind_group_layouts: &[Some(&self.bind_group_layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("FSR 1 EASU"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("fullscreen"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("easu"),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    pub fn update_resolution(
        &self,
        descriptors: &Descriptors,
        has_menu: bool,
        height: u32,
        scale_factor: f64,
    ) {
        descriptors.queue.write_buffer(
            &self.vertices,
            0,
            bytemuck::cast_slice(&get_vertices(has_menu, height, scale_factor)),
        );
    }
}

// One output-sized texture per active movie window. Keep the binding with
// its view so resizing by a single pixel cannot leave RCAS reading stale data.
pub(super) struct FsrTarget {
    size: (u32, u32),
    view: wgpu::TextureView,
    binding: wgpu::BindGroup,
}

#[derive(Debug)]
pub struct MovieView {
    renderer: Arc<MovieViewRenderer>,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    #[cfg(windows)]
    frame_number: std::cell::Cell<u64>,
    #[cfg(feature = "tracy_images")]
    tracy_frame_captures: crate::tracy::FrameCapturesHolder,
}

impl MovieView {
    pub fn new(
        renderer: Arc<MovieViewRenderer>,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        #[cfg(feature = "tracy_images")] tracy_frame_captures: crate::tracy::FrameCapturesHolder,
    ) -> Self {
        let (texture, _, bind_group) = renderer.movie_target(device, width, height);
        #[cfg(feature = "tracy_images")]
        tracy_frame_captures.set_target(device, Some(&texture));
        Self {
            renderer,
            texture,
            bind_group,
            #[cfg(windows)]
            frame_number: std::cell::Cell::new(0),
            #[cfg(feature = "tracy_images")]
            tracy_frame_captures,
        }
    }

    pub(super) fn upscale(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        cache: &mut Option<FsrTarget>,
        size: (u32, u32),
    ) {
        if cache.as_ref().is_some_and(|target| target.size != size) {
            *cache = None;
        }
        let target = cache.get_or_insert_with(|| {
            let (_, view, binding) = self.renderer.movie_target(device, size.0, size.1);
            tracing::info!(
                target: "aola_perf",
                "FSR 1 EASU + RCAS {}x{} -> {}x{}",
                self.width(), self.height(), size.0, size.1
            );
            FsrTarget { size, view, binding }
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("FSR 1 EASU"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_pipeline(self.renderer.easu_pipeline(device));
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    #[cfg(windows)]
    pub(super) fn dlss_source(&self) -> (&wgpu::Texture, u64) {
        (&self.texture, self.frame_number.get())
    }

    #[cfg(windows)]
    pub(super) fn dlss_binding(&self, device: &wgpu::Device, output: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("DLSS SR final blit"),
            layout: &self.renderer.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(output),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.renderer.sampler),
                },
            ],
        })
    }

    pub(super) fn render(
        &self,
        mode: u8,
        fsr: Option<&FsrTarget>,
        dlss: Option<&wgpu::BindGroup>,
        render_pass: &mut wgpu::RenderPass<'static>,
    ) {
        // RCAS reads the EASU result at 1:1 in movie coordinates. The shared
        // final pass also handles the menu offset and sRGB surface conversion.
        let (index, binding) = match (dlss, fsr) {
            // DLSS output is already at presentation size. Only the explicit
            // fullscreen clarity preset requests a single final RCAS pass.
            (Some(output), _) => (usize::from(crate::aola_window::fullscreen_sharpening()), output),
            (_, Some(target)) => (1, &target.binding),
            // Standalone Ruffle keeps a full-size viewport, even if the launcher
            // profile has FSR enabled. Preserve its original RCAS-only path.
            _ if mode == crate::aola_window::FSR1_MODE => (1, &self.bind_group),
            _ if mode <= 3 => (usize::from(mode), &self.bind_group),
            _ => (0, &self.bind_group),
        };
        render_pass.set_pipeline(&self.renderer.pipelines[index]);
        render_pass.set_bind_group(0, binding, &[]);
        render_pass.set_vertex_buffer(0, self.renderer.vertices.slice(..));
        render_pass.draw(0..6, 0..1);
    }
}

impl RenderTarget for MovieView {
    type Frame = MovieViewFrame;

    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        *self = MovieView::new(
            self.renderer.clone(),
            device,
            width,
            height,
            #[cfg(feature = "tracy_images")]
            self.tracy_frame_captures.clone(),
        );
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.texture.format()
    }

    fn width(&self) -> u32 {
        self.texture.width()
    }

    fn height(&self) -> u32 {
        self.texture.height()
    }

    fn get_next_texture(&mut self) -> Option<Self::Frame> {
        Some(MovieViewFrame(
            self.texture.create_view(&Default::default()),
        ))
    }

    fn submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        command_buffers: I,
        _frame: Self::Frame,
    ) -> wgpu::SubmissionIndex {
        #[cfg(windows)]
        self.frame_number.set(self.frame_number.get().wrapping_add(1));
        queue.submit(command_buffers)
    }
}

#[derive(Debug)]
pub struct MovieViewFrame(wgpu::TextureView);

impl RenderTargetFrame for MovieViewFrame {
    fn into_view(self) -> wgpu::TextureView {
        self.0
    }

    fn view(&self) -> &wgpu::TextureView {
        &self.0
    }
}
