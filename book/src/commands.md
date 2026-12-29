# Using metal-perf

Find the limit of a chip, compare a kernel with it, and decide whether a change is worth keeping.

## Overview

`roofline` measures what a chip can do at most, and `shader` shows what the compiler made of a kernel. Both use Metal on
macOS and Vulkan elsewhere. The other commands read traces, hardware counters and sensors. In a terminal, `roofline`,
`telemetry watch` and `ab` draw their results. When you send their output to a file or another program, or set `NO_COLOR`,
they print plain text with more numbers.

## Check the requirements

| Command | Needs |
| --- | --- |
| `capture`, `profile` | macOS with Xcode 27 or later, for `gpucapture` and `gpudebug` |
| `air`, and `shader` with `--arch`, `--define` or `--include` | The Metal toolchain: `xcodebuild -downloadComponent MetalToolchain` |
| Every other command on macOS | Apple silicon |
| `roofline` on Windows, Linux and Android | A Vulkan 1.3 driver with 16-bit floats |
| `shader` on Windows, Linux and Android | A Vulkan 1.3 driver with `VK_KHR_pipeline_executable_properties` |
| `counters run` and `counters kernel` on NVIDIA GPUs | CUPTI from the [CUDA toolkit](https://developer.nvidia.com/cuda-downloads), and an account that may read performance counters |
| `counters run` on Android | An `adb` shell |

`metal-perf host` lists the chip of a Mac and which Apple tools it has.

## Read the output

- **Missing isn't zero.** A value that the system doesn't report is `null` in JSON and `n/a` in text.
- **JSON.** Every command except `capture` and `profile` takes `--json` and prints
  `{"meta": {schema, version, command, host}, "result": …}`.
- **Exit codes.** `ab` exits with 0 for `keep`, 3 for `reject` and 4 for `inconclusive`. A comparison of three or more
  variants has no single verdict and exits with 0. Wrong arguments exit with 2 and every other failure with 1.
  `telemetry run` also exits with 1 when its command fails.

## Measure another machine

`metal-perf --host <ssh destination> …` runs the command there and prints plain text or JSON. Install `metal-perf` on that
machine first. File paths are paths there. From Windows and Linux you can send only `roofline`, `shader`, `counters` and
`telemetry status`.

## Find the limit

`metal-perf roofline` measures the peak rate of FP32 and FP16 multiply-adds and the peak memory bandwidth. Describe one run
of your kernel to see where it stands:

```sh
metal-perf roofline --fp16 --flops 17.2e9 --dram-bytes 1.07e9 --gpu-ms 3.8
```

The answer tells whether arithmetic or memory limits the kernel, its fastest possible time, and how close the measured time
is. It covers arithmetic on the shader cores, not on the matrix units.

The command also measures:

- **Matrix units.** How fast the Neural Accelerators in M5 and later GPU cores multiply or, through Vulkan, tensor cores and
  their like.
- **Staging.** Whether a kernel should copy cached data that it reads again into threadgroup memory. The answer depends on the
  chip. In plain text and JSON, a value below 1 means that the copy is faster.

On macOS the command warns when other work on the GPU lowers the limits. `metal-perf bandwidth` measures only memory, for more
grid sizes.

## Screen an edit before you run it

`metal-perf shader <file.metal|.metallib> --function <fn>` compiles a kernel and reports its registers, spills and code size,
and the size of its source without comments. By default it asks the driver of this Mac. With `--arch` it asks the offline
compiler for another chip.

On M1-generation GPUs, add `--threads-per-tg <N> --grid-tgs <G>` to see how many threadgroups fit on a core at once. M3 and
later chips allocate registers while a kernel runs and have no such fixed tiers. M2 was not measured.

On Windows and Linux, `metal-perf shader <file.spv>... [--function <fn>] [--const <id_or_name>=<type>:<value>]` prints what the
driver tells about a SPIR-V kernel. [Counters on NVIDIA GPUs and Android phones](other-gpus.md) explains the result. Several
modules, such as versions of one kernel, are shown side by side, and `result` is then a list.

## Wait for a cool and idle machine

- `metal-perf telemetry watch` shows GPU, memory, CPU, power and temperature until you interrupt it. Memory traffic and power
  have no known ceiling, so their bars stretch to the highest value seen.
- `metal-perf telemetry status --wait-cool --max-gpu-temp 58` returns when the machine is ready for a benchmark.
- `metal-perf telemetry run -- <command>` reports what the machine and the command did meanwhile: CPU and GPU time, peak
  memory and energy.
- `metal-perf telemetry process --pid <pid>` reads one running process.

[Controlling run conditions](telemetry.md) explains every sensor and lists what each chip lacks.

## Find out where the time goes

1. Record a short trace with `metal-perf capture --out run.gputrace -- ./my-benchmark --iterations 2`.
2. Replay it with `metal-perf profile run.gputrace --out prof`. Add `--heatmaps <N>` to write the hotspot maps of the N
   costliest dispatches to `heatmaps.json`.
3. List the GPU time, registers and spills of every encoder with `metal-perf shaders prof`.
4. Ask for the cause with `metal-perf counters prof --encoder 1 --peak-bw-gbs <GB/s>`. Use the bandwidth that `roofline`
   measured. Add `--dispatches` to see the counters of every dispatch instead.

`counters` marks kernels that use at least 88% of the peak bandwidth: only fewer bytes make those faster. It also marks
kernels with too few samples as `aliased`. The timeline has one sample about every 20 µs, so use `--dispatches` and `shader`
for them.

> **Important:** These times come from a replay that runs one dispatch at a time at high clocks. Use them to find a cause, and
> decide about a change with `ab run`.

## Trace time back to source lines

- `metal-perf extract --name MyKernel --require-debug --out bin` copies the compiled kernel out of the Metal shader cache.
- `metal-perf lines bin/X.bin` and `metal-perf inlines bin/X.bin` tell how many bytes of code each source line and each
  inlined function became. Bytes of code aren't time.
- `metal-perf air <file.metallib|air|rtlib> --function MyKernel --depth 2` prints the calls of a kernel, with counts of `air.*`
  and `llvm.agx*` functions.

## Decide about a change

```sh
metal-perf ab run --variant old='./old' --variant new='./new' --metric 'ms=(\S+)' --out ab
```

`ab run` alternates the versions and waits for an idle GPU without thermal pressure before every run. `--metric` finds the
number to compare in the output of your program. Every number ends up in `summary.json` and `telemetry.json`.

A verdict needs at least four paired rounds after warm-up, a 95% confidence interval that supports it, and runs that are
known not to have throttled. Otherwise it is `inconclusive`. With `--delta-loc <N>`, a change must also pay for the lines that
it adds, and one that deletes lines may be up to 0.2% slower.

`metal-perf ab soak` compares versions on a hot machine instead, and `metal-perf ab report` reads an earlier run again.
[Comparing kernel performance](autotuning.md) explains the statistics.

## Measure NVIDIA GPUs and Android phones

- `metal-perf counters list [text...]` shows the hardware counters of this GPU.
- `metal-perf counters run --counter <name>... -- <command>` samples counters while a command runs.
- `metal-perf counters kernel <kernel.spv> --groups X Y Z` runs one Vulkan kernel on an NVIDIA GPU and counts what it does.
- `metal-perf telemetry status` reads clocks, power and temperatures. On Android it also tells when the screen is off, which
  can slow a phone to a third of its speed.
- `metal-perf accelerator` measures the Hexagon of a Snapdragon phone or the TPU of a Google Tensor phone.

[Counters on NVIDIA GPUs and Android phones](other-gpus.md) explains the setup and the names.

## Use the Rust library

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
