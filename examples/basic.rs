//! Minimal example demonstrating hardware auto-detection, execution planning,
//! and RAII working-set memory backpressure with `sysopt`.

use std::path::Path;
use sysopt::{MemoryBudget, OptimizationReport, PlanOverrides, WorkloadKind};

fn main() {
    let report = OptimizationReport::detect_and_plan(
        Path::new("."),
        Path::new("."),
        WorkloadKind::MixedPipeline,
        &PlanOverrides::default(),
    );

    println!(
        "Host: {} ({}) — {} ({}c/{}t, SIMD: {})",
        report.profile.hostname,
        report.profile.os,
        report.profile.cpu.model_name,
        report.profile.cpu.physical_cores,
        report.profile.cpu.logical_cores,
        report.profile.cpu.simd_tier,
    );
    println!(
        "Plan: {} compute threads, {} I/O workers ({}), {:.2} GiB memory budget",
        report.plan.compute_threads,
        report.plan.io_concurrency,
        report.plan.io_strategy,
        report.plan.memory_budget_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
    );

    let budget = MemoryBudget::new(report.plan.memory_budget_bytes);
    {
        let permit = budget.acquire(32 * 1024 * 1024);
        println!(
            "Reserved {} MiB ({} MiB remaining)",
            permit.reserved_bytes() / (1024 * 1024),
            budget.available_bytes() / (1024 * 1024),
        );
    }
    println!("Released reservation; used = {} bytes", budget.used_bytes());
}
