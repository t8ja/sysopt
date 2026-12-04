# Changelog

All notable changes to `sysopt` are documented in this file.

## [0.1.0] — Standalone Repository Extraction

Extracted from [`t8ja/pdn-recover`](https://github.com/t8ja/pdn-recover) (v2.0.0) into its own standalone repository and Cargo package (`t8ja/sysopt`).

### Added
- Standalone root-level Cargo crate (`sysopt`) and CLI binary (`sysopt-probe`) ready to be consumed directly via Cargo (`git = "https://github.com/t8ja/sysopt"`) or invoked from non-Rust tools via `sysopt-probe --json`.
- `sysopt-probe` CLI flags for `--version` / `-V` and execution plan overrides (`--threads`, `--io-strategy`, `--memory-budget-mb`, `--compression-level`), plus strict validation for unrecognized arguments.
- Additive `MemoryBudget` inspection and non-blocking APIs (`budget_bytes`, `used_bytes`, `available_bytes`, `try_acquire`, `MemoryPermit::reserved_bytes`) and `Display` implementations for core enums (`SimdTier`, `MemoryPressure`, `StorageClass`, `IoStrategy`, `WorkloadKind`).
- Runnable usage example (`examples/basic.rs`) and comprehensive unit & CLI integration test suite.
- Cross-platform GitHub Actions CI (`ubuntu-latest`, `macos-latest`, `windows-latest`) and tagged release packaging workflow for `sysopt-probe`.

### Fixed
- Eliminated unused-import, dead-code, and `needless_return` compiler/Clippy warnings on non-Linux and `aarch64` targets.
- Fixed `strip_partition_suffix` so whole-disk names without partition suffixes (`nvme0n1`, `mmcblk0`, `dm-0`, `md0`, `loop0`) are preserved intact, and made Linux sysfs slave traversal handle multi-layer device-mapper stacks (e.g., LVM over LUKS).
- Improved multi-GPU offload selection to pick the first GPU with uncontested VRAM rather than stopping on a busy primary GPU.
