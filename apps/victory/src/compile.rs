//! `victory compile`: target-specific AOT shader compilation under `TargetProfile::zen3_ada_8gb()`.

use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use victory_compiler::{
    ArtifactCache, ArtifactKind, PgoProfile, TargetProfile, compile_batch_with_progress,
};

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
    let scan_started = Instant::now();
    let mut seen = HashSet::new();
    let mut payloads: Vec<Vec<u8>> = Vec::new();
    let mut files_scanned = 0usize;

    for root in &paths {
        println!("[scan] walking {}", root.display());
        let _ = std::io::stdout().flush();
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            files_scanned += 1;
            if files_scanned.is_multiple_of(500) {
                println!(
                    "[scan] {:.1}s | {} files checked | {} unique shader containers",
                    scan_started.elapsed().as_secs_f64(),
                    files_scanned,
                    payloads.len()
                );
                let _ = std::io::stdout().flush();
            }
            if entry.metadata().map_or(0, |m| m.len()) > MAX_FILE {
                continue;
            }
            let Ok(data) = std::fs::read(entry.path()) else {
                continue;
            };
            let found = sources(&data);
            if found.is_empty() {
                continue;
            }
            for source in found {
                let Some(bytes) = source.bytes() else { continue };
                let hash = blake3::hash(&bytes);
                if seen.insert(hash) {
                    payloads.push(bytes.into_owned());
                }
            }
        }
    }

    println!(
        "[scan] done in {:.1}s: {} files checked, {} unique shader containers",
        scan_started.elapsed().as_secs_f64(),
        files_scanned,
        payloads.len()
    );
    let _ = std::io::stdout().flush();

    if payloads.is_empty() {
        println!("[aot] no shader containers found (check path or archive format).");
        return Ok(());
    }

    let slices: Vec<&[u8]> = payloads.iter().map(Vec::as_slice).collect();
    let wave_flag = format!("wave{}", profile.gpu.wave_size);
    let sm_flag = format!(
        "sm{}.{}",
        profile.gpu.shader_model_major, profile.gpu.shader_model_minor
    );
    let flags = [wave_flag.as_str(), sm_flag.as_str()];

    println!(
        "[aot] start: target={} ({}), {} shaders, {} workers",
        profile.id,
        profile.fingerprint(),
        slices.len(),
        jobs.unwrap_or_else(|| profile.aot_worker_threads())
    );
    let _ = std::io::stdout().flush();

    let report = compile_batch_with_progress(
        &slices,
        ArtifactKind::ShaderDxil,
        &profile,
        &cache,
        &flags,
        jobs,
        |bytes| victory_hle::modules::d3d12x::precompile(bytes).map(|_| b"ok".to_vec()),
        |p| {
            if p.done.is_multiple_of(250) || p.done == p.total {
                let pct = (p.done * 100) / p.total.max(1);
                let secs = p.elapsed.as_secs_f64().max(0.001);
                let rate = p.done as f64 / secs;
                println!(
                    "[aot] {:6.1}s | {:>5}/{:<5} ({:>3}%) | compiled: {:>5} | hits: {:>5} | bad: {:>3} | failed: {:>3} | {:.0}/s",
                    secs,
                    p.done,
                    p.total,
                    pct,
                    p.compiled,
                    p.cache_hits,
                    p.negative_skipped,
                    p.failed,
                    rate
                );
                let _ = std::io::stdout().flush();
            }
        },
    )?;

    let pgo_path = compiler_cache_dir.join("pgo.toml");
    if !pgo_path.exists() {
        PgoProfile::new(&profile.id).save_toml(&pgo_path)?;
    }

    println!(
        "[aot] done in {:.1}s: {} total | {} compiled | {} cache hits | {} bad skipped | {} failed",
        report.elapsed.as_secs_f64(),
        report.total,
        report.compiled,
        report.cache_hits,
        report.negative_skipped,
        report.failed,
    );
    Ok(())
}
