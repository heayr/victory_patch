//! Hardware target profiles for target-specific lowering and runtime tuning.

use serde::{Deserialize, Serialize};

/// GPU hardware vendor for target-specific shader lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Generic,
}

/// CPU topology profile used to size compiler and runtime worker pools without
/// thrashing shared L3 cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTarget {
    pub name: String,
    pub physical_cores: usize,
    pub logical_threads: usize,
    pub l3_cache_mb: usize,
    pub ccx_count: usize,
    pub host_ram_gb: usize,
}

/// GPU architecture profile used for Wave32/Wave64 lowering and VRAM budgeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuTarget {
    pub name: String,
    pub vendor: GpuVendor,
    pub wave_size: u32,
    pub shader_model_major: u8,
    pub shader_model_minor: u8,
    pub vram_gb: usize,
    pub pcie_lanes: u8,
}

/// Complete target machine profile for AOT compilation and runtime defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetProfile {
    pub id: String,
    pub cpu: CpuTarget,
    pub gpu: GpuTarget,
}

impl TargetProfile {
    /// Preset for AMD Ryzen 7 5700X (Zen 3, 1 CCX, 32 MB L3) + NVIDIA RTX 4060 Ti 8 GB + 32 GB RAM.
    pub fn zen3_ada_8gb() -> Self {
        Self {
            id: "zen3-5700x-ada-4060ti-8gb".to_owned(),
            cpu: CpuTarget {
                name: "AMD Ryzen 7 5700X".to_owned(),
                physical_cores: 8,
                logical_threads: 16,
                l3_cache_mb: 32,
                ccx_count: 1,
                host_ram_gb: 32,
            },
            gpu: GpuTarget {
                name: "NVIDIA GeForce RTX 4060 Ti 8GB".to_owned(),
                vendor: GpuVendor::Nvidia,
                wave_size: 32,
                shader_model_major: 6,
                shader_model_minor: 6,
                vram_gb: 8,
                pcie_lanes: 8,
            },
        }
    }

    /// Stable 64-bit fingerprint included in every content-addressed cache key.
    pub fn fingerprint(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(self.id.as_bytes());
        hasher.update(&self.cpu.physical_cores.to_le_bytes());
        hasher.update(&self.cpu.logical_threads.to_le_bytes());
        hasher.update(&[self.gpu.wave_size as u8, self.gpu.shader_model_major, self.gpu.shader_model_minor]);
        hasher.update(&(self.gpu.vram_gb as u64).to_le_bytes());
        let vendor_tag = match self.gpu.vendor {
            GpuVendor::Nvidia => b"nv",
            GpuVendor::Amd => b"am",
            GpuVendor::Intel => b"in",
            GpuVendor::Generic => b"gn",
        };
        hasher.update(vendor_tag);
        let hex = hasher.finalize().to_hex();
        hex[..16].to_owned()
    }

    /// Recommended worker count for offline AOT compilation passes (leaves 2 cores free
    /// so the system stays responsive).
    pub fn aot_worker_threads(&self) -> usize {
        self.cpu.physical_cores.saturating_sub(2).clamp(2, 6)
    }

    /// Recommended DirectStorage worker count to avoid saturating the shared L3 cache.
    pub fn recommended_dstorage_workers(&self) -> usize {
        (self.cpu.logical_threads / 4).clamp(2, 4)
    }

    /// Recommended texture residency ceiling (%) when DLSS/FrameGen is active.
    pub fn recommended_texture_room_percent(&self, dlss_active: bool) -> u64 {
        if self.gpu.vram_gb <= 8 && dlss_active {
            78
        } else if self.gpu.vram_gb <= 8 {
            85
        } else {
            90
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zen3_ada_preset_defaults_are_sane() {
        let profile = TargetProfile::zen3_ada_8gb();
        assert_eq!(profile.gpu.wave_size, 32);
        assert_eq!(profile.recommended_dstorage_workers(), 4);
        assert_eq!(profile.recommended_texture_room_percent(true), 78);
        assert_eq!(profile.aot_worker_threads(), 6);
    }

    #[test]
    fn fingerprint_changes_when_wave_size_changes() {
        let a = TargetProfile::zen3_ada_8gb();
        let mut b = TargetProfile::zen3_ada_8gb();
        b.gpu.wave_size = 64;
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
