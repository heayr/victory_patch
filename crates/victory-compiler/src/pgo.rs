//! Profile-Guided Optimization (PGO) metadata for memory regions and hot PSOs.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Classification of a guest memory address range observed during profiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRegionClass {
    /// Immutable after initial load (textures, geometry, static tables).
    StaticAsset,
    /// Written by GPU shaders only; never needs CPU readback.
    WriteOnlyGpu,
    /// Requires GPU -> CPU readback for gameplay/physics.
    ReadbackNeeded,
    /// Frequently updated by CPU each frame (ring-buffered upload).
    DynamicUpload,
}

/// Profiled memory range in guest virtual address space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRegion {
    pub start: u64,
    pub size: u64,
    pub class: MemoryRegionClass,
}

/// Persisted PGO profile guiding AOT lowering and runtime memory fast-paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgoProfile {
    pub target_id: String,
    pub memory_regions: Vec<MemoryRegion>,
    /// Shaders whose buffer bindings were statically or dynamically proven 16-byte aligned.
    pub aligned_buffer_shaders: Vec<String>,
    /// Pipeline keys actively used in real gameplay scenes (prioritized for AOT compilation).
    pub hot_pipelines: Vec<String>,
}

impl PgoProfile {
    pub fn new(target_id: impl Into<String>) -> Self {
        Self {
            target_id: target_id.into(),
            ..Self::default()
        }
    }

    pub fn load_toml(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read PGO profile {}", path.display()))?;
        toml::from_str(&text)
            .with_context(|| format!("failed to parse PGO profile {}", path.display()))
    }

    pub fn save_toml(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self).context("failed to serialize PGO profile")?;
        fs::write(path, text)
            .with_context(|| format!("failed to write PGO profile {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pgo_profile_toml_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pgo.toml");
        let mut profile = PgoProfile::new("zen3-5700x-ada-4060ti-8gb");
        profile.memory_regions.push(MemoryRegion {
            start: 0x1_0000_0000,
            size: 64 << 20,
            class: MemoryRegionClass::StaticAsset,
        });
        profile.aligned_buffer_shaders.push("0123456789abcdef".to_owned());
        profile.save_toml(&path).unwrap();

        let loaded = PgoProfile::load_toml(&path).unwrap();
        assert_eq!(profile, loaded);
    }
}
