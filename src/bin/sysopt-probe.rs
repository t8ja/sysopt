//! Standalone `sysopt-probe` CLI utility.
//!
//! Any app (Rust, Python, Go, Node, shell) can invoke `sysopt-probe --path <dir> --json`
//! to obtain a live hardware profile and adaptive execution plan for the current host.

use std::path::PathBuf;
use std::process;
use sysopt::{IoStrategy, OptimizationReport, PlanOverrides, WorkloadKind};

const USAGE: &str = "\
Usage: sysopt-probe [OPTIONS]

Options:
  -i, --path <DIR>               Input path to classify backing storage (default: .)
  -o, --out <DIR>                Output path to classify backing storage (default: same as --path)
  -w, --workload <KIND>          Workload kind: mixed | compression | image | io | compute (default: mixed)
      --threads <N>              Override compute worker thread count
      --io-strategy <MODE>       Override I/O strategy: sequential | bounded | parallel
      --io-mode <MODE>           Alias for --io-strategy
      --memory-budget-mb <MB>    Override working-set memory budget in MiB
      --compression-level <1-12> Override adaptive compression level (1..=12)
      --json                     Emit full hardware profile and execution plan as JSON
  -V, --version                  Print version and exit
  -h, --help                     Print help and exit";

fn next_arg(args: &[String], index: &mut usize, flag: &str) -> String {
    *index += 1;
    match args.get(*index) {
        Some(v) => v.clone(),
        None => {
            eprintln!("error: missing value for `{flag}`");
            process::exit(2);
        }
    }
}

fn parse_workload(val: &str) -> WorkloadKind {
    match val {
        "mixed" | "mixed-pipeline" => WorkloadKind::MixedPipeline,
        "compression" | "compression-heavy" => WorkloadKind::CompressionHeavy,
        "image" | "image-processing" => WorkloadKind::ImageProcessing,
        "io" | "streaming-io" => WorkloadKind::StreamingIo,
        "compute" | "compute-bound" => WorkloadKind::ComputeBound,
        other => {
            eprintln!(
                "error: unknown workload `{other}` (expected: mixed, compression, image, io, compute)"
            );
            process::exit(2);
        }
    }
}

fn parse_io_strategy(val: &str) -> IoStrategy {
    match val {
        "sequential" | "seq" => IoStrategy::Sequential,
        "bounded" | "bounded-parallel" => IoStrategy::BoundedParallel,
        "parallel" | "full" => IoStrategy::Parallel,
        other => {
            eprintln!(
                "error: unknown I/O strategy `{other}` (expected: sequential, bounded, parallel)"
            );
            process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input_path = PathBuf::from(".");
    let mut output_path: Option<PathBuf> = None;
    let mut as_json = false;
    let mut workload = WorkloadKind::MixedPipeline;
    let mut overrides = PlanOverrides::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--path" | "-i" => {
                let flag = args[i].clone();
                input_path = PathBuf::from(next_arg(&args, &mut i, &flag));
            }
            "--out" | "-o" => {
                let flag = args[i].clone();
                output_path = Some(PathBuf::from(next_arg(&args, &mut i, &flag)));
            }
            "--workload" | "-w" => {
                let flag = args[i].clone();
                let val = next_arg(&args, &mut i, &flag);
                workload = parse_workload(&val);
            }
            "--threads" => {
                let val = next_arg(&args, &mut i, "--threads");
                overrides.threads = Some(val.parse::<usize>().unwrap_or_else(|_| {
                    eprintln!("error: invalid integer for `--threads`: `{val}`");
                    process::exit(2);
                }));
            }
            "--io-strategy" | "--io-mode" => {
                let flag = args[i].clone();
                let val = next_arg(&args, &mut i, &flag);
                overrides.io_strategy = Some(parse_io_strategy(&val));
            }
            "--memory-budget-mb" => {
                let val = next_arg(&args, &mut i, "--memory-budget-mb");
                overrides.memory_budget_mb = Some(val.parse::<u64>().unwrap_or_else(|_| {
                    eprintln!("error: invalid integer for `--memory-budget-mb`: `{val}`");
                    process::exit(2);
                }));
            }
            "--compression-level" => {
                let val = next_arg(&args, &mut i, "--compression-level");
                overrides.compression_level = Some(val.parse::<u32>().unwrap_or_else(|_| {
                    eprintln!("error: invalid integer for `--compression-level`: `{val}`");
                    process::exit(2);
                }));
            }
            "--version" | "-V" => {
                println!("sysopt-probe {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            unknown => {
                eprintln!("error: unrecognized argument `{unknown}`\n\n{USAGE}");
                process::exit(2);
            }
        }
        i += 1;
    }

    let out_p = output_path.unwrap_or_else(|| input_path.clone());
    let report = OptimizationReport::detect_and_plan(&input_path, &out_p, workload, &overrides);

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return;
    }

    let p = &report.profile;
    let pl = &report.plan;
    println!("=== sysopt Hardware Profile ({}) ===", p.hostname);
    println!(
        "CPU:     {} ({}c / {}t, SIMD: {}, features: {})",
        p.cpu.model_name,
        p.cpu.physical_cores,
        p.cpu.logical_cores,
        p.cpu.simd_tier.as_str(),
        if p.cpu.simd_features.is_empty() {
            "none".to_string()
        } else {
            p.cpu.simd_features.join(", ")
        }
    );
    println!(
        "Memory:  {:.2} GiB avail / {:.2} GiB total (pressure: {}, zram: {})",
        p.memory.available_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        p.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        p.memory.pressure.as_str(),
        p.memory.has_zram
    );
    println!(
        "Input:   {} ({}, mount {}, dev {:?})",
        p.input_storage.probed_path,
        p.input_storage.class.as_str(),
        p.input_storage.mount_point,
        p.input_storage.block_device
    );
    println!(
        "Output:  {} ({}, mount {}, dev {:?})",
        p.output_storage.probed_path,
        p.output_storage.class.as_str(),
        p.output_storage.mount_point,
        p.output_storage.block_device
    );
    println!("GPU:     {}", p.gpu.offload_reason);
    println!("\n=== Adaptive Execution Plan ({:?}) ===", pl.workload);
    println!(
        "Threads: {} | I/O Concurrency: {} ({})",
        pl.compute_threads,
        pl.io_concurrency,
        pl.io_strategy.as_str()
    );
    println!(
        "Budget:  {:.2} GiB | L2 Stripe: {} KiB | Deflate Level: {}",
        pl.memory_budget_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
        pl.stripe_bytes / 1024,
        pl.compression_level
    );
    println!("Rationale:");
    for line in &pl.rationale {
        println!("  - {line}");
    }
}
