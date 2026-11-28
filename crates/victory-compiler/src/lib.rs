//! Target-specific AOT compiler infrastructure for Foxhound.
//!
//! Organizes compilation into deterministic, verifiable phases:
//! - [`target`]: Hardware target descriptions (CPU topology, GPU wave width, VRAM budget).
//! - [`cache`]: Content-addressed artifact cache with crash-safe negative caching.
//! - [`pass`]: Verifiable `IR -> IR` pass pipeline with invariant checking.
//! - [`pgo`]: Profile-guided memory classification and hot PSO metadata.

pub mod alignment;
pub mod aot;
pub mod cache;
pub mod pass;
pub mod pgo;
pub mod target;

/// Bump whenever compiler lowering or cache binary layout changes.
pub const COMPILER_VERSION: u32 = 1;

pub use alignment::{BufferBinding, ShaderAlignmentIr, StaticAlignmentPass};
pub use aot::{AotProgress, AotReport, compile_batch, compile_batch_with_progress};
pub use cache::{ArtifactCache, ArtifactKind, CacheKey};
pub use pass::{Pass, PassContext, PassManager, PassReport, Verifiable};
pub use pgo::{MemoryRegion, MemoryRegionClass, PgoProfile};
pub use target::{CpuTarget, GpuTarget, GpuVendor, TargetProfile};
