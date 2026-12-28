# Measuring GPU speedups honestly

## The metric

Best to worst:

1. **GPU time per command buffer**, logged by the application. Read `gpuStartTime` and
   `gpuEndTime` in a completion handler and print one line per buffer, tagged with what it did:

   ```
   GPUTIME	step 8	1234567
   ```

   It excludes CPU encoding and scheduling, and it is available in release builds without
   instrumentation. Choose the buffers that matter with the regex. For example,
   `--metric '^GPUTIME\tstep \d+\t(\S+)'` selects every step buffer.
2. **A benchmark's own GPU-side timing**, such as a kernel benchmark that times dispatches with
   command-buffer timestamps.
3. **Wall time or throughput.** These include CPU work, scheduling and synchronization. When the
   workload is data-dependent (for example sampled or speculative LLM decoding), the amount of work
   itself varies between runs. Use them only for end-to-end confirmation, with many rounds.

## The protocol `metal-perf ab run` implements

- **Built-in sleep prevention.** Both `ab run` and `ab soak` hold an IOKit `PreventUserIdleSystemSleep` assertion for the duration of the benchmark so macOS never sleeps mid-round.
- **Unprivileged thermal & idle pre-gate (`ab run`).** Before running each iteration (unless `--no-telemetry-gate`), `ab run` waits until `NSProcessInfo.thermalState == Nominal`, the GPU temperature is at most `--max-gpu-temp` if that option is given (the hottest die sensor on chips without a GPU sensor), `IOReport` `PMP0` DRAM BW `<= 18 GB/s`, and GPU power `<= 1.25 W` / idle residency are satisfied, then samples `AppleSMC` + `IOReport` (`PMP0`, `GPUPH`, `"GPU Energy"`, `GPU_PPM`, `GPU_CLTM`) per run into `telemetry.json`.
- **Steady-state hot soak (`ab soak`).** Pre-soaks alternating variants back-to-back until `--soak-seconds` (default `90`) and thermal plateau (`|ΔT| <= --plateau-delta-c`, bounded by `--max-soak-seconds`), then executes back-to-back ABBA pairs with `0 s` cooldown and reports sustained latency, paired GPU energy (`mJ`), power (`W`), frequency (`MHz`), `GPU_PPM` budget, and `CLTM` run counts without rejecting on `CLTM`.
- **Alternating order (ABBA).** Round 1 runs A then B, round 2 runs B then A.
- **Cooldown before every run** (`ab run --cooldown`, default `15 s`; use `40 s` for heavy LLM workloads).
- **Discard warm-up rounds** (`--discard`, default `1`).
- **Scale-invariant LOC regularization, energy (`mJ`), & CLTM gate.** Evaluates `net_gain_pct = gain_pct - lambda_pct * max(0, delta_loc) / 100` (`--delta-loc`, `--lambda-pct` default `0.15`, `--min-gain-pct` default `1.0`) and paired GPU `energy_ratio_geomean` / `energy_gain_pct` in `summary.json`, is `inconclusive` in cool mode if any kept run hits `GPU_CLTM` throttling or the chip does not report it (unless `--allow-throttling` or `ab soak`), and keeps clean deletions (`delta_loc < 0`) down to `-0.2%` parity.
- **Per-round summaries & paired ratios.** Median, tail (`p10`/`p90`), geomean paired ratio, per-round ratios, best-run ratio, and `--json` structured report (`metal-perf ab report`).

Run at least 5 rounds: a verdict needs four pairs after the discarded warm-up round. Ratios within about ±2% with inconsistent per-round signs are noise. When
small kernels are bimodal, use 8 or more rounds and compare best runs or p10.

Each variant command runs with `sh -c`. `METAL_PERF_VARIANT` and `METAL_PERF_ROUND` are set, so a
command can name its own output files. To compare two builds of the same program, copy each build
to its own path first. A rebuild between runs would change what "A" means.

The metric capture accepts ordinary numbers and comma-separated groups of three digits, such as
`8,802` or `1,234,567.25`. Include commas in the capture pattern, for example `([0-9,]+)` for
integer bencher output. Malformed grouping is not a numeric sample. Values retain their printed
unit; use a fixed-unit harness mode and do not combine ns, µs and ms in one comparison.

## Reporting a result

State the following:

- the metric and the regex used;
- the rounds kept and discarded, and the cooldown;
- the geomean paired ratio with the per-round ratios, and the best-run ratio;
- the machine, the OS and Xcode version, and what else was running;
- what was not measured, such as end-to-end throughput, other models or other chips.

## Noise sources worth ruling out

- Another GPU client: a browser, a video call, another benchmark.
- Low Power Mode or a battery-powered laptop.
- Changing the input between variants: prompts, seeds, sampling.
- Debug builds, or shader validation left enabled (`MTL_SHADER_VALIDATION`, `MTL_DEBUG_LAYER`).
- An active GPU capture. The bandwidth probe read 209 GB/s under `gpucapture`, against 587 GB/s
  without it (M5 Max, 2026-10-13).
