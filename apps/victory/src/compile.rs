//! `victory compile`: target-specific AOT shader compilation under `TargetProfile::zen3_ada_8gb()`.

use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use victory_compiler::{
    ArtifactCache, ArtifactKind, PgoProfile, TargetProfile, compile_batch_with_progress,
};

use crate::shader::{MAX_FILE, sources};

fn should_skip_file(path: &std::path::Path, len: u64, full: bool) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "bk2" | "bik" | "mp4" | "webm" | "wav" | "ogg" | "wem" | "bnk" | "pdb" | "log"
    ) {
        return true;
    }
    if full {
        return false;
    }
    // Skip giant world/texture/map archives unless explicitly requested with --full.
    if ext == "ttpf" && len > (64 << 20) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let likely_shaders = ["shader", "graphics", "fx", "common", "base", "patch", "update"]
            .iter()
            .any(|k| name.contains(k));
        return !likely_shaders;
    }
    false
}

pub fn run(paths: Vec<PathBuf>, jobs: Option<usize>, full: bool) -> Result<()> {
    let profile = TargetProfile::zen3_ada_8gb();
    let cfg = victory_core::Config::load()?;
    let shader_cache = cfg.cache_subdir("shaders")?;
    let compiler_cache_dir = cfg.cache_subdir("compiler")?;
    let cache = ArtifactCache::open(&compiler_cache_dir)?;

    victory_shader::emit::set_host_max_wave(profile.gpu.wave_size);
    victory_shader::emit::set_host_rdna(false);
    victory_hle::modules::d3d12x::use_shader_cache(shader_cache);

    let wave_flag = format!("wave{}", profile.gpu.wave_size);
    let sm_flag = format!(
        "sm{}.{}",
        profile.gpu.shader_model_major, profile.gpu.shader_model_minor
    );
    let flags = [wave_flag.as_str(), sm_flag.as_str()];
    let workers = jobs.unwrap_or_else(|| profile.aot_worker_threads());

    let paths = crate::default_paths(paths)?;
    let started = Instant::now();
    let mut last_log = Instant::now();
    let mut seen = HashSet::new();
    let mut files_checked = 0usize;
    let mut total_shaders = 0usize;
    let mut total_compiled = 0usize;
    let mut total_hits = 0usize;
    let mut total_bad = 0usize;
    let mut total_failed = 0usize;

    println!(
        "[aot] target={} ({}), {} workers",
        profile.id,
        profile.fingerprint(),
        workers
    );
    let _ = std::io::stdout().flush();

    for root in &paths {
        println!("[scan] walking {}", root.display());
        let _ = std::io::stdout().flush();
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let len = entry.metadata().map_or(0, |m| m.len());
            if len == 0 || len > MAX_FILE || should_skip_file(path, len, full) {
                continue;
            }
            files_checked += 1;
            if len >= (32 << 20) || last_log.elapsed() >= Duration::from_secs(2) {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                println!(
                    "[scan] {:5.1}s | file #{:<4} ({:>4} MB) {} | shaders so far: {}",
                    started.elapsed().as_secs_f64(),
                    files_checked,
                    len >> 20,
                    name,
                    total_shaders
                );
                let _ = std::io::stdout().flush();
                last_log = Instant::now();
            }

            let Ok(data) = std::fs::read(path) else {
                continue;
            };
            let found = sources(&data);
            if found.is_empty() {
                continue;
            }

            let mut file_payloads: Vec<Vec<u8>> = Vec::new();
            for source in found {
                let Some(bytes) = source.bytes() else { continue };
                let hash = blake3::hash(&bytes);
                if seen.insert(hash) {
                    file_payloads.push(bytes.into_owned());
                }
            }
            if file_payloads.is_empty() {
                continue;
            }

            let slices: Vec<&[u8]> = file_payloads.iter().map(Vec::as_slice).collect();
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
            println!(
                "[aot]  compiling {} containers from {}...",
                slices.len(),
                file_name
            );
            let _ = std::io::stdout().flush();

            let report = compile_batch_with_progress(
                &slices,
                ArtifactKind::ShaderDxil,
                &profile,
                &cache,
                &flags,
                Some(workers),
                |bytes| victory_hle::modules::d3d12x::precompile(bytes).map(|_| b"ok".to_vec()),
                |p| {
                    if p.done.is_multiple_of(250) || p.done == p.total {
                        let pct = (p.done * 100) / p.total.max(1);
                        println!(
                            "[aot]    {:>5}/{:<5} ({:>3}%) | compiled: {} | hits: {} | bad: {} | failed: {}",
                            p.done,
                            p.total,
                            pct,
                            p.compiled,
                            p.cache_hits,
                            p.negative_skipped,
                            p.failed
                        );
                        let _ = std::io::stdout().flush();
                    }
                },
            )?;

            total_shaders += report.total;
            total_compiled += report.compiled;
            total_hits += report.cache_hits;
            total_bad += report.negative_skipped;
            total_failed += report.failed;
            last_log = Instant::now();
        }
    }

    let pgo_path = compiler_cache_dir.join("pgo.toml");
    if !pgo_path.exists() {
        PgoProfile::new(&profile.id).save_toml(&pgo_path)?;
    }

    println!(
        "[aot] done in {:.1}s: {} files | {} shaders | {} compiled | {} cache hits | {} bad skipped | {} failed",
        started.elapsed().as_secs_f64(),
        files_checked,
        total_shaders,
        total_compiled,
        total_hits,
        total_bad,
        total_failed,
    );
    Ok(())
}
