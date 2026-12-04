//! Non-intrusive GPU and live VRAM contention detection.
//!
//! Designed so multi-app suites (e.g. co-resident LLM servers like `llama-server`)
//! never accidentally OOM or starve active GPU compute workloads.

use serde::{Deserialize, Serialize};
use std::process::Command;

/// Minimum free VRAM (in MiB) required before recommending GPU offload.
const MIN_FREE_VRAM_MIB: u64 = 1536;
/// Maximum VRAM occupancy percentage allowed before keeping compute on CPU.
const MAX_VRAM_OCCUPANCY_PCT: f32 = 75.0;

/// Detected GPU adapter and live VRAM availability.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuDevice {
    pub vendor: String,
    pub name: String,
    pub vram_total_mib: Option<u64>,
    pub vram_used_mib: Option<u64>,
    pub vram_free_mib: Option<u64>,
    pub utilization_pct: Option<u8>,
    pub occupancy_pct: Option<f32>,
}

impl GpuDevice {
    /// Returns `true` if this GPU has sufficient uncontested VRAM for safe offload.
    pub fn has_uncontested_vram(&self) -> bool {
        match (self.vram_total_mib, self.vram_free_mib) {
            (Some(_), Some(free)) => {
                let occ = self.occupancy_pct.unwrap_or(0.0);
                free >= MIN_FREE_VRAM_MIB && occ < MAX_VRAM_OCCUPANCY_PCT
            }
            _ => false,
        }
    }
}

/// Summary of host GPU capability and offload safety.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuProfile {
    pub devices: Vec<GpuDevice>,
    pub offload_recommended: bool,
    pub offload_reason: String,
}

impl GpuProfile {
    /// Probe local GPUs without initializing CUDA/Vulkan contexts (zero VRAM allocation).
    pub fn detect() -> Self {
        let mut devices = probe_nvidia_smi();
        if devices.is_empty() {
            devices = probe_linux_drm();
        }
        Self::from_devices(devices)
    }

    /// Evaluate offload safety from a list of discovered GPU devices.
    pub fn from_devices(devices: Vec<GpuDevice>) -> Self {
        if devices.is_empty() {
            return Self {
                devices,
                offload_recommended: false,
                offload_reason: "No discrete compute GPU detected".to_string(),
            };
        }

        // First, look for any GPU with ample uncontested VRAM (>= 1536 MiB free & < 75% occupied).
        if let Some(dev) = devices.iter().find(|d| d.has_uncontested_vram()) {
            let total = dev.vram_total_mib.unwrap_or(0);
            let free = dev.vram_free_mib.unwrap_or(0);
            let occ = dev.occupancy_pct.unwrap_or(0.0);
            let reason = format!(
                "{} has {} MiB / {} MiB VRAM free ({:.1}% used)",
                dev.name, free, total, occ
            );
            return Self {
                devices,
                offload_recommended: true,
                offload_reason: reason,
            };
        }

        // Otherwise, report the first GPU that has VRAM telemetry as contended.
        if let Some(dev) = devices
            .iter()
            .find(|d| d.vram_total_mib.is_some() && d.vram_free_mib.is_some())
        {
            let total = dev.vram_total_mib.unwrap_or(0);
            let free = dev.vram_free_mib.unwrap_or(0);
            let occ = dev.occupancy_pct.unwrap_or(0.0);
            let reason = format!(
                "{} VRAM is {:.1}% occupied ({} MiB free of {} MiB) — keeping compute on CPU to protect co-resident GPU workloads",
                dev.name, occ, free, total
            );
            return Self {
                devices,
                offload_recommended: false,
                offload_reason: reason,
            };
        }

        Self {
            devices,
            offload_recommended: false,
            offload_reason: "GPU detected via DRM but live VRAM telemetry unavailable — defaulting safely to CPU".to_string(),
        }
    }

    /// Return the best candidate GPU for offload, if offload is recommended.
    pub fn best_offload_device(&self) -> Option<&GpuDevice> {
        if !self.offload_recommended {
            return None;
        }
        self.devices
            .iter()
            .find(|d| d.has_uncontested_vram())
            .or_else(|| self.devices.first())
    }
}

fn probe_nvidia_smi() -> Vec<GpuDevice> {
    let output = match Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,memory.free,utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
    {
        Ok(out) if out.status.success() => out,
        _ => return Vec::new(),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_nvidia_smi_csv(&stdout)
}

fn parse_nvidia_smi_csv(stdout: &str) -> Vec<GpuDevice> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if cols.len() < 5 {
            continue;
        }
        let name = cols[0].to_string();
        let total = cols[1].parse::<u64>().ok();
        let used = cols[2].parse::<u64>().ok();
        let free = cols[3].parse::<u64>().ok();
        let util = cols[4].parse::<u8>().ok();
        let occupancy_pct = match (total, used) {
            (Some(t), Some(u)) if t > 0 => Some((u as f32 / t as f32) * 100.0),
            _ => None,
        };
        devices.push(GpuDevice {
            vendor: "NVIDIA".to_string(),
            name,
            vram_total_mib: total,
            vram_used_mib: used,
            vram_free_mib: free,
            utilization_pct: util,
            occupancy_pct,
        });
    }
    devices
}

fn probe_linux_drm() -> Vec<GpuDevice> {
    #[cfg(target_os = "linux")]
    {
        let mut devices = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("card") || name.contains('-') {
                    continue;
                }
                let dev_dir = entry.path().join("device");
                let vendor_id = std::fs::read_to_string(dev_dir.join("vendor"))
                    .ok()
                    .map(|s| s.trim().to_lowercase());
                let vendor = match vendor_id.as_deref() {
                    Some("0x10de") => "NVIDIA",
                    Some("0x1002") => "AMD",
                    Some("0x8086") => "Intel",
                    _ => continue,
                };
                let total_b = std::fs::read_to_string(dev_dir.join("mem_info_vram_total"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok());
                let used_b = std::fs::read_to_string(dev_dir.join("mem_info_vram_used"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok());
                let total_mib = total_b.map(|b| b / (1024 * 1024));
                let used_mib = used_b.map(|b| b / (1024 * 1024));
                let free_mib = match (total_mib, used_mib) {
                    (Some(t), Some(u)) => Some(t.saturating_sub(u)),
                    _ => None,
                };
                let occ = match (total_mib, used_mib) {
                    (Some(t), Some(u)) if t > 0 => Some((u as f32 / t as f32) * 100.0),
                    _ => None,
                };
                devices.push(GpuDevice {
                    vendor: vendor.to_string(),
                    name: format!("{vendor} DRM ({name})"),
                    vram_total_mib: total_mib,
                    vram_used_mib: used_mib,
                    vram_free_mib: free_mib,
                    utilization_pct: None,
                    occupancy_pct: occ,
                });
            }
        }
        devices
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_nvidia_smi_and_multi_gpu_selection() {
        let csv = "\
NVIDIA GeForce RTX 3090, 24576, 22000, 2576, 95
NVIDIA GeForce RTX 4060, 8192, 512, 7680, 3
";
        let devices = parse_nvidia_smi_csv(csv);
        assert_eq!(devices.len(), 2);
        assert!(!devices[0].has_uncontested_vram());
        assert!(devices[1].has_uncontested_vram());

        let profile = GpuProfile::from_devices(devices);
        assert!(profile.offload_recommended);
        let best = profile.best_offload_device().unwrap();
        assert_eq!(best.name, "NVIDIA GeForce RTX 4060");
    }

    #[test]
    fn test_contended_gpu_protects_coresident_workloads() {
        let csv = "NVIDIA GeForce RTX 3060, 12288, 10800, 1488, 82\n";
        let profile = GpuProfile::from_devices(parse_nvidia_smi_csv(csv));
        assert!(!profile.offload_recommended);
        assert!(profile.best_offload_device().is_none());
        assert!(profile.offload_reason.contains("co-resident GPU workloads"));
    }

    #[test]
    fn test_no_gpu_and_drm_without_vram() {
        let empty = GpuProfile::from_devices(Vec::new());
        assert!(!empty.offload_recommended);

        let drm_only = GpuProfile::from_devices(vec![GpuDevice {
            vendor: "Intel".into(),
            name: "Intel DRM (card0)".into(),
            vram_total_mib: None,
            vram_used_mib: None,
            vram_free_mib: None,
            utilization_pct: None,
            occupancy_pct: None,
        }]);
        assert!(!drm_only.offload_recommended);
        assert!(drm_only.offload_reason.contains("DRM"));
    }
}
