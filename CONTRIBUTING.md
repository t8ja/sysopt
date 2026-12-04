# Contributing to `sysopt`

Thank you for your interest in contributing! `sysopt` provides both a reusable Rust library (`sysopt`) and a standalone CLI probe binary (`sysopt-probe`) for hardware auto-detection and adaptive execution planning.

## Development Setup

```bash
git clone https://github.com/t8ja/sysopt.git
cd sysopt
cargo test
```

## Code Quality Checks

Before opening a pull request, please ensure all checks pass locally:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --doc
```

## Extending Platform Telemetry

When adding platform backends (macOS/Windows CPU, cache, RAM, storage, or GPU telemetry; ARM/RISC-V SIMD tiers; or new `WorkloadKind` presets):

- Always preserve graceful fallbacks so `sysopt` never panics or fails to build on minimal, containerized, or virtualized hosts.
- Keep GPU probing strictly non-invasive (read-only telemetry; never initialize CUDA/Vulkan/Metal compute contexts during detection).
- Gate platform-specific helpers and imports cleanly so builds remain warning-free across Linux, macOS, and Windows.
- Include deterministic unit tests for parsing and policy logic so tests do not rely solely on live host hardware.
