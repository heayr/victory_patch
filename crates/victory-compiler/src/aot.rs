//! Deterministic parallel AOT compilation orchestrator with cache & negative-cache integration.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::{ArtifactCache, ArtifactKind, CacheKey, TargetProfile};

/// Summary of an AOT compilation batch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AotReport {
    pub total: usize,
    pub cache_hits: usize,
    pub negative_skipped: usize,
    pub compiled: usize,
    pub failed: usize,
    pub elapsed: Duration,
}

/// Live progress snapshot passed to the optional progress callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AotProgress {
    pub done: usize,
    pub total: usize,
    pub cache_hits: usize,
    pub negative_skipped: usize,
    pub compiled: usize,
    pub failed: usize,
    pub elapsed: Duration,
}

/// Compile a slice of shader/pipeline payloads in parallel using `target.aot_worker_threads()`.
///
/// Each item is keyed deterministically via `CacheKey::compute`. Already-cached items and
/// negative-cached broken items are skipped without invoking `compile_fn`.
pub fn compile_batch<F>(
    items: &[&[u8]],
    kind: ArtifactKind,
    target: &TargetProfile,
    cache: &ArtifactCache,
    flags: &[&str],
    jobs: Option<usize>,
    compile_fn: F,
) -> Result<AotReport>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Sync,
{
    compile_batch_with_progress(items, kind, target, cache, flags, jobs, compile_fn, |_| {})
}

/// Same as [`compile_batch`], invoking `on_progress` after each completed item.
#[allow(clippy::too_many_arguments)]
pub fn compile_batch_with_progress<F, P>(
    items: &[&[u8]],
    kind: ArtifactKind,
    target: &TargetProfile,
    cache: &ArtifactCache,
    flags: &[&str],
    jobs: Option<usize>,
    compile_fn: F,
    on_progress: P,
) -> Result<AotReport>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Sync,
    P: Fn(AotProgress) + Sync,
{
    let started = Instant::now();
    let workers = jobs.unwrap_or_else(|| target.aot_worker_threads()).max(1);
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let cache_hits = AtomicUsize::new(0);
    let negative_skipped = AtomicUsize::new(0);
    let compiled = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for _ in 0..workers.min(items.len().max(1)) {
            s.spawn(|| {
                while let Some(&payload) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let key = CacheKey::compute(kind, target, payload, flags);
                    if matches!(cache.get(&key), Ok(Some(_))) {
                        cache_hits.fetch_add(1, Ordering::Relaxed);
                    } else if cache.bad_reason(&key).is_some() {
                        negative_skipped.fetch_add(1, Ordering::Relaxed);
                    } else {
                        match compile_fn(payload) {
                            Ok(artifact) => {
                                if cache.put_atomic(&key, &artifact).is_ok() {
                                    compiled.fetch_add(1, Ordering::Relaxed);
                                } else {
                                    failed.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            Err(reason) => {
                                let _ = cache.mark_bad(&key, &reason);
                                failed.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(AotProgress {
                        done: finished,
                        total: items.len(),
                        cache_hits: cache_hits.load(Ordering::Relaxed),
                        negative_skipped: negative_skipped.load(Ordering::Relaxed),
                        compiled: compiled.load(Ordering::Relaxed),
                        failed: failed.load(Ordering::Relaxed),
                        elapsed: started.elapsed(),
                    });
                }
            });
        }
    });

    Ok(AotReport {
        total: items.len(),
        cache_hits: cache_hits.load(Ordering::Relaxed),
        negative_skipped: negative_skipped.load(Ordering::Relaxed),
        compiled: compiled.load(Ordering::Relaxed),
        failed: failed.load(Ordering::Relaxed),
        elapsed: started.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aot_batch_caches_success_and_skips_bad_on_rerun() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::open(dir.path()).unwrap();
        let target = TargetProfile::zen3_ada_8gb();
        let items: Vec<&[u8]> = vec![b"ok_1", b"bad_1", b"ok_2"];

        let r1 = compile_batch(
            &items,
            ArtifactKind::ShaderDxil,
            &target,
            &cache,
            &["wave32"],
            Some(2),
            |bytes| {
                if bytes == b"bad_1" {
                    Err("unsupported opcode".to_owned())
                } else {
                    Ok(bytes.to_vec())
                }
            },
        )
        .unwrap();

        assert_eq!(r1.total, 3);
        assert_eq!(r1.compiled, 2);
        assert_eq!(r1.failed, 1);
        assert_eq!(r1.cache_hits, 0);
        assert_eq!(r1.negative_skipped, 0);

        let r2 = compile_batch(
            &items,
            ArtifactKind::ShaderDxil,
            &target,
            &cache,
            &["wave32"],
            Some(2),
            |_| panic!("should not recompile cached or bad items"),
        )
        .unwrap();

        assert_eq!(r2.cache_hits, 2);
        assert_eq!(r2.negative_skipped, 1);
        assert_eq!(r2.compiled, 0);
        assert_eq!(r2.failed, 0);
    }
}
