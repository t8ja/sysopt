//! `sysopt` — Reusable Hardware Auto-Detection & Adaptive Execution Optimization Engine.
//!
//! Originally developed inside [`pdn-recover`](https://github.com/t8ja/pdn-recover) by
//! **t8ja & Neon**, `sysopt` is designed to be dropped into any application:
//! - Detects CPU physical/logical topology, cache hierarchy, and runtime SIMD tier (`AVX-512` / `AVX2+FMA` / `SSE4.2` / `NEON`).
//! - Detects live available RAM, swap, and `zram` pressure to prevent OOM and swap thrashing.
//! - Resolves input & output filesystem paths to their physical block devices (NVMe vs. SATA SSD vs. spinning HDD vs. `tmpfs`).
//! - Probes GPU VRAM occupancy non-invasively so co-resident AI/LLM servers are never starved.
//! - Synthesizes a concrete [`ExecutionPlan`] with thread counts, I/O concurrency, cache tile sizing, and a thread-safe [`MemoryBudget`].
//!
//! # Quick Start
//!
//! ```rust
//! use std::path::Path;
//! use sysopt::{MemoryBudget, OptimizationReport, PlanOverrides, WorkloadKind};
//!
//! let report = OptimizationReport::detect_and_plan(
//!     Path::new("."),
//!     Path::new("."),
//!     WorkloadKind::MixedPipeline,
//!     &PlanOverrides::default(),
//! );
//!
//! assert!(report.plan.compute_threads >= 1);
//! let budget = MemoryBudget::new(report.plan.memory_budget_bytes);
//! let _permit = budget.acquire(16 * 1024 * 1024);
//! ```

#![forbid(unsafe_code)]

pub mod cpu;
pub mod gpu;
pub mod memory;
pub mod planner;
pub mod storage;

pub use cpu::{CpuProfile, SimdTier};
pub use gpu::{GpuDevice, GpuProfile};
pub use memory::{MemoryPressure, MemoryProfile};
pub use planner::{
    ExecutionPlan, GpuDecision, MemoryBudget, MemoryPermit, PlanOverrides, WorkloadKind,
};
pub use storage::{IoStrategy, StorageClass, StorageProfile};

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Complete snapshot of host hardware and target-path storage characteristics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemProfile {
    pub os: String,
    pub hostname: String,
    pub cpu: CpuProfile,
    pub memory: MemoryProfile,
    pub input_storage: StorageProfile,
    pub output_storage: StorageProfile,
    pub gpu: GpuProfile,
}

impl SystemProfile {
    /// Detect full system hardware profile tailored to `input_path` and `output_path`.
    pub fn detect(input_path: &Path, output_path: &Path) -> Self {
        let os = format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH);
        let hostname = detect_hostname();
        let cpu = CpuProfile::detect();
        let memory = MemoryProfile::detect();
        let input_storage = StorageProfile::detect_for_path(input_path);
        let output_storage = StorageProfile::detect_for_path(output_path);
        let gpu = GpuProfile::detect();

        Self {
            os,
            hostname,
            cpu,
            memory,
            input_storage,
            output_storage,
            gpu,
        }
    }

    /// Detect system hardware using the current working directory for both input and output storage.
    pub fn detect_current_dir() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        Self::detect(&cwd, &cwd)
    }

    /// Generate an adaptive [`ExecutionPlan`] for the specified [`WorkloadKind`].
    pub fn plan(&self, workload: WorkloadKind, overrides: &PlanOverrides) -> ExecutionPlan {
        ExecutionPlan::build(self, workload, overrides)
    }
}

/// Combined serializable bundle of detected hardware + computed execution plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizationReport {
    pub profile: SystemProfile,
    pub plan: ExecutionPlan,
}

impl OptimizationReport {
    /// Detect host hardware for `input_path` and `output_path` and compute an [`ExecutionPlan`].
    pub fn detect_and_plan(
        input_path: &Path,
        output_path: &Path,
        workload: WorkloadKind,
        overrides: &PlanOverrides,
    ) -> Self {
        let profile = SystemProfile::detect(input_path, output_path);
        let plan = profile.plan(workload, overrides);
        Self { profile, plan }
    }
}

fn detect_hostname() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
            let trimmed = h.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_and_plan_runs_cleanly() {
        let report = OptimizationReport::detect_and_plan(
            Path::new("."),
            Path::new("."),
            WorkloadKind::MixedPipeline,
            &PlanOverrides::default(),
        );
        assert!(report.profile.cpu.logical_cores >= 1);
        assert!(report.profile.cpu.physical_cores >= 1);
        assert!(report.profile.memory.total_bytes > 0);
        assert!(report.plan.compute_threads >= 1);
        assert!(report.plan.io_concurrency >= 1);
        assert!(report.plan.memory_budget_bytes >= 64 * 1024 * 1024);
        assert!(!report.plan.rationale.is_empty());
    }

    #[test]
    fn test_detect_current_dir_and_json_roundtrip() {
        let profile = SystemProfile::detect_current_dir();
        let plan = profile.plan(WorkloadKind::CompressionHeavy, &PlanOverrides::default());
        let report = OptimizationReport { profile, plan };

        let json = serde_json::to_string(&report).expect("serialize report");
        let parsed: OptimizationReport = serde_json::from_str(&json).expect("deserialize report");
        assert_eq!(parsed.plan.workload, WorkloadKind::CompressionHeavy);
        assert_eq!(parsed.plan.compute_threads, report.plan.compute_threads);
    }

    #[test]
    fn test_memory_budget_raii() {
        let budget = MemoryBudget::new(256 * 1024 * 1024);
        {
            let _p1 = budget.acquire(128 * 1024 * 1024);
            let _p2 = budget.acquire(100 * 1024 * 1024);
            assert_eq!(budget.used_bytes(), 228 * 1024 * 1024);
        }
        // After dropping permits, full budget is available again
        assert_eq!(budget.used_bytes(), 0);
        let _p3 = budget.acquire(200 * 1024 * 1024);
    }
}
