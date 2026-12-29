# Profiling compute kernels

Find out what a kernel costs, locate where the time goes, and confirm that your change makes it faster.

## Overview

Profile a kernel in three steps:

1. Time the kernel without instrumentation to learn what it costs.
2. Capture a small amount of work to locate and explain that cost.
3. Compare the old and new versions, again without instrumentation, to decide whether the change helps.

Capturing and profiling change how a kernel runs. Use them to find causes, not to prove a speedup.

## Choose an instrument

The following table shows which tool answers each question.

| Question | Instrument | What you get |
| --- | --- | --- |
| What limits this kernel on this chip, and how close is it? | `metal-perf roofline` | Measured FP32, FP16, memory and matrix-unit ceilings |
| How fast can this hardware stream? | `metal-perf bandwidth` | Memory bandwidth per grid size |
| What registers and spills does this kernel compile to? | `metal-perf shader` | Static compiler statistics; occupancy tiers only for M1-generation GPUs |
| Is the GPU cool and idle before benchmarking? | `metal-perf telemetry status`, `telemetry run` | `AppleSMC` readings and `IOReport` `PMP0` and `GPU Stats` changes, without root |
| Which shaders account for recorded time? | `metal-perf capture`, `profile`, `shaders` | Time per shader, registers, and spills |
| What resource pressure accompanies the cost? | `metal-perf counters` | Counter samples, occupancy (OMU) causes, and an aliasing guard; `profile --heatmaps N` saves hotspots separately |
| Where does generated code come from? | `extract`, `lines`, `inlines` | Compiled bytes and debug attribution |
| What does an MPP call request? | `metal-perf air` | AIR functions and intrinsic calls |
| Does the CPU leave gaps? | Metal System Trace plus application feedback | System and process timeline, with observer overhead |
| What happens to presented frames? | `metalperftrace` | Layer and frame trends, not a per-dispatch metric for headless compute |
| Is a candidate faster? | `metal-perf ab run` | Repeated, paired comparison without instrumentation |

The roofline shows which limit applies to a kernel. Count the FLOP that it does for each byte it reads, and find that value on the horizontal axis. The following figure shows the values that `metal-perf roofline` measured on M5 Max:

![The measured roofline of M5 Max. Below 27 FLOP per byte for FP32, or 53 for FP16, memory bandwidth of about 600 GB/s limits a kernel. Above that, compute limits it at 16.0 or 31.7 TFLOPS.](images/roofline.svg)

The following table lists the ceilings that the command measured on other chips. They cover the shader cores, not the matrix units. The *ridge* is the FLOP per byte where the two limits meet.

| Chip | GPU cores | FP32 TFLOPS | FP16 TFLOPS | Read GB/s | Ridge FP32 | Ridge FP16 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A18 Pro | 5 | 1.87 | 1.87 | 52 | 36 | 36 |
| M1 | 8 | 2.58 | 2.58 | 60 | 43 | 43 |
| M2 Max | 38 | 12.86 | 12.81 | 366 | 35 | 35 |
| M3 Max | 40 | 13.77 | 13.82 | 404 | 34 | 34 |
| M4 | 10 | 3.99 | 4.00 | 105 | 38 | 38 |
| M5 Pro | 20 | 8.06 | 16.04 | 298 | 27 | 54 |
| M5 Max | 40 | 16.04 | 31.71 | 593 | 27 | 53 |
| M6 | 12 | 5.23 | 10.42 | 146 | 36 | 71 |
| GeForce RTX 4090 | 128 | 86.4 | 84.6 | 980 | 88 | 86 |

The A18 Pro, M1, M5 Pro, and M6 were measured with an earlier version of the test, so their arithmetic rates may be slightly low.

Before a new investigation, find the installed tools and read their manuals:

```sh
xcrun --find gpucapture
xcrun --find gpudebug
xcrun --find metalperftrace
man gpucapture
man gpudebug
man metalperftrace
```

Apple's [GPU tools page](https://developer.apple.com/metal/tools/) describes what each tool does. The [agent investigation guide](https://developer.apple.com/documentation/xcode/investigating-gpu-issues-with-ai-agents) describes how to use them from the command line.

## Capture a small amount of work

If your app already has a capture hook that can select the exact operator, use it. Otherwise, find the exact process and command-buffer boundary:

```sh
MTL_CAPTURE_ENABLED=1 MTLCAPTURE_WAIT_FOR_SIGNAL=1 <workload command> &
workload_pid=$!
gpucapture boundaries --pid "$workload_pid"
gpucapture start --pid "$workload_pid" --boundary <id> --count 1 --output <absolute trace path>
```

The wait-for-signal option holds device creation until the capture tool attaches. For a Device or Queue boundary, the count is a number of complete command buffers. A capture that covers the whole process until it exits can collect much more work, so use a minimal workload.

Save traces in an experiment directory outside the repository. Stop only the capture that you started for that experiment.

## Profile and inspect the trace

Profile the trace once, then read shaders and counters from the result:

```sh
metal-perf profile <trace.gputrace> --out <absolute profile directory>
metal-perf shaders <profile directory> [--json]
metal-perf counters <profile directory> --encoder <index> --peak-bw-gbs <GB/s> [--group 'kernel=<pattern>'] [--dispatches] [--json]
```

`metal-perf profile` replays the trace serially at high GPU state, in two sessions:

- **The first session collects.** One batched `gpudebug` session runs `profile run --embed` and closes. A session that ran the profile exposes only the memory counter groups.
- **The second session reads.** It opens the embedded profile with `profile load`, which exposes every group: occupancy, limiters, Neural Accelerator, and the `heatmap/compute` top-100 hotspots. `metal-perf` closes this session unless you pass `--keep-open`.

Batched `list` and `info` queries run 16–24× faster per node than separate invocations. `fetch` runs once per invocation, because `gpudebug` drops concurrent fetches.

To drive `gpudebug` yourself, start with `list`, reuse the session ID it returns with `-s`, and follow the `go`, `info`, and `fetch` actions it advertises. Use non-interactive `-c` commands, JSON where it's available, and an explicit output directory.

The following table shows debugger behavior to plan for.

| Behavior | What to do |
| --- | --- |
| `profile load` | Use it to read profiling data already in the trace |
| `profile run` | Use it to collect new data on the device |
| The tree fills in asynchronously | Wait until its structure is ready; an empty early list doesn't mean zero work |
| Text says `error:` but the exit status is zero | Check the output as well as the status |
| Statistics views differ | Keep each source's units and scope |
| A counter or resource is missing | Record it as unavailable, never as zero |
| You're finished | Close only the session you created |

> **Important:** An interval isn't a dispatch. `shaders` reports merged interval counts and their mean duration, and `counters` labels its selected merged shader intervals `intervals`. Intervals less than 50 ns apart are merged heuristically. Read the number of API dispatches from the captured command tree, and keep the shader invocations that the tool reports separate.

## Read the results in order

1. Check that you're looking at the right work: the kernel, API dispatch count, reported invocations, timeline interval count, shape, and profile mode.
2. Rank GPU durations or attributed costs within one scope.
3. Read the utilization and limiter counters for the path you suspect.
4. Look at the memory interfaces and at what influences occupancy.
5. Relate live registers, spills, and compiled code to your hypothesis.

Don't mix these quantities. A compiler instruction count is static. A timeline share is relative to its interval. A utilization counter measures one unit in its documented scope. See [GPU metrics](gpu-metrics.md) for definitions.

A very short dispatch can end before enough samples are taken. Repeating it improves coverage but can change cache behavior, so record both the repeat policy and this limitation.

## Confirm the change without instrumentation

Capture, counter replay, validation, timestamp writes, and source instrumentation can all change execution. Their timings give you hypotheses. Decide performance claims with a [calibrated comparison](autotuning.md), and record the [run conditions](telemetry.md) separately.

## See also

- [GPU metric reference](gpu-metrics.md): what each counter measures
- [GPU counter architecture](counter-architecture.md): where the counters come from
- [Controlling run conditions](telemetry.md): power, temperature, and idle state
- [Comparing kernel performance](autotuning.md): how to accept or reject a change
