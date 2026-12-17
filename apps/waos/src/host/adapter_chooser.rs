//! The adapter an app's `request-adapter` gets where the system's compositor names the GPU it
//! shows from (Windows' adapter LUID, Linux's DRM render node), as WebGPU leaves a browser to
//! choose: an adapter on that GPU, since memory shared by handle opens only on the adapter that
//! made it and the compositor shows an app's frames with no copy between GPUs; then hardware
//! before software; then as the app's power preference ranks the adapter's type.
//! `forceFallbackAdapter` gives a software adapter alone, as WebGPU's does.
//!
//! The invariant: every adapter enumerated and not given is dropped again, since wgpu-core keeps
//! each one enumerated until it is.

use waft_embedder::GpuId;
use waos_cap_gpu::AdapterChooser;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, SurfaceId};
use wgpu_types::{Backends, DeviceType, PowerPreference, RequestAdapterOptions};

use crate::os;

/// Chooses apps' adapters on the GPU the compositor shows from.
#[derive(Clone, Copy, Debug)]
pub struct CompositorAdapterChooser {
    compositor_gpu: GpuId,
}

impl CompositorAdapterChooser {
    pub fn new(compositor_gpu: GpuId) -> Self {
        Self { compositor_gpu }
    }

    /// How `adapter` ranks for an app asking with `power_preference`: lower first.
    fn rank(
        &self,
        instance: &Global,
        adapter: AdapterId,
        power_preference: PowerPreference,
    ) -> (bool, bool, u8) {
        let device_type = instance.adapter_get_info(adapter).device_type;
        let on_compositor_gpu = os::adapter_gpu(instance, adapter) == Some(self.compositor_gpu);
        (
            !on_compositor_gpu,
            device_type == DeviceType::Cpu,
            power_rank(power_preference, device_type),
        )
    }
}

impl AdapterChooser for CompositorAdapterChooser {
    fn choose(
        &self,
        instance: &Global,
        options: &RequestAdapterOptions<SurfaceId>,
    ) -> Option<AdapterId> {
        let adapters = instance.enumerate_adapters(Backends::all(), options.apply_limit_buckets);
        let chosen = adapters
            .iter()
            .copied()
            .filter(|&adapter| {
                !options.force_fallback_adapter
                    || instance.adapter_get_info(adapter).device_type == DeviceType::Cpu
            })
            .min_by_key(|&adapter| self.rank(instance, adapter, options.power_preference));
        for &adapter in adapters.iter().filter(|&&adapter| Some(adapter) != chosen) {
            instance.adapter_drop(adapter);
        }
        if let Some(adapter) = chosen {
            let info = instance.adapter_get_info(adapter);
            tracing::debug!(name = info.name, backend = ?info.backend, "an app's adapter");
        }
        chosen
    }
}

/// Where an adapter of `device_type` comes for `preference`, lower first, as WebGPU's power
/// preference hints: discrete first for high performance, integrated first for low power.
fn power_rank(preference: PowerPreference, device_type: DeviceType) -> u8 {
    match (preference, device_type) {
        (PowerPreference::HighPerformance, DeviceType::DiscreteGpu)
        | (PowerPreference::LowPower, DeviceType::IntegratedGpu) => 0,
        (PowerPreference::HighPerformance, DeviceType::IntegratedGpu)
        | (PowerPreference::LowPower, DeviceType::DiscreteGpu) => 1,
        (_, DeviceType::VirtualGpu) => 2,
        (_, DeviceType::Other) => 3,
        (_, DeviceType::Cpu) => 4,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_power_preference_puts_its_kind_of_gpu_first() {
        let high = PowerPreference::HighPerformance;
        let low = PowerPreference::LowPower;
        assert!(
            power_rank(high, DeviceType::DiscreteGpu) < power_rank(high, DeviceType::IntegratedGpu)
        );
        assert!(
            power_rank(low, DeviceType::IntegratedGpu) < power_rank(low, DeviceType::DiscreteGpu)
        );
        assert!(power_rank(high, DeviceType::IntegratedGpu) < power_rank(high, DeviceType::Cpu));
    }

    #[test]
    fn force_fallback_gives_a_software_adapter() {
        let gpu = waos_cap_gpu::Gpu::simulated();
        let chooser = CompositorAdapterChooser::new(GpuId::Luid { low: 1, high: 0 });
        let options = RequestAdapterOptions {
            force_fallback_adapter: true,
            ..RequestAdapterOptions::default()
        };

        let adapter = chooser.choose(gpu.instance(), &options).unwrap();

        let device_type = gpu.instance().adapter_get_info(adapter).device_type;
        assert_eq!(device_type, DeviceType::Cpu);
    }

    #[test]
    fn an_app_gets_an_adapter_where_none_is_on_the_compositors_gpu() {
        let gpu = waos_cap_gpu::Gpu::simulated();
        let chooser = CompositorAdapterChooser::new(GpuId::Luid { low: 1, high: 0 });

        let adapter = chooser.choose(gpu.instance(), &RequestAdapterOptions::default());

        assert!(adapter.is_some());
    }
}
