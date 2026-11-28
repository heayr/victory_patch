//! `victory compile`: target-specific AOT shader compilation under `TargetProfile::zen3_ada_8gb()`.

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::Result;
use victory_compiler::{ArtifactCache, ArtifactKind, PgoProfile, TargetProfile, compile_batch};

use crate::shader::{MAX_FILE, sources};

pub fn run(paths: Vec<PathBuf>, jobs: Option<usize>) -> Result<()> {
    let profile = TargetProfile::zen3_ada_8gb();
    let cfg = victory_core::Config::load()?;
    let shader_cache = cfg.cache_subdir("shaders")?;
    let compiler_cache_dir = cfg.cache_subdir("compiler")?;
    let cache = ArtifactCache::open(&compiler_cache_dir)?;

    victory_shader::emit::set_host_max_wave(profile.gpu.wave_size);
    victory_shader::emit::set_host_rdna(false);
    victory_hle::modules::d3d12x::use_shader_cache(shader_cache);

    let paths = crate::default_paths(paths)?;
    let mut seen = HashSet::new();
    let mut payloads: Vec<Vec<u8>> = Vec::new();

    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() || entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            for source in sources(&data) {
                let Some(bytes) = source.bytes() else { continue };
                let hash = blake3::hash(&bytes);
                if seen.insert(hash) {
                    payloads.push(bytes.into_owned());
                }
            }
        }
    }

    let slices: Vec<&[u8]> = payloads.iter().map(Vec::as_slice).collect();
    let wave_flag = format!("wave{}", profile.gpu.wave_size);
    let sm_flag = format!("sm{}.{}", profile.gpu.shader_model_major, profile.gpu.shader_model_minor);
    let flags = [wave_flag.as_str(), sm_flag.as_str()];

    println!(
        "AOT compile: target={} ({}), {} unique shader containers, {} workers",
        profile.id,
        profile.fingerprint(),
        slices.len(),
        jobs.unwrap_or_else(|| profile.aot_worker_threads())
    );

    let report = compile_batch(
        &slices,
        ArtifactKind::ShaderDxil,
        &profile,
        &cache,
        &flags,
        jobs,
        |bytes| {
            victory_hle::modules::d3d12x::precompile(bytes).map(|_| b"ok".to_vec())
        },
    )?;

    let pgo_path = compiler_cache_dir.join("pgo.toml");
    if !pgo_path.exists() {
        PgoProfile::new(&profile.id).save_toml(&pgo_path)?;
    }

    println!(
        "AOT done in {:.1} s: {} total | {} compiled | {} cache hits | {} bad skipped | {} failed",
        report.elapsed.as_secs_f64(),
        report.total,
        report.compiled,
        report.cache_hits,
        report.negative_skipped,
        report.failed,
    );
    Ok(())
}
