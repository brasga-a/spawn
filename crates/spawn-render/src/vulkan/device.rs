//! GPU enumeration, selection and logical device creation.

use std::ffi::{CStr, CString};

use ash::{ext, khr, vk};

use crate::error::{RenderError, RenderErrorKind};
use crate::selection::{
    DeviceCandidate, DeviceLimits, QueueFamily, RequiredFeatures, decode_version, select_device,
};
use crate::texture::TextureFormat;
use crate::types::{GpuKind, RendererInfo};
use crate::vulkan::instance::InstanceOwner;
use crate::vulkan::surface::SurfaceOwner;
use crate::vulkan::vk_error;

/// Owns the logical device and its single graphics + present queue.
pub(crate) struct DeviceOwner {
    pub device: ash::Device,
    pub physical: vk::PhysicalDevice,
    pub queue: vk::Queue,
    pub queue_family: u32,
    pub swapchain: khr::swapchain::Device,
    pub memory_properties: vk::PhysicalDeviceMemoryProperties,
    pub buffer_image_granularity: u64,
    pub max_image_dimension_2d: u32,
    pub max_push_constants_size: u32,
    pub max_vertex_input_attributes: u32,
    pub max_vertex_input_binding_stride: u32,
    /// Whether `textureCompressionBC` is enabled (optional; needed for BC7 textures).
    pub texture_compression_bc: bool,
    /// Texture formats usable as optimal-tiling `SAMPLED_IMAGE` + `TRANSFER_DST`
    /// with linear filtering, indexed by [`texture_format_index`].
    sampled_texture_formats: [bool; SAMPLED_FORMAT_COUNT],
    debug_utils: Option<ext::debug_utils::Device>,
}

const ALL_TEXTURE_FORMATS: [TextureFormat; 4] = [
    TextureFormat::Rgba8Unorm,
    TextureFormat::Rgba8Srgb,
    TextureFormat::Bc7Unorm,
    TextureFormat::Bc7Srgb,
];
const SAMPLED_FORMAT_COUNT: usize = ALL_TEXTURE_FORMATS.len();

fn texture_format_index(format: TextureFormat) -> usize {
    ALL_TEXTURE_FORMATS
        .iter()
        .position(|candidate| *candidate == format)
        .unwrap_or(usize::MAX)
}

/// Vulkan format of a [`TextureFormat`].
pub(crate) const fn texture_format_to_vk(format: TextureFormat) -> vk::Format {
    match format {
        TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        TextureFormat::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
        TextureFormat::Bc7Unorm => vk::Format::BC7_UNORM_BLOCK,
        TextureFormat::Bc7Srgb => vk::Format::BC7_SRGB_BLOCK,
    }
}

impl DeviceOwner {
    /// Selects a GPU that can present to `surface` and creates the device.
    pub(crate) fn new(
        instance: &InstanceOwner,
        surface: &SurfaceOwner,
    ) -> Result<(Self, RendererInfo), RenderError> {
        // SAFETY: the instance is valid for the duration of the call.
        let physical_devices = unsafe { instance.instance.enumerate_physical_devices() }
            .map_err(|result| vk_error("vkEnumeratePhysicalDevices", result))?;
        let candidates = physical_devices
            .iter()
            .map(|&physical| query_candidate(instance, surface, physical))
            .collect::<Result<Vec<_>, _>>()?;
        let choice = select_device(&candidates).map_err(|rejections| {
            RenderError::new(RenderErrorKind::NoSuitableDevice).with_detail(rejections.join(" | "))
        })?;
        let physical = physical_devices
            .get(choice.candidate)
            .copied()
            .ok_or_else(|| RenderError::new(RenderErrorKind::NoSuitableDevice))?;

        let priorities = [1.0_f32];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(choice.queue_family)
            .queue_priorities(&priorities)];
        let extensions = [khr::swapchain::NAME.as_ptr()];
        let required = RequiredFeatures::ALL;
        let mut features12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(required.timeline_semaphore)
            .descriptor_indexing(required.descriptor_indexing)
            .runtime_descriptor_array(required.runtime_descriptor_array)
            .descriptor_binding_partially_bound(required.descriptor_binding_partially_bound)
            .descriptor_binding_variable_descriptor_count(
                required.descriptor_binding_variable_descriptor_count,
            )
            .shader_sampled_image_array_non_uniform_indexing(
                required.shader_sampled_image_array_non_uniform_indexing,
            )
            .descriptor_binding_sampled_image_update_after_bind(
                required.descriptor_binding_sampled_image_update_after_bind,
            )
            .descriptor_binding_storage_buffer_update_after_bind(
                required.descriptor_binding_storage_buffer_update_after_bind,
            );
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(required.dynamic_rendering)
            .synchronization2(required.synchronization2);
        // Optional: BC texture compression (ADR-0015 cooks color textures to BC7).
        // SAFETY: `physical` was enumerated from this instance.
        let supported_base = unsafe { instance.instance.get_physical_device_features(physical) };
        let texture_compression_bc = supported_base.texture_compression_bc == vk::TRUE;
        let base_features =
            vk::PhysicalDeviceFeatures::default().texture_compression_bc(texture_compression_bc);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extensions)
            .enabled_features(&base_features)
            .push_next(&mut features12)
            .push_next(&mut features13);
        // SAFETY: `physical` was enumerated from this instance.
        let physical_props = unsafe { instance.instance.get_physical_device_properties(physical) };
        // SAFETY: `physical` was enumerated from this instance.
        let memory_properties = unsafe {
            instance
                .instance
                .get_physical_device_memory_properties(physical)
        };

        // SAFETY: `physical` was enumerated from this instance and supports
        // every enabled feature and extension (checked by `select_device`).
        let device = unsafe { instance.instance.create_device(physical, &info, None) }
            .map_err(|result| vk_error("vkCreateDevice", result))?;
        // SAFETY: the queue family and index 0 were requested above.
        let queue = unsafe { device.get_device_queue(choice.queue_family, 0) };
        let chosen_candidate = candidates
            .get(choice.candidate)
            .ok_or_else(|| RenderError::new(RenderErrorKind::NoSuitableDevice))?;
        let required_texture_features = vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
            | vk::FormatFeatureFlags::TRANSFER_DST;
        let sampled_texture_formats = ALL_TEXTURE_FORMATS.map(|format| {
            if format.is_block_compressed() && !texture_compression_bc {
                return false;
            }
            // SAFETY: `physical` was enumerated from this instance.
            let props = unsafe {
                instance
                    .instance
                    .get_physical_device_format_properties(physical, texture_format_to_vk(format))
            };
            props
                .optimal_tiling_features
                .contains(required_texture_features)
        });
        let owner = Self {
            swapchain: khr::swapchain::Device::new(&instance.instance, &device),
            debug_utils: instance
                .debug_utils
                .then(|| ext::debug_utils::Device::new(&instance.instance, &device)),
            device,
            physical,
            queue,
            queue_family: choice.queue_family,
            memory_properties,
            buffer_image_granularity: physical_props.limits.buffer_image_granularity.max(1),
            max_image_dimension_2d: physical_props.limits.max_image_dimension2_d,
            max_push_constants_size: physical_props.limits.max_push_constants_size,
            max_vertex_input_attributes: physical_props.limits.max_vertex_input_attributes,
            max_vertex_input_binding_stride: physical_props.limits.max_vertex_input_binding_stride,
            texture_compression_bc,
            sampled_texture_formats,
        };
        let info = renderer_info(instance, physical, chosen_candidate, texture_compression_bc);
        Ok((owner, info))
    }

    /// Whether `format` can be uploaded and sampled with linear filtering.
    pub(crate) fn supports_sampled_texture(&self, format: TextureFormat) -> bool {
        self.sampled_texture_formats
            .get(texture_format_index(format))
            .copied()
            .unwrap_or(false)
    }

    /// Gives a Vulkan object a debug name (RenderDoc, validation messages).
    /// Does nothing without debug-utils.
    pub(crate) fn name<H: vk::Handle>(&self, handle: H, name: &CStr) {
        if let Some(debug_utils) = &self.debug_utils {
            let info = vk::DebugUtilsObjectNameInfoEXT::default()
                .object_handle(handle)
                .object_name(name);
            // SAFETY: the handle belongs to this device; a failed naming call
            // only loses a debug label.
            let _ = unsafe { debug_utils.set_debug_utils_object_name(&info) };
        }
    }

    /// Gives a Vulkan object a dynamic `&str` debug name when debug-utils is
    /// active, performing zero allocation when debug-utils is disabled.
    pub(crate) fn name_str<H: vk::Handle>(&self, handle: H, label: &str) {
        if self.debug_utils.is_some() {
            let clean: Vec<u8> = label.bytes().filter(|&b| b != 0).collect();
            if let Ok(cstr) = CString::new(clean) {
                self.name(handle, &cstr);
            }
        }
    }

    /// Waits until the GPU is idle.
    pub(crate) fn wait_idle(&self) -> Result<(), RenderError> {
        // SAFETY: the device is valid; no queue is used concurrently
        // (single-threaded renderer).
        unsafe { self.device.device_wait_idle() }
            .map_err(|result| vk_error("vkDeviceWaitIdle", result))
    }
}

impl Drop for DeviceOwner {
    fn drop(&mut self) {
        // SAFETY: every object created from the device (swapchain, frames) is
        // destroyed before this value is dropped (`VulkanRenderer::drop`); a
        // failed wait (device lost) still allows destruction.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
        }
    }
}

fn gpu_kind(kind: vk::PhysicalDeviceType) -> GpuKind {
    match kind {
        vk::PhysicalDeviceType::DISCRETE_GPU => GpuKind::Discrete,
        vk::PhysicalDeviceType::INTEGRATED_GPU => GpuKind::Integrated,
        vk::PhysicalDeviceType::VIRTUAL_GPU => GpuKind::Virtual,
        vk::PhysicalDeviceType::CPU => GpuKind::Cpu,
        _ => GpuKind::Other,
    }
}

fn query_candidate(
    instance: &InstanceOwner,
    surface: &SurfaceOwner,
    physical: vk::PhysicalDevice,
) -> Result<DeviceCandidate, RenderError> {
    let vk_instance = &instance.instance;
    // SAFETY: `physical` was enumerated from this instance and `surface`
    // belongs to it (as for every query in this function).
    let properties = unsafe { vk_instance.get_physical_device_properties(physical) };
    let name = properties.device_name_as_c_str().map_or_else(
        |_| "<unnamed GPU>".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    // SAFETY: see above.
    let extensions = unsafe { vk_instance.enumerate_device_extension_properties(physical) }
        .map_err(|result| vk_error("vkEnumerateDeviceExtensionProperties", result))?;
    let has_swapchain_extension = extensions
        .iter()
        .any(|properties| properties.extension_name_as_c_str() == Ok(khr::swapchain::NAME));

    let (major, minor, _) = decode_version(properties.api_version);
    let features = ((major, minor) >= (1, 3)).then(|| {
        let mut features12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default();
        {
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut features12)
                .push_next(&mut features13);
            // SAFETY: see above; the 1.2/1.3 structures are valid because the
            // device supports Vulkan 1.3.
            unsafe { vk_instance.get_physical_device_features2(physical, &mut features) };
        }
        let on = |bit: vk::Bool32| bit == vk::TRUE;
        RequiredFeatures {
            dynamic_rendering: on(features13.dynamic_rendering),
            synchronization2: on(features13.synchronization2),
            timeline_semaphore: on(features12.timeline_semaphore),
            descriptor_indexing: on(features12.descriptor_indexing),
            runtime_descriptor_array: on(features12.runtime_descriptor_array),
            descriptor_binding_partially_bound: on(features12.descriptor_binding_partially_bound),
            descriptor_binding_variable_descriptor_count: on(
                features12.descriptor_binding_variable_descriptor_count
            ),
            shader_sampled_image_array_non_uniform_indexing: on(
                features12.shader_sampled_image_array_non_uniform_indexing
            ),
            descriptor_binding_sampled_image_update_after_bind: on(
                features12.descriptor_binding_sampled_image_update_after_bind
            ),
            descriptor_binding_storage_buffer_update_after_bind: on(
                features12.descriptor_binding_storage_buffer_update_after_bind
            ),
        }
    });

    // SAFETY: see above.
    let families = unsafe { vk_instance.get_physical_device_queue_family_properties(physical) };
    let queue_families = families
        .iter()
        .enumerate()
        .map(|(index, family)| {
            let present = u32::try_from(index).is_ok_and(|index| {
                // SAFETY: see above; `index` is a valid family index.
                unsafe {
                    surface.loader.get_physical_device_surface_support(
                        physical,
                        index,
                        surface.handle,
                    )
                }
                .unwrap_or(false)
            });
            QueueFamily {
                graphics: family.queue_flags.contains(vk::QueueFlags::GRAPHICS),
                present,
            }
        })
        .collect();
    // SAFETY: see above.
    let surface_formats = unsafe {
        surface
            .loader
            .get_physical_device_surface_formats(physical, surface.handle)
    }
    .map_or(0, |formats| formats.len());
    // SAFETY: see above.
    let present_modes = unsafe {
        surface
            .loader
            .get_physical_device_surface_present_modes(physical, surface.handle)
    }
    .map_or(0, |modes| modes.len());

    // SAFETY: see above.
    let d32_format_props = unsafe {
        vk_instance.get_physical_device_format_properties(physical, vk::Format::D32_SFLOAT)
    };
    let d32_sfloat_depth_attachment = d32_format_props
        .optimal_tiling_features
        .contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT);
    let limits = DeviceLimits {
        max_push_constants_size: properties.limits.max_push_constants_size,
        max_vertex_input_attributes: properties.limits.max_vertex_input_attributes,
        max_vertex_input_bindings: properties.limits.max_vertex_input_bindings,
        max_vertex_input_binding_stride: properties.limits.max_vertex_input_binding_stride,
    };

    Ok(DeviceCandidate {
        name,
        kind: gpu_kind(properties.device_type),
        api_version: properties.api_version,
        has_swapchain_extension,
        features,
        d32_sfloat_depth_attachment,
        limits,
        queue_families,
        surface_formats,
        present_modes,
    })
}

fn renderer_info(
    instance: &InstanceOwner,
    physical: vk::PhysicalDevice,
    candidate: &DeviceCandidate,
    texture_compression_bc: bool,
) -> RendererInfo {
    let mut properties12 = vk::PhysicalDeviceVulkan12Properties::default();
    {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut properties12);
        // SAFETY: the device supports Vulkan 1.3 (selected), so the 1.2
        // properties structure is valid.
        unsafe {
            instance
                .instance
                .get_physical_device_properties2(physical, &mut properties);
        }
    }
    let text = |result: Result<&CStr, _>| {
        result.map_or_else(
            |_| String::new(),
            |text: &CStr| text.to_string_lossy().into_owned(),
        )
    };
    let driver = format!(
        "{} {}",
        text(properties12.driver_name_as_c_str()),
        text(properties12.driver_info_as_c_str())
    );
    RendererInfo {
        gpu_name: candidate.name.clone(),
        gpu_kind: candidate.kind,
        api_version: decode_version(candidate.api_version),
        driver: driver.trim().to_owned(),
        validation_enabled: instance.validation_enabled(),
        sync_validation_enabled: instance.sync_validation_enabled(),
        texture_compression_bc,
    }
}
