//! Workload-driven adaptive execution planner and thread-safe memory budget guard.

use crate::cpu::SimdTier;
use crate::memory::MemoryPressure;
use crate::storage::{IoStrategy, StorageClass};
use crate::SystemProfile;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Condvar, Mutex};

/// High-level workload profile describing how an application uses hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkloadKind {
    /// Deflate/gzip/zstd/image codec workloads with high per-chunk CPU parallelism (scales well across SMT).
    CompressionHeavy,
    /// Pixel/tensor/DSP kernels sensitive to L2/L3 cache bandwidth and SIMD width.
    ImageProcessing,
    /// Large sequential scans/carving dominated by storage throughput.
    StreamingIo,
    /// Heavy floating-point / branchless math best matched to physical cores.
    ComputeBound,
    /// Combined file I/O + parallel decompression + image compositing + encoding (e.g. `pdn-recover`).
    MixedPipeline,
}

impl WorkloadKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            WorkloadKind::CompressionHeavy => "compression",
            WorkloadKind::ImageProcessing => "image",
            WorkloadKind::StreamingIo => "io",
            WorkloadKind::ComputeBound => "compute",
            WorkloadKind::MixedPipeline => "mixed",
        }
    }
}

impl fmt::Display for WorkloadKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Optional user overrides to pin specific execution parameters.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanOverrides {
    pub threads: Option<usize>,
    pub io_strategy: Option<IoStrategy>,
    pub memory_budget_mb: Option<u64>,
    pub compression_level: Option<u32>,
}

/// GPU offload recommendation produced by the planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuDecision {
    UseGpu {
        device_name: String,
        free_vram_mib: u64,
    },
    CpuOnly {
        reason: String,
    },
}

/// Concrete, ready-to-apply execution parameters derived from host telemetry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub workload: WorkloadKind,
    pub compute_threads: usize,
    pub io_concurrency: usize,
    pub io_strategy: IoStrategy,
    pub same_device_io: bool,
    pub memory_budget_bytes: u64,
    pub stripe_bytes: usize,
    pub mmap_threshold_bytes: u64,
    pub simd_tier: SimdTier,
    pub compression_level: u32,
    pub gpu_decision: GpuDecision,
    pub rationale: Vec<String>,
}

impl ExecutionPlan {
    /// Synthesize an optimal execution plan for `profile`, `workload`, and optional `overrides`.
    pub fn build(
        profile: &SystemProfile,
        workload: WorkloadKind,
        overrides: &PlanOverrides,
    ) -> Self {
        let mut rationale = Vec::new();

        // 1. Worker thread sizing
        let auto_threads = match workload {
            WorkloadKind::CompressionHeavy | WorkloadKind::MixedPipeline => {
                // Independent deflate/inflate chunks scale strongly across SMT threads (e.g. 12 threads on Zen 2 6c/12t).
                // Leave headroom on high-core-count boxes under critical memory pressure.
                if profile.memory.pressure == MemoryPressure::Critical
                    && profile.cpu.logical_cores > 2
                {
                    profile.cpu.physical_cores
                } else {
                    profile.cpu.logical_cores
                }
            }
            WorkloadKind::ComputeBound => profile.cpu.physical_cores,
            WorkloadKind::ImageProcessing => {
                if profile.cpu.has_smt && profile.cpu.logical_cores >= 8 {
                    profile
                        .cpu
                        .logical_cores
                        .saturating_sub(1)
                        .max(profile.cpu.physical_cores)
                } else {
                    profile.cpu.logical_cores
                }
            }
            WorkloadKind::StreamingIo => profile.cpu.physical_cores.clamp(1, 4),
        };
        let compute_threads = overrides.threads.unwrap_or(auto_threads).max(1);
        rationale.push(format!(
            "Compute pool: {} threads ({}c/{}t {}, SIMD: {})",
            compute_threads,
            profile.cpu.physical_cores,
            profile.cpu.logical_cores,
            profile.cpu.model_name,
            profile.cpu.simd_tier.as_str()
        ));

        // 2. Storage-aware I/O scheduling (input + output device aware)
        let same_device_io = profile
            .input_storage
            .same_physical_device(&profile.output_storage);
        let base_io_strategy = if let Some(forced) = overrides.io_strategy {
            rationale.push(format!(
                "I/O strategy overridden by user: {}",
                forced.as_str()
            ));
            forced
        } else if profile.input_storage.class.is_rotational()
            || (same_device_io && profile.output_storage.class.is_rotational())
        {
            rationale.push(format!(
                "Detected spinning HDD ({:?} on {}) — enforcing sequential file reads with posix_fadvise to prevent head thrashing while feeding all {} CPU workers",
                profile.input_storage.device_model.as_deref().unwrap_or("HDD"),
                profile.input_storage.mount_point,
                compute_threads
            ));
            IoStrategy::Sequential
        } else if profile.output_storage.class.is_rotational() {
            rationale.push(format!(
                "Output path resides on spinning HDD ({}) — bounding concurrent file pipelines",
                profile.output_storage.mount_point
            ));
            IoStrategy::Sequential
        } else if matches!(
            profile.input_storage.class,
            StorageClass::Nvme | StorageClass::Tmpfs
        ) {
            rationale.push(format!(
                "Detected {} on {} — enabling parallel multi-file I/O pipeline",
                profile.input_storage.class.as_str(),
                profile.input_storage.mount_point
            ));
            IoStrategy::Parallel
        } else {
            rationale.push(format!(
                "Detected {} on {} — using bounded parallel file I/O",
                profile.input_storage.class.as_str(),
                profile.input_storage.mount_point
            ));
            IoStrategy::BoundedParallel
        };

        let io_concurrency = match base_io_strategy {
            IoStrategy::Sequential => 1,
            IoStrategy::BoundedParallel => (profile.cpu.physical_cores / 2).clamp(1, 3),
            IoStrategy::Parallel => profile.cpu.physical_cores.clamp(1, 6),
        };

        // 3. Memory budget (protects against OOM & zram swap thrashing)
        let auto_budget = profile.memory.safe_working_set_budget();
        let memory_budget_bytes = overrides
            .memory_budget_mb
            .map(|mb| mb.saturating_mul(1024 * 1024))
            .unwrap_or(auto_budget);
        rationale.push(format!(
            "Memory budget: {:.2} GiB (avail {:.2}/{:.2} GiB, pressure: {}{})",
            memory_budget_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            profile.memory.available_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            profile.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            profile.memory.pressure.as_str(),
            if profile.memory.has_zram {
                ", zram active"
            } else {
                ""
            }
        ));

        // 4. L2-cache-friendly stripe sizing for pixel/buffer tiling
        let l2 = profile.cpu.l2_cache_bytes.unwrap_or(512 * 1024);
        // Keep ~1/4 of L2 cache hot per worker thread for src + dst scanlines
        let stripe_bytes = (l2 / 4).clamp(64 * 1024, 512 * 1024);

        // 5. Adaptive compression level (libdeflate level 6 matches/beats zlib-9 speed & ratio)
        let compression_level = overrides
            .compression_level
            .unwrap_or(match workload {
                WorkloadKind::CompressionHeavy | WorkloadKind::MixedPipeline => 6,
                _ => 4,
            })
            .clamp(1, 12);

        // 6. GPU offload policy (never starve co-resident LLM/compute servers)
        let gpu_decision = if let Some(dev) = profile.gpu.best_offload_device() {
            GpuDecision::UseGpu {
                device_name: dev.name.clone(),
                free_vram_mib: dev.vram_free_mib.unwrap_or(0),
            }
        } else {
            GpuDecision::CpuOnly {
                reason: profile.gpu.offload_reason.clone(),
            }
        };
        rationale.push(format!("GPU policy: {}", profile.gpu.offload_reason));

        Self {
            workload,
            compute_threads,
            io_concurrency,
            io_strategy: base_io_strategy,
            same_device_io,
            memory_budget_bytes,
            stripe_bytes,
            mmap_threshold_bytes: 256 * 1024,
            simd_tier: profile.cpu.simd_tier,
            compression_level,
            gpu_decision,
            rationale,
        }
    }

    /// Compute optimal row count per parallel compositing stripe for a given image width (RGBA8 = 4B/px).
    pub fn optimal_stripe_rows(&self, width: usize) -> usize {
        let row_bytes = width.saturating_mul(4).max(1);
        (self.stripe_bytes / row_bytes).clamp(4, 128)
    }
}

/// Thread-safe RAII working-set memory limiter so concurrent pipelines never exceed `memory_budget_bytes`.
///
/// Guarantees forward progress: if a single item is larger than the total budget, it still runs
/// exclusively once all other in-flight items finish.
#[derive(Debug)]
pub struct MemoryBudget {
    budget: u64,
    state: Mutex<u64>,
    cvar: Condvar,
}

/// RAII reservation guard returned by [`MemoryBudget::acquire`] or [`MemoryBudget::try_acquire`].
#[derive(Debug)]
pub struct MemoryPermit<'a> {
    parent: &'a MemoryBudget,
    reserved: u64,
}

impl MemoryPermit<'_> {
    /// Number of bytes reserved by this permit.
    pub fn reserved_bytes(&self) -> u64 {
        self.reserved
    }
}

impl Drop for MemoryPermit<'_> {
    fn drop(&mut self) {
        let mut used = self.parent.state.lock().unwrap();
        *used = used.saturating_sub(self.reserved);
        self.parent.cvar.notify_all();
    }
}

impl MemoryBudget {
    /// Create a new memory budget with a 64 MiB minimum floor.
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            budget: budget_bytes.max(64 * 1024 * 1024),
            state: Mutex::new(0),
            cvar: Condvar::new(),
        }
    }

    /// Total configured memory budget in bytes.
    pub fn budget_bytes(&self) -> u64 {
        self.budget
    }

    /// Bytes currently reserved by active [`MemoryPermit`] guards.
    pub fn used_bytes(&self) -> u64 {
        *self.state.lock().unwrap()
    }

    /// Remaining unreserved bytes before backpressure triggers.
    pub fn available_bytes(&self) -> u64 {
        self.budget.saturating_sub(self.used_bytes())
    }

    /// Block until `bytes` can be safely reserved (or exclusively if `bytes > budget`).
    pub fn acquire(&self, bytes: u64) -> MemoryPermit<'_> {
        let req = bytes.max(1);
        let mut used = self.state.lock().unwrap();
        while *used > 0 && used.saturating_add(req) > self.budget {
            used = self.cvar.wait(used).unwrap();
        }
        *used = used.saturating_add(req);
        MemoryPermit {
            parent: self,
            reserved: req,
        }
    }

    /// Attempt to reserve `bytes` immediately without blocking.
    ///
    /// Returns `Some(MemoryPermit)` if the reservation fits within the remaining budget
    /// (or if no other permits are held and `bytes > budget`), or `None` otherwise.
    pub fn try_acquire(&self, bytes: u64) -> Option<MemoryPermit<'_>> {
        let req = bytes.max(1);
        let mut used = self.state.lock().unwrap();
        if *used > 0 && used.saturating_add(req) > self.budget {
            return None;
        }
        *used = used.saturating_add(req);
        Some(MemoryPermit {
            parent: self,
            reserved: req,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::CpuProfile;
    use crate::gpu::{GpuDevice, GpuProfile};
    use crate::memory::MemoryProfile;
    use crate::storage::StorageProfile;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn mock_profile(
        input_class: StorageClass,
        output_class: StorageClass,
        same_dev: bool,
        pressure: MemoryPressure,
        gpu_free: bool,
    ) -> SystemProfile {
        let cpu = CpuProfile {
            arch: "x86_64".into(),
            model_name: "Mock Ryzen 6c/12t".into(),
            physical_cores: 6,
            logical_cores: 12,
            has_smt: true,
            l1d_cache_bytes: Some(32 * 1024),
            l2_cache_bytes: Some(512 * 1024),
            l3_cache_bytes: Some(32 * 1024 * 1024),
            simd_tier: SimdTier::Avx2Fma,
            simd_features: vec!["avx2".into(), "fma".into()],
        };
        let memory = MemoryProfile {
            total_bytes: 16 * 1024 * 1024 * 1024,
            available_bytes: 8 * 1024 * 1024 * 1024,
            used_bytes: 8 * 1024 * 1024 * 1024,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            has_zram: false,
            pressure,
        };
        let input_storage = StorageProfile {
            probed_path: "/data/in".into(),
            mount_point: "/data".into(),
            fs_type: "ext4".into(),
            block_device: Some("disk0".into()),
            device_model: Some("MockDisk".into()),
            class: input_class,
            rotational: Some(input_class.is_rotational()),
            queue_depth: Some(128),
            recommended_io: IoStrategy::Parallel,
        };
        let output_storage = StorageProfile {
            probed_path: "/data/out".into(),
            mount_point: "/out".into(),
            fs_type: "ext4".into(),
            block_device: Some(if same_dev { "disk0" } else { "disk1" }.into()),
            device_model: Some("MockOut".into()),
            class: output_class,
            rotational: Some(output_class.is_rotational()),
            queue_depth: Some(128),
            recommended_io: IoStrategy::Parallel,
        };
        let gpu = if gpu_free {
            GpuProfile::from_devices(vec![GpuDevice {
                vendor: "NVIDIA".into(),
                name: "Mock RTX".into(),
                vram_total_mib: Some(8192),
                vram_used_mib: Some(512),
                vram_free_mib: Some(7680),
                utilization_pct: Some(5),
                occupancy_pct: Some(6.25),
            }])
        } else {
            GpuProfile::from_devices(Vec::new())
        };
        SystemProfile {
            os: "linux (x86_64)".into(),
            hostname: "mock-host".into(),
            cpu,
            memory,
            input_storage,
            output_storage,
            gpu,
        }
    }

    #[test]
    fn test_workload_thread_sizing_and_overrides() {
        let p = mock_profile(
            StorageClass::Nvme,
            StorageClass::Nvme,
            true,
            MemoryPressure::Low,
            true,
        );
        let d = PlanOverrides::default();

        let mixed = p.plan(WorkloadKind::MixedPipeline, &d);
        assert_eq!(mixed.compute_threads, 12);
        assert_eq!(mixed.io_strategy, IoStrategy::Parallel);
        assert_eq!(mixed.io_concurrency, 6);
        assert_eq!(mixed.compression_level, 6);
        assert!(matches!(mixed.gpu_decision, GpuDecision::UseGpu { .. }));

        let compute = p.plan(WorkloadKind::ComputeBound, &d);
        assert_eq!(compute.compute_threads, 6);
        assert_eq!(compute.compression_level, 4);

        let image = p.plan(WorkloadKind::ImageProcessing, &d);
        assert_eq!(image.compute_threads, 11);

        let io = p.plan(WorkloadKind::StreamingIo, &d);
        assert_eq!(io.compute_threads, 4);

        let overrides = PlanOverrides {
            threads: Some(3),
            io_strategy: Some(IoStrategy::Sequential),
            memory_budget_mb: Some(512),
            compression_level: Some(99),
        };
        let custom = p.plan(WorkloadKind::MixedPipeline, &overrides);
        assert_eq!(custom.compute_threads, 3);
        assert_eq!(custom.io_strategy, IoStrategy::Sequential);
        assert_eq!(custom.io_concurrency, 1);
        assert_eq!(custom.memory_budget_bytes, 512 * 1024 * 1024);
        assert_eq!(custom.compression_level, 12);
    }

    #[test]
    fn test_hdd_and_critical_pressure_policies() {
        let hdd_in = mock_profile(
            StorageClass::Hdd,
            StorageClass::Nvme,
            false,
            MemoryPressure::Critical,
            false,
        );
        let plan = hdd_in.plan(WorkloadKind::MixedPipeline, &PlanOverrides::default());
        assert_eq!(plan.io_strategy, IoStrategy::Sequential);
        assert_eq!(plan.io_concurrency, 1);
        assert_eq!(plan.compute_threads, 6); // scaled down to physical cores under critical pressure
        assert!(matches!(plan.gpu_decision, GpuDecision::CpuOnly { .. }));

        let hdd_out = mock_profile(
            StorageClass::Nvme,
            StorageClass::Hdd,
            false,
            MemoryPressure::Low,
            false,
        );
        let plan_out = hdd_out.plan(WorkloadKind::MixedPipeline, &PlanOverrides::default());
        assert_eq!(plan_out.io_strategy, IoStrategy::Sequential);
        assert_eq!(plan_out.io_concurrency, 1);
    }

    #[test]
    fn test_optimal_stripe_rows() {
        let p = mock_profile(
            StorageClass::Nvme,
            StorageClass::Nvme,
            true,
            MemoryPressure::Low,
            false,
        );
        let plan = p.plan(WorkloadKind::ImageProcessing, &PlanOverrides::default());
        assert_eq!(plan.stripe_bytes, 128 * 1024);
        // 2048 px * 4 B/px = 8 KiB/row -> 128 KiB / 8 KiB = 16 rows
        assert_eq!(plan.optimal_stripe_rows(2048), 16);
        // Huge width clamps at minimum 4 rows
        assert_eq!(plan.optimal_stripe_rows(100_000), 4);
        // Tiny width clamps at maximum 128 rows
        assert_eq!(plan.optimal_stripe_rows(16), 128);
    }

    #[test]
    fn test_memory_budget_concurrency_and_oversized_forward_progress() {
        let budget = Arc::new(MemoryBudget::new(128 * 1024 * 1024));
        assert_eq!(budget.budget_bytes(), 128 * 1024 * 1024);

        let p1 = budget.acquire(100 * 1024 * 1024);
        assert_eq!(p1.reserved_bytes(), 100 * 1024 * 1024);
        // Would exceed budget while p1 is active
        assert!(budget.try_acquire(64 * 1024 * 1024).is_none());

        let b2 = Arc::clone(&budget);
        let handle = thread::spawn(move || {
            // Oversized request (> 128 MiB budget) must wait until p1 drops, then succeed exclusively
            let permit = b2.acquire(256 * 1024 * 1024);
            assert_eq!(permit.reserved_bytes(), 256 * 1024 * 1024);
        });

        thread::sleep(Duration::from_millis(25));
        drop(p1);
        handle.join().expect("worker acquired oversized permit");
        assert_eq!(budget.used_bytes(), 0);
        assert_eq!(budget.available_bytes(), 128 * 1024 * 1024);
    }
}
