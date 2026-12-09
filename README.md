# metal-perf

Command-line instruments for Apple GPU (Metal) compute optimization loops: measure memory
bandwidth, analyze static AGX3 register/occupancy cliffs and code size in under 100 ms before
running on GPU, gate benchmarks with unprivileged AppleSMC thermal/power/Fan and IOReport
`PMP0` + `GPU Stats` telemetry, batch-profile `.gputrace` files with causal M5 bottleneck diagnosis,
attribute compiled GPU binaries and AIR calls, and accept changes with thermal-gated
LOC-regularized interleaved A/B runs.

It wraps Xcode 27's command-line GPU tools (`gpucapture`, `gpudebug`) and the Metal toolchain
(`metal-tt`, `metal-objdump`), and parses AppleSMC, IOReport (`PMP0`, `GPU Stats`, `Energy Model`),
`gpudebug` JSON/heatmaps, FlatBuffer `__GPU_METADATA`, GPU Mach-O DWARF binaries, and AIR bitcode.
Every subcommand supports structured `--json` output for agents alongside human-readable text.

## Install

```sh
cargo install --path . --locked
```

Requirements:

- macOS on Apple silicon.
- Xcode 27 or later for `capture`, `profile`, `shaders`, and `counters` (`gpucapture` and `gpudebug`).
- The Metal toolchain for `shader` (`.metal` / offline `--arch`) and `air` (`xcrun metal-tt`,
  `xcrun metal-objdump`). Install with `xcodebuild -downloadComponent MetalToolchain` if missing.

## Workflow

```mermaid
flowchart LR
    B[bandwidth] -->|roofline| C[capture]
    S0[shader --json] -->|regs, spills, AGX3 cliff| T[telemetry status --wait-cool]
    T -->|cool & nominal| AB[ab run --delta-loc]
    C -->|.gputrace| P[profile]
    P -->|profile directory| S[shaders]
    S -->|hot kernels| K[counters]
    S -->|hot kernels| E[extract]
    E -->|GPU Mach-O| L[lines / inlines]
    A[air] -->|intrinsics| L
    K --> AB
    L --> AB
```

1. **Know the ceiling.** `metal-perf bandwidth [--json]` measures peak read and copy bandwidth across
   4-pass vector/indexed streaming probes. Memory-bound kernels are judged against this measured
   ceiling, not datasheet numbers.
2. **Screen shader edits before touching the GPU (<100 ms).**
   `metal-perf shader <file.metal|.metallib> --function <fn> --threads-per-tg <N> --grid-tgs <G> --json`
   measures stripped code LOC/tokens, compiles in-process with `MTLPipelineOption` compiler stats
   (`0x40003`) or offline via `xcrun metal-tt -arch <arch>` (`__GPU_METADATA,__compute` FlatBuffer),
   and evaluates the exact AGX3 M5 occupancy cliff table (`96` max SG/core, `208 KiB` GPR budget in
   8-GPR pair-blocks, `32 KiB` threadgroup memory, `126` GPR spill threshold, `>512 B` NAX scratch).
3. **Check unprivileged thermal & bandwidth readiness.**
   `metal-perf telemetry status --wait-cool --max-gpu-temp 58 --json` polls `AppleSMC` (`TVDG` GPU
   max °C, `TVMR`/`TVMX` DRAM max °C, `F0Ac`/`F1Ac` fan RPM, `PHPS`/`PPSC`/`PPMC`/`PSTR`/`PDTR` W),
   `IOReport` `PMP0` (`DCS BW`, `AFR BW`, `AGX Mem Latency`) and `GPU Stats` (`GPUPH`, `GPU_CLTM`,
   `PWRCTRL`, `PMU_RC`, `GPU_PPM`), `IOAccelerator` utilization, and `NSProcessInfo.thermalState`.
   `metal-perf telemetry run [--json] -- <cmd>` brackets any run with full SMC + IOReport deltas
   and preserves child exit status.
4. **Capture and batch-profile a trace.**
   `metal-perf capture --out run.gputrace -- ./my-benchmark --iterations 2` records a bounded
   `.gputrace`, then `metal-perf profile run.gputrace --out prof` replays serially at high state via
   batched `gpudebug` invocations (`profile run --embed`, then reload in a fresh session for all
   counter groups, compiler stats, per-dispatch `compute_kernel` counters, and `heatmap/compute`
   top-100 hotspot maps).
5. **Diagnose where time goes and why.** `metal-perf shaders prof [--json]` lists encoder GPU times
   alongside registers, spills, and AGX3 occupancy tiers. `metal-perf counters prof --encoder 1 --peak-bw <GB/s> [--group g=regex] [--dispatches] [--json]`
   aligns APS counter streams with encoder shader spans, flags `<3`-sample (`<40 µs`) aliasing,
   masks bandwidth-saturated (`>=88%` peak read BW) kernels, identifies OMU dominant causes
   (`register_pressure`, `l1_cache_pressure`, `memory_request_stalls`), and prints per-encoder
   causal classifications plus heatmap hotspots.
6. **Attribute compiled code and AIR lowering.**
   - `metal-perf extract --name MyKernel --require-debug --out bin` extracts debug GPU Mach-O slices
     from the Metal shader cache.
   - `metal-perf lines bin/X.bin [--mode layout] [--range 0xA:0xB] [--json]` and
     `metal-perf inlines bin/X.bin [--json]` attribute code bytes to source lines and inlined functions.
   - `metal-perf air <file.metallib|air|rtlib> --function MyKernel --depth 2 [--json]` dumps AIR call
     trees and `air.*` / `llvm.agx*` call counts.
7. **Accept changes with thermal-gated LOC-regularized A/B and hot thermal soak runs.**
   `metal-perf ab run --delta-loc <N> --lambda-pct 0.15 --variant base='./old' --variant new='./new' --metric 'gpu_ms=(\S+)' --out ab [--json]`
   acquires an IOKit sleep assertion, waits for cool idle conditions before every run, records
   `telemetry.json` and `summary.json` (including paired GPU energy `mJ` ratios), rejects on
   `GPU_CLTM` throttling, and evaluates the scale-invariant LOC-regularized gain
   (`net_gain_pct = gain_pct - lambda_pct * max(0, delta_loc) / 100`, rewarding negative-LOC parity
   within `-0.2%`). For sustained hot-GPU throughput and energy under thermal equilibrium, run
   `metal-perf ab soak`. Re-analyze saved directories later with `metal-perf ab report`.

## Reading the numbers

- `profile` and `counters` timings are diagnostic replays (`serial`, `high` state), never acceptance
  benchmarks. Decide changes only with uninstrumented interleaved `ab run` under matching cool thermals.
- APS timeline counters sample roughly every `20 µs`. Kernels shorter than `~40–60 µs` (`<3` samples)
  are flagged `aliased`; inspect `counters --dispatches` (`compute_kernel`) and static `shader` stats instead.
- `lines` and `inlines` report compiled code bytes, not execution time.

## Book

`book/` is a technical reference for Apple GPU compute, prioritizing M5: execution and memory,
compilation, matrix kernels, synchronization, profiling and measured optimization. Build it with:

```sh
mdbook build book
```

## License

MIT
