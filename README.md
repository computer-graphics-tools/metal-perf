# metal-perf

Performance instruments for GPUs, as a command-line tool and a Rust library. `roofline` measures what a chip can do at
most and `shader` shows what the compiler made of a kernel, both through Metal on macOS and Vulkan elsewhere. Everything
else is for Apple silicon, NVIDIA GPUs and Android phones. GPU first: traces, hardware counters and memory bandwidth. Around it: CPU, Neural Engine, memory, power,
temperatures and per-process use, all without `sudo`. A/B runs turn measurements into a verdict.

It wraps Xcode 27's GPU tools (`gpucapture`, `gpudebug`) and the Metal toolchain (`metal-tt`, `metal-objdump`),
and reads AppleSMC, IOReport, IOKit, GPU binaries and AIR bitcode itself.

## Install

```sh
cargo install metal-perf --locked
```

Requirements:

- macOS on Apple silicon. Windows, Linux and Android have `roofline`, `shader`, `counters` and `telemetry status`, on a GPU
  with a Vulkan 1.3 driver. `roofline` also needs 16-bit floats, `shader` a driver with
  `VK_KHR_pipeline_executable_properties`.
- There, `counters run` and `counters kernel` read NVIDIA GPUs through CUPTI from the
  [CUDA toolkit](https://developer.nvidia.com/cuda-downloads), in an account that may read performance counters. On Android,
  `counters run` needs an `adb` shell and nothing else.
- Xcode 27 or later for `capture` and `profile` (`gpucapture` and `gpudebug`).
- The Metal toolchain for `shader` with `--arch`, `--define` or `--include` and `air` (`xcrun metal-tt`,
  `xcrun metal-objdump`). Install with `xcodebuild -downloadComponent MetalToolchain` if missing.

`metal-perf host` lists the chip and which Apple GPU tools the Mac has.

## Conventions

- **Missing is not zero.** A value the system does not report is `null` in JSON and `n/a` in text.
- **JSON.** Every command except `capture` and `profile` takes `--json` and prints
  `{"meta": {schema, version, command, host}, "result": …}`.
- **Remote Macs.** `metal-perf --host <ssh destination> …` runs the command there. It must be installed there,
  and file paths are paths there. From Windows and Linux only `roofline`, `shader`, `counters` and
  `telemetry status` can be sent.
- **Exit codes.** `ab` exits with 0 for `keep`, 3 for `reject` and 4 for `inconclusive`. A comparison of three or more
  variants has no single verdict and exits with 0. Wrong arguments exit with 2 and every other failure with 1; `telemetry run`
  also exits with 1 when its command fails. A verdict needs at least four paired rounds after warm-up, a 95% confidence
  interval that supports it, and runs known not to have throttled.

## Library

```toml
[dependencies]
metal-perf = { version = "0.5", default-features = false }
```

```rust,no_run
use std::time::Duration;

use metal_perf::telemetry::Sampler;

fn main() -> Result<(), metal_perf::telemetry::Error> {
    let telemetry = Sampler::open()?.sample(Duration::from_millis(250))?;
    println!("GPU {:?} W at {:?} °C", telemetry.gpu_power_w, telemetry.smc.gpu_temp_c);
    Ok(())
}
```

The default `cli` feature adds `metal_perf::cli::run`, which embeds the whole command line in another tool.

## Workflow

```mermaid
flowchart LR
    B[roofline] -->|roofline| C[capture]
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

1. **Know the ceiling.** `metal-perf roofline [--json]` measures the chip's peak FP32 and FP16 multiply-add rate and its
   peak memory bandwidth. Add `--flops <N> --dram-bytes <N> [--fp16] [--gpu-ms <T>]` for one run of a kernel to learn
   whether arithmetic or memory limits it, the fastest possible time, and how close the measured time is. That covers
   arithmetic on the shader cores, not on the matrix units. The command also
   measures how fast the matrix units multiply: the Neural Accelerators in M5 and later GPU cores and, through Vulkan,
   tensor cores and their like. `staging` tells whether a kernel should copy cached data that it reads again into
   threadgroup memory, which depends on the chip: below 1 the copy is faster. On macOS the command warns when other GPU
   work lowers the ceilings. `metal-perf bandwidth` measures only memory, for more grid sizes.
2. **Screen shader edits before running them.**
   `metal-perf shader <file.metal|.metallib> --function <fn> --threads-per-tg <N> --grid-tgs <G> --json`
   measures stripped code LOC/tokens, compiles in-process with `MTLPipelineOption` compiler stats
   (`0x40003`) or offline via `xcrun metal-tt -arch <arch>` (`__GPU_METADATA,__compute` FlatBuffer),
   and reports registers, spills and code size on every chip. On M1-generation GPUs it also gives occupancy tiers (at
   most `96` SIMD groups per core, `208 KiB` of registers in 8-register steps, `32 KiB` of threadgroup memory). M3 and
   later chips allocate registers while a kernel runs and have no such fixed tiers; M2 was not measured.
   On Windows and Linux, `metal-perf shader <file.spv>... [--function <fn>] [--const <id_or_name>=<type>:<value>] [--json]`
   compiles a SPIR-V kernel and prints what the driver tells about it. On NVIDIA that is registers and code size, and the
   memory that the driver added because values did not fit into the registers. With `nvdisasm` from the
   CUDA toolkit in `PATH` or below `CUDA_PATH` it also counts the compiled instructions of every loop by kind, which shows
   register copies and byte shuffles that the source does not. Several modules, such as versions of
   one kernel, are shown side by side, and `result` is then a list.
3. **Check unprivileged thermal & bandwidth readiness.**
   `metal-perf telemetry status --wait-cool --max-gpu-temp 58 --json` polls `AppleSMC` (GPU, DRAM, CPU, Neural Engine and hottest die temperature, fans and power),
   `IOReport` memory traffic and latency and `GPU Stats` (`GPUPH`, `GPU_CLTM`, `PWRCTRL`, `PMU_RC`, `GPU_PPM`), `IOAccelerator` utilization, and `NSProcessInfo.thermalState`.
   `metal-perf telemetry run [--json] -- <cmd>` reports what the machine and the command's own process did
   meanwhile (CPU and GPU time, peak memory, energy) and fails if the command does. `telemetry watch` samples
   repeatedly and `telemetry process --pid <pid>` reads one running process.
4. **Capture and batch-profile a trace.**
   `metal-perf capture --out run.gputrace -- ./my-benchmark --iterations 2` records a bounded
   `.gputrace`, then `metal-perf profile run.gputrace --out prof` replays serially at high state via
   batched `gpudebug` invocations (`profile run --embed`, then reload in a fresh session for all
   counter groups, compiler stats and per-dispatch `compute_kernel` counters). `--heatmaps <N>` also writes the hotspot
   maps of the N costliest dispatches to `heatmaps.json`.
5. **Diagnose where time goes and why.** `metal-perf shaders prof [--json]` lists encoder GPU times
   alongside registers and spills. `metal-perf counters prof --encoder 1 --peak-bw-gbs <GB/s> [--group g=regex] [--dispatches] [--json]`
   aligns APS counter streams with encoder shader spans, flags too sparsely sampled (`aliased`) kernels,
   masks bandwidth-saturated (`>=88%` peak read BW) kernels, identifies OMU dominant causes
   (`register_pressure`, `l1_cache_pressure`, `memory_request_stalls`), and prints a
   cause per group. `--dispatches` prints per-dispatch counters instead of this diagnosis.
6. **Attribute compiled code and AIR lowering.**
   - `metal-perf extract --name MyKernel --require-debug --out bin` extracts debug GPU Mach-O slices
     from the Metal shader cache.
   - `metal-perf lines bin/X.bin [--mode layout] [--range 0xA:0xB] [--json]` and
     `metal-perf inlines bin/X.bin [--json]` attribute code bytes to source lines and inlined functions.
   - `metal-perf air <file.metallib|air|rtlib> --function MyKernel --depth 2 [--json]` dumps AIR call
     trees and `air.*` / `llvm.agx*` call counts.
7. **Accept changes with thermal-gated LOC-regularized A/B and hot thermal soak runs.**
   `metal-perf ab run --delta-loc <N> --lambda-pct 0.15 --variant base='./old' --variant new='./new' --metric 'gpu_ms=(\S+)' --out ab [--json]`
   acquires an IOKit sleep assertion, waits for an idle GPU without thermal pressure before every run (`--max-gpu-temp` adds a temperature limit), records
   `telemetry.json` and `summary.json` (including paired GPU energy `mJ` ratios), is `inconclusive` on
   `GPU_CLTM` throttling, and evaluates the scale-invariant LOC-regularized gain
   (`net_gain_pct = gain_pct - lambda_pct * max(0, delta_loc) / 100`, rewarding negative-LOC parity
   within `-0.2%`). For sustained hot-GPU throughput and energy under thermal equilibrium, run
   `metal-perf ab soak`. Re-analyze saved directories later with `metal-perf ab report`.

### NVIDIA GPUs and Android phones

- `metal-perf counters list [text...]` shows the counters that this GPU has, from lists built into the program: 3,863 of
  the RTX 4090, 2,932 of Adreno 8xx and 62 of the PowerVR DXT in the Pixel 10. Of the RTX 4090's, `counters run` reads the
  1,437 marked `Sampled`, and `counters kernel` those and the 2,172 marked `Profiler`. The other 254 need a CUDA kernel.
- `metal-perf counters run --counter <name>... [--interval-us 1000] [--json] -- <cmd>` samples counters while a command runs,
  for example `dram__bytes_read.sum` or `SP_BUSY_CYCLES`. They count what every program does on the GPU.
  The command runs again for counters that an NVIDIA GPU cannot count at once.
- `metal-perf counters kernel <kernel.spv> --groups X Y Z [--counter <name>...] [--push buffer] [--push u32:64] [--json]` runs
  one Vulkan kernel on an NVIDIA GPU and counts exactly what it does, with every counter if none is named.
- `metal-perf telemetry status [--json]` reads clocks, power and temperatures. On Android it also tells when the screen is
  off, which can slow a phone to a third of its speed; `roofline` warns about that too.
- `metal-perf accelerator [--json]` measures the Hexagon of a Snapdragon phone or the TPU of a Google Tensor phone: how fast
  it multiplies by constant weights, how fast it reads them, and what a call costs.

[Counters on NVIDIA GPUs and Android phones](book/src/other-gpus.md) explains the names and what the Neural Accelerators
report.

## Reading the numbers

- `profile` and `counters` timings are diagnostic replays (`serial`, `high` state), never acceptance
  benchmarks. Decide changes only with uninstrumented interleaved `ab run` under matching cool thermals.
- APS timeline counters sample roughly every `20 µs`. Kernels with fewer than 3 samples, or with a mean
  interval below `20 µs`, are flagged `aliased`; inspect `counters --dispatches` (`compute_kernel`) and static `shader` stats instead.
- Chips report different sensors. M1, M3 Max, M4 and A18 Pro have no GPU temperature, so `--max-gpu-temp` checks the
  hottest die sensor there. `book/src/telemetry.md` lists what each chip lacks.
- `lines` and `inlines` report compiled code bytes, not execution time.

## Book

`book/` is a technical reference for Apple GPU compute, prioritizing M5: execution and memory,
compilation, matrix kernels, synchronization, profiling and measured optimization. Build it with:

```sh
mdbook build book
```

## License

MIT
