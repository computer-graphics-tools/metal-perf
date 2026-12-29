---
name: metal-gpu-perf
description: Measure, explain and speed up Apple GPU (Metal) compute kernels with evidence instead of guesses. Covers the compute and memory roofline of the chip and of a kernel (`metal-perf roofline`), static shader analysis of registers, spills and code size (`metal-perf shader`), unprivileged AppleSMC + IOReport (`PMP0`, `GPU Stats`, `Energy Model`) thermal/bandwidth telemetry, gpucapture and batched gpudebug trace profiling with a causal diagnosis, DWARF line/inline attribution, AIR intrinsic call trees, and thermal-gated LOC-regularized interleaved A/B benchmarks via the `metal-perf` CLI (with `--json` support). Use whenever working on Metal shader/kernel performance, traces (`.gputrace`, `gpudebug`, `gpucapture`), GPU counters, occupancy cliffs, register spills, memory bandwidth, Neural Accelerator (MXU), or comparing GPU code changes on macOS.
---

# Metal GPU performance

GPU performance work fails in two predictable ways: optimizing bandwidth-saturated kernels that sit
at a hardware ceiling, and accepting noisy timing wins or LOC bloat that cannot generalize. Avoid
both through a strict three-tier evidence loop in `metal-perf` (`--json` on every subcommand except `capture` and `profile`):

- **Install / check**: `metal-perf --version` (`cargo install metal-perf --locked`, or `cargo install --path . --locked` in this repo). `metal-perf host` lists
  the chip and available Apple tools.
- **JSON**: `--json` prints `{"meta": …, "result": …}`; read the fields below from `result`. `null` means the
  chip does not report the value.
- **Another Mac**: `metal-perf --host <ssh destination> …` runs any command there.
- **Apple tools**: `gpucapture`, `gpudebug` (Xcode 27+), `xcrun metal-tt`, `xcrun metal-objdump`
  (`xcodebuild -downloadComponent MetalToolchain` if missing). Discover with `xcrun --find <tool>`.

## Which instrument answers which question

| Question | Command |
| --- | --- |
| How fast can this kernel possibly run here, and is arithmetic or memory the limit? | `metal-perf roofline [--flops N --dram-bytes N [--fp16] [--gpu-ms T]] [--json]` |
| Does this SPIR-V kernel spill, and how many registers does it need (Windows, Linux)? | `metal-perf shader kernel.spv... [--const ID=TYPE:VALUE] [--json]`, several versions side by side |
| Should a kernel copy data that it reads again into threadgroup memory on this chip? | `metal-perf roofline [--json]`: `staging`, below 1 the copy is faster |
| What is the memory bandwidth ceiling per grid size? | `metal-perf bandwidth [--gib N] [--json]` |
| Does an edit spill or use more registers? (No GPU run; occupancy tiers only on M1-generation GPUs) | `metal-perf shader <file.metal\|.metallib> --function fn [--threads-per-tg N] [--grid-tgs G] [--arch host\|applegpu_g17s] [--json]` |
| Is the GPU cool & idle (`TVDG`, `TVMR`, `GPUPH`, `PMP0`, `GPU_CLTM`)? | `metal-perf telemetry status [--wait-cool] [--max-gpu-temp 58] [--json]` |
| What did a command and the machine do: CPU, GPU, Neural Engine, memory, energy, temperatures? | `metal-perf telemetry run [--json] -- <command>` |
| How do they change over time? | `metal-perf telemetry watch [--interval-ms 1000] [--count N] [--json]` |
| What does one running process use? | `metal-perf telemetry process --pid <pid> [--window-ms 1000] [--json]` |
| Record a bounded GPU trace | `metal-perf capture --out run.gputrace -- <command>` |
| Batch-profile a trace, with per-dispatch counters and optional heatmap hotspots | `metal-perf profile run.gputrace --out prof [--heatmaps N]` |
| Which shaders take the time, with registers and spills? | `metal-perf shaders prof [--json]` |
| Why is an encoder/kernel slow (limiters, OMU cause, aliasing, BW mask)? | `metal-perf counters prof --encoder N --peak-bw-gbs <GB/s> [--group k=regex] [--dispatches] [--json]` |
| Which source lines / inlined functions emit the most GPU bytes? | `metal-perf extract ...` then `metal-perf lines X.bin [--json]` & `inlines X.bin [--json]` |
| Which `air.*` / `llvm.agx*` intrinsics does a kernel lower to? | `metal-perf air <metallib\|rtlib> --function regex --depth N [--json]` |
| Does change B beat A under cool thermal gating, energy (`mJ`), & LOC regularization? | `metal-perf ab run --delta-loc <N> --lambda-pct 0.15 --variant a=... --variant b=... --metric regex --out dir [--json]` |
| Does change B hold up on a hot sustained thermal plateau (steady-state `ms` & `mJ`)? | `metal-perf ab soak --soak-seconds 90 --rounds 6 --delta-loc <N> --variant a=... --variant b=... --metric regex --out dir [--json]` |

## Three-tier optimization loop

See `references/scientific-loop.md` for the full causal identifiability rules and prompt.

1. **Baseline roofline & trace**: Measure `metal-perf roofline --json` once per machine (`chip.read_gbs`,
   `chip.fp32_gflops`, `chip.fp16_gflops`, `chip.matrix[].gmacs`,
   `chip.staging[].time_ratio`) and repeat it if `disturbances` is not empty.
   Capture a tiny trace with `metal-perf capture`, run batched `metal-perf profile`, inspect
   `metal-perf shaders`, and run `metal-perf counters <dir> --encoder N --peak-bw-gbs <GB/s> --json`.
2. **Tier 1 (static screen, zero GPU run)**: Before benchmarking an edit, run
   `metal-perf shader ... --json`. Reject if `spilled_bytes` grows, or if `occupancy`
   (M1-generation GPUs only, else `null`) loses `resident_tgs_per_core`, unless the algorithm moves fewer bytes.
   M3 and later chips have no fixed register tiers: there, let Tier 3 decide about register growth without spills.
   `nax_scratch_bytes` is reported only with an offline `--arch`. Inspect source `code_loc` and `code_tokens`.
3. **Tier 2 (Causal counter diagnosis)**: Read `diagnosis.causal_action`, `omu_dominant_cause`,
   `aliased`, and `bw_saturated` from `metal-perf counters --json`:
   - `bw_saturated: true` (`>= 88%` peak BW): compute/tile tweaks cannot help; only fewer bytes or
     fusing producer-consumer passes lowers the floor.
   - `aliased: true` (`< 3` APS samples or a mean interval `< 20 µs`): ignore noisy APS timeline limiters;
     use `counters --dispatches` (`compute_kernel`), `heatmaps.json` (from `profile --heatmaps N`), and `shader`.
   - Register/stack spill (`spilled_bytes > 0` or high `stack` L1 traffic) or high issue/ALU limiters:
     run `extract` + `lines` + `inlines` and `air` to find live ranges, unrolling, or ALU fallbacks.
4. **Tier 3 (Thermal-gated LOC-regularized acceptance + periodic hot soak)**: Run
   `metal-perf ab run --delta-loc <N> --json` with `--cooldown 40 --max-gpu-temp 68.5` (or a calibrated
   ceiling; without the option there is no temperature check). Runs hold an IOKit sleep assertion, wait for an idle GPU
   without thermal pressure, return `inconclusive` on `GPU_CLTM` throttling or missing throttle data, save `telemetry.json`
   and `summary.json` (with paired GPU energy `mJ` ratios), and evaluate scale-invariant
   `net_gain_pct = gain_pct - lambda_pct * max(0, delta_loc) / 100` (default `lambda_pct = 0.15`,
   accepting deletions/cleanups at parity down to `-0.2%`). `keep` needs four
   paired rounds after the discarded one, so at least `--rounds 5`, and a 95% interval clear of zero. Exit codes:
   0 keep, 3 reject, 4 inconclusive, 1 tool failure, 2 wrong arguments. `--out` must be a new or empty directory for `ab` and `profile`. Periodically run `metal-perf ab soak`
   to verify sustained hot-plateau latency, frequency, power, and `mJ`.
5. **Bounded profiling & cleanup**: `metal-perf profile` enforces `--timeout` (default `300 s`) per
   trace and auto-terminates only sessions it opened (including on timeout/error) unless `--keep-open`.
   Never run `gpudebug --terminate all`.

## Traps that cost hours

- **`xctrace` GPU Counters on M4/M5** emits only `"RT Unit Active"` for all counter sets; `metalperftrace`
  tracks only `CAMetalLayer` frame stats (nothing for headless compute). Use `gpudebug` + `metal-perf`.
- **`AppleSMC` M5 Max `Tm*` keys are `MCPU0/1`**, not DRAM. M1, M3 Max, M4 and A18 Pro report no GPU
  temperature at all, so gates use the hottest die sensor (`die_temp_c`) there.
- **APS 20 µs sampling**: a kernel whose merged intervals total under about 60 µs gets `< 3` samples per run; treat sparse
  timeline limiters as diagnostic noise unless backed by `--dispatches` or `shader`.

## References

- `references/scientific-loop.md`: 3-tier causal gradient-descent loop, LOC objective `J`, aliasing &
  bandwidth masks, and canonical autonomous agent prompt.
- `references/gpudebug.md`: batched `gpudebug` profile collection, optional heatmaps,
  profile directory layout, and quirks.
- `references/measurement.md`: thermal-gated ABBA `ab run` methodology, `AppleSMC`/`IOReport` `PMP0`
  telemetry, regex rules, and reporting.
- `references/instruction-level.md`: shader cache `extract`, DWARF `lines`/`inlines`, `air` lowering,
  and `shader` static metadata inspection.
- `references/private-intrinsics.md`: finding and inspecting `llvm.agx*` calls.
- `references/apple-gpu-notes.md`: `book/src/` index (`SUMMARY.md`).
