//! Drawing the session window with Vulkan.
//!
//! The remote desktop lives in a texture. A graphics update uploads only its changed
//! rectangles, H.264 pictures as their decoded planes for the GPU to convert, and the GPU scales, letterboxes and dims the picture on every present.
//! The connection bar and the dialogs are still rasterized by the CPU and composited on top.
//!
//! Everything here is optional: [`Startup`] opens the device on its own thread while the
//! session connects, software drawing covers the window until then, and any failure hands
//! the window back to it.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use ironrdp::client::framebuffer::{FrameUpdate, Framebuffer, PictureLayer};
#[cfg(target_os = "linux")]
use ironrdp::client::h264::VaapiPicture;
use tracing::{debug, info, warn};
use winit::dpi::PhysicalSize;
use winit::window::Window;

use crate::damage::Rect;

const SHADER: &str = include_str!("gpu.wgsl");
const PIXEL: u32 = 4;
/// `0x00RRGGBB` pixels in little-endian memory.
const DESKTOP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// Consecutive waits for a buffer that may time out before software takes over.
/// Each one holds up the event loop for a second.
const MAX_TIMEOUTS: u8 = 2;
/// Bytes of the shader's `Quad`: two `vec4<f32>`.
const QUAD_SIZE: usize = 32;

/// Which presenter `WINRDP_RENDERER` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Use a hardware GPU when there is one.
    Auto,
    /// Also accept a software Vulkan driver, which only helps testing.
    Gpu,
    Software,
}

impl Choice {
    pub fn from_env() -> Self {
        match std::env::var("WINRDP_RENDERER").as_deref() {
            Ok("software") => Self::Software,
            Ok("gpu") => Self::Gpu,
            _ => Self::Auto,
        }
    }
}

struct Device {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Whether it can use pictures the GPU decoded where they are.
    shares_pictures: bool,
    /// Set from the driver's callbacks; the presenter is replaced at the next draw.
    failed: Arc<AtomicBool>,
}

impl Device {
    fn open(choice: Choice) -> Option<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        });
        let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
        let adapter = match runtime.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // On a laptop with two GPUs, the one driving the display needs no copy between them.
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        })) {
            Ok(adapter) => adapter,
            Err(error) => {
                info!(%error, "No Vulkan GPU; drawing the window in software");
                return None;
            }
        };
        let adapter_info = adapter.get_info();
        if choice == Choice::Auto && adapter_info.device_type == wgpu::DeviceType::Cpu {
            info!(adapter = %adapter_info.name, "Only a software Vulkan driver; drawing the window in software");
            return None;
        }
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("winrdp"),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        };
        #[cfg(target_os = "linux")]
        let shared = winrdp_dmabuf::open_device(&adapter, &descriptor);
        #[cfg(not(target_os = "linux"))]
        let shared = None;
        let shares_pictures = shared.is_some();
        let opened = match shared {
            Some(opened) => Ok(opened),
            None => runtime.block_on(adapter.request_device(&descriptor)),
        };
        let (device, queue) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                warn!(%error, "Unable to open the GPU; drawing the window in software");
                return None;
            }
        };
        let failed = Arc::new(AtomicBool::new(false));
        let lost = Arc::clone(&failed);
        device.set_device_lost_callback(move |reason, message| {
            // Dropping the device at exit is reported here too.
            if reason != wgpu::DeviceLostReason::Destroyed {
                warn!(?reason, %message, "The GPU was lost");
            }
            lost.store(true, Ordering::Relaxed);
        });
        let errored = Arc::clone(&failed);
        device.on_uncaptured_error(Arc::new(move |error| {
            warn!(%error, "The GPU rejected a request");
            errored.store(true, Ordering::Relaxed);
        }));
        info!(adapter = %adapter_info.name, driver = %adapter_info.driver, shares_pictures, "GPU ready to draw the window");
        Some(Self {
            instance,
            adapter,
            device,
            queue,
            failed,
            shares_pictures,
        })
    }
}

/// A device another thread is opening. Loading a Vulkan driver takes long enough to
/// notice, and the connection does not need it.
pub struct Startup {
    device: mpsc::Receiver<Option<Device>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// How long exiting waits for a driver that is still loading.
const STARTUP_LIMIT: Duration = Duration::from_secs(5);

impl Drop for Startup {
    /// Waits for the driver, which crashes the process if it is unloaded at exit while it still loads: the connection
    /// can fail before then.
    fn drop(&mut self) {
        let opened = self.device.recv_timeout(STARTUP_LIMIT);
        if !matches!(opened, Err(mpsc::RecvTimeoutError::Timeout))
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

impl Startup {
    pub fn begin(choice: Choice) -> Option<Self> {
        if choice == Choice::Software {
            return None;
        }
        let (sender, device) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("gpu-start".to_owned())
            .spawn(move || {
                let _ = sender.send(Device::open(choice));
            })
            .map_err(|error| warn!(%error, "Unable to start opening the GPU"))
            .ok()?;
        Some(Self {
            device,
            thread: Some(thread),
        })
    }

    /// Takes over drawing `window` once the device is open. `None` for the startup means
    /// there is nothing left to wait for.
    pub fn finish(self, window: &Arc<Window>, desktop: (u16, u16)) -> (Option<Self>, Option<Presenter>) {
        match self.device.try_recv() {
            Err(mpsc::TryRecvError::Empty) => (Some(self), None),
            Err(mpsc::TryRecvError::Disconnected) | Ok(None) => (None, None),
            Ok(Some(device)) => (None, Presenter::new(device, window, desktop)),
        }
    }
}

/// A CPU-rasterized panel drawn over the desktop.
pub struct Overlay {
    pub rect: Rect,
    /// Darkened with the desktop, behind the close dialog.
    pub dimmed: bool,
    /// Premultiplied BGRA, tightly packed.
    pixels: Vec<u32>,
}

impl Overlay {
    /// Rasterizes what `paint` draws within `rect` of a `size` buffer.
    ///
    /// The painters blend their rounded corners with whatever is behind them. Painting over
    /// black and over white recovers that coverage as alpha, so the GPU can blend instead.
    pub fn rasterize(
        rect: Rect,
        size: PhysicalSize<u32>,
        origin: (u32, u32),
        mut paint: impl FnMut(&mut [u32]),
    ) -> Self {
        let len = size.width as usize * size.height as usize;
        let mut on_black = vec![0; len];
        let mut on_white = vec![0x00ff_ffff; len];
        paint(&mut on_black);
        paint(&mut on_white);
        let mut pixels = Vec::with_capacity(rect.width as usize * rect.height as usize);
        for y in 0..rect.height as usize {
            let start = (origin.1 as usize + y) * size.width as usize + origin.0 as usize;
            let row = start..start + rect.width as usize;
            pixels.extend(
                on_black[row.clone()]
                    .iter()
                    .zip(&on_white[row])
                    .map(|(&black, &white)| with_alpha(black, white)),
            );
        }
        Self {
            rect,
            dimmed: false,
            pixels,
        }
    }

    /// An opaque picture covering the whole window.
    pub fn covering(size: PhysicalSize<u32>, mut paint: impl FnMut(&mut [u32])) -> Self {
        let mut pixels = vec![0; size.width as usize * size.height as usize];
        paint(&mut pixels);
        for pixel in &mut pixels {
            *pixel |= 0xff00_0000;
        }
        Self {
            rect: Rect::covering(size),
            dimmed: false,
            pixels,
        }
    }
}

/// The premultiplied pixel that gives `black` over black and `white` over white.
fn with_alpha(black: u32, white: u32) -> u32 {
    // Rounding can differ by one between channels; green is as good as any.
    let showing_through = ((white >> 8) & 0xff).saturating_sub((black >> 8) & 0xff);
    (255 - showing_through) << 24 | black & 0x00ff_ffff
}

/// How the desktop texture maps onto the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picture {
    pub area: Rect,
    /// Bilinear filtering, for a desktop that is scaled for longer than a drag.
    pub filtered: bool,
    /// Darkened behind the close dialog.
    pub dimmed: bool,
}

/// The part of a picture a layer shows.
struct Shown {
    /// In the picture's pixels, starting on a whole chroma sample.
    part: Rect,
    /// The size of textures that hold any part the desktop can show.
    size: PhysicalSize<u32>,
}

impl Shown {
    fn new(layer: &PictureLayer, desktop: &wgpu::Texture) -> Option<Self> {
        let picture = layer.picture();
        let origin = (u32::from(layer.origin().0), u32::from(layer.origin().1));
        let bounds = layer.rectangles().iter().map(Rect::from).reduce(Rect::union)?;
        let (x, y) = ((bounds.x - origin.0) & !1, (bounds.y - origin.1) & !1);
        // A picture can be larger than the desktop, by up to a macroblock.
        let size = PhysicalSize::new(
            u32::from(picture.width()).min(desktop.width()),
            u32::from(picture.height()).min(desktop.height()),
        );
        let part = Rect {
            x,
            y,
            width: bounds.x + bounds.width - origin.0 - x,
            height: bounds.y + bounds.height - origin.1 - y,
        };
        Some(Self {
            part: part.clip(size)?,
            size,
        })
    }

    /// The chroma samples of the part.
    fn half(&self) -> Rect {
        Rect {
            x: self.part.x / 2,
            y: self.part.y / 2,
            width: self.part.width.div_ceil(2),
            height: self.part.height.div_ceil(2),
        }
    }
}

struct Quad {
    uniform: wgpu::Buffer,
    texture: wgpu::Texture,
    bindings: wgpu::BindGroup,
}

/// The planes of the H.264 picture last drawn into the desktop texture.
struct Planes {
    placement: wgpu::Buffer,
    luma: wgpu::Texture,
    /// U and V, or one texture with both.
    chroma: Vec<wgpu::Texture>,
    bindings: wgpu::BindGroup,
}

/// Draws pictures the GPU decoded without them passing through the processor.
#[cfg(target_os = "linux")]
struct Sharing {
    importer: winrdp_dmabuf::Importer,
    pipeline: wgpu::RenderPipeline,
    planes: Option<Planes>,
}

pub struct Presenter {
    device: Device,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    desktop_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    convert_pipeline: wgpu::RenderPipeline,
    desktop: Option<Quad>,
    planes: Option<Planes>,
    #[cfg(target_os = "linux")]
    sharing: Option<Sharing>,
    overlays: Vec<Quad>,
    /// Draws in a row that got no buffer in time.
    timeouts: u8,
}

impl Presenter {
    fn new(device: Device, window: &Arc<Window>, desktop: (u16, u16)) -> Option<Self> {
        let surface = device
            .instance
            .create_surface(Arc::clone(window))
            .map_err(|error| warn!(%error, "The GPU cannot draw this window"))
            .ok()?;
        let capabilities = surface.get_capabilities(&device.adapter);
        // RDP pixels are already display-referred, so an sRGB format would convert them twice.
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
            .into_iter()
            .find(|format| capabilities.formats.contains(format));
        let Some(format) = format else {
            info!("The GPU cannot present to this window; drawing it in software");
            return None;
        };
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            // The window's own event loop paces frames, and waiting for vertical sync here
            // would hold up input.
            present_mode: if capabilities.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            },
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };

        let gpu = &device.device;
        let layout = gpu.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = gpu.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = gpu.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = |fragment: &str, blend| {
            gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("corner"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        let desktop_pipeline = pipeline("desktop", None);
        let overlay_pipeline = pipeline("overlay", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let convert_pipeline = |fragment: &str| {
            gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("everywhere"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(DESKTOP_FORMAT.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        #[cfg(target_os = "linux")]
        let sharing = device
            .shares_pictures
            .then(|| winrdp_dmabuf::Importer::new(gpu))
            .flatten()
            .map(|importer| Sharing {
                importer,
                pipeline: convert_pipeline("convert_pairs"),
                planes: None,
            });
        let convert_pipeline = convert_pipeline("convert");
        surface.configure(gpu, &config);
        debug!(?format, present_mode = ?config.present_mode, "Configured the window for the GPU");

        let presenter = Self {
            device,
            surface,
            config,
            layout,
            sampler,
            desktop_pipeline,
            overlay_pipeline,
            convert_pipeline,
            desktop: None,
            planes: None,
            #[cfg(target_os = "linux")]
            sharing,
            overlays: Vec::new(),
            timeouts: 0,
        };
        (presenter.fits(size) && presenter.fits(PhysicalSize::new(desktop.0.into(), desktop.1.into())))
            .then_some(presenter)
    }

    /// Gives the window back to software drawing, or returns `false` when it could not be released.
    ///
    /// When the device is lost between acquiring a frame and presenting it, wgpu keeps the frame
    /// and panics on destroying the surface it belongs to. On Wayland that leaves the window tied
    /// to the GPU's synchronization, and the compositor disconnects whoever else draws into it.
    // UNTESTED: that unwinding out of wgpu's destructor does not panic again, which would abort.
    // Repeat the check when updating wgpu: destroy the device right before `frame.present()`.
    // X11 has to go on in software, and Wayland to end with a display failure.
    #[must_use]
    pub fn retire(self) -> bool {
        std::panic::catch_unwind(AssertUnwindSafe(|| drop(self))).is_ok()
    }

    pub fn failed(&self) -> bool {
        self.device.failed.load(Ordering::Relaxed)
    }

    /// Whether the driver works, and can hold pictures of these sizes.
    pub fn usable(&self, window: PhysicalSize<u32>, desktop: (u16, u16)) -> bool {
        !self.failed() && self.fits(window) && self.fits(PhysicalSize::new(desktop.0.into(), desktop.1.into()))
    }

    fn fits(&self, size: PhysicalSize<u32>) -> bool {
        let limit = self.device.device.limits().max_texture_dimension_2d;
        size.width <= limit && size.height <= limit
    }

    /// Takes what changed in `frame` since the last call, uploading the changed pixels, and returns whether anything did.
    /// The pictures are added to `pictures`, for [`Self::convert`] once `frame` is unlocked again.
    pub fn upload(&mut self, frame: &mut Framebuffer, pictures: &mut Vec<PictureLayer>) -> bool {
        let extent = PhysicalSize::new(u32::from(frame.width()), u32::from(frame.height()));
        let mut updates = frame.take_updates();
        let desktop = match self.desktop.take() {
            Some(desktop) if holds(&desktop.texture, extent) => desktop,
            _ => {
                updates = frame.all_updates();
                self.planes = None;
                #[cfg(target_os = "linux")]
                if let Some(sharing) = &mut self.sharing {
                    sharing.planes = None;
                }
                self.quad(extent, DESKTOP_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT)
            }
        };
        let changed = !updates.is_empty();
        for update in updates {
            match update {
                FrameUpdate::Pixels(area) => {
                    if let Some(rect) = Rect::from(&area).clip(extent) {
                        write(&self.device.queue, &desktop.texture, frame.pixels(), extent.width, rect);
                    }
                }
                FrameUpdate::Picture(picture) => pictures.push(picture),
            }
        }
        self.desktop = Some(desktop);
        changed
    }

    /// Draws H.264 pictures into the desktop texture.
    pub fn convert(&mut self, pictures: &[PictureLayer]) {
        let Some(desktop) = self.desktop.as_ref().map(|desktop| desktop.texture.clone()) else {
            return;
        };
        for layer in pictures {
            let Some(shown) = Shown::new(layer, &desktop) else {
                continue;
            };
            #[cfg(target_os = "linux")]
            if self.convert_shared(layer, &shown, &desktop) {
                continue;
            }
            let planes = match self.planes.take() {
                Some(planes) if holds(&planes.luma, shown.size) => planes,
                _ => self.create_planes(shown.size, false, &self.convert_pipeline),
            };
            let queue = &self.device.queue;
            let picture = layer.picture().planes();
            let (luma, stride) = picture.luma_plane();
            write_plane(queue, &planes.luma, luma, stride, shown.part);
            let (chroma, stride) = picture.chroma_planes();
            for (texture, plane) in planes.chroma.iter().zip(chroma) {
                write_plane(queue, texture, plane, stride, shown.half());
            }
            let commands = self.draw_planes(&self.convert_pipeline, &planes, layer, &desktop);
            self.device.queue.submit([commands]);
            self.planes = Some(planes);
        }
    }

    /// Draws a picture that is still where the GPU decoded it, or returns `false` for its planes to be read instead.
    #[cfg(target_os = "linux")]
    fn convert_shared(&mut self, layer: &PictureLayer, shown: &Shown, desktop: &wgpu::Texture) -> bool {
        let source = layer.picture().source().map(|source| source.as_any());
        let Some(picture) = source.and_then(|source| source.downcast_ref::<VaapiPicture>()) else {
            return false;
        };
        let Some(mut sharing) = self.sharing.take() else {
            return false;
        };
        if !sharing.importer.owns(picture.render_node()) {
            debug!("Another GPU decodes H.264, so its pictures are copied to the one drawing the window");
            return false;
        }
        let planes = match sharing.planes.take() {
            Some(planes) if holds(&planes.luma, shown.size) => planes,
            _ => {
                let planes = self.create_planes(shown.size, true, &sharing.pipeline);
                // wgpu does not see the importer write to them. It would clear them before the first
                // picture is drawn, unless it knows that they hold something.
                // An odd edge rounds the chroma up to a whole sample.
                let zeros = vec![0; (shown.size.width as usize + 1) * (shown.size.height as usize + 1)];
                for (texture, bytes) in [(&planes.luma, 1), (&planes.chroma[0], 2)] {
                    let size = PhysicalSize::new(texture.width(), texture.height());
                    let stride = size.width * bytes;
                    let rows = stride as usize * size.height as usize;
                    copy_rows(
                        &self.device.queue,
                        texture,
                        &zeros[..rows],
                        stride,
                        Rect::covering(size),
                    );
                }
                planes
            }
        };
        let origin = picture.crop_origin();
        let part = winrdp_dmabuf::Part {
            from: (shown.part.x + u32::from(origin.0), shown.part.y + u32::from(origin.1)),
            to: (shown.part.x, shown.part.y),
            size: (shown.part.width, shown.part.height),
        };
        let copied = picture.export().map_err(|error| error.to_string()).and_then(|memory| {
            let memory = winrdp_dmabuf::Memory {
                descriptor: memory.memory,
                length: memory.length,
                modifier: memory.modifier,
                size: memory.size,
                luma: memory.luma,
                chroma: memory.chroma,
            };
            let targets = [&planes.luma, &planes.chroma[0]];
            let draw = self.draw_planes(&sharing.pipeline, &planes, layer, desktop);
            sharing
                .importer
                .copy(&self.device.queue, memory, layer.picture().clone(), part, targets, draw)
                .map_err(|error| error.to_string())
        });
        if let Err(error) = copied {
            info!(%error, "Pictures the GPU decodes are read back to draw them");
            return false;
        }
        sharing.planes = Some(planes);
        self.sharing = Some(sharing);
        true
    }

    /// Records drawing the planes into the desktop texture, within the layer's rectangles.
    fn draw_planes(
        &self,
        pipeline: &wgpu::RenderPipeline,
        planes: &Planes,
        layer: &PictureLayer,
        desktop: &wgpu::Texture,
    ) -> wgpu::CommandBuffer {
        let origin = (u32::from(layer.origin().0), u32::from(layer.origin().1));
        let placement = [origin.0, origin.1, 0, 0];
        self.device
            .queue
            .write_buffer(&planes.placement, 0, bytemuck::cast_slice(&placement));
        let mut encoder = self.device.device.create_command_encoder(&Default::default());
        let view = desktop.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &planes.bindings, &[]);
        let extent = PhysicalSize::new(desktop.width(), desktop.height());
        for rect in layer.rectangles().iter().filter_map(|r| Rect::from(r).clip(extent)) {
            pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
            pass.draw(0..3, 0..1);
        }
        drop(pass);
        encoder.finish()
    }

    /// Textures for the planes of a picture, with U and V in one texture when `paired`.
    fn create_planes(&self, size: PhysicalSize<u32>, paired: bool, pipeline: &wgpu::RenderPipeline) -> Planes {
        let gpu = &self.device.device;
        let plane = |width, height, format| {
            gpu.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let luma = plane(size.width, size.height, wgpu::TextureFormat::R8Uint);
        let formats: &[_] = if paired {
            &[wgpu::TextureFormat::Rg8Uint]
        } else {
            &[wgpu::TextureFormat::R8Uint; 2]
        };
        let chroma: Vec<_> = formats
            .iter()
            .map(|&format| plane(size.width.div_ceil(2), size.height.div_ceil(2), format))
            .collect();
        let placement = gpu.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let views: Vec<_> = [&luma]
            .into_iter()
            .chain(&chroma)
            .map(|texture| texture.create_view(&Default::default()))
            .collect();
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: placement.as_entire_binding(),
        }];
        entries.extend((1..).zip(&views).map(|(binding, view)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        let bindings = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        Planes {
            placement,
            luma,
            chroma,
            bindings,
        }
    }

    /// Draws the window: the desktop when `picture` is given, over `background`, then `overlays`.
    ///
    /// Returns `false` when the window system had no buffer to draw into. The caller draws
    /// again later; uploaded pixels are kept.
    pub fn draw(
        &mut self,
        window: &Window,
        size: PhysicalSize<u32>,
        background: u32,
        picture: Option<Picture>,
        overlays: &[Overlay],
    ) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(sharing) = &mut self.sharing {
            sharing.importer.collect(&self.device.queue);
        }
        // Submitting the uploads first finds a device lost since the last frame while there is no
        // acquired frame to give back, and frees their staging memory if none can be acquired.
        self.device.queue.submit([]);
        if self.failed() {
            return false;
        }
        if (self.config.width, self.config.height) != (size.width, size.height) {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device.device, &self.config);
        }
        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Timeout) => {
                self.timeouts += 1;
                if MAX_TIMEOUTS <= self.timeouts {
                    warn!("The window system keeps the GPU waiting for a buffer");
                    self.device.failed.store(true, Ordering::Relaxed);
                }
                return false;
            }
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.surface.configure(&self.device.device, &self.config);
                match self.surface.get_current_texture() {
                    Ok(frame) => frame,
                    Err(error) => {
                        warn!(%error, "The GPU has no buffer for the window");
                        self.device.failed.store(true, Ordering::Relaxed);
                        return false;
                    }
                }
            }
            Err(error) => {
                warn!(%error, "The GPU has no buffer for the window");
                self.device.failed.store(true, Ordering::Relaxed);
                return false;
            }
        };

        self.timeouts = 0;

        for (index, overlay) in overlays.iter().enumerate() {
            let extent = PhysicalSize::new(overlay.rect.width, overlay.rect.height);
            if self
                .overlays
                .get(index)
                .is_none_or(|quad| !holds(&quad.texture, extent))
            {
                let quad = self.quad(extent, DESKTOP_FORMAT, wgpu::TextureUsages::empty());
                self.overlays.truncate(index);
                self.overlays.push(quad);
            }
            let quad = &self.overlays[index];
            write(
                &self.device.queue,
                &quad.texture,
                &overlay.pixels,
                extent.width,
                Rect::covering(extent),
            );
            self.place(quad, size, overlay.rect, false, overlay.dimmed);
        }
        self.overlays.truncate(overlays.len());
        let desktop = picture.zip(self.desktop.as_ref());
        if let Some((picture, quad)) = desktop {
            self.place(quad, size, picture.area, picture.filtered, picture.dimmed);
        }

        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let channel = |shift: u32| f64::from((background >> shift) & 0xff) / 255.0;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: channel(16),
                            g: channel(8),
                            b: channel(0),
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if let Some((_, quad)) = desktop {
                pass.set_pipeline(&self.desktop_pipeline);
                pass.set_bind_group(0, &quad.bindings, &[]);
                pass.draw(0..4, 0..1);
            }
            pass.set_pipeline(&self.overlay_pipeline);
            for quad in &self.overlays {
                pass.set_bind_group(0, &quad.bindings, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        self.device.queue.submit([encoder.finish()]);
        window.pre_present_notify();
        // wgpu reports a device lost since the frame was acquired only by panicking, both here
        // and when the frame is dropped instead. Nothing it leaves behind is used again.
        if std::panic::catch_unwind(AssertUnwindSafe(|| frame.present())).is_err() {
            warn!("The GPU was lost while presenting the window");
            self.device.failed.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn quad(&self, size: PhysicalSize<u32>, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Quad {
        let gpu = &self.device.device;
        let texture = gpu.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: usage | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let uniform = gpu.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: QUAD_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        Quad {
            uniform,
            texture,
            bindings,
        }
    }

    fn place(&self, quad: &Quad, window: PhysicalSize<u32>, rect: Rect, filtered: bool, dimmed: bool) {
        let values = [
            rect.x as f32,
            rect.y as f32,
            rect.width as f32,
            rect.height as f32,
            window.width as f32,
            window.height as f32,
            if filtered { 1.0 } else { 0.0 },
            if dimmed { crate::drawing::DIMMED } else { 1.0 },
        ];
        let mut bytes = [0; QUAD_SIZE];
        for (chunk, value) in bytes.as_chunks_mut().0.iter_mut().zip(values) {
            *chunk = value.to_ne_bytes();
        }
        self.device.queue.write_buffer(&quad.uniform, 0, &bytes);
    }
}

fn holds(texture: &wgpu::Texture, size: PhysicalSize<u32>) -> bool {
    (texture.width(), texture.height()) == (size.width, size.height)
}

/// Uploads the `rect` part of a plane of bytes to the same place in `texture`.
fn write_plane(queue: &wgpu::Queue, texture: &wgpu::Texture, plane: &[u8], stride: usize, rect: Rect) {
    let start = rect.y as usize * stride + rect.x as usize;
    let end = (rect.y + rect.height - 1) as usize * stride + (rect.x + rect.width) as usize;
    copy_rows(queue, texture, &plane[start..end], stride as u32, rect);
}

/// Uploads the `rect` part of a `stride`-pixel-wide picture to the same place in `texture`.
fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, pixels: &[u32], stride: u32, rect: Rect) {
    // `0x00RRGGBB` in little-endian memory is B, G, R, 0, which is the texture's layout.
    let start = rect.y as usize * stride as usize + rect.x as usize;
    let end = (rect.y + rect.height - 1) as usize * stride as usize + (rect.x + rect.width) as usize;
    copy_rows(
        queue,
        texture,
        bytemuck::cast_slice(&pixels[start..end]),
        stride * PIXEL,
        rect,
    );
}

fn copy_rows(queue: &wgpu::Queue, texture: &wgpu::Texture, rows: &[u8], stride: u32, rect: Rect) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: rect.x,
                y: rect.y,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        rows,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: rect.width,
            height: rect.height,
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shader the driver rejects only shows as slower drawing in software.
    #[test]
    fn the_shader_is_valid() {
        use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

        let module = wgpu::naga::front::wgsl::parse_str(SHADER).expect("the shader parses");
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .expect("the shader is valid");
        for name in ["corner", "desktop", "overlay", "everywhere", "convert", "convert_pairs"] {
            assert!(module.entry_points.iter().any(|entry| entry.name == name), "{name}");
        }
    }

    #[test]
    fn an_overlay_keeps_its_partly_covered_corners_as_alpha() {
        let size = PhysicalSize::new(4, 2);
        let rect = Rect {
            x: 10,
            y: 20,
            width: 2,
            height: 1,
        };
        let overlay = Overlay::rasterize(rect, size, (1, 1), |pixels| {
            pixels[5] = crate::drawing::blend(pixels[5], 0x0080_8080, 0.5);
            pixels[6] = 0x0012_3456;
        });
        assert_eq!(overlay.pixels.len(), 2);
        assert_eq!(overlay.pixels[1], 0xff12_3456);
        let corner = overlay.pixels[0];
        assert_eq!(corner & 0x00ff_ffff, 0x0040_4040);
        assert!((127..=128).contains(&(corner >> 24)), "{corner:#010x}");
    }
}
