//! Verifiable compiler pass pipeline (`IR -> IR`) with invariant checks.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::TargetProfile;

/// Implemented by IR structures that can self-check structural and type invariants
/// between compiler passes.
pub trait Verifiable {
    fn verify(&self) -> Result<()>;
}

/// Shared read-only context passed to every optimization/lowering pass.
#[derive(Debug, Clone)]
pub struct PassContext {
    pub target: TargetProfile,
    pub verify_each_pass: bool,
}

impl PassContext {
    pub fn new(target: TargetProfile) -> Self {
        Self {
            target,
            verify_each_pass: true,
        }
    }
}

/// A single self-contained compiler pass transforming `IR` in place.
/// Returns `Ok(true)` if the IR was modified, `Ok(false)` otherwise.
pub trait Pass<IR: Verifiable> {
    fn name(&self) -> &'static str;
    fn run(&self, ir: &mut IR, ctx: &PassContext) -> Result<bool>;
}

/// Execution telemetry for one pass invocation.
#[derive(Debug, Clone)]
pub struct PassReport {
    pub name: &'static str,
    pub changed: bool,
    pub elapsed: Duration,
}

/// Ordered pipeline of passes with automatic pre/post IR invariant verification.
pub struct PassManager<IR: Verifiable> {
    passes: Vec<Box<dyn Pass<IR> + Send + Sync>>,
}

impl<IR: Verifiable> Default for PassManager<IR> {
    fn default() -> Self {
        Self::new()
    }
}

impl<IR: Verifiable> PassManager<IR> {
    pub fn new() -> Self {
        Self { passes: Vec::new() }
    }

    pub fn add_pass(&mut self, pass: impl Pass<IR> + Send + Sync + 'static) {
        self.passes.push(Box::new(pass));
    }

    /// Run all registered passes in order, verifying IR invariants after modifications.
    pub fn run_all(&self, ir: &mut IR, ctx: &PassContext) -> Result<Vec<PassReport>> {
        if ctx.verify_each_pass {
            ir.verify().context("IR failed initial verification before pass pipeline")?;
        }
        let mut reports = Vec::with_capacity(self.passes.len());
        for pass in &self.passes {
            let started = Instant::now();
            let changed = pass
                .run(ir, ctx)
                .with_context(|| format!("compiler pass '{}' failed", pass.name()))?;
            if ctx.verify_each_pass && changed {
                ir.verify()
                    .with_context(|| format!("IR invariant violated after pass '{}'", pass.name()))?;
            }
            reports.push(PassReport {
                name: pass.name(),
                changed,
                elapsed: started.elapsed(),
            });
        }
        Ok(reports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyIr {
        value: i32,
        valid: bool,
    }

    impl Verifiable for DummyIr {
        fn verify(&self) -> Result<()> {
            anyhow::ensure!(self.valid, "invalid dummy IR");
            Ok(())
        }
    }

    struct IncrementPass;
    impl Pass<DummyIr> for IncrementPass {
        fn name(&self) -> &'static str {
            "increment"
        }
        fn run(&self, ir: &mut DummyIr, _ctx: &PassContext) -> Result<bool> {
            ir.value += 1;
            Ok(true)
        }
    }

    struct BreakInvariantPass;
    impl Pass<DummyIr> for BreakInvariantPass {
        fn name(&self) -> &'static str {
            "break_invariant"
        }
        fn run(&self, ir: &mut DummyIr, _ctx: &PassContext) -> Result<bool> {
            ir.valid = false;
            Ok(true)
        }
    }

    #[test]
    fn pass_manager_runs_and_catches_broken_invariants() {
        let mut pm = PassManager::new();
        pm.add_pass(IncrementPass);
        let ctx = PassContext::new(TargetProfile::zen3_ada_8gb());
        let mut ir = DummyIr { value: 0, valid: true };
        let reports = pm.run_all(&mut ir, &ctx).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].changed);
        assert_eq!(ir.value, 1);

        pm.add_pass(BreakInvariantPass);
        let err = pm.run_all(&mut ir, &ctx).unwrap_err();
        assert!(err.to_string().contains("break_invariant"));
    }
}
