# Controlling run conditions

Record power, temperature, and background activity so that you compare a kernel with its baseline under the same conditions.

## Overview

The same kernel can take a different time when the power source, temperature, background work, or reuse of buffers changes. Record these conditions before and after every comparison, and run the baseline and the candidate under one policy.

`metal-perf telemetry` reads most of these values without root. `metal-perf ab run` uses the same readings to wait for a quiet GPU before each run.

## Record the conditions

The following table shows what to record and where to read it. All of these sources are read-only.

| Condition | Source | How to read it |
| --- | --- | --- |
| Power source | First line of `pmset -g batt` | AC and battery runs are different conditions |
| Energy mode | `pmset -g custom` | Keep the raw setting; don't guess what an undocumented number means |
| Low Power Mode | `ProcessInfo.isLowPowerModeEnabled` | Record it explicitly |
| Thermal state | `ProcessInfo.thermalState` | A coarse system state, not a clock measurement |
| Thermal and performance warnings | `pmset -g therm` | No warning doesn't prove a stable frequency |
| Other GPU work | Process list, GPU history, or a separate system trace | The desktop and other apps can interfere |
| Device and software | Device query, OS build, SDK and compiler versions | Results apply to this device and build |
| Resource reuse | Workload description | Reusing the same buffers can change cache behavior |
| Idle time before a command buffer | Timestamps in your benchmark | An idle GPU runs the next command more slowly; after about 1 s, private-memory pools also shrink. See [Account for idle gaps](#account-for-idle-gaps) |
| Capture and validation state | Process environment and benchmark configuration | Instrumented runs are for diagnosis |

Store the power-source line without battery identifiers. A performance record doesn't need hardware serial numbers or user identifiers.

## Keep a comparison fair

- **Hold the policy.** Use one power policy throughout, with Low Power Mode off and a stable thermal policy.
- **Interleave.** Alternate baseline and candidate runs, include an unchanged baseline as a control, and cool down as your plan says.
- **Keep bad runs.** If a run breaks the policy, mark it invalid and say why. Don't silently remove unfavorable results.
- **Leave the system alone.** Don't change fans, power caps, or system settings to rescue a comparison, unless the experiment plan says so.

## Understand what a reading tells you

The following table shows what each reading can and can't tell you.

| Reading | What it tells you | What it doesn't tell you |
| --- | --- | --- |
| Nominal DVFS table | Available clock steps (`pmgr` `voltage-states9`, where index `0` is `0 Hz` OFF; in `voltage-states31`, index `0` is `338 MHz`) | The frequency at this instant |
| Average frequency | Mean over the interval, weighted by time in each `IOReport` `GPU Stats` `GPUPH` state (`P1`..`P13`) | That clocks stayed constant during a short dispatch |
| GPU active ratio and throttling | Share of time outside `OFF`/`IDLE`/`DOWN` in `GPUPH`, plus `GPU_CLTM`, `PWRCTRL`, `PMU_RC`, `GPU_PPM` | ALU or MXU utilization, or occupancy |
| DRAM, AMCC, and AGX bandwidth | `IOReport` `PMP0` histograms (`DCS BW` `'32GB/s'..'1024GB/s'` without idle bin `0`, `AFR BW`, `AGX Mem Latency` `'64Cyc'..'4096Cyc'`) | Cache hit rate per dispatch |
| Modeled GPU power and SMC sensors | `IOReport` `"Energy Model"` `"GPU Energy"` (`nJ` change converted to W); `AppleSMC` temperatures of GPU, DRAM, CPU, Neural Engine, and the hottest die sensor; fan RPM; system, DC-in, SoC, and CPU watts | Energy per cluster without privileges (`DRAM0`, `MCPU*`, `ANE0` return `0` / `n/a`) |
| CPU clusters and cores | `IOReport` `CPU Stats` active time and clocks (`voltage-states5/22/23-sram` in kHz on M5), `PMP0` `Energy` power histograms with 2 W buckets | Power of one core |
| Neural Engine | Share of the interval it was powered, and its DRAM traffic, from the `PMP0` `DCS BW` `ANE*` histograms, which advance only while it's powered | Its energy or utilization, or which model ran |
| Temperature | `AppleSMC` die sensors at one moment or over an interval | That no brief throttling happened within the interval |

Per-second system telemetry can't explain a shader bottleneck that lasts microseconds. Collect optional telemetry outside the timed runs, unless you've measured how much it disturbs them.

## Check readiness and measure a command

Run `metal-perf telemetry status [--sample-ms 250] [--wait-cool] [--max-gpu-temp 58] [--json]` before a benchmark. It needs no root or private entitlements, and checks that:

- `thermalState == Nominal`
- `IOAccelerator` `Device Utilization % <= 25`
- `GPUPH` active residency is `<= 25%`
- `GPU_CLTM` isn't throttling

It checks a temperature only when you pass `--max-gpu-temp`. On chips without a GPU sensor, it then uses the hottest die sensor.

Run `metal-perf telemetry run [--json] -- <cmd...>` to measure any command. It samples `AppleSMC` and `IOReportCreateSamplesDelta` (`PMP0`, `GPU Stats`, `"GPU Energy"`) before and after, and exits with 1 if the command fails.

### Know what each chip reports

The following table shows which readings are missing. It was checked on one Mac of each kind, on macOS 27 in December 2026. A missing value is `null` in JSON and `n/a` in text.

| Chip | Not reported |
| --- | --- |
| M1 | GPU, CPU, Neural Engine, and DRAM temperatures; memory latency; peak bandwidth; Neural Engine powered share; fabric bandwidth and clock |
| M3 Max | GPU, CPU, and Neural Engine temperatures |
| M4 | GPU, CPU, and Neural Engine temperatures; Neural Engine powered share; fabric bandwidth and clock |
| A18 Pro | GPU, CPU, and Neural Engine temperatures; fabric bandwidth and clock |
| M6 | Fabric bandwidth and clock |
| M5 Pro, M5 Max | None of the above |

CPU power by core type also differs: the machine-wide P-core and M-core readings appear only on some chips. M1 reports its DRAM traffic as byte counters, so it has an average but no peak. M2 was not checked.

## Know the profiling performance state

The installed debugger supports `profile run --gpu-state default|low|medium|high --exec overlapping|serial`. `metal-perf profile` selects high state and serial execution, so that it can attribute costs to shaders.

These are named profiling states, not clock speeds in MHz. Their exact frequency, thermal behavior, and what happens to the state afterward are unknown. Keep profiled times separate from the [times you use to accept a change](autotuning.md).

## Account for idle gaps

The time since the previous command buffer changes the cost of the next one. The following table was measured on M5 Max, build 26A434, with back-to-back command buffers as the baseline.

| Idle time | GPU time of the next command buffer | Host time before GPU execution |
| --- | --- | --- |
| 50 ms or less | Unchanged | Unchanged |
| 200 ms to 1 s | Higher (35.4 → 40.3 ms for a 35 ms kernel; 0.9 → 1.6 ms for a 1 ms kernel); absent while another process keeps the GPU busy | Unchanged |
| 1.5 s or more | Higher, as above | 6–9 ms more even without private memory; more for kernels with large [private-memory pools](command-memory.md#private-memory-pool-lifecycle) |

A benchmark that runs command buffers back to back measures only the first row. If your app works in bursts, measure it with its real gaps and report the first command buffer after idle separately. Keep that test logic in your benchmark program, not in a standalone harness.

## Separate host time from GPU time

Report pipeline creation, host encoding, submission and waiting, and GPU execution separately. Faster compilation can shorten startup without changing dispatch performance. A shorter GPU time can leave app latency unchanged when another stage takes most of the time.

## See also

- [Comparing kernel performance](autotuning.md): run a fair A/B test
- [Profiling compute kernels](profiling.md): find what limits a kernel
- [GPU counter architecture](counter-architecture.md): where each reading comes from
