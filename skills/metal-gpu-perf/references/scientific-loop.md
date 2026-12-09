# Causal scientific performance loop

Autonomous kernel and runtime optimization fails in three predictable ways: optimizing bandwidth-saturated kernels that sit at the hardware ceiling, acting on aliased or uncalibrated profiler artifacts, and accumulating speculative LOC bloat that cannot generalize.

## The three-tier gate & LOC-regularized objective

Minimize scale-invariant LOC-regularized latency and GPU energy (`mJ`) across held-out workloads subject to exact correctness:

$$\text{net\_gain\_pct} = \text{gain\_pct} - \frac{\lambda_{\%}}{100} \cdot \max(0, \Delta\text{LOC}), \quad \lambda_{\%} = 0.15\% \text{ per }+100\text{ LOC}$$

Every candidate change passes three increasingly expensive tiers:

1. **Tier 1 (`<100 ms`, zero GPU execution)**:
   ```sh
   metal-perf shader <file.metal|.metallib> --function <fn> --threads-per-tg <N> --grid-tgs <G> --json
   ```
   - Measures stripped Metal `code_loc` and `code_tokens`, static temp/uniform/spill/NAX metadata (`MTLPipelineOption 0x40003` or offline `xcrun metal-tt -arch <arch>` FlatBuffer `__GPU_METADATA`), and M5 AGX3 occupancy tiers (`96` max SG/core, `104` 8-GPR pair-blocks, `126` GPR spill cliff).
   - Reject before running a benchmark if an optimization introduces stack spills (`spilled_bytes > 0`) or crosses an 8-GPR occupancy cliff without reducing global memory bytes moved.
2. **Tier 2 (Batched replay + M5 causal diagnosis)**:
   ```sh
   metal-perf profile <trace.gputrace> --out <dir>
   metal-perf counters <dir> --encoder <N> --peak-bw <GB/s> [--dispatches] --json
   ```
   - `profile` batches `list`/`info` queries (`16–24×` faster), runs two sessions for full counter groups, and captures `heatmap/compute` `_top100.json` hotspots.
   - `counters` emits causal per-group diagnosis: `diagnosis.bottleneck`, `omu_dominant_cause`, `aliased` (`< 3` APS samples / `< 20 µs`), `bw_saturated` (`>= 88%` peak BW), and `heatmap_top100`.
3. **Tier 3 (Uninstrumented thermal-gated acceptance + periodic hot soak)**:
   ```sh
   metal-perf telemetry status --wait-cool --max-gpu-temp 68.5 --json
   metal-perf ab run --delta-loc <N> --lambda-pct 0.15 --min-gain-pct 1.0 --variant a=... --variant b=... --metric <regex> --out <dir> --json
   metal-perf ab soak --soak-seconds 90 --rounds 6 --delta-loc <N> --variant a=... --variant b=... --metric <regex> --out <dir> --json
   ```
   - Holds an IOKit sleep assertion, polls `AppleSMC` + `IOReport` (`PMP0`, `GPUPH`, `"GPU Energy"`, `GPU_PPM`, `GPU_CLTM`), records `<out>/telemetry.json` and paired GPU energy (`mJ`) ratios, and rejects on `GPU_CLTM` in cool mode (`ab soak` evaluates sustained hot-plateau latency & `mJ` with `allow_cltm = true`).
   - Accepts when `cltm_ok && ((gain_pct >= min_gain_pct && net_gain_pct > 0) || (delta_loc < 0 && gain_pct >= -0.2))`.

## Six causal identifiability laws

1. **Non-negative dependency isolation**: replay jitter can push `knockout_seconds < isolated_seconds + barrier_seconds`. Always clamp `barrier = max(0, barrier_seconds)` and `in_place = max(0, knockout_seconds - isolated_seconds - barrier_seconds)`.
2. **Roofline saturation mask**: when a kernel already streams at `>= 88%` of measured peak read bandwidth (`bw_saturated: true`), compute-tile or launch-limiter edits cannot recover meaningful step time; only byte-reduction moves the floor.
3. **Separate fusable glue from core operators**: tag layout/quantize/split/concat/gather/norm/activation kernels as `fusable` (`exists`) and keep core matrix/attention/state-scan kernels distinct (`behind uzu` or dispatch reduction).
4. **One causal family per ranked row**: deduplicate overlapping attributions by `(step, causal_family)` and attach a concrete falsifier to every surviving row.
5. **APS 20 µs Nyquist aliasing guard**: kernels shorter than `~20 µs` or with `< 3` samples are flagged `aliased: true`; rely on `--dispatches`, `heatmap`, and static `metal-perf shader` metadata instead.
6. **Empirical-Bayes realization shrinkage + LOC penalty**: shrink `(sum_measured / sum_ceiling)` toward `(sum_measured + W * prior) / (sum_ceiling + W)` (`W = 1.5 ms`, `prior = 0.6` for `behind uzu`, `0.3` otherwise) and subtract `lambda * estimated_LOC`.

## Context & trajectory hygiene

- Collapse rejected or infeasible attempts into one structured JSONL ledger line (mechanism, hypothesis metric before/after, A/B or `shader` falsification result) plus `state.json`, and revert cleanly before the next step.

## Canonical autonomous optimization prompt

```text
You are an autonomous systems & kernel performance engineer running a 3-tier causal gradient-descent loop.
Goal: maximize scale-invariant LOC-regularized gain (net_gain_pct = gain_pct - 0.15 * max(0, delta_LOC) / 100) and reduce GPU energy (mJ) with exact numerical parity and zero step-time allocations.

Protocol per iteration:
1. Tier 2 Diagnose: run batched `metal-perf profile` + `metal-perf counters --encoder N --peak-bw <GB/s> --json`;
   skip >=88% BW-saturated rows for tile/ALU tweaks and treat `aliased: true` rows via `--dispatches` + `shader`.
2. Tier 1 Static Gate: edit candidate and run `metal-perf shader <src> --function <fn> --json` (<100ms).
   Abort before benchmarking if unexpected spills (`spilled_bytes > 0`) or 8-GPR occupancy cliff regressions appear.
3. Falsify in <=30 min with the cheapest correctness/oracle test and isolated check.
4. Tier 3 Accept: `metal-perf telemetry status --wait-cool --json`, then `metal-perf ab run --delta-loc <N> --json`
   (ABBA, CLTM-gated, writes telemetry.json + summary.json). Keep iff verdict == "keep".
5. Record 1 JSONL ledger line, revert rejects immediately, update docs/nulls if a systematic rule changed, commit concisely.
```
