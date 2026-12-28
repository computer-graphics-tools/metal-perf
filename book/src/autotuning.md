# Comparing kernel performance

Prove that a change keeps the results correct and makes the kernel faster in the way your app uses it.

## Overview

Change one thing at a time, and keep the work the same. A comparison has to show two things: the output is still correct, and the improvement repeats on the route your app takes.

Use `metal-perf ab run` for the timing. It interleaves the variants, waits for a quiet GPU, and gives a verdict that is `inconclusive` when the evidence is too weak.

## Describe the workload

Write down the work before you compare anything, so that both versions do the same job. The following table shows what to include.

| Field | What to write down |
| --- | --- |
| Operation | Mathematical result, state updates, and fused transforms |
| Shape | Batch and head dimensions, M/N/K, strides, alignment, and tails |
| Representation | Input, output, and accumulator dtypes, packing, scales, and zero points |
| Numerical behavior | Tolerance, reduction order, relaxed precision, and handling of exceptional values |
| Route | Pipeline and function constants, execution scope, threadgroup size, and route selector |
| Timing unit | GPU commit span, how you divide by dispatches, and the dependency pattern |
| Reuse | Buffer lifetime, cache preparation, and repeated inputs |
| Scope | Main shapes, held-out shapes, and where the production operator begins and ends |

Read the limits of each candidate pipeline. A kernel that compiles can still have an invalid dispatch size or MPP participation scope.

## Follow the procedure

1. Build the variants from fixed source and compilation options. Record which executable and pipelines you built.
2. Check the baseline and the candidate with the same correctness cases, including tails and state.
3. Profile a small workload separately to test the bottleneck you suspect.
4. Run the unchanged baseline against itself (A/A) through the harness that will decide the result, to calibrate it.
5. Run interleaved baseline and candidate comparisons, with the warm-up and cooldown you declared.
6. Freeze the candidate, then check it on held-out shapes and in the production operator.
7. Repeat the comparison independently with the frozen candidate. Accept, reject, or invalidate it with the criteria you set in advance.

Choose the sample count and the minimum gain from the noise you measure and from what your app needs. No threshold in this book is a universal property of the hardware.

## Check correctness

The following table shows what each check catches.

| Check | Why |
| --- | --- |
| Independent reference | Avoids repeating the same implementation error |
| Aligned and tail dimensions | Exercises full and partial tiles |
| Poisoned output, padding, and guards | Detects short writes, out-of-range writes, and paths that do nothing |
| Repeated execution | Exposes stale state, initialization, and ordering errors |
| Range of signs and magnitudes | Exposes format, conversion, overflow, and accumulation mistakes |
| Recurrent state at every step | Stops a correct final output from hiding a wrong state update |
| Convergence and participation | Exercises the active-mask and barrier rules |
| Stated tolerance | Preserves the agreed arithmetic; never loosen it after a failure |

Compare bits when you need exact behavior. If you reorder arithmetic or relax matrix precision, state the error you allow instead of assuming identical bits.

## Time the work

Use your existing benchmark when it measures the unit you care about. Keep capture, validation, tracing, inserted counters, and other benchmark processes out of the runs that decide the result.

GPU start and end feedback measures a complete GPU span without adding timestamp commands. Divide it by the dispatch count only when the benchmark's dependencies and repetition make that valid. Host wall time includes other costs.

### Run an A/B comparison

`metal-perf ab run` does the following:

- **Waits until the GPU is ready.** It checks thermal and idle state through `AppleSMC` and `IOReport`, unless you pass `--no-telemetry-gate`. It checks the GPU temperature only with `--max-gpu-temp`.
- **Interleaves.** It runs every variant once per round in alternating ABBA order, with a cooldown, and discards the leading rounds you specify.
- **Records.** It samples `AppleSMC`, `PMP0`, and `GPU Stats` during each run and writes them to `telemetry.json`.
- **Decides.** It evaluates `net_gain_pct = gain_pct - lambda_pct * max(0, delta_loc) / 100` in `summary.json`. The result is `inconclusive` if `GPU_CLTM` throttled a run that counts.

![Four rounds of an A/B comparison with a cooldown before each run. The order alternates: baseline then candidate, then candidate then baseline. The first round is a warm-up and does not count.](images/ab-order.svg)

```sh
metal-perf ab run \
  --variant 'baseline=<baseline command>' \
  --variant 'candidate=<candidate command>' \
  --rounds 5 --discard 1 --cooldown 20 \
  --max-gpu-temp 60 --delta-loc 0 --lambda-pct 0.15 \
  --metric '<one numeric capture group>' --out <owned output directory> --json
```

This command is an example. Its sample size isn't enough for every workload.

> **Important:** Fix the unit in the metric expression. If the output can switch between ns, µs, and ms, use a mode of your benchmark with a fixed unit, or check the conversion before you compare.

### Summarize the rounds

For paired rounds, define `r = candidate_time / baseline_time`. A ratio below one means less time. The geometric mean of the paired ratios is a useful summary, but report the individual ratios and their spread too. The unchanged-baseline control tells you whether a difference is large enough to see.

### Test the benchmark itself

A positive control changes the amount of work by a known factor. For example, double the number of serialized dispatches in a benchmark where they dominate, and compare raw GPU spans. A metric normalized per dispatch would divide this effect away.

Changing K isn't automatically a 2× control, because it can change layouts, tiles, and cache behavior.

## Watch for observer effects

Inserted timestamp commands can force an order. Precise timestamp granularity can split a pass, and relaxed granularity can group work. If you use internal timestamps for more than diagnosis, compare them with uninstrumented feedback. Check both the overhead and whether the candidates still rank the same.

Counter collection, capture replay, high-state profiling, and cold dispatches are for diagnosis only, even when their numbers look precise.

## Decide the result

The following table shows what each outcome needs.

| Outcome | What it needs |
| --- | --- |
| Accepted | Correctness and calibration pass, the gain exceeds the declared threshold, held-out shapes and the production route pass, and an independent repeat confirms it |
| Rejected | A valid measurement misses the threshold, or a required workload gets slower |
| Invalid | Measurement conditions or benchmark controls fail |
| Incomplete | Required evidence is missing |

Keep raw samples and condition records, including invalid runs. If you can't tell the versions apart within the calibrated noise, the measurement gives you no reason to choose the more complex one.

## Keep a record

Keep enough to repeat the comparison:

- **Environment:** device, OS, and compiler identity, and condition records
- **Code:** source commit and diff, executable and library hashes, pipeline and function constants, and limits
- **Work:** shape and layout, dispatch count, and dependencies
- **Results:** raw samples, order and discarded rounds, calibration, numerical results, and decision criteria

Store raw traces and experiment records outside the source repository. In documentation, keep the result, its scope, and what it means in practice. [Compatibility](evidence.md) defines the scope of this book's implementation details.

## See also

- [Controlling run conditions](telemetry.md): what to hold steady while you measure
- [Profiling compute kernels](profiling.md): find the bottleneck first
- [GPU metric reference](gpu-metrics.md): what each counter measures
