//! Static buffer alignment analysis pass for eliminating unnecessary raw descriptor twins.

use anyhow::Result;

use crate::pass::{Pass, PassContext, Verifiable};

/// Simplified buffer binding descriptor extracted from shader/pipeline metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferBinding {
    pub slot: u32,
    pub byte_offset: u64,
    pub stride_bytes: u32,
    pub raw_access: bool,
}

/// Analysis unit representing one shader's buffer bindings and whether it needs raw twins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderAlignmentIr {
    pub shader_hash: String,
    pub bindings: Vec<BufferBinding>,
    /// Set to `false` by [`StaticAlignmentPass`] when all bindings are proven 16-byte aligned.
    pub needs_raw_twins: bool,
}

impl Verifiable for ShaderAlignmentIr {
    fn verify(&self) -> Result<()> {
        anyhow::ensure!(!self.shader_hash.is_empty(), "shader_hash must not be empty");
        Ok(())
    }
}

/// Proves whether a shader's buffer bindings are statically 16-byte aligned so the runtime
/// can skip allocating raw descriptor twins (`15k+/frame` in heavy scenes).
pub struct StaticAlignmentPass;

impl Pass<ShaderAlignmentIr> for StaticAlignmentPass {
    fn name(&self) -> &'static str {
        "static_buffer_alignment"
    }

    fn run(&self, ir: &mut ShaderAlignmentIr, _ctx: &PassContext) -> Result<bool> {
        let all_aligned = ir.bindings.iter().all(|b| {
            let offset_ok = b.byte_offset.is_multiple_of(16);
            let stride_ok = b.raw_access || b.stride_bytes == 0 || b.stride_bytes.is_multiple_of(16);
            offset_ok && stride_ok
        });
        let next = !all_aligned;
        if ir.needs_raw_twins != next {
            ir.needs_raw_twins = next;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TargetProfile;
    use crate::pass::PassManager;

    #[test]
    fn proves_16_byte_aligned_shader_needs_no_raw_twins() {
        let mut pm = PassManager::new();
        pm.add_pass(StaticAlignmentPass);
        let ctx = PassContext::new(TargetProfile::zen3_ada_8gb());

        let mut ir = ShaderAlignmentIr {
            shader_hash: "deadbeef01234567".to_owned(),
            bindings: vec![
                BufferBinding {
                    slot: 0,
                    byte_offset: 256,
                    stride_bytes: 64,
                    raw_access: false,
                },
                BufferBinding {
                    slot: 1,
                    byte_offset: 1024,
                    stride_bytes: 0,
                    raw_access: true,
                },
            ],
            needs_raw_twins: true,
        };

        let reports = pm.run_all(&mut ir, &ctx).unwrap();
        assert!(reports[0].changed);
        assert!(!ir.needs_raw_twins);
    }

    #[test]
    fn keeps_raw_twins_when_unaligned_offset_present() {
        let mut pm = PassManager::new();
        pm.add_pass(StaticAlignmentPass);
        let ctx = PassContext::new(TargetProfile::zen3_ada_8gb());

        let mut ir = ShaderAlignmentIr {
            shader_hash: "feedface01234567".to_owned(),
            bindings: vec![BufferBinding {
                slot: 0,
                byte_offset: 20,
                stride_bytes: 16,
                raw_access: false,
            }],
            needs_raw_twins: true,
        };

        let reports = pm.run_all(&mut ir, &ctx).unwrap();
        assert!(!reports[0].changed);
        assert!(ir.needs_raw_twins);
    }
}
