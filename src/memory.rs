//! Memory, swap, and zram pressure detection for OOM-safe execution planning.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Current host memory pressure level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryPressure {
    Low,
    Moderate,
    High,
    Critical,
}

impl MemoryPressure {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryPressure::Low => "Low",
            MemoryPressure::Moderate => "Moderate",
            MemoryPressure::High => "High",
            MemoryPressure::Critical => "Critical",
        }
    }
}

impl fmt::Display for MemoryPressure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detected RAM, swap, and zram state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryProfile {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub has_zram: bool,
    pub pressure: MemoryPressure,
}

impl MemoryProfile {
    /// Detect current host memory and swap/zram status.
    pub fn detect() -> Self {
        let (total, avail, swap_total, swap_free) =
            read_meminfo().unwrap_or((8 * 1024 * 1024 * 1024, 4 * 1024 * 1024 * 1024, 0, 0));
        let has_zram = detect_zram();
        Self::from_raw_stats(total, avail, swap_total, swap_free, has_zram)
    }

    pub(crate) fn from_raw_stats(
        total: u64,
        avail: u64,
        swap_total: u64,
        swap_free: u64,
        has_zram: bool,
    ) -> Self {
        let used = total.saturating_sub(avail);
        let swap_used = swap_total.saturating_sub(swap_free);

        let avail_ratio = if total > 0 {
            avail as f64 / total as f64
        } else {
            0.5
        };

        let pressure = if avail < 512 * 1024 * 1024 || avail_ratio < 0.08 {
            MemoryPressure::Critical
        } else if avail < 2 * 1024 * 1024 * 1024 || avail_ratio < 0.20 {
            MemoryPressure::High
        } else if avail_ratio < 0.40 || swap_used > 512 * 1024 * 1024 {
            MemoryPressure::Moderate
        } else {
            MemoryPressure::Low
        };

        Self {
            total_bytes: total,
            available_bytes: avail,
            used_bytes: used,
            swap_total_bytes: swap_total,
            swap_used_bytes: swap_used,
            has_zram,
            pressure,
        }
    }

    /// Compute a safe working-set ceiling in bytes that avoids zram/swap thrashing.
    pub fn safe_working_set_budget(&self) -> u64 {
        let fraction = match self.pressure {
            MemoryPressure::Low => 0.60,
            MemoryPressure::Moderate => {
                if self.has_zram {
                    0.45
                } else {
                    0.50
                }
            }
            MemoryPressure::High => 0.30,
            MemoryPressure::Critical => 0.15,
        };
        let budget = (self.available_bytes as f64 * fraction) as u64;
        // Always leave at least a small floor for a single item unless critically low
        budget.max(128 * 1024 * 1024)
    }
}

fn read_meminfo() -> Option<(u64, u64, u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/meminfo").ok()?;
        parse_meminfo(&content)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(content: &str) -> Option<(u64, u64, u64, u64)> {
    let mut total = 0u64;
    let mut avail = 0u64;
    let mut free = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let key = match parts.next() {
            Some(k) => k,
            None => continue,
        };
        let val_kb = match parts.next().and_then(|v| v.parse::<u64>().ok()) {
            Some(v) => v * 1024,
            None => continue,
        };
        match key {
            "MemTotal:" => total = val_kb,
            "MemAvailable:" => avail = val_kb,
            "MemFree:" => free = val_kb,
            "SwapTotal:" => swap_total = val_kb,
            "SwapFree:" => swap_free = val_kb,
            _ => {}
        }
    }
    if avail == 0 {
        avail = free;
    }
    if total > 0 {
        Some((total, avail, swap_total, swap_free))
    } else {
        None
    }
}

fn detect_zram() -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(swaps) = std::fs::read_to_string("/proc/swaps") {
            return swaps.lines().any(|l| l.contains("zram"));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;

    #[test]
    fn test_pressure_classification() {
        let low = MemoryProfile::from_raw_stats(16 * GIB, 10 * GIB, 0, 0, false);
        assert_eq!(low.pressure, MemoryPressure::Low);
        assert_eq!(low.safe_working_set_budget(), (10 * GIB) * 6 / 10);

        let mod_no_zram = MemoryProfile::from_raw_stats(16 * GIB, 5 * GIB, 0, 0, false);
        assert_eq!(mod_no_zram.pressure, MemoryPressure::Moderate);
        assert_eq!(mod_no_zram.safe_working_set_budget(), (5 * GIB) / 2);

        let mod_zram = MemoryProfile::from_raw_stats(16 * GIB, 10 * GIB, 4 * GIB, 3 * GIB, true);
        assert_eq!(mod_zram.pressure, MemoryPressure::Moderate);
        assert_eq!(
            mod_zram.safe_working_set_budget(),
            ((10 * GIB) as f64 * 0.45) as u64
        );

        let high = MemoryProfile::from_raw_stats(16 * GIB, 2 * GIB, 0, 0, false);
        assert_eq!(high.pressure, MemoryPressure::High);

        let crit = MemoryProfile::from_raw_stats(16 * GIB, 256 * MIB, 0, 0, false);
        assert_eq!(crit.pressure, MemoryPressure::Critical);
        // Enforces 128 MiB floor
        assert_eq!(crit.safe_working_set_budget(), 128 * MIB);
    }

    #[test]
    fn test_parse_meminfo() {
        let sample = "\
MemTotal:       16384000 kB
MemFree:         2000000 kB
MemAvailable:    8192000 kB
SwapTotal:       4096000 kB
SwapFree:        3072000 kB
";
        let (total, avail, sw_total, sw_free) = parse_meminfo(sample).unwrap();
        assert_eq!(total, 16_384_000 * 1024);
        assert_eq!(avail, 8_192_000 * 1024);
        assert_eq!(sw_total, 4_096_000 * 1024);
        assert_eq!(sw_free, 3_072_000 * 1024);
    }
}
