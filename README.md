# sysopt

[![CI](https://github.com/t8ja/sysopt/actions/workflows/ci.yml/badge.svg)](https://github.com/t8ja/sysopt/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](Cargo.toml)

Lightweight, safe-Rust hardware auto-detection and adaptive execution optimization engine (`sysopt` library + `sysopt-probe` CLI).

Originally developed inside [`t8ja/pdn-recover`](https://github.com/t8ja/pdn-recover) and extracted into a standalone repository so any Rust, Python, Go, Node, or shell tool can auto-tune thread pools, I/O scheduling, cache tiling, memory backpressure, and GPU offload decisions for whatever machine it runs on.

---

## What It Detects Automatically

- **CPU Topology & Caches:** Physical vs. logical cores (SMT), CPU model name, and L1d / L2 / L3 cache sizes.
- **Runtime SIMD Tier:** Detects `AVX-512`, `AVX2+FMA`, `AVX2`, `SSE4.2`, `SSSE3`, `SSE2`, `ARM-NEON`, or `Scalar` at runtime alongside key ISA flags (`pclmulqdq`, `aes`, `bmi2`, `fma`).
- **Live Memory & `zram` Pressure:** Inspects `MemAvailable`, swap usage, and active `zram` devices to classify pressure (`Low`, `Moderate`, `High`, `Critical`), compute an OOM-safe working-set ceiling, and enforce it with a thread-safe RAII [`MemoryBudget`](src/planner.rs) semaphore.
- **Path-Aware Storage Classification (`NVMe` vs. `SATA SSD` vs. `Spinning HDD` vs. `tmpfs` vs. `Network FS`):** Resolves both input and output paths through `/proc/mounts` and `/sys/dev/block` (following partitions and device-mapper/LVM/LUKS slaves) to detect rotational media and shared physical disks — switching automatically to seek-avoiding sequential file I/O on spinning HDDs while keeping all CPU cores saturated, and enabling parallel multi-file I/O on NVMe/SSD/`tmpfs`.
- **Non-Invasive GPU & Live VRAM Contention Awareness:** Queries GPU VRAM usage read-only via `nvidia-smi` or Linux DRM sysfs without allocating a CUDA/Vulkan context, preventing apps from OOMing or starving co-resident GPU workloads (such as a running `llama-server`).

---

## Using `sysopt` in Rust

Add `sysopt` to your `Cargo.toml`:

```toml
[dependencies]
sysopt = { git = "https://github.com/t8ja/sysopt" }
```

Detect host hardware, build an adaptive [`ExecutionPlan`](src/planner.rs), and apply it to your worker pool and memory limiter:

```rust
use std::path::Path;
use sysopt::{MemoryBudget, OptimizationReport, PlanOverrides, WorkloadKind};

let opt = OptimizationReport::detect_and_plan(
    Path::new("/input/dir"),
    Path::new("/output/dir"),
    WorkloadKind::MixedPipeline,
    &PlanOverrides::default(),
);

println!(
    "Using {} threads ({} I/O concurrency, {})",
    opt.plan.compute_threads,
    opt.plan.io_concurrency,
    opt.plan.io_strategy,
);

// Example: size a Rayon pool from opt.plan.compute_threads
// let pool = rayon::ThreadPoolBuilder::new()
//     .num_threads(opt.plan.compute_threads)
//     .build()?;

// Enforce working-set memory ceiling across concurrent workers
let budget = MemoryBudget::new(opt.plan.memory_budget_bytes);
let _permit = budget.acquire(64 * 1024 * 1024);
```

### Workload Presets (`WorkloadKind`)

| Variant | CLI `--workload` | Tuning Strategy |
| :--- | :--- | :--- |
| `MixedPipeline` | `mixed` | Full logical threads (falls back to physical cores under critical memory pressure), compression level 6 |
| `CompressionHeavy` | `compression` | Scales across SMT threads for independent deflate/zstd chunks, compression level 6 |
| `ImageProcessing` | `image` | High-bandwidth SIMD + L2-cache-friendly stripe sizing (`optimal_stripe_rows`), leaves 1 thread headroom on >=8t SMT hosts |
| `ComputeBound` | `compute` | Pins to physical core count for branchless / FP-heavy kernels |
| `StreamingIo` | `io` | Caps compute pool at 1–4 threads to avoid contending with sequential storage scans |

---

## Using `sysopt-probe` From Python / Go / Node / Shell

`sysopt` ships with a zero-runtime-dependency `sysopt-probe` CLI binary that outputs either a human-readable summary or structured JSON matching `OptimizationReport`:

```bash
# Human-readable hardware profile and execution plan
sysopt-probe --path /mnt/data --out ./out --workload mixed

# Machine-readable JSON for external tools and scripts
sysopt-probe --path /mnt/data --out ./out --workload mixed --json

# Override specific parameters manually
sysopt-probe --path /mnt/data --threads 8 --io-strategy sequential --memory-budget-mb 4096 --json
```

Example Python integration:

```python
import json, subprocess

report = json.loads(
    subprocess.check_output(
        ["sysopt-probe", "--path", "/mnt/data", "--out", "./out", "--workload", "mixed", "--json"],
        text=True,
    )
)
threads = report["plan"]["compute_threads"]
io_strategy = report["plan"]["io_strategy"]
budget_bytes = report["plan"]["memory_budget_bytes"]
```

---

## Building

Requires a Rust toolchain (`rustup` / `cargo`, MSRV 1.87).

### Portable release build
```bash
git clone https://github.com/t8ja/sysopt.git
cd sysopt
cargo build --release
```

### Native CPU-tuned release build
Compiles with `-C target-cpu=native` for the local host:
```bash
./build-native.sh
```

The CLI binary is written to `target/release/sysopt-probe`. You can also install it directly with Cargo:
```bash
cargo install --git https://github.com/t8ja/sysopt --bin sysopt-probe
```

---

## Development & Tests

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --doc
cargo run --example basic
```

See [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md), and [SECURITY.md](SECURITY.md) for guidelines and history.

---

## Origin, Credits & License

`sysopt` was originally created inside [`t8ja/pdn-recover`](https://github.com/t8ja/pdn-recover) (v2.0.0) and extracted here as a standalone crate for reuse across projects.

Co-authored by **t8ja** & **Neon** — see [AUTHORS.md](AUTHORS.md).

Licensed under the [MIT License](LICENSE).
