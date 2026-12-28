# Run conditions

Power, temperature, background activity and resource reuse can change the time of an unchanged kernel. Record conditions before and after a comparison so that a candidate is compared with its baseline under the same policy.

## Condition record

| Condition | Read-only source | Interpretation |
| --- | --- | --- |
| Power source | First line of `pmset -g batt` | AC and battery runs are different conditions |
| Energy mode | `pmset -g custom` | Preserve the raw setting; do not infer an undocumented numeric meaning |
| Low Power Mode | `ProcessInfo.isLowPowerModeEnabled` | Record explicitly |
| Thermal state | `ProcessInfo.thermalState` | Coarse OS state, not a clock measurement |
| Thermal/performance warnings | `pmset -g therm` | Missing warnings do not prove stable frequency |
| Other GPU work | Process inventory, GPU history or a separate system trace | Desktop and other applications can interfere |
| Device/software identity | Device query, OS build, SDK and compiler versions | Results are build- and device-scoped |
| Resource reuse | Workload manifest | Reusing the same buffers can change cache behavior |
| Idle time before a command buffer | Harness timestamps | Idle GPUs run the next command more slowly; after about 1 s, private-memory pools also shrink; see [idle gaps](#idle-gaps) |
| Capture/validation state | Process environment and harness configuration | Instrumented runs are diagnostics |

Store the power-source line without battery identifiers. Hardware serial numbers and user identifiers are unnecessary for performance records.

## Acceptance conditions

Use the declared power policy consistently, with Low Power Mode off and a stable thermal policy. Interleave baseline and candidate runs, include an unchanged-baseline control, and cool down according to the recorded protocol.

Retain runs that violate the policy and mark them invalid with the reason. Do not silently remove unfavorable results. Do not change fans, power caps or system settings to repair a comparison without an explicit experiment contract.

## Frequency, bandwidth, thermal, and power readings

| Reading | What it can describe | What it cannot establish |
| --- | --- | --- |
| Nominal DVFS table | Available operating-point labels (`pmgr` `voltage-states9`; index `0` is `0 Hz` OFF, vs `voltage-states31` where index `0` is `338 MHz`) | Instantaneous measured frequency |
| Interval-average frequency | Duty-cycle weighted mean across `IOReport` `GPU Stats` `GPUPH` (`P1`..`P13`) | Constant clocks throughout a short dispatch |
| GPU active ratio & throttling | Fraction outside `OFF`/`IDLE`/`DOWN` in `GPUPH`, plus `GPU_CLTM`, `PWRCTRL`, `PMU_RC`, `GPU_PPM` | ALU/MXU utilization or occupancy |
| DRAM / AMCC & AGX bandwidth | `IOReport` `PMP0` histograms (`DCS BW` `'32GB/s'..'1024GB/s'` excluding idle bin `0`, `AFR BW`, `AGX Mem Latency` `'64Cyc'..'4096Cyc'`) | Per-dispatch cache hit rate |
| Modeled GPU power & SMC board sensors | `IOReport` `"Energy Model"` `"GPU Energy"` (`nJ` delta -> W) plus `AppleSMC` temperatures of GPU, DRAM, CPU, Neural Engine and the hottest die sensor, fan RPM, and system, DC-in, SoC and CPU watts | Unprivileged cluster energy rails (`DRAM0`, `MCPU*`, `ANE0` return `0` / `n/a`) |
| CPU clusters and cores | `IOReport` `CPU Stats` active residency and clocks (`voltage-states5/22/23-sram` in kHz on M5), `PMP0` `Energy` power histograms with 2 W buckets | Power of one core |
| Neural Engine | Powered share of the window and its DRAM traffic from `PMP0` `DCS BW` `ANE*` histograms, which advance only while it is powered | Its energy, utilization or which model ran |
| Temperature average | `AppleSMC` die sensors at a moment or delta interval | Absence of micro-throttling within an interval |

`metal-perf telemetry status [--sample-ms 250] [--wait-cool] [--max-gpu-temp 58] [--json]` verifies `thermalState == Nominal`, `IOAccelerator` `Device Utilization % <= 25`, `GPUPH` active residency `<= 25%`, `GPU_CLTM` non-throttled before A/B benchmarking without root or private entitlements. Only with `--max-gpu-temp` does it also check the GPU temperature, or the hottest die sensor on chips without a GPU sensor. `metal-perf telemetry run [--json] -- <cmd...>` brackets any benchmark command with `AppleSMC` + `IOReportCreateSamplesDelta` (`PMP0`, `GPU Stats`, `"GPU Energy"`) and exits with 1 if the command fails; see [Counter architecture internals](counter-architecture.md).

### What each chip reports

Checked on one Mac of each kind, macOS 27, December 2026. A missing value is `null` in JSON and `n/a` in text.

| Chip | Not reported |
| --- | --- |
| M1 | GPU, CPU, Neural Engine and DRAM temperatures; memory latency; peak bandwidth; Neural Engine powered share; fabric bandwidth and clock |
| M3 Max | GPU, CPU and Neural Engine temperatures |
| M4 | GPU, CPU and Neural Engine temperatures; Neural Engine powered share; fabric bandwidth and clock |
| A18 Pro | GPU, CPU and Neural Engine temperatures; fabric bandwidth and clock |
| M6 | Fabric bandwidth and clock |
| M5 Pro, M5 Max | None of the above |

CPU power by core type also differs: the machine-wide P-core and M-core readings appear only on some chips. M1 reports its DRAM traffic as byte counters, so it has an average but no peak. M2 was not checked.

Collect optional telemetry outside acceptance timing unless its observer effect has been characterized. Per-second system telemetry cannot attribute a microsecond shader bottleneck; see [Counter architecture internals](counter-architecture.md).

## Profiling performance state

The installed debugger supports `profile run --gpu-state default|low|medium|high --exec overlapping|serial`. `metal-perf profile` selects high state and serial execution to obtain diagnostic attribution.

These are named profiling states, not requested MHz. Their exact frequency, thermal behavior and restoration behavior are not established here. Profiled timing remains separate from [acceptance timing](autotuning.md).

## Idle gaps

The time since the previous command buffer changes the next command buffer's cost. The following was measured on M5 Max, build 26A434, with back-to-back command buffers as the baseline:

| Idle time | GPU time of the next command buffer | Host time before GPU execution |
| --- | --- | --- |
| 50 ms or less | Unchanged | Unchanged |
| 200 ms to 1 s | Higher (35.4 → 40.3 ms for a 35 ms kernel; 0.9 → 1.6 ms for a 1 ms kernel); absent while another process keeps the GPU busy | Unchanged |
| 1.5 s or more | Higher, as above | 6–9 ms more even without private memory; more for kernels with large [private-memory pools](command-memory.md#private-memory-pool-lifecycle) |

Benchmarks that run command buffers back to back measure only the first row. Measure intermittent workloads with their real gaps, and report the first command buffer after idle separately, keeping test-probe logic in your benchmark binary rather than a standalone harness.

## Host time

Report pipeline creation, host encoding, submission/wait overhead and GPU execution separately. Compilation can improve startup without changing dispatch performance. A lower GPU span can leave application latency unchanged when another stage dominates.
