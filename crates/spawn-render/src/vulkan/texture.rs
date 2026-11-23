//! Sampled 2D textures: staging preparation, the shared sampler, the textured
//! mesh descriptor-set layout, and per-texture descriptor sets (ADR-0004,
//! ADR-0015).
//!
//! Every texture owns one descriptor set (`set = 0, binding = 0`, combined
//! image sampler, fragment stage) allocated from a renderer-wide pool with the
//! renderer-wide layout, so it is compatible with every pipeline created with
//! [`crate::TEXTURED_MESH_DESCRIPTOR_BINDINGS`]. Bindless descriptor tables
//! replace this when a renderer feature needs them.

use ash::vk;

use crate::allocator::MemoryDomain;
use crate::error::{RenderError, RenderErrorKind};
use crate::texture::{MipLevel, TextureDescriptor};
use crate::types::SurfaceSize;
use crate::vulkan::device::{DeviceOwner, texture_format_to_vk};
use crate::vulkan::memory::{ImageDesc, VulkanBuffer, VulkanImage, VulkanMemoryAllocator};
use crate::vulkan::vk_error;

/// Most textures resident at once (descriptor pool capacity).
pub(crate) const MAX_TEXTURES: u32 = 4096;

/// Renderer-wide objects shared by every texture and textured pipeline.
pub(crate) struct TextureBindings {
    pub set_layout: vk::DescriptorSetLayout,
    pub pool: vk::DescriptorPool,
    pub sampler: vk::Sampler,
}

impl TextureBindings {
    pub(crate) fn new(device: &DeviceOwner) -> Result<Self, RenderError> {
        let vk_device = &device.device;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let layout_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        // SAFETY: valid device; one plain combined-image-sampler binding.
        let set_layout = unsafe { vk_device.create_descriptor_set_layout(&layout_info, None) }
            .map_err(|result| vk_error("vkCreateDescriptorSetLayout", result))?;
        device.name(set_layout, c"spawn.texture.set_layout");

        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(MAX_TEXTURES)];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
            .max_sets(MAX_TEXTURES)
            .pool_sizes(&pool_sizes);
        // SAFETY: valid device and pool parameters.
        let pool = match unsafe { vk_device.create_descriptor_pool(&pool_info, None) } {
            Ok(pool) => pool,
            Err(result) => {
                // SAFETY: the layout is unused; destroyed once on this error path.
                unsafe { vk_device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(vk_error("vkCreateDescriptorPool", result));
            }
        };
        device.name(pool, c"spawn.texture.pool");

        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::REPEAT)
            .address_mode_v(vk::SamplerAddressMode::REPEAT)
            .address_mode_w(vk::SamplerAddressMode::REPEAT)
            .min_lod(0.0)
            .max_lod(vk::LOD_CLAMP_NONE);
        // SAFETY: valid device; anisotropy stays disabled (feature not required).
        let sampler = match unsafe { vk_device.create_sampler(&sampler_info, None) } {
            Ok(sampler) => sampler,
            Err(result) => {
                // SAFETY: pool and layout are unused; each destroyed once here.
                unsafe {
                    vk_device.destroy_descriptor_pool(pool, None);
                    vk_device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(vk_error("vkCreateSampler", result));
            }
        };
        device.name(sampler, c"spawn.texture.sampler");
        Ok(Self {
            set_layout,
            pool,
            sampler,
        })
    }

    /// Allocates a descriptor set pointing at `view` in `SHADER_READ_ONLY_OPTIMAL`.
    pub(crate) fn allocate_set(
        &self,
        device: &DeviceOwner,
        view: vk::ImageView,
        debug_name: &str,
    ) -> Result<vk::DescriptorSet, RenderError> {
        let layouts = [self.set_layout];
        let allocate = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.pool)
            .set_layouts(&layouts);
        // SAFETY: pool and layout belong to `device`.
        let set = match unsafe { device.device.allocate_descriptor_sets(&allocate) } {
            Ok(sets) => sets.first().copied(),
            Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {
                return Err(RenderError::new(RenderErrorKind::GpuMemoryExhausted)
                    .with_detail(format!("more than {MAX_TEXTURES} textures are resident")));
            }
            Err(result) => return Err(vk_error("vkAllocateDescriptorSets", result)),
        }
        .ok_or_else(|| {
            RenderError::new(RenderErrorKind::VulkanCallFailed)
                .with_detail("vkAllocateDescriptorSets returned no set")
        })?;
        device.name_str(set, debug_name);
        let image_infos = [vk::DescriptorImageInfo::default()
            .sampler(self.sampler)
            .image_view(view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&image_infos)];
        // SAFETY: `set` was just allocated and is not yet used by any command buffer.
        unsafe { device.device.update_descriptor_sets(&writes, &[]) };
        Ok(set)
    }

    /// Destroys the shared objects. The caller ensures the device is idle and
    /// every texture's descriptor set was already freed or retired.
    pub(crate) fn destroy(&mut self, device: &DeviceOwner) {
        // SAFETY: the device is idle; each handle is destroyed once and nulled.
        unsafe {
            if self.sampler != vk::Sampler::null() {
                device.device.destroy_sampler(self.sampler, None);
                self.sampler = vk::Sampler::null();
            }
            if self.pool != vk::DescriptorPool::null() {
                device.device.destroy_descriptor_pool(self.pool, None);
                self.pool = vk::DescriptorPool::null();
            }
            if self.set_layout != vk::DescriptorSetLayout::null() {
                device
                    .device
                    .destroy_descriptor_set_layout(self.set_layout, None);
                self.set_layout = vk::DescriptorSetLayout::null();
            }
        }
    }
}

/// Resident sampled texture stored in the renderer's generational texture pool.
pub(crate) struct UploadedTexture {
    pub image: VulkanImage,
    pub descriptor_set: vk::DescriptorSet,
}

/// Staging buffer and destination image prepared for `vkCmdCopyBufferToImage2`.
pub(crate) struct StagedTextureUpload {
    pub staging_buffer: VulkanBuffer,
    pub image: VulkanImage,
    pub levels: Vec<MipLevel>,
    pub mip_level_count: u32,
}

/// Validates `descriptor` (`REND-0014`) and format support (`REND-0015`),
/// copies the mip chain into a `HOST_VISIBLE | HOST_COHERENT` staging buffer,
/// and allocates the `DEVICE_LOCAL` image. Unwinds on any failure.
#[track_caller]
pub(crate) fn prepare_texture_staging_upload(
    device: &DeviceOwner,
    allocator: &mut VulkanMemoryAllocator,
    descriptor: &TextureDescriptor<'_>,
) -> Result<StagedTextureUpload, RenderError> {
    let levels = descriptor.mip_levels()?;
    if !device.supports_sampled_texture(descriptor.format) {
        let reason = if descriptor.format.is_block_compressed() && !device.texture_compression_bc {
            "the device does not support `textureCompressionBC`"
        } else {
            "the format lacks optimal-tiling SAMPLED_IMAGE, linear filtering or TRANSFER_DST support"
        };
        return Err(
            RenderError::new(RenderErrorKind::UnsupportedTextureFormat).with_detail(format!(
                "texture `{}` ({}): {reason}",
                descriptor.label, descriptor.format
            )),
        );
    }
    if descriptor.width > device.max_image_dimension_2d
        || descriptor.height > device.max_image_dimension_2d
    {
        return Err(
            RenderError::new(RenderErrorKind::InvalidResourceDescriptor).with_detail(format!(
                "texture `{}` extent {}x{} exceeds maxImageDimension2D ({})",
                descriptor.label,
                descriptor.width,
                descriptor.height,
                device.max_image_dimension_2d
            )),
        );
    }
    let total_bytes = descriptor.data.len() as u64;
    let staging_buffer = VulkanBuffer::create(
        device,
        allocator,
        total_bytes,
        vk::BufferUsageFlags::TRANSFER_SRC,
        MemoryDomain::HostVisible,
        &format!("spawn.texture.{}.staging", descriptor.label),
    )?;
    if let Err(error) =
        allocator.write_host_bytes(&staging_buffer.suballocation, 0, descriptor.data)
    {
        let _ = allocator.retire_buffer(device, staging_buffer, u64::MAX, 0);
        return Err(error);
    }
    let image = match VulkanImage::create(
        device,
        allocator,
        &ImageDesc {
            extent: SurfaceSize::new(descriptor.width, descriptor.height),
            mip_levels: descriptor.mip_level_count,
            format: texture_format_to_vk(descriptor.format),
            usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            aspect: vk::ImageAspectFlags::COLOR,
        },
        &format!("spawn.texture.{}", descriptor.label),
    ) {
        Ok(image) => image,
        Err(error) => {
            let _ = allocator.retire_buffer(device, staging_buffer, u64::MAX, 0);
            return Err(error);
        }
    };
    Ok(StagedTextureUpload {
        staging_buffer,
        image,
        levels,
        mip_level_count: descriptor.mip_level_count,
    })
}
