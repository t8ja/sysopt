# Security Policy

## Design & Safety Guarantees

`sysopt` performs read-only hardware introspection and adaptive execution planning:

- **Safe Rust Core:** All hardware telemetry parsing (`/proc`, `/sys`, `nvidia-smi` output) and execution planning are implemented in safe Rust (`#![forbid(unsafe_code)]`).
- **Non-Invasive GPU Probing:** GPU detection queries telemetry read-only without initializing CUDA or Vulkan contexts, avoiding VRAM allocations or interference with co-resident GPU workloads.
- **Graceful Degradation:** Malformed, restricted, or missing system files never panic; `sysopt` always degrades to conservative defaults.

## Reporting a Vulnerability

If you discover a panic on unexpected host telemetry, command-execution safety bug, or other security issue:

1. Please **do not** disclose exploit details publicly before a fix is available.
2. Open a [GitHub Security Advisory](https://github.com/t8ja/sysopt/security/advisories/new) or contact the maintainers directly with a minimal reproducer and the output of `sysopt-probe --version`.
