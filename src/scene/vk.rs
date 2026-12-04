//! The scene's Vulkan renderer: draws the scene's items into buffers that bento's compositing
//! shows like any surface's, shared as dmabufs.
//!
//! It has a device of its own on bento's GPU. Shapes and glyphs are instanced quads read from one
//! storage buffer; glyphs come from an atlas that swash rasterizes into.

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::os::fd::{FromRawFd as _, OwnedFd};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};

use anyhow::{anyhow, bail, Context as _};
use ash::vk;
use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
use smithay::backend::allocator::{Format as DrmFormat, Fourcc, Modifier};
use smithay::backend::drm::DrmNode;
use smithay::backend::vulkan::version::Version;
use smithay::backend::vulkan::{Instance, PhysicalDevice};
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::{Format, Vector};

use super::{ImageSource, Item};

const SHADER: &str = include_str!("scene.wgsl");
const ATLAS_SIZE: u32 = 2048;
/// The most items a frame draws.
const MAX_ITEMS: usize = 16384;
const ITEM_SIZE: usize = 128;
const STAGING_SIZE: usize = 4 * 1024 * 1024;
/// Empty pixels around each glyph in the atlas, so it can be drawn blurred, and scaled with
/// smoothing, without taking in its neighbours.
const GLYPH_PAD: u32 = 8;

/// One item as the shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuItem {
    rect: [f32; 4],
    radii: [f32; 4],
    fill: [f32; 4],
    border_color: [f32; 4],
    clip_rect: [f32; 4],
    clip_radii: [f32; 4],
    uv: [f32; 4],
    params: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font: u64,
    index: u32,
    glyph: u32,
    /// The size in physical pixels, in quarters.
    size: u32,
    /// Where in a pixel it starts, in quarters.
    subpixel: u8,
    coords: u64,
}

#[derive(Clone, Copy)]
struct Glyph {
    /// Its place in the atlas, in pixels: x, y, width, height.
    at: [u32; 4],
    left: i32,
    top: i32,
}

/// An icon or image at a size, in physical pixels, and the size it shows at in logical pixels,
/// which picks the icon theme's drawing for it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ImageKey {
    source: ImageSource,
    size: u32,
    logical: u32,
}

/// The atlas icons and images are drawn from, in colour.
struct ImageAtlas {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    ready: bool,
    /// Where each is, with its room around it: x, y, width, height.
    placed: HashMap<ImageKey, Option<[u32; 4]>>,
    shelf: [u32; 3],
    uploads: Vec<(usize, [u32; 4])>,
}

/// Empty pixels around each image in the atlas, for blurring and smoothing.
const IMAGE_PAD: u32 = 8;

/// How much larger each next size is that text is drawn at while it grows.
const SIZE_STEP: f32 = 1.25;

/// Icons the shell has of its own, by name, like Phosphor's `ph-cards-three-symbolic`: SVGs,
/// found before the icon theme.
const ICONS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/shell_icons.rs"));

/// An icon's or an image's pixels, premultiplied RGBA, fitted into `size` pixels square.
fn load_image(
    source: &ImageSource,
    size: u32,
    logical: u32,
    theme: &str,
) -> Option<(Vec<u8>, u32, u32)> {
    if let ImageSource::Icon(name) = source {
        if let Some((_, svg)) = ICONS.iter().find(|(icon, _)| icon == name) {
            let raster = crate::layout::surfaces::svg::rasterize(svg, size, 1024).ok()?;
            return Some((raster.data, raster.width, raster.height));
        }
    }
    let path = match source {
        ImageSource::Icon(name) if name.starts_with('/') => std::path::PathBuf::from(name),
        ImageSource::Icon(name) => {
            crate::layout::surfaces::icons::find(theme, name, size, logical)?
        }
        ImageSource::File(path) => std::path::PathBuf::from(path),
    };
    let bytes = std::fs::read(&path).ok()?;
    if path.extension().is_some_and(|e| e == "svg") {
        let raster = crate::layout::surfaces::svg::rasterize(&bytes, size, 1024).ok()?;
        return Some((raster.data, raster.width, raster.height));
    }
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let fit = size as f32 / image.width().max(image.height()) as f32;
    let (w, h) = (
        ((image.width() as f32 * fit).round() as u32).max(1),
        ((image.height() as f32 * fit).round() as u32).max(1),
    );
    let image = image::imageops::resize(&image, w, h, image::imageops::FilterType::Lanczos3);
    let mut data = image.into_raw();
    for px in data.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    Some((data, w, h))
}

/// An icon's or an image's pixels, premultiplied RGBA, and its size.
type Pixels = (Vec<u8>, u32, u32);

/// How many threads load icons and images.
const LOADERS: usize = 4;

/// How many bytes of loaded icons and images are kept, to put back in the atlas without loading
/// them again, before they're all let go.
const KEPT_PIXELS: usize = 64 * 1024 * 1024;

/// How many glyphs a frame draws itself: more than a few take longer than a frame has, and are
/// drawn on other threads and shown from the frame after they're done.
const SYNC_GLYPHS: usize = 12;

/// How many glyphs one thread is given at a time, so that a lot of text is shared among them.
const GLYPH_BATCH: usize = 24;

/// A glyph as it's drawn: its pixels, their size, and where they sit from the glyph's origin.
struct Drawn {
    data: Vec<u8>,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
}

enum Job {
    /// An icon or image, with the icon theme to find it in.
    Image(ImageKey, String),
    /// Glyphs of one font at one size.
    Glyphs {
        font: parley::FontData,
        coords: Vec<i16>,
        keys: Vec<GlyphKey>,
    },
}

enum Done {
    Image(ImageKey, Option<Pixels>),
    Glyphs(Vec<(GlyphKey, Option<Drawn>)>),
}

/// Draws the glyphs `keys`, of `font` at one size, with one scaler: setting one up for a size
/// costs as much as drawing a few glyphs.
fn draw_glyphs(
    context: &mut ScaleContext,
    font: &parley::FontData,
    coords: &[i16],
    keys: &[GlyphKey],
) -> Vec<(GlyphKey, Option<Drawn>)> {
    let font_ref = swash::FontRef::from_index(font.data.as_ref(), font.index as usize);
    let (Some(font_ref), Some(first)) = (font_ref, keys.first()) else {
        return keys.iter().map(|key| (*key, None)).collect();
    };
    let mut scaler = context
        .builder(font_ref)
        .size(first.size as f32 / 4.)
        .hint(true)
        .normalized_coords(coords)
        .build();
    keys.iter()
        .map(|key| {
            let drawn = Render::new(&[Source::Outline])
                .format(Format::Alpha)
                .offset(Vector::new(f32::from(key.subpixel) / 4., 0.))
                .render(&mut scaler, key.glyph as u16)
                .filter(|image| image.placement.width > 0 && image.placement.height > 0)
                .map(|image| Drawn {
                    width: image.placement.width,
                    height: image.placement.height,
                    left: image.placement.left,
                    top: image.placement.top,
                    data: image.data,
                });
            (*key, drawn)
        })
        .collect()
}

/// Loads icons and images, and draws glyphs when there are many, on threads of its own: finding
/// an icon's file, reading and drawing it takes milliseconds, and so does a screenful of new
/// text, which bento's main thread doesn't have in a frame. What's asked for is drawn from the
/// frame after it's there.
struct Loader {
    jobs: mpsc::Sender<Job>,
    done: mpsc::Receiver<Done>,
    /// How many threads there are to do the jobs.
    threads: usize,
    /// Icons and images asked for and not back yet.
    pending: HashSet<ImageKey>,
    /// Loaded, to put in the atlas where it's drawn: `None` for one that can't be loaded.
    loaded: HashMap<ImageKey, Option<Rc<Pixels>>>,
    kept: usize,
    /// Glyphs asked for and not back yet.
    pending_glyphs: HashSet<GlyphKey>,
    /// Glyphs that came back, to put in the atlas with the next frame.
    drawn: Vec<(GlyphKey, Option<Drawn>)>,
    /// Goes up as what was asked for comes in, for what shows it to be drawn again.
    epoch: u64,
}

impl Loader {
    fn new() -> Self {
        let (jobs, work) = mpsc::channel::<Job>();
        let (results, done) = mpsc::channel();
        let work = Arc::new(Mutex::new(work));
        let mut threads = 0;
        for _ in 0..LOADERS {
            let (work, results) = (work.clone(), results.clone());
            let spawned = std::thread::Builder::new()
                .name(String::from("scene loader"))
                .spawn(move || {
                    let mut context = ScaleContext::new();
                    loop {
                        // Gone once the renderer is.
                        let Ok(job) = work.lock().unwrap().recv() else {
                            break;
                        };
                        let done = match job {
                            Job::Image(key, theme) => {
                                let pixels = load_image(&key.source, key.size, key.logical, &theme);
                                Done::Image(key, pixels)
                            }
                            Job::Glyphs { font, coords, keys } => {
                                Done::Glyphs(draw_glyphs(&mut context, &font, &coords, &keys))
                            }
                        };
                        if results.send(done).is_err() {
                            break;
                        }
                    }
                });
            match spawned {
                Ok(_) => threads += 1,
                Err(err) => warn!("error starting a thread to load for the scene: {err:?}"),
            }
        }
        Self {
            jobs,
            done,
            threads,
            pending: HashSet::new(),
            loaded: HashMap::new(),
            kept: 0,
            pending_glyphs: HashSet::new(),
            drawn: Vec::new(),
            epoch: 0,
        }
    }

    /// Takes in what the threads did, and says whether anything came.
    fn poll(&mut self) -> bool {
        let mut came = false;
        while let Ok(done) = self.done.try_recv() {
            self.take(done);
            came = true;
        }
        came
    }

    fn take(&mut self, done: Done) {
        self.epoch += 1;
        match done {
            Done::Image(key, pixels) => {
                if !self.pending.remove(&key) {
                    // Asked for with another icon theme, which has changed since.
                    return;
                }
                if self.kept > KEPT_PIXELS {
                    self.loaded.clear();
                    self.kept = 0;
                }
                self.kept += pixels.as_ref().map_or(0, |(data, ..)| data.len());
                self.loaded.insert(key, pixels.map(Rc::new));
            }
            Done::Glyphs(glyphs) => {
                for (key, _) in &glyphs {
                    self.pending_glyphs.remove(key);
                }
                self.drawn.extend(glyphs);
            }
        }
    }
}

struct Buffer {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut u8,
}

/// An image the scene is drawn into, shared with bento's compositing as a dmabuf.
pub struct Target {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    pub size: (u32, u32),
    pub dmabuf: Dmabuf,
}

pub struct Renderer {
    device: ash::Device,
    queue: vk::Queue,
    queue_family: u32,
    memory_types: vk::PhysicalDeviceMemoryProperties,
    memory_fd: ash::khr::external_memory_fd::Device,
    modifiers: ash::ext::image_drm_format_modifier::Device,
    /// The modifiers the renderer can draw into and bento's compositing can read.
    allowed: Vec<u64>,
    pool: vk::CommandPool,
    commands: vk::CommandBuffer,
    fence: vk::Fence,
    set_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    sampler: vk::Sampler,
    items: Buffer,
    staging: Buffer,
    atlas: vk::Image,
    atlas_memory: vk::DeviceMemory,
    atlas_view: vk::ImageView,
    atlas_ready: bool,
    /// Icons and images, in colour, premultiplied.
    images: ImageAtlas,
    /// The icon theme icons are looked up in.
    icon_theme: String,
    loader: Loader,
    glyphs: HashMap<GlyphKey, Option<Glyph>>,
    /// The atlas's shelves: where the next glyph goes, and how tall this shelf is.
    shelf: [u32; 3],
    uploads: Vec<(usize, [u32; 4])>,
    staged: usize,
    /// How many more glyphs this frame draws itself.
    sync_glyphs: usize,
    scaler: ScaleContext,
    _instance: Instance,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("scene::vk::Renderer")
    }
}

fn find_memory(
    props: &vk::PhysicalDeviceMemoryProperties,
    bits: u32,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..props.memory_type_count).find(|&i| {
        bits & (1 << i) != 0
            && props.memory_types[i as usize]
                .property_flags
                .contains(flags)
    })
}

impl Renderer {
    /// A renderer on the GPU with `node`, drawing what `formats`, bento's compositing's, can read.
    pub fn new(node: Option<DrmNode>, formats: &[DrmFormat]) -> anyhow::Result<Self> {
        let instance = Instance::new(Version::VERSION_1_3, None).context("no Vulkan instance")?;
        let phd = PhysicalDevice::enumerate(&instance)?
            .filter(|phd| phd.api_version() >= Version::VERSION_1_3)
            .find(|phd| match node {
                Some(node) => {
                    phd.render_node().ok().flatten() == Some(node)
                        || phd.primary_node().ok().flatten() == Some(node)
                }
                None => true,
            })
            .ok_or_else(|| anyhow!("no Vulkan 1.3 device for {node:?}"))?;
        let ash_instance = instance.handle().clone();

        let allowed: Vec<u64> = phd
            .get_format_modifier_properties(vk::Format::B8G8R8A8_UNORM)
            .map_err(|err| anyhow!("{err:?}"))?
            .into_iter()
            .filter(|m| {
                m.drm_format_modifier_plane_count == 1
                    && m.drm_format_modifier_tiling_features
                        .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
            })
            .map(|m| m.drm_format_modifier)
            .filter(|m| {
                formats
                    .iter()
                    .any(|f| f.code == Fourcc::Argb8888 && u64::from(f.modifier) == *m)
            })
            .collect();
        if allowed.is_empty() {
            bail!("no modifier both Vulkan and bento's compositing take");
        }

        let queue_family =
            unsafe { ash_instance.get_physical_device_queue_family_properties(phd.handle()) }
                .iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .ok_or_else(|| anyhow!("no graphics queue"))? as u32;

        let extensions: [&CStr; 4] = [
            ash::khr::external_memory_fd::NAME,
            ash::ext::external_memory_dma_buf::NAME,
            ash::ext::image_drm_format_modifier::NAME,
            ash::ext::queue_family_foreign::NAME,
        ];
        let extension_ptrs: Vec<_> = extensions.iter().map(|e| e.as_ptr()).collect();
        let priorities = [1.0f32];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities)];
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extension_ptrs)
            .push_next(&mut features13);
        let device = unsafe { ash_instance.create_device(phd.handle(), &device_info, None)? };
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let memory_types =
            unsafe { ash_instance.get_physical_device_memory_properties(phd.handle()) };
        let memory_fd = ash::khr::external_memory_fd::Device::new(&ash_instance, &device);
        let modifiers = ash::ext::image_drm_format_modifier::Device::new(&ash_instance, &device);

        unsafe {
            let pool = device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let commands = device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )?[0];
            let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;

            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(2)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(3)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            ];
            let set_layout = device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let sizes = [
                vk::DescriptorPoolSize::default()
                    .ty(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1),
                vk::DescriptorPoolSize::default()
                    .ty(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(2),
                vk::DescriptorPoolSize::default()
                    .ty(vk::DescriptorType::SAMPLER)
                    .descriptor_count(1),
            ];
            let descriptor_pool = device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            let set_layouts = [set_layout];
            let set = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(descriptor_pool)
                    .set_layouts(&set_layouts),
            )?[0];

            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .size(16)];
            let layout = device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&push),
                None,
            )?;
            let pipeline = create_pipeline(&device, layout)?;
            let sampler = device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;

            let host =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let items = create_buffer(
                &device,
                &memory_types,
                (MAX_ITEMS * ITEM_SIZE) as u64,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                host,
            )?;
            let staging = create_buffer(
                &device,
                &memory_types,
                STAGING_SIZE as u64,
                vk::BufferUsageFlags::TRANSFER_SRC,
                host,
            )?;

            let (atlas, atlas_memory, atlas_view) =
                create_atlas(&device, &memory_types, vk::Format::R8_UNORM)?;
            let (image, memory, view) =
                create_atlas(&device, &memory_types, vk::Format::R8G8B8A8_UNORM)?;
            let images = ImageAtlas {
                image,
                memory,
                view,
                ready: false,
                placed: HashMap::new(),
                shelf: [0, 0, 0],
                uploads: Vec::new(),
            };

            let buffer_info = [vk::DescriptorBufferInfo::default()
                .buffer(items.buffer)
                .range(vk::WHOLE_SIZE)];
            let image_info = [vk::DescriptorImageInfo::default()
                .image_view(atlas_view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let sampler_info = [vk::DescriptorImageInfo::default().sampler(sampler)];
            let images_info = [vk::DescriptorImageInfo::default()
                .image_view(images.view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            device.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&buffer_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&image_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(2)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&sampler_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(3)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&images_info),
                ],
                &[],
            );

            Ok(Self {
                device,
                queue,
                queue_family,
                memory_types,
                memory_fd,
                modifiers,
                allowed,
                pool,
                commands,
                fence,
                set_layout,
                descriptor_pool,
                set,
                layout,
                pipeline,
                sampler,
                items,
                staging,
                atlas,
                atlas_memory,
                atlas_view,
                atlas_ready: false,
                images,
                icon_theme: String::from("hicolor"),
                glyphs: HashMap::new(),
                shelf: [0, 0, 0],
                uploads: Vec::new(),
                staged: 0,
                sync_glyphs: SYNC_GLYPHS,
                scaler: ScaleContext::new(),
                loader: Loader::new(),
                _instance: instance,
            })
        }
    }

    /// An image `size` big, in physical pixels, to draw into.
    pub fn create_target(&self, size: (u32, u32)) -> anyhow::Result<Target> {
        let device = &self.device;
        unsafe {
            let mut list = vk::ImageDrmFormatModifierListCreateInfoEXT::default()
                .drm_format_modifiers(&self.allowed);
            let mut external = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let image = device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk::Format::B8G8R8A8_UNORM)
                    .extent(vk::Extent3D {
                        width: size.0,
                        height: size.1,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                    .usage(
                        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
                    )
                    .push_next(&mut list)
                    .push_next(&mut external),
                None,
            )?;
            let req = device.get_image_memory_requirements(image);
            let mut export = vk::ExportMemoryAllocateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let memory = device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(
                        find_memory(
                            &self.memory_types,
                            req.memory_type_bits,
                            vk::MemoryPropertyFlags::DEVICE_LOCAL,
                        )
                        .ok_or_else(|| anyhow!("no memory for a target"))?,
                    )
                    .push_next(&mut export)
                    .push_next(&mut dedicated),
                None,
            )?;
            device.bind_image_memory(image, memory, 0)?;

            let mut props = vk::ImageDrmFormatModifierPropertiesEXT::default();
            self.modifiers
                .get_image_drm_format_modifier_properties(image, &mut props)?;
            let layout = device.get_image_subresource_layout(
                image,
                vk::ImageSubresource::default()
                    .aspect_mask(vk::ImageAspectFlags::MEMORY_PLANE_0_EXT),
            );
            let fd = self.memory_fd.get_memory_fd(
                &vk::MemoryGetFdInfoKHR::default()
                    .memory(memory)
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
            )?;
            let fd = OwnedFd::from_raw_fd(fd);
            let mut builder = Dmabuf::builder(
                (size.0 as i32, size.1 as i32),
                Fourcc::Argb8888,
                Modifier::from(props.drm_format_modifier),
                DmabufFlags::empty(),
            );
            builder.add_plane(fd, layout.offset as u32, layout.row_pitch as u32);
            let dmabuf = builder
                .build()
                .ok_or_else(|| anyhow!("couldn't share a target"))?;

            let view = device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::B8G8R8A8_UNORM)
                    .subresource_range(color_range()),
                None,
            )?;
            Ok(Target {
                image,
                memory,
                view,
                size,
                dmabuf,
            })
        }
    }

    pub fn destroy_target(&self, target: Target) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_image_view(target.view, None);
            self.device.destroy_image(target.image, None);
            self.device.free_memory(target.memory, None);
        }
    }

    /// Where a glyph is in the atlas, rasterizing it if it isn't yet, or `None` for one with
    /// nothing to draw.
    /// Sets the icon theme icons are looked up in.
    pub fn set_icon_theme(&mut self, theme: &str) {
        if self.icon_theme != theme {
            self.icon_theme = String::from(theme);
            self.images.placed.clear();
            self.images.shelf = [0, 0, 0];
            self.images.ready = false;
            self.loader.pending.clear();
            self.loader.loaded.clear();
            self.loader.kept = 0;
            // What shows icons is drawn again, with the new theme's.
            self.loader.epoch += 1;
        }
    }

    /// Takes in the icons, images and glyphs done since, and says whether any came: what shows
    /// them is to be drawn again.
    pub fn poll(&mut self) -> bool {
        self.loader.poll()
    }

    /// Whether icons, images or glyphs that were asked for are still on their way.
    pub fn loading(&self) -> bool {
        !self.loader.pending.is_empty()
            || !self.loader.pending_glyphs.is_empty()
            || !self.loader.drawn.is_empty()
    }

    /// Goes up as what was loading comes in.
    pub fn epoch(&self) -> u64 {
        self.loader.epoch
    }

    /// Asks for an icon or image to be loaded ahead of its first use, at `size` physical pixels,
    /// shown `logical` logical pixels large.
    pub fn preload(&mut self, source: ImageSource, size: u32, logical: u32) {
        let key = ImageKey {
            source,
            size,
            logical,
        };
        if !self.loader.loaded.contains_key(&key) && self.loader.pending.insert(key.clone()) {
            let job = Job::Image(key, self.icon_theme.clone());
            let _ = self.loader.jobs.send(job);
        }
    }

    /// Where an icon or image is in its atlas with its room around it, and its own size. One
    /// that isn't loaded is asked for, and is `None` until it's there, as is one that can't be
    /// loaded.
    fn image(&mut self, key: ImageKey) -> Option<([u32; 4], [u32; 2])> {
        if let Some(placed) = self.images.placed.get(&key) {
            return placed.map(|at| (at, [at[2] - 2 * IMAGE_PAD, at[3] - 2 * IMAGE_PAD]));
        }
        let Some(loaded) = self.loader.loaded.get(&key) else {
            if self.loader.pending.insert(key.clone()) {
                let job = Job::Image(key, self.icon_theme.clone());
                let _ = self.loader.jobs.send(job);
            }
            return None;
        };
        let placed = match loaded.clone() {
            Some(pixels) => {
                let (data, w, h) = &*pixels;
                let (w, h) = (*w, *h);
                let (slot_w, slot_h) = (w + 2 * IMAGE_PAD, h + 2 * IMAGE_PAD);
                let [mut x, mut y, mut shelf_h] = self.images.shelf;
                if x + slot_w > ATLAS_SIZE {
                    x = 0;
                    y += shelf_h;
                    shelf_h = 0;
                }
                // Copies of four-byte pixels start on four bytes.
                let offset = self.staged.next_multiple_of(4);
                if offset + data.len() > STAGING_SIZE {
                    // No room in this frame's uploads: it's there in the next.
                    self.loader.epoch += 1;
                    return None;
                }
                if y + slot_h > ATLAS_SIZE {
                    None
                } else {
                    self.images.shelf = [x + slot_w, y, shelf_h.max(slot_h)];
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            data.as_ptr(),
                            self.staging.mapped.add(offset),
                            data.len(),
                        );
                    }
                    self.images
                        .uploads
                        .push((offset, [x + IMAGE_PAD, y + IMAGE_PAD, w, h]));
                    self.staged = offset + data.len();
                    Some([x, y, slot_w, slot_h])
                }
            }
            None => None,
        };
        self.images.placed.insert(key, placed);
        placed.map(|at| (at, [at[2] - 2 * IMAGE_PAD, at[3] - 2 * IMAGE_PAD]))
    }

    /// Sees to it that the glyphs `keys`, one run's, of one font at one size, get into the
    /// atlas: a few are drawn right away, and more than this frame has time for are drawn on
    /// other threads, and show from the frame after they're done.
    fn want_glyphs(&mut self, font: &parley::FontData, coords: &[i16], keys: &[GlyphKey]) {
        let mut missing: Vec<GlyphKey> = Vec::new();
        for key in keys {
            let known = self.glyphs.contains_key(key) || self.loader.pending_glyphs.contains(key);
            if !known && !missing.contains(key) {
                missing.push(*key);
            }
        }
        if missing.is_empty() {
            return;
        }
        if missing.len() > self.sync_glyphs && self.loader.threads > 0 {
            for batch in missing.chunks(GLYPH_BATCH) {
                self.loader.pending_glyphs.extend(batch.iter().copied());
                let _ = self.loader.jobs.send(Job::Glyphs {
                    font: font.clone(),
                    coords: coords.to_vec(),
                    keys: batch.to_vec(),
                });
            }
            return;
        }
        self.sync_glyphs = self.sync_glyphs.saturating_sub(missing.len());
        for (key, drawn) in draw_glyphs(&mut self.scaler, font, coords, &missing) {
            self.place_glyph(key, drawn);
        }
    }

    /// Puts a drawn glyph in the atlas, or notes that there's nothing to draw for it.
    fn place_glyph(&mut self, key: GlyphKey, drawn: Option<Drawn>) {
        let placed = drawn.and_then(|drawn| {
            let (w, h) = (drawn.width, drawn.height);
            // The next place on the shelf, or a new shelf.
            let (slot_w, slot_h) = (w + 2 * GLYPH_PAD, h + 2 * GLYPH_PAD);
            let [mut x, mut y, mut shelf_h] = self.shelf;
            if x + slot_w > ATLAS_SIZE {
                x = 0;
                y += shelf_h;
                shelf_h = 0;
            }
            if y + slot_h > ATLAS_SIZE || self.staged + drawn.data.len() > STAGING_SIZE {
                // Full: it's drawn again from scratch next time.
                return None;
            }
            self.shelf = [x + slot_w, y, shelf_h.max(slot_h)];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    drawn.data.as_ptr(),
                    self.staging.mapped.add(self.staged),
                    drawn.data.len(),
                );
            }
            self.uploads
                .push((self.staged, [x + GLYPH_PAD, y + GLYPH_PAD, w, h]));
            self.staged += drawn.data.len();
            // The glyph with its padding.
            Some(Glyph {
                at: [x, y, slot_w, slot_h],
                left: drawn.left - GLYPH_PAD as i32,
                top: drawn.top + GLYPH_PAD as i32,
            })
        });
        self.glyphs.insert(key, placed);
    }

    /// Draws `items` into `target`, at `scale`, and waits until it's drawn.
    pub fn render(&mut self, target: &Target, items: &[Item], scale: f32) -> anyhow::Result<()> {
        if self.glyphs.len() > 8192 || self.shelf[1] + 64 > ATLAS_SIZE {
            self.glyphs.clear();
            self.shelf = [0, 0, 0];
            // Cleared, so old glyphs don't show in the new ones' padding.
            self.atlas_ready = false;
        }
        if self.images.placed.len() > 1024 || self.images.shelf[1] + 256 > ATLAS_SIZE {
            self.images.placed.clear();
            self.images.shelf = [0, 0, 0];
            self.images.ready = false;
        }
        self.loader.poll();
        for (key, drawn) in std::mem::take(&mut self.loader.drawn) {
            self.place_glyph(key, drawn);
        }
        self.sync_glyphs = SYNC_GLYPHS;

        let mut gpu: Vec<GpuItem> = Vec::with_capacity(items.len());
        let no_clip = ([0., 0., -1., -1.], [0.; 4]);
        let premul = |c: [f32; 4]| [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
        for item in items {
            match item {
                Item::Shape {
                    rect,
                    radii,
                    material,
                    fill,
                    border,
                    opacity,
                    blur,
                    clip,
                } => {
                    // A material's tint is drawn over what bento draws of the material.
                    let _ = material;
                    let (clip_rect, clip_radii) = clip.map_or(no_clip, |c| (c.rect, c.radii));
                    gpu.push(GpuItem {
                        rect: *rect,
                        radii: *radii,
                        fill: premul(*fill),
                        border_color: premul(border.1),
                        clip_rect,
                        clip_radii,
                        uv: [0.; 4],
                        params: [0., border.0, *opacity, *blur],
                    });
                }
                Item::Image {
                    rect,
                    source,
                    color,
                    opacity,
                    scale: by,
                    blur,
                    clip,
                } => {
                    let (clip_rect, clip_radii) = clip.map_or(no_clip, |c| (c.rect, c.radii));
                    // Drawn once at its own size and scaled with what it's in, not drawn again
                    // at every size it passes through.
                    let by = by.max(1e-3);
                    let size = (rect[2].max(rect[3]) / by * scale).round().max(1.) as u32;
                    let key = ImageKey {
                        source: source.clone(),
                        size,
                        logical: (rect[2].max(rect[3]) / by).round().max(1.) as u32,
                    };
                    let Some((at, [w, h])) = self.image(key) else {
                        continue;
                    };
                    // Fitted in the middle of its node, with its room around it.
                    let (w, h) = (w as f32 * by / scale, h as f32 * by / scale);
                    let pad = IMAGE_PAD as f32 * by / scale;
                    let x = rect[0] + (rect[2] - w) / 2. - pad;
                    let y = rect[1] + (rect[3] - h) / 2. - pad;
                    let atlas = ATLAS_SIZE as f32;
                    gpu.push(GpuItem {
                        rect: [x, y, w + 2. * pad, h + 2. * pad],
                        radii: [0.; 4],
                        fill: premul(*color),
                        border_color: [0.; 4],
                        clip_rect,
                        clip_radii,
                        uv: [
                            at[0] as f32 / atlas,
                            at[1] as f32 / atlas,
                            (at[0] + at[2]) as f32 / atlas,
                            (at[1] + at[3]) as f32 / atlas,
                        ],
                        params: [
                            if source.is_symbolic() { 3. } else { 2. },
                            0.,
                            *opacity,
                            *blur,
                        ],
                    });
                }
                Item::Text {
                    origin,
                    laid,
                    color,
                    opacity,
                    scale: by,
                    still,
                    blur,
                    clip,
                } => {
                    let (clip_rect, clip_radii) = clip.map_or(no_clip, |c| (c.rect, c.radii));
                    // While its scale is at rest, the glyphs sit on whole pixels; while it
                    // changes, they're smoothed.
                    let whole = *still;
                    let by = by.max(1e-3);
                    for run in &laid.runs {
                        let coords = {
                            use std::hash::{Hash, Hasher};
                            let mut hasher = std::collections::hash_map::DefaultHasher::new();
                            run.coords.hash(&mut hasher);
                            hasher.finish()
                        };
                        // At rest it's drawn at the size it shows at. While it grows or shrinks
                        // it's drawn at one of a few sizes and made smaller, never larger, which
                        // would blur it: at its own size below it, and above it at a size from a
                        // ladder of a quarter more each step. Drawing it at every size it passes
                        // would take longer than the frames it passes them in.
                        let shown = run.size * by * scale;
                        let drawn = if *still {
                            (shown * 4.).round() / 4.
                        } else if by <= 1. {
                            run.size * scale
                        } else {
                            let steps = (by.ln() / SIZE_STEP.ln()).ceil();
                            run.size * scale * SIZE_STEP.powf(steps)
                        };
                        let drawn = drawn.max(0.25);
                        let stretch = shown / drawn;
                        let placed: Vec<(GlyphKey, f32, f32)> = run
                            .glyphs
                            .iter()
                            .map(|&(glyph, x, y)| {
                                let px = (origin[0] + x * by) * scale;
                                let py = (origin[1] + y * by) * scale;
                                let py = if whole { py.round() } else { py };
                                let key = GlyphKey {
                                    font: run.font.data.id(),
                                    index: run.font.index,
                                    glyph,
                                    size: (drawn * 4.).round() as u32,
                                    subpixel: ((px.fract() * 4.).floor() as u8).min(3),
                                    coords,
                                };
                                (key, px, py)
                            })
                            .collect();
                        let keys: Vec<GlyphKey> = placed.iter().map(|(key, ..)| *key).collect();
                        self.want_glyphs(&run.font, &run.coords, &keys);
                        for (key, px, py) in placed {
                            let Some(Some(g)) = self.glyphs.get(&key).copied() else {
                                continue;
                            };
                            let gx = if whole { px.floor() } else { px } + g.left as f32 * stretch;
                            let gy = py - g.top as f32 * stretch;
                            let atlas = ATLAS_SIZE as f32;
                            gpu.push(GpuItem {
                                rect: [
                                    gx / scale,
                                    gy / scale,
                                    g.at[2] as f32 * stretch / scale,
                                    g.at[3] as f32 * stretch / scale,
                                ],
                                radii: [0.; 4],
                                fill: premul(*color),
                                border_color: [0.; 4],
                                clip_rect,
                                clip_radii,
                                uv: [
                                    g.at[0] as f32 / atlas,
                                    g.at[1] as f32 / atlas,
                                    (g.at[0] + g.at[2]) as f32 / atlas,
                                    (g.at[1] + g.at[3]) as f32 / atlas,
                                ],
                                params: [1., 0., *opacity, *blur],
                            });
                        }
                    }
                }
            }
        }
        gpu.truncate(MAX_ITEMS);
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytemuck::cast_slice::<GpuItem, u8>(&gpu).as_ptr(),
                self.items.mapped,
                gpu.len() * ITEM_SIZE,
            );
        }

        let device = &self.device;
        let cmd = self.commands;
        unsafe {
            device.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;

            // New glyphs into the atlas.
            if !self.uploads.is_empty() || !self.atlas_ready {
                let old = if self.atlas_ready {
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                } else {
                    vk::ImageLayout::UNDEFINED
                };
                barrier(
                    device,
                    cmd,
                    self.atlas,
                    old,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    None,
                );
                if old == vk::ImageLayout::UNDEFINED {
                    device.cmd_clear_color_image(
                        cmd,
                        self.atlas,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &vk::ClearColorValue { float32: [0.; 4] },
                        &[color_range()],
                    );
                    barrier(
                        device,
                        cmd,
                        self.atlas,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        None,
                    );
                }
                let regions: Vec<_> = self
                    .uploads
                    .iter()
                    .map(|(offset, [x, y, w, h])| {
                        vk::BufferImageCopy::default()
                            .buffer_offset(*offset as u64)
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .layer_count(1),
                            )
                            .image_offset(vk::Offset3D {
                                x: *x as i32,
                                y: *y as i32,
                                z: 0,
                            })
                            .image_extent(vk::Extent3D {
                                width: *w,
                                height: *h,
                                depth: 1,
                            })
                    })
                    .collect();
                if !regions.is_empty() {
                    device.cmd_copy_buffer_to_image(
                        cmd,
                        self.staging.buffer,
                        self.atlas,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &regions,
                    );
                }
                barrier(
                    device,
                    cmd,
                    self.atlas,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    None,
                );
                self.atlas_ready = true;
            }

            // New icons and images into theirs.
            if !self.images.uploads.is_empty() || !self.images.ready {
                record_uploads(
                    device,
                    cmd,
                    self.images.image,
                    self.images.ready,
                    self.staging.buffer,
                    &self.images.uploads,
                );
                self.images.ready = true;
            }

            // Taken from bento's compositing, which may still be reading the last frame.
            barrier(
                device,
                cmd,
                target.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                Some((vk::QUEUE_FAMILY_FOREIGN_EXT, self.queue_family)),
            );
            let attachments = [vk::RenderingAttachmentInfo::default()
                .image_view(target.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue {
                        float32: [0., 0., 0., 0.],
                    },
                })];
            let area = vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: vk::Extent2D {
                    width: target.size.0,
                    height: target.size.1,
                },
            };
            device.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&attachments),
            );
            device.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.,
                    y: 0.,
                    width: target.size.0 as f32,
                    height: target.size.1 as f32,
                    min_depth: 0.,
                    max_depth: 1.,
                }],
            );
            device.cmd_set_scissor(cmd, 0, &[area]);
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[self.set],
                &[],
            );
            let frame = [
                target.size.0 as f32 / scale,
                target.size.1 as f32 / scale,
                scale,
                0.,
            ];
            device.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                bytemuck::cast_slice(&frame),
            );
            if !gpu.is_empty() {
                device.cmd_draw(cmd, 6, gpu.len() as u32, 0, 0);
            }
            device.cmd_end_rendering(cmd);
            // Handed to bento's compositing.
            barrier(
                device,
                cmd,
                target.image,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::GENERAL,
                Some((self.queue_family, vk::QUEUE_FAMILY_FOREIGN_EXT)),
            );
            device.end_command_buffer(cmd)?;

            let buffers = [cmd];
            device.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&buffers)],
                self.fence,
            )?;
            device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            device.reset_fences(&[self.fence])?;
        }
        self.uploads.clear();
        self.images.uploads.clear();
        self.staged = 0;
        Ok(())
    }
}

#[cfg(test)]
impl Renderer {
    /// Waits for the icons, images and glyphs asked for to be there.
    pub(super) fn wait_for_loads(&mut self) {
        while !self.loader.pending.is_empty() || !self.loader.pending_glyphs.is_empty() {
            let Ok(done) = self.loader.done.recv() else {
                break;
            };
            self.loader.take(done);
        }
    }

    /// How many glyphs and images are drawn and kept, for tests to see what a frame added.
    pub(super) fn kept(&self) -> (usize, usize) {
        (self.glyphs.len(), self.images.placed.len())
    }

    /// What `target` holds, as rows of BGRA pixels.
    pub(super) fn read_back(&self, target: &Target) -> anyhow::Result<Vec<u8>> {
        let (w, h) = target.size;
        let size = u64::from(w * h * 4);
        let device = &self.device;
        unsafe {
            let buffer = create_buffer(
                device,
                &self.memory_types,
                size,
                vk::BufferUsageFlags::TRANSFER_DST,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            let cmd = self.commands;
            device.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
            barrier(
                device,
                cmd,
                target.image,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                Some((vk::QUEUE_FAMILY_FOREIGN_EXT, self.queue_family)),
            );
            device.cmd_copy_image_to_buffer(
                cmd,
                target.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer.buffer,
                &[vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width: w,
                        height: h,
                        depth: 1,
                    })],
            );
            device.end_command_buffer(cmd)?;
            let buffers = [cmd];
            device.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&buffers)],
                self.fence,
            )?;
            device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            device.reset_fences(&[self.fence])?;
            let pixels = std::slice::from_raw_parts(buffer.mapped, size as usize).to_vec();
            device.destroy_buffer(buffer.buffer, None);
            device.free_memory(buffer.memory, None);
            Ok(pixels)
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let d = &self.device;
            let _ = d.device_wait_idle();
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.descriptor_pool, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_image_view(self.atlas_view, None);
            d.destroy_image(self.atlas, None);
            d.free_memory(self.atlas_memory, None);
            d.destroy_image_view(self.images.view, None);
            d.destroy_image(self.images.image, None);
            d.free_memory(self.images.memory, None);
            for buffer in [&self.items, &self.staging] {
                d.destroy_buffer(buffer.buffer, None);
                d.free_memory(buffer.memory, None);
            }
            d.destroy_fence(self.fence, None);
            d.destroy_command_pool(self.pool, None);
            d.destroy_device(None);
        }
    }
}

/// Copies `uploads`, each an offset in `staging` and where it goes, into `atlas`, cleared first if
/// it isn't `ready` yet, and leaves it for the shader to read.
unsafe fn record_uploads(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    atlas: vk::Image,
    ready: bool,
    staging: vk::Buffer,
    uploads: &[(usize, [u32; 4])],
) {
    unsafe {
        let old = if ready {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        } else {
            vk::ImageLayout::UNDEFINED
        };
        barrier(
            device,
            cmd,
            atlas,
            old,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            None,
        );
        if !ready {
            device.cmd_clear_color_image(
                cmd,
                atlas,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue { float32: [0.; 4] },
                &[color_range()],
            );
            barrier(
                device,
                cmd,
                atlas,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                None,
            );
        }
        let regions: Vec<_> = uploads
            .iter()
            .map(|(offset, [x, y, w, h])| {
                vk::BufferImageCopy::default()
                    .buffer_offset(*offset as u64)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_offset(vk::Offset3D {
                        x: *x as i32,
                        y: *y as i32,
                        z: 0,
                    })
                    .image_extent(vk::Extent3D {
                        width: *w,
                        height: *h,
                        depth: 1,
                    })
            })
            .collect();
        if !regions.is_empty() {
            device.cmd_copy_buffer_to_image(
                cmd,
                staging,
                atlas,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &regions,
            );
        }
        barrier(
            device,
            cmd,
            atlas,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            None,
        );
    }
}

/// An image for an atlas, `ATLAS_SIZE` square, of `format`.
unsafe fn create_atlas(
    device: &ash::Device,
    memory_types: &vk::PhysicalDeviceMemoryProperties,
    format: vk::Format,
) -> anyhow::Result<(vk::Image, vk::DeviceMemory, vk::ImageView)> {
    unsafe {
        let image = device.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST),
            None,
        )?;
        let req = device.get_image_memory_requirements(image);
        let memory = device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(
                    find_memory(
                        memory_types,
                        req.memory_type_bits,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    )
                    .ok_or_else(|| anyhow!("no memory for an atlas"))?,
                ),
            None,
        )?;
        device.bind_image_memory(image, memory, 0)?;
        let view = device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(color_range()),
            None,
        )?;
        Ok((image, memory, view))
    }
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

unsafe fn barrier(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    families: Option<(u32, u32)>,
) {
    let (src, dst) = families.unwrap_or((vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED));
    let barriers = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(src)
        .dst_queue_family_index(dst)
        .image(image)
        .subresource_range(color_range())];
    unsafe {
        device.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&barriers),
        );
    }
}

unsafe fn create_buffer(
    device: &ash::Device,
    memory_types: &vk::PhysicalDeviceMemoryProperties,
    size: u64,
    usage: vk::BufferUsageFlags,
    flags: vk::MemoryPropertyFlags,
) -> anyhow::Result<Buffer> {
    unsafe {
        let buffer = device.create_buffer(
            &vk::BufferCreateInfo::default().size(size).usage(usage),
            None,
        )?;
        let req = device.get_buffer_memory_requirements(buffer);
        let memory = device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(
                    find_memory(memory_types, req.memory_type_bits, flags)
                        .ok_or_else(|| anyhow!("no memory for a buffer"))?,
                ),
            None,
        )?;
        device.bind_buffer_memory(buffer, memory, 0)?;
        let mapped = device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? as *mut u8;
        Ok(Buffer {
            buffer,
            memory,
            mapped,
        })
    }
}

/// The scene's shader, as SPIR-V for one of its entry points.
fn spirv(stage: naga::ShaderStage, entry: &str) -> anyhow::Result<Vec<u32>> {
    let module = naga::front::wgsl::parse_str(SHADER).map_err(|err| anyhow!("{err}"))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::IMMEDIATES,
    )
    .validate(&module)
    .map_err(|err| anyhow!("{err:?}"))?;
    let options = naga::back::spv::Options::default();
    let pipeline = naga::back::spv::PipelineOptions {
        shader_stage: stage,
        entry_point: String::from(entry),
    };
    naga::back::spv::write_vec(&module, &info, &options, Some(&pipeline))
        .map_err(|err| anyhow!("{err}"))
}

unsafe fn create_pipeline(
    device: &ash::Device,
    layout: vk::PipelineLayout,
) -> anyhow::Result<vk::Pipeline> {
    unsafe {
        let vs = spirv(naga::ShaderStage::Vertex, "vs")?;
        let fs = spirv(naga::ShaderStage::Fragment, "fs")?;
        let vs =
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vs), None)?;
        let fs =
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&fs), None)?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vs)
                .name(c"vs"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fs)
                .name(c"fs"),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
        let formats = [vk::Format::B8G8R8A8_UNORM];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering);
        let pipeline = device
            .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
            .map_err(|(_, err)| err)?[0];
        device.destroy_shader_module(vs, None);
        device.destroy_shader_module(fs, None);
        Ok(pipeline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shader_compiles() {
        spirv(naga::ShaderStage::Vertex, "vs").unwrap();
        spirv(naga::ShaderStage::Fragment, "fs").unwrap();
    }

    /// Draws a bar along the top offscreen, on the machine's GPU, and reads it back: it has to
    /// be along the top. It needs a GPU, so it's run by hand.
    #[test]
    #[ignore]
    fn the_top_is_at_the_top() {
        let formats = [DrmFormat {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }];
        let mut renderer = Renderer::new(None, &formats).unwrap();
        let target = renderer.create_target((64, 64)).unwrap();
        let bar = Item::Shape {
            rect: [0., 0., 64., 16.],
            radii: [0.; 4],
            material: super::super::Material::None,
            fill: [1., 0., 0., 1.],
            border: (0., [0.; 4]),
            opacity: 1.,
            blur: 0.,
            clip: None,
        };
        renderer.render(&target, &[bar], 1.).unwrap();

        let pixels = renderer.read_back(&target).unwrap();
        // BGRA: alpha is the fourth byte.
        let alpha = |row: usize| pixels[(row * 64 + 32) * 4 + 3];
        let alpha = (alpha(4), alpha(60));
        assert_eq!(alpha, (255, 0), "(top, bottom)");
        renderer.destroy_target(target);
    }

    #[test]
    fn the_shells_own_icons_load_whatever_the_icon_theme() {
        for (name, _) in ICONS {
            let source = ImageSource::Icon(String::from(*name));
            let (data, width, height) = load_image(&source, 32, 32, "no-such-theme").unwrap();
            assert_eq!((width, height), (32, 32), "{name}");
            let drawn = data.chunks_exact(4).filter(|px| px[3] > 200).count();
            assert!(drawn > 50, "{name} has {drawn} pixels drawn");
        }
        assert!(ICONS
            .iter()
            .any(|(name, _)| *name == "ph-cards-three-symbolic"));
    }

    /// Draws a symbolic icon from the icon theme in red, on the machine's GPU, and reads it back.
    #[test]
    #[ignore]
    fn it_draws_a_symbolic_icon_in_its_colour() {
        let formats = [DrmFormat {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }];
        let mut renderer = Renderer::new(None, &formats).unwrap();
        renderer.set_icon_theme("Adwaita");
        let target = renderer.create_target((64, 64)).unwrap();
        let icon = Item::Image {
            rect: [16., 16., 32., 32.],
            source: ImageSource::Icon(String::from("folder-symbolic")),
            color: [1., 0., 0., 1.],
            opacity: 1.,
            scale: 1.,
            blur: 0.,
            clip: None,
        };
        // It's loaded on another thread, and drawn once it's there.
        renderer
            .render(&target, std::slice::from_ref(&icon), 1.)
            .unwrap();
        assert!(renderer.loading());
        renderer.wait_for_loads();
        assert!(!renderer.loading());
        renderer.render(&target, &[icon], 1.).unwrap();
        let pixels = renderer.read_back(&target).unwrap();
        // BGRA: red is the third byte.
        let red = pixels
            .chunks_exact(4)
            .filter(|px| px[2] > 200 && px[3] > 200 && px[1] < 40)
            .count();
        assert!(red > 50, "{red} red pixels");
        renderer.destroy_target(target);
    }

    /// An icon growing or shrinking with what it's in is drawn once, at its own size, and
    /// scaled: drawing it again at every size on the way costs a frame each time.
    #[test]
    #[ignore]
    fn a_scaled_icon_is_drawn_once_at_its_own_size() {
        let formats = [DrmFormat {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }];
        let mut renderer = Renderer::new(None, &formats).unwrap();
        renderer.set_icon_theme("Adwaita");
        let target = renderer.create_target((64, 64)).unwrap();
        for step in 1..=20 {
            let by = step as f32 / 20.;
            let icon = Item::Image {
                rect: [32. - 16. * by, 32. - 16. * by, 32. * by, 32. * by],
                source: ImageSource::Icon(String::from("folder-symbolic")),
                color: [1., 0., 0., 1.],
                opacity: 1.,
                scale: by,
                blur: 0.,
                clip: None,
            };
            renderer.render(&target, &[icon], 1.).unwrap();
            renderer.wait_for_loads();
        }
        assert_eq!(renderer.images.placed.len(), 1);
        assert_eq!(renderer.loader.loaded.len(), 1);
        renderer.destroy_target(target);
    }

    /// Text scaled up is drawn at the size it shows at, so that it's as sharp as text that size,
    /// rather than its own size stretched.
    #[test]
    #[ignore]
    fn scaled_text_is_drawn_at_the_size_it_shows() {
        let formats = [DrmFormat {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }];
        let mut renderer = Renderer::new(None, &formats).unwrap();
        let target = renderer.create_target((256, 128)).unwrap();
        let mut fonts = super::super::text::Fonts::default();
        let laid = fonts.lay_out("12:34", &super::super::text::TextStyle::default(), None);
        let text = Item::Text {
            origin: [8., 8.],
            laid: std::rc::Rc::new(laid),
            color: [1., 1., 1., 1.],
            opacity: 1.,
            scale: 3.,
            still: true,
            blur: 0.,
            clip: None,
        };
        renderer
            .render(&target, std::slice::from_ref(&text), 1.)
            .unwrap();
        let sizes = |renderer: &Renderer| -> std::collections::HashSet<u32> {
            renderer.glyphs.keys().map(|k| k.size).collect()
        };
        // 14 pixels three times, in quarters.
        assert_eq!(sizes(&renderer), [14 * 3 * 4].into_iter().collect());

        // On its way there it's drawn at a few sizes, not at each it passes: from 14 pixels to
        // three times that in sixty frames.
        renderer.glyphs.clear();
        for frame in 0..=60 {
            let Item::Text { laid, .. } = &text else {
                unreachable!()
            };
            let growing = Item::Text {
                origin: [8., 8.],
                laid: laid.clone(),
                color: [1., 1., 1., 1.],
                opacity: 1.,
                scale: 1. + 2. * frame as f32 / 60.,
                still: false,
                blur: 0.,
                clip: None,
            };
            renderer.render(&target, &[growing], 1.).unwrap();
        }
        let passed = sizes(&renderer);
        assert!(passed.len() <= 6, "{passed:?}");
        // Never drawn smaller than it shows, which would blur it.
        assert!(passed.iter().all(|size| *size >= 14 * 4), "{passed:?}");
        assert!(passed.iter().any(|size| *size >= 14 * 3 * 4), "{passed:?}");
        renderer.destroy_target(target);
    }

    /// A lot of new text takes longer to draw than a frame has: the frame that first shows it
    /// draws a few glyphs of it, and the rest come from other threads for the frames after.
    #[test]
    #[ignore]
    fn a_lot_of_new_text_is_drawn_on_other_threads() {
        let formats = [DrmFormat {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }];
        let mut renderer = Renderer::new(None, &formats).unwrap();
        let target = renderer.create_target((1024, 128)).unwrap();
        let mut fonts = super::super::text::Fonts::default();
        let words = "The quick brown fox jumps over the lazy dog, 0123456789 times.";
        let laid = fonts.lay_out(words, &super::super::text::TextStyle::default(), None);
        let text = Item::Text {
            origin: [8., 8.],
            laid: std::rc::Rc::new(laid),
            color: [1., 1., 1., 1.],
            opacity: 1.,
            scale: 1.,
            still: true,
            blur: 0.,
            clip: None,
        };
        renderer
            .render(&target, std::slice::from_ref(&text), 1.)
            .unwrap();
        assert!(
            renderer.kept().0 <= SYNC_GLYPHS,
            "{} glyphs",
            renderer.kept().0
        );
        assert!(renderer.loading());
        let epoch = renderer.epoch();

        renderer.wait_for_loads();
        assert!(
            renderer.epoch() > epoch,
            "what shows it is told to draw again"
        );
        renderer
            .render(&target, std::slice::from_ref(&text), 1.)
            .unwrap();
        assert!(!renderer.loading());
        assert!(renderer.kept().0 > 30, "{} glyphs", renderer.kept().0);
        let lit = renderer
            .read_back(&target)
            .unwrap()
            .chunks_exact(4)
            .filter(|px| px[3] > 128)
            .count();
        assert!(lit > 500, "{lit} pixels of text");

        // A few new glyphs are drawn in the frame that shows them.
        let laid = fonts.lay_out("@#", &super::super::text::TextStyle::default(), None);
        let few = Item::Text {
            origin: [8., 40.],
            laid: std::rc::Rc::new(laid),
            color: [1., 1., 1., 1.],
            opacity: 1.,
            scale: 1.,
            still: true,
            blur: 0.,
            clip: None,
        };
        let before = renderer.kept().0;
        renderer.render(&target, &[few], 1.).unwrap();
        assert_eq!(renderer.kept().0, before + 2);
        assert!(!renderer.loading());
        renderer.destroy_target(target);
    }

    /// Draws bento's own shell offscreen on the machine's GPU. It needs one, so it's run by hand.
    #[test]
    #[ignore]
    fn it_draws_the_shell() {
        let shell = super::super::script::Shell::load(
            &[(String::from("DP-1"), (1920., 1080.))],
            None,
            crate::scene::host::UNIX,
            serde_json::json!({ "gaps": 8 }),
            Default::default(),
        )
        .unwrap();
        let items = {
            let mut scene = shell.scene.borrow_mut();
            scene.lay_out();
            scene.advance(1., Some(1.));
            scene.draw_all("DP-1")
        };
        let modifiers = [Modifier::Linear, Modifier::Invalid]
            .into_iter()
            .chain((0..64).map(|_| Modifier::Invalid));
        let mut formats: Vec<DrmFormat> = modifiers
            .map(|modifier| DrmFormat {
                code: Fourcc::Argb8888,
                modifier,
            })
            .collect();
        // Anything Vulkan offers, as bento's compositing would on this GPU.
        let instance = Instance::new(Version::VERSION_1_3, None).unwrap();
        for phd in PhysicalDevice::enumerate(&instance).unwrap() {
            for m in phd
                .get_format_modifier_properties(vk::Format::B8G8R8A8_UNORM)
                .unwrap_or_default()
            {
                formats.push(DrmFormat {
                    code: Fourcc::Argb8888,
                    modifier: Modifier::from(m.drm_format_modifier),
                });
            }
        }
        let mut renderer = Renderer::new(None, &formats).unwrap();
        let target = renderer.create_target((1920, 1080)).unwrap();
        renderer.render(&target, &items, 1.).unwrap();
        renderer.render(&target, &items, 1.).unwrap();
        renderer.destroy_target(target);
    }
}
