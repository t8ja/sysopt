//! CPU topology, cache hierarchy, and runtime SIMD capability detection.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Highest runtime SIMD instruction set tier supported by the active CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SimdTier {
    Scalar,
    Sse2,
    Ssse3,
    Sse42,
    Avx2,
    Avx2Fma,
    Avx512,
    Neon,
}

impl SimdTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            SimdTier::Scalar => "Scalar",
            SimdTier::Sse2 => "SSE2",
            SimdTier::Ssse3 => "SSSE3",
            SimdTier::Sse42 => "SSE4.2",
            SimdTier::Avx2 => "AVX2",
            SimdTier::Avx2Fma => "AVX2+FMA",
            SimdTier::Avx512 => "AVX-512",
            SimdTier::Neon => "ARM-NEON",
        }
    }
}

impl fmt::Display for SimdTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detected CPU hardware characteristics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuProfile {
    pub arch: String,
    pub model_name: String,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub has_smt: bool,
    pub l1d_cache_bytes: Option<usize>,
    pub l2_cache_bytes: Option<usize>,
    pub l3_cache_bytes: Option<usize>,
    pub simd_tier: SimdTier,
    pub simd_features: Vec<String>,
}

impl CpuProfile {
    /// Detect CPU topology, caches, and runtime SIMD capabilities.
    pub fn detect() -> Self {
        let arch = std::env::consts::ARCH.to_string();
        let logical_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        let model_name = detect_cpu_model().unwrap_or_else(|| format!("{arch} CPU"));
        let physical_cores = detect_physical_cores().unwrap_or(
            if logical_cores >= 4 && logical_cores.is_multiple_of(2) {
                logical_cores / 2
            } else {
                logical_cores
            },
        );
        let physical_cores = physical_cores.clamp(1, logical_cores);
        let has_smt = logical_cores > physical_cores;

        let (l1d_cache_bytes, l2_cache_bytes, l3_cache_bytes) = detect_cache_sizes();
        let (simd_tier, simd_features) = detect_simd();

        Self {
            arch,
            model_name,
            physical_cores,
            logical_cores,
            has_smt,
            l1d_cache_bytes,
            l2_cache_bytes,
            l3_cache_bytes,
            simd_tier,
            simd_features,
        }
    }
}

fn detect_cpu_model() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = std::fs::read_to_string("/proc/cpuinfo") {
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("model name") {
                    if let Some((_, val)) = rest.split_once(':') {
                        let trimmed = val.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn detect_physical_cores() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        use std::collections::HashSet;
        use std::fs;

        let mut core_pairs: HashSet<(String, String)> = HashSet::new();
        if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if let Some(rest) = s.strip_prefix("cpu") {
                    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                        let topo = entry.path().join("topology");
                        let pkg = fs::read_to_string(topo.join("physical_package_id"))
                            .unwrap_or_else(|_| "0".into())
                            .trim()
                            .to_string();
                        let core = match fs::read_to_string(topo.join("core_id")) {
                            Ok(v) => v.trim().to_string(),
                            Err(_) => continue,
                        };
                        core_pairs.insert((pkg, core));
                    }
                }
            }
        }
        if !core_pairs.is_empty() {
            return Some(core_pairs.len());
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_sysfs_cache_size(s: &str) -> Option<usize> {
    let trimmed = s.trim();
    if let Some(k) = trimmed.strip_suffix('K') {
        k.parse::<usize>().ok().map(|v| v * 1024)
    } else if let Some(m) = trimmed.strip_suffix('M') {
        m.parse::<usize>().ok().map(|v| v * 1024 * 1024)
    } else {
        trimmed.parse::<usize>().ok()
    }
}

fn detect_cache_sizes() -> (Option<usize>, Option<usize>, Option<usize>) {
    #[cfg(target_os = "linux")]
    {
        use std::fs;

        let mut l1d = None;
        let mut l2 = None;
        let mut l3 = None;
        let base = std::path::Path::new("/sys/devices/system/cpu/cpu0/cache");
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let p = entry.path();
                let level = fs::read_to_string(p.join("level"))
                    .ok()
                    .and_then(|v| v.trim().parse::<u8>().ok());
                let ctype = fs::read_to_string(p.join("type"))
                    .ok()
                    .map(|v| v.trim().to_string());
                let size = fs::read_to_string(p.join("size"))
                    .ok()
                    .and_then(|v| parse_sysfs_cache_size(&v));
                match (level, ctype.as_deref(), size) {
                    (Some(1), Some("Data"), Some(sz)) => l1d = Some(sz),
                    (Some(2), _, Some(sz)) => l2 = Some(sz),
                    (Some(3), _, Some(sz)) => l3 = Some(sz),
                    _ => {}
                }
            }
        }
        (l1d, l2, l3)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (None, None, None)
    }
}

fn detect_simd() -> (SimdTier, Vec<String>) {
    let mut features = Vec::new();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        let mut tier = SimdTier::Scalar;
        if std::arch::is_x86_feature_detected!("sse2") {
            features.push("sse2".into());
            tier = SimdTier::Sse2;
        }
        if std::arch::is_x86_feature_detected!("ssse3") {
            features.push("ssse3".into());
            tier = SimdTier::Ssse3;
        }
        if std::arch::is_x86_feature_detected!("sse4.2") {
            features.push("sse4.2".into());
            tier = SimdTier::Sse42;
        }
        if std::arch::is_x86_feature_detected!("pclmulqdq") {
            features.push("pclmulqdq".into());
        }
        if std::arch::is_x86_feature_detected!("aes") {
            features.push("aes".into());
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            features.push("avx2".into());
            tier = SimdTier::Avx2;
        }
        if std::arch::is_x86_feature_detected!("fma") {
            features.push("fma".into());
            if tier == SimdTier::Avx2 {
                tier = SimdTier::Avx2Fma;
            }
        }
        if std::arch::is_x86_feature_detected!("bmi2") {
            features.push("bmi2".into());
        }
        if std::arch::is_x86_feature_detected!("avx512f") {
            features.push("avx512f".into());
            tier = SimdTier::Avx512;
        }
        (tier, features)
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            features.push("neon".into());
            (SimdTier::Neon, features)
        } else {
            (SimdTier::Scalar, features)
        }
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
    {
        (SimdTier::Scalar, features)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sysfs_cache_size() {
        assert_eq!(parse_sysfs_cache_size("32K\n"), Some(32 * 1024));
        assert_eq!(parse_sysfs_cache_size("512K"), Some(512 * 1024));
        assert_eq!(parse_sysfs_cache_size("16M\n"), Some(16 * 1024 * 1024));
        assert_eq!(parse_sysfs_cache_size("65536"), Some(65536));
        assert_eq!(parse_sysfs_cache_size("invalid"), None);
    }

    #[test]
    fn test_simd_tier_display_and_ordering() {
        assert_eq!(SimdTier::Avx2Fma.as_str(), "AVX2+FMA");
        assert_eq!(SimdTier::Avx512.to_string(), "AVX-512");
        assert_eq!(SimdTier::Neon.to_string(), "ARM-NEON");
        assert!(SimdTier::Avx512 > SimdTier::Avx2Fma);
        assert!(SimdTier::Avx2 > SimdTier::Sse42);
    }

    #[test]
    fn test_cpu_profile_detect_invariants() {
        let cpu = CpuProfile::detect();
        assert!(!cpu.arch.is_empty());
        assert!(!cpu.model_name.is_empty());
        assert!(cpu.physical_cores >= 1);
        assert!(cpu.logical_cores >= cpu.physical_cores);
        assert_eq!(cpu.has_smt, cpu.logical_cores > cpu.physical_cores);
    }
}
