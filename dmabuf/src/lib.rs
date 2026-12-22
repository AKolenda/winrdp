//! Shares pictures between the GPU's video decoder and wgpu.
//!
//! The decoder's memory is exported as a DMA-BUF. wgpu has no way to import one, so this crate
//! opens its device with the Vulkan extensions for that and copies the picture's planes into
//! ordinary wgpu textures on the GPU. The picture never passes through the processor.
//!
//! A picture is imported only while it is copied. Drivers without explicit synchronization tie every
//! imported buffer to every submission, whether it uses the buffer or not. The decoder then waits
//! with writing to it for drawing that itself waits for the window system.

use std::collections::VecDeque;
use std::fmt;
use std::os::fd::{IntoRawFd as _, OwnedFd};
use std::time::Duration;

use ash::{ext, khr, vk};
use wgpu::hal::api::Vulkan;

/// A decoded NV12 picture's memory.
#[derive(Debug)]
pub struct Memory {
    pub descriptor: OwnedFd,
    /// Bytes `descriptor` holds.
    pub length: u64,
    /// Linux DRM format modifier of both planes.
    pub modifier: u64,
    /// Pixels the planes are allocated for. Both are even.
    pub size: (u32, u32),
    /// Offset and bytes per row of the plane with one luma byte a pixel.
    pub luma: (u32, u32),
    /// Offset and bytes per row of the plane with a U and a V byte for each four pixels.
    pub chroma: (u32, u32),
}

/// The part of a picture to copy, in pixels. All are even, except for sizes reaching the picture's end.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub from: (u32, u32),
    pub to: (u32, u32),
    pub size: (u32, u32),
}

#[derive(Debug)]
pub enum Error {
    Vulkan(&'static str, vk::Result),
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vulkan(call, error) => write!(f, "{call} failed: {error}"),
            Self::Unsupported(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Error {}

fn failed(call: &'static str) -> impl FnOnce(vk::Result) -> Error {
    move |error| Error::Vulkan(call, error)
}

/// Opens `adapter` like [`wgpu::Adapter::request_device`], so that an [`Importer`] can use the device.
///
/// Returns `None` when the driver cannot import pictures. The caller then opens it as usual.
pub fn open_device(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    // SAFETY: Only wgpu destroys the adapter, which outlives this borrow.
    let raw = unsafe { adapter.as_hal::<Vulkan>() }?;
    let capabilities = raw.physical_device_capabilities();
    let needed = [
        khr::external_memory_fd::NAME,
        ext::external_memory_dma_buf::NAME,
        ext::image_drm_format_modifier::NAME,
        ext::queue_family_foreign::NAME,
    ];
    // Vulkan 1.2 contains what these depend on.
    if capabilities.properties().api_version < vk::API_VERSION_1_2
        || !needed.iter().all(|name| capabilities.supports_extension(name))
    {
        return None;
    }
    let add_extensions = Box::new(|arguments: wgpu::hal::vulkan::CreateDeviceCallbackArgs<'_, '_, '_>| {
        for name in needed {
            if !arguments.extensions.contains(&name) {
                arguments.extensions.push(name);
            }
        }
    });
    // SAFETY: The driver supports every extension added, and nothing else about the device changes.
    let device = unsafe {
        raw.open_with_callback(
            descriptor.required_features,
            &descriptor.memory_hints,
            Some(add_extensions),
        )
    }
    .ok()?;
    // SAFETY: The device was just created from this adapter with the features of `descriptor`.
    unsafe { adapter.create_device_from_hal(device, descriptor) }.ok()
}

/// One picture's planes as Vulkan images backed by the decoder's memory.
struct Import {
    images: [vk::Image; 2],
    memories: [vk::DeviceMemory; 2],
}

/// A picture to copy with [`Importer::copy`].
#[derive(Debug)]
pub struct Copy<'a> {
    pub memory: Memory,
    pub part: Part,
    /// Textures of one and two bytes a pixel, for the luma and the chroma plane.
    pub targets: [&'a wgpu::Texture; 2],
}

impl Copy<'_> {
    /// Whether the part lies within the memory and the textures. The GPU does not check.
    fn fits(&self) -> bool {
        let Part { from, to, size } = self.part;
        let within = |start: (u32, u32), limit: (u32, u32)| {
            let end = |start: u32, size: u32| start.checked_add(size);
            end(start.0, size.0).is_some_and(|end| end <= limit.0)
                && end(start.1, size.1).is_some_and(|end| end <= limit.1)
        };
        let [luma, chroma] = self.targets.map(|texture| (texture.width(), texture.height()));
        let even = [from.0, from.1, to.0, to.1, self.memory.size.0, self.memory.size.1]
            .iter()
            .all(|value| value % 2 == 0);
        let formats = self.targets.map(|texture| texture.format().block_copy_size(None));
        even && size.0 != 0
            && size.1 != 0
            && within(from, self.memory.size)
            && within(to, luma)
            && chroma == (luma.0.div_ceil(2), luma.1.div_ceil(2))
            && formats == [Some(1), Some(2)]
    }
}

/// Copies the GPU may still be making.
struct Copying {
    submission: wgpu::SubmissionIndex,
    imports: Vec<Import>,
    /// Keeps the decoder from writing to the pictures.
    held: Box<dyn Send>,
}

/// Copies pictures out of a decoder's memory.
pub struct Importer {
    // INVARIANT: opened by `open_device`, and alive as long as the imports.
    device: wgpu::Device,
    raw: ash::Device,
    memory_fd: khr::external_memory_fd::Device,
    instance: ash::Instance,
    physical_device: vk::PhysicalDevice,
    queue_family: u32,
    render_node: Option<i64>,
    /// Oldest first.
    copying: VecDeque<Copying>,
}

impl Importer {
    /// `device` has to come from [`open_device`].
    pub fn new(device: &wgpu::Device) -> Option<Self> {
        // SAFETY: Only wgpu destroys the device, which the importer keeps alive by holding `device`.
        let hal = unsafe { device.as_hal::<Vulkan>() }?;
        let instance = hal.shared_instance().raw_instance().clone();
        let physical_device = hal.raw_physical_device();
        let raw = hal.raw_device().clone();
        let queue_family = hal.queue_family_index();
        drop(hal);
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        // SAFETY: The physical device belongs to the instance. A driver that does not know the DRM
        // structure leaves it as it is.
        unsafe { instance.get_physical_device_properties2(physical_device, &mut properties) };
        Some(Self {
            memory_fd: khr::external_memory_fd::Device::new(&instance, &raw),
            render_node: (drm.has_render == vk::TRUE).then_some(drm.render_minor),
            device: device.clone(),
            raw,
            instance,
            physical_device,
            queue_family,
            copying: VecDeque::new(),
        })
    }

    /// Whether the pictures of the GPU with this render node are in this device's own memory.
    pub fn owns(&self, render_node: u32) -> bool {
        self.render_node == Some(i64::from(render_node))
    }

    /// Copies parts of pictures into textures, and then runs `draw`.
    ///
    /// The decoder must have finished the pictures, and not write to them again before `held` is dropped.
    pub fn copy(
        &mut self,
        queue: &wgpu::Queue,
        copies: Vec<Copy<'_>>,
        held: impl Send + 'static,
        draw: wgpu::CommandBuffer,
    ) -> Result<(), Error> {
        self.collect(queue);
        if !copies.iter().all(Copy::fits) {
            return Err(Error::Unsupported("the part to copy is not within both pictures"));
        }
        let mut imports = Vec::with_capacity(copies.len());
        let mut planned = Vec::with_capacity(copies.len());
        for Copy { memory, part, targets } in copies {
            match self.import(memory) {
                Ok(import) => {
                    planned.push((import.images, part, targets));
                    imports.push(import);
                }
                Err(error) => {
                    imports.iter().for_each(|import| self.destroy(import));
                    return Err(error);
                }
            }
        }

        let mut prepare = self.device.create_command_encoder(&Default::default());
        prepare.transition_resources(
            std::iter::empty(),
            planned
                .iter()
                .flat_map(|(_, _, targets)| *targets)
                .map(|texture| wgpu::wgt::TextureTransition {
                    texture,
                    selector: None,
                    state: wgpu::wgt::TextureUses::COPY_DST,
                }),
        );
        let mut copy = self.device.create_command_encoder(&Default::default());
        for (images, part, targets) in planned {
            let raw = |texture: &wgpu::Texture| {
                // SAFETY: Only wgpu destroys the textures, whose last use is in the commands submitted with these.
                unsafe { texture.as_hal::<Vulkan>().map(|texture| texture.raw_handle()) }
            };
            let (Some(luma), Some(chroma)) = (raw(targets[0]), raw(targets[1])) else {
                imports.iter().for_each(|import| self.destroy(import));
                return Err(Error::Unsupported("the textures are not Vulkan's"));
            };
            let targets = [luma, chroma];
            // SAFETY: The callback only records commands. The targets are in the layout `prepare` puts them in.
            unsafe {
                copy.as_hal_mut::<Vulkan, _, _>(|encoder| {
                    if let Some(encoder) = encoder {
                        self.record(encoder.raw_handle(), images, targets, part);
                    }
                });
            }
        }
        let submission = queue.submit([prepare.finish(), copy.finish(), draw]);
        self.copying.push_back(Copying {
            submission,
            imports,
            held: Box::new(held),
        });
        Ok(())
    }

    /// Lets go of the pictures the GPU has copied. Call it before drawing, which would otherwise hold them longer.
    pub fn collect(&mut self, queue: &wgpu::Queue) {
        while let Some(oldest) = self.copying.front() {
            let finished = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(oldest.submission.clone()),
                timeout: Some(Duration::ZERO),
            });
            if finished.is_err() {
                return;
            }
            if let Some(Copying { imports, held, .. }) = self.copying.pop_front() {
                imports.iter().for_each(|import| self.destroy(import));
                // Whatever was submitted while the imports existed may be tied to the pictures.
                queue.on_submitted_work_done(move || drop(held));
            }
        }
    }

    /// # Safety
    ///
    /// `commands` is recording on this device, and `targets` are images of it in the transfer destination layout.
    unsafe fn record(&self, commands: vk::CommandBuffer, images: [vk::Image; 2], targets: [vk::Image; 2], part: Part) {
        let color = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let transition = |image, acquire: bool| {
            // The decoder, which Vulkan does not know, has the picture before and after.
            let (own, foreign) = (self.queue_family, vk::QUEUE_FAMILY_FOREIGN_EXT);
            let (reading, idle) = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::ImageLayout::GENERAL);
            let barrier = vk::ImageMemoryBarrier::default().image(image).subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
            if acquire {
                barrier
                    .src_queue_family_index(foreign)
                    .dst_queue_family_index(own)
                    .old_layout(idle)
                    .new_layout(reading)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            } else {
                barrier
                    .src_queue_family_index(own)
                    .dst_queue_family_index(foreign)
                    .old_layout(reading)
                    .new_layout(idle)
            }
        };
        // wgpu adds no barrier between two writes to the targets, such as clearing them and this.
        let after_writes = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
        // SAFETY: As the caller promises, and the images are alive until `collect` finds these commands done.
        unsafe {
            self.raw.cmd_pipeline_barrier(
                commands,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[after_writes],
                &[],
                &images.map(|image| transition(image, true)),
            );
            for (plane, (image, target)) in images.into_iter().zip(targets).enumerate() {
                // A chroma sample covers two pixels each way.
                let scale = |value: u32| if plane == 0 { value } else { value.div_ceil(2) };
                let offset = |(x, y): (u32, u32)| vk::Offset3D {
                    x: scale(x).cast_signed(),
                    y: scale(y).cast_signed(),
                    z: 0,
                };
                let region = vk::ImageCopy::default()
                    .src_subresource(color)
                    .dst_subresource(color)
                    .src_offset(offset(part.from))
                    .dst_offset(offset(part.to))
                    .extent(vk::Extent3D {
                        width: scale(part.size.0),
                        height: scale(part.size.1),
                        depth: 1,
                    });
                self.raw.cmd_copy_image(
                    commands,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    target,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            }
            self.raw.cmd_pipeline_barrier(
                commands,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &images.map(|image| transition(image, false)),
            );
        }
    }

    fn import(&self, memory: Memory) -> Result<Import, Error> {
        let mut import = Import {
            images: [vk::Image::null(); 2],
            memories: [vk::DeviceMemory::null(); 2],
        };
        let result = self.import_planes(memory, &mut import);
        if let Err(error) = result {
            self.destroy(&import);
            return Err(error);
        }
        Ok(import)
    }

    fn import_planes(&self, memory: Memory, import: &mut Import) -> Result<(), Error> {
        let (width, height) = memory.size;
        let planes = [
            (vk::Format::R8_UNORM, (width, height), memory.luma),
            (vk::Format::R8G8_UNORM, (width / 2, height / 2), memory.chroma),
        ];
        for (plane, (format, size, layout)) in planes.into_iter().enumerate() {
            self.check(format, size, memory.modifier)?;
            let layouts = [vk::SubresourceLayout::default()
                .offset(layout.0.into())
                .row_pitch(layout.1.into())];
            let mut modifier = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                .drm_format_modifier(memory.modifier)
                .plane_layouts(&layouts);
            let mut external = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: size.0,
                    height: size.1,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::TRANSFER_SRC)
                .push_next(&mut external)
                .push_next(&mut modifier);
            // SAFETY: `check` confirmed that the driver supports such an image. `import` owns it from here on.
            let image = unsafe { self.raw.create_image(&info, None) }.map_err(failed("vkCreateImage"))?;
            import.images[plane] = image;
            import.memories[plane] = self.import_memory(&memory, image)?;
            // SAFETY: The memory was allocated for this image alone, and neither is bound yet.
            unsafe { self.raw.bind_image_memory(image, import.memories[plane], 0) }
                .map_err(failed("vkBindImageMemory"))?;
        }
        Ok(())
    }

    fn check(&self, format: vk::Format, (width, height): (u32, u32), modifier: u64) -> Result<(), Error> {
        let mut modifier = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default().drm_format_modifier(modifier);
        let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_SRC)
            .push_next(&mut external)
            .push_next(&mut modifier);
        let mut importable = vk::ExternalImageFormatProperties::default();
        let mut properties = vk::ImageFormatProperties2::default().push_next(&mut importable);
        // SAFETY: The physical device belongs to the instance, and the device has the extensions used.
        unsafe {
            self.instance
                .get_physical_device_image_format_properties2(self.physical_device, &info, &mut properties)
        }
        .map_err(failed("vkGetPhysicalDeviceImageFormatProperties2"))?;
        let largest = properties.image_format_properties.max_extent;
        let features = importable.external_memory_properties.external_memory_features;
        if largest.width < width
            || largest.height < height
            || !features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
        {
            return Err(Error::Unsupported("the driver cannot import the decoder's pictures"));
        }
        Ok(())
    }

    fn import_memory(&self, memory: &Memory, image: vk::Image) -> Result<vk::DeviceMemory, Error> {
        let descriptor = memory
            .descriptor
            .try_clone()
            .map_err(|_| Error::Unsupported("no file descriptor left to import a picture"))?;
        let mut accepted = vk::MemoryFdPropertiesKHR::default();
        let raw_descriptor = std::os::fd::AsRawFd::as_raw_fd(&descriptor);
        // SAFETY: The descriptor is an open DMA-BUF.
        unsafe {
            self.memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                raw_descriptor,
                &mut accepted,
            )
        }
        .map_err(failed("vkGetMemoryFdPropertiesKHR"))?;
        // SAFETY: The image belongs to the device.
        let needed = unsafe { self.raw.get_image_memory_requirements(image) };
        let types = needed.memory_type_bits & accepted.memory_type_bits;
        if types == 0 || memory.length < needed.size {
            return Err(Error::Unsupported("the decoder's memory does not fit a Vulkan image"));
        }
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut imported = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_descriptor);
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(memory.length)
            .memory_type_index(types.trailing_zeros())
            .push_next(&mut imported)
            .push_next(&mut dedicated);
        // SAFETY: The descriptor is open, and the memory holds the whole image.
        let allocated = unsafe { self.raw.allocate_memory(&info, None) }.map_err(failed("vkAllocateMemory"))?;
        // Vulkan owns the descriptor of a successful import.
        let _ = descriptor.into_raw_fd();
        Ok(allocated)
    }

    fn destroy(&self, import: &Import) {
        // SAFETY: No command uses them any more, and null handles are ignored.
        unsafe {
            for image in import.images {
                self.raw.destroy_image(image, None);
            }
            for memory in import.memories {
                self.raw.free_memory(memory, None);
            }
        }
    }
}

impl Drop for Importer {
    fn drop(&mut self) {
        // A lost device runs nothing any more.
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        for copying in std::mem::take(&mut self.copying) {
            copying.imports.iter().for_each(|import| self.destroy(import));
        }
    }
}
