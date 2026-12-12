//! Owned `wgpu-core` object handles (`GpuObject<Id>`) with RAII drop back to their owning `Global`.
//!
//! Zero Wasmtime or WIT dependencies; shared by host surface targets (`apps/waos`), capability
//! revocation (`waos-cap-gpu`), and WIT bridges (`waos-bridge-waos-gpu`).

use std::sync::Arc;

use wgpu_core::global::Global;
use wgpu_core::id;

/// A `wgpu-core` object owned by a capability or bridge resource; dropped from its owning `Global`
/// when the last reference goes away.
pub struct GpuObject<Id: GpuObjectId> {
    id: Id,
    instance: Arc<Global>,
}

impl<Id: GpuObjectId> GpuObject<Id> {
    pub fn new(id: Id, instance: &Arc<Global>) -> GpuObject<Id> {
        GpuObject {
            id,
            instance: Arc::clone(instance),
        }
    }

    pub fn id(&self) -> Id {
        self.id
    }

    /// The `Global` instance that created this object.
    pub fn instance(&self) -> &Arc<Global> {
        &self.instance
    }
}

impl<Id: GpuObjectId> Drop for GpuObject<Id> {
    fn drop(&mut self) {
        self.id.drop_from(&self.instance);
    }
}

/// A `wgpu-core` ID type paired with its drop method on `Global`.
pub trait GpuObjectId: Copy + Send + Sync + 'static {
    fn drop_from(self, instance: &Global);
}

macro_rules! dropped_with {
    ($($kind:ty => $drop:ident,)*) => {
        $(
            impl GpuObjectId for $kind {
                fn drop_from(self, instance: &Global) {
                    instance.$drop(self);
                }
            }
        )*
    };
}

dropped_with! {
    id::AdapterId => adapter_drop,
    id::DeviceId => device_drop,
    id::QueueId => queue_drop,
    id::BufferId => buffer_drop,
    id::TextureId => texture_drop,
    id::TextureViewId => texture_view_drop,
    id::ExternalTextureId => external_texture_drop,
    id::SamplerId => sampler_drop,
    id::BindGroupLayoutId => bind_group_layout_drop,
    id::PipelineLayoutId => pipeline_layout_drop,
    id::BindGroupId => bind_group_drop,
    id::ShaderModuleId => shader_module_drop,
    id::RenderPipelineId => render_pipeline_drop,
    id::ComputePipelineId => compute_pipeline_drop,
    id::CommandEncoderId => command_encoder_drop,
    id::CommandBufferId => command_buffer_drop,
    id::RenderBundleId => render_bundle_drop,
    id::QuerySetId => query_set_drop,
}
