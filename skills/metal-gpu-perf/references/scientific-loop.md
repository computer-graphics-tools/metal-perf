# Causal scientific performance loop

Autonomous kernel and runtime optimization fails in three predictable ways: optimizing bandwidth-saturated kernels that sit at the hardware ceiling, acting on aliased or double-counted profiler artifacts, and accumulating speculative LOC bloat that cannot generalize across shapes or backends.

## The LOC-regularized objective

Minimize regularized step/round latency across held-out workloads subject to exact correctness:

$$J(\text{code}) = \text{ms}(\text{code}) + \lambda \cdot \max(0, \Delta\text{LOC}), \quad \lambda = 0.005\ \text{ms/LOC}$$

- **Parity & deletions**: when $|\Delta\text{ms}| \approx 0$ and $\Delta\text{LOC} < 0$, keep deletions and consolidations; less owned code is a direct win.
- **No unverified wins**: every kept change must beat its baseline in an interleaved `ABBA` uninstrumented run under matching thermal and idle state (`metal-perf telemetry status --json` verifies `ready_for_bench: true`, `thermal_state == Nominal`, `ioaccel_util <= 25%`, `gpu_active_pct <= 25%`).

## Six causal identifiability laws

1. **Non-negative dependency isolation**: replay jitter can push `knockout_seconds < isolated_seconds + barrier_seconds`. Always clamp `barrier = max(0, barrier_seconds)` and `in_place = max(0, knockout_seconds - isolated_seconds - barrier_seconds)`; never let a negative barrier measurement masquerade as a positive `in place` dependency stall.
2. **Roofline saturation mask**: when a kernel already streams at `>= 88%` of measured peak read bandwidth (`bytes / (isolated_seconds * 1e9) >= 0.88 * peak_GBs`) and its primary limiters are LLC/MMU/memory stalls, compute-tile or launch-limiter optimizations cannot recover meaningful step time. Only byte-reduction (`quantization`, eliminating re-reads) moves the floor.
3. **Separate fusable glue from core operators**: tag layout/quantize/split/concat/gather/norm/activation/stage kernels as `fusable` (`exists` term applies) and keep core matrix/attention/state-scan kernels distinct (`behind uzu` or dispatch-count reduction applies, never `"remove"`).
4. **One causal family per ranked row**: deduplicate overlapping attributions (`behind uzu`, `in place`, `barriers`, `exists`) by `(step, causal_family)` so one problem never occupies four to six rows of the gradient. Attach a concrete **falsifier** to every surviving row.
5. **APS 20 µs Nyquist aliasing guard**: Xcode's timeline counter stream samples roughly every `20 µs`. Any kernel whose mean dispatch duration is `< 20 µs` or whose counter column shows `< 3` samples suffers severe sampling aliasing: mark timeline limiters `aliased` and inspect `metal-perf counters --dispatches` (`compute_kernel`) or `isolated_seconds` instead.
6. **Empirical-Bayes realization shrinkage + LOC penalty**: shrink observed `(sum_measured / sum_ceiling)` toward the prior (`(sum_measured + W * prior) / (sum_ceiling + W)` with `W = 1.5 ms`, `prior = 0.6` for `behind uzu` and `0.3` otherwise) and subtract `lambda * estimated_LOC` so small clean wins outrank speculative kernel rewrites.

## Context & trajectory hygiene

- Following `Kevin-32B` and `karpathy/autoresearch`, never keep failed trial patches or verbose raw traces in active agent context.
- Collapse every rejected or infeasible attempt into a single structured line in the experiment ledger (mechanism, hypothesis metric before/after, uninstrumented A/B result, falsification reason) plus `state.json`, and revert code cleanly before the next step.

## Cross-platform generalization

Optimize abstractions that compile cleanly and measurably across backends (Metal 4 `mtl-rs`, Vulkan 1.4, CUDA, Apple ANE, Hexagon QNN, Pixel NPU, Thunderbolt RDMA) rather than single-device hacks: dispatch fusion, byte-range dependency proving (`access` intervals), shared buffer residency, and host-GPU overlap generalize everywhere; hardware-specific micro-tuning stays strictly behind `DeviceProfile` capability gates.

## Canonical autonomous optimization prompt

```text
You are an autonomous systems & kernel performance engineer running a causal gradient-descent loop.
Goal: minimize J(code) = ms(code) + 0.005 * max(0, delta_LOC) subject to exact numerical parity
and zero step-time allocations.

Protocol on every iteration:
1. Telemetry gate: run `metal-perf telemetry status --json` and require `ready_for_bench == true`.
2. Measure: capture profile + counters (`--dispatches` when per-dispatch <20us), run causal
   gradient ranker (negative barriers clamped, >=88% peak BW saturated kernels masked, 1 row per
   causal family, <3 sample APS counters marked aliased, Empirical-Bayes + LOC penalty applied).
3. Select the top unrejected `(step, family, mechanism)` with an explicit `falsifier`.
4. Falsify in <=30 min with the cheapest probe (capability query, dispatch comparison, or knockout).
5. Build the minimal clean fix (reuse/consolidate first; negative delta_LOC wins on ties).
6. Screen (`ABBA`, noise <2%, exact output parity) -> Accept (`metal-perf ab run`, cooled,
   interleaved, median ratio <=0.99 or >=3% kernel gain without step regression).
7. Record 1 line to JSONL ledger, revert rejects (do not retain failed code in context), update
   nulls/docs if a systematic rule changed, commit concise lowercase line.
```
