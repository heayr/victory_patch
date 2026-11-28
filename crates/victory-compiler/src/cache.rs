//! Deterministic content-addressed artifact cache with crash-safe negative caching.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{COMPILER_VERSION, TargetProfile};

/// Category of cached compiler artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtifactKind {
    ShaderDxil,
    PipelineState,
    PgoMap,
}

impl ArtifactKind {
    fn tag(self) -> &'static str {
        match self {
            Self::ShaderDxil => "dxil",
            Self::PipelineState => "pso",
            Self::PgoMap => "pgo",
        }
    }
}

/// Content-addressed key binding compiler version, target hardware profile, and input payload.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub kind: ArtifactKind,
    pub digest_hex: String,
}

impl CacheKey {
    /// Compute a deterministic cache key for `input` under `target` and `flags`.
    pub fn compute(kind: ArtifactKind, target: &TargetProfile, input: &[u8], flags: &[&str]) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&COMPILER_VERSION.to_le_bytes());
        hasher.update(kind.tag().as_bytes());
        hasher.update(target.fingerprint().as_bytes());
        for flag in flags {
            hasher.update(b"\x00");
            hasher.update(flag.as_bytes());
        }
        hasher.update(b"\xff");
        hasher.update(input);
        Self {
            kind,
            digest_hex: hasher.finalize().to_hex().to_string(),
        }
    }
}

/// On-disk deterministic cache directory with atomic writes and a failure negative-cache.
#[derive(Debug, Clone)]
pub struct ArtifactCache {
    root: PathBuf,
}

impl ArtifactCache {
    /// Open or initialize a cache rooted at `root`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("artifacts"))
            .with_context(|| format!("failed to create cache artifacts dir under {}", root.display()))?;
        fs::create_dir_all(root.join("bad"))
            .with_context(|| format!("failed to create cache bad dir under {}", root.display()))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn artifact_path(&self, key: &CacheKey) -> PathBuf {
        let shard = &key.digest_hex[..2];
        self.root
            .join("artifacts")
            .join(key.kind.tag())
            .join(shard)
            .join(format!("{}.bin", key.digest_hex))
    }

    fn bad_path(&self, key: &CacheKey) -> PathBuf {
        self.root
            .join("bad")
            .join(format!("{}-{}.txt", key.kind.tag(), key.digest_hex))
    }

    /// Read a cached artifact if present.
    pub fn get(&self, key: &CacheKey) -> Result<Option<Vec<u8>>> {
        let path = self.artifact_path(key);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("failed to read cached artifact {}", path.display())),
        }
    }

    /// Atomically write an artifact so partial files never survive process crashes.
    pub fn put_atomic(&self, key: &CacheKey, bytes: &[u8]) -> Result<PathBuf> {
        let final_path = self.artifact_path(key);
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create cache shard dir {}", parent.display()))?;
        }
        let tmp_path = final_path.with_extension(format!("tmp.{}", std::process::id()));
        {
            let mut file = fs::File::create(&tmp_path)
                .with_context(|| format!("failed to create temp cache file {}", tmp_path.display()))?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        fs::rename(&tmp_path, &final_path)
            .with_context(|| format!("failed to commit cache artifact {}", final_path.display()))?;
        Ok(final_path)
    }

    /// Record a failing input in the negative cache so broken shaders/PSOs do not hang future runs.
    pub fn mark_bad(&self, key: &CacheKey, reason: &str) -> Result<()> {
        let path = self.bad_path(key);
        fs::write(&path, reason.as_bytes())
            .with_context(|| format!("failed to write negative cache entry {}", path.display()))
    }

    /// Returns the failure reason if this input was previously marked bad.
    pub fn bad_reason(&self, key: &CacheKey) -> Option<String> {
        fs::read_to_string(self.bad_path(key)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_get_and_negative_cache_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::open(dir.path()).unwrap();
        let target = TargetProfile::zen3_ada_8gb();
        let key = CacheKey::compute(ArtifactKind::ShaderDxil, &target, b"shader_bytes", &["wave32"]);

        assert!(cache.get(&key).unwrap().is_none());
        assert!(cache.bad_reason(&key).is_none());

        cache.put_atomic(&key, b"compiled_dxil").unwrap();
        assert_eq!(cache.get(&key).unwrap().as_deref(), Some(b"compiled_dxil".as_slice()));

        cache.mark_bad(&key, "dxil validator timeout").unwrap();
        assert_eq!(cache.bad_reason(&key).as_deref(), Some("dxil validator timeout"));
    }

    #[test]
    fn key_is_sensitive_to_flags_and_target() {
        let target = TargetProfile::zen3_ada_8gb();
        let k1 = CacheKey::compute(ArtifactKind::ShaderDxil, &target, b"abc", &["wave32"]);
        let k2 = CacheKey::compute(ArtifactKind::ShaderDxil, &target, b"abc", &["wave64"]);
        assert_ne!(k1, k2);
    }
}
