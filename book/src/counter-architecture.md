# GPU counter architecture

See where GPU counters and power readings come from, and why some are available only through Xcode's tools.

## Overview

A counter value on an Apple silicon GPU passes through several layers: the Metal driver (`AGXMetalG17X`), IOKit user clients, the private `GPURawCounter` framework, and Xcode's `GTShaderProfiler`. Energy and P-state readings take a separate path through `libIOReport`, which needs no special privileges.

In practice, you have two sources. Use Xcode's tools for hardware counters per shader, and use `metal-perf telemetry` for clocks, power, temperature, and memory traffic of the whole machine.

The details in this chapter were verified on M5 Max with macOS `26B131` and Xcode `27.2`. They describe private interfaces that can change in any release.

## Compare public and private counters

Metal's public API gives you timestamps at stage boundaries. The hardware counters are behind a private interface that ordinary apps can't open. The following table shows what each interface does on M5 (`AGXMetalG17X`).

| Interface | Behavior |
| --- | --- |
| `-[AGXG17XFamilyDevice supportsCounterSampling:]` | Supports `MTLCounterSamplingPointAtStageBoundary` only; dispatch, draw, tile, and blit boundaries are unsupported |
| `-[AGXG17XFamilyDevice newCounterHeapWithDescriptor:error:]` | Supports `type == 1` (`AGXTimestampCounterHeap`) only; other types fail with `"AGX: MTLCounterHeap: Only timestamp counter heaps are currently supported."` |
| `-[AGXG17XFamilyComputeContext sampleCountersInBuffer:atSampleIndex:withBarrier:]` | Writes GPU timestamp samples when the counter index is `< 0xA1000` |
| `GPURawCounter.framework` (`GRCCopyAllCounterSourceGroupWithError`) | Lists raw hardware counter sources and ring buffers (`AGXGPURawCounterSourceGroup` -> `AGXGPURawCounterBundle` -> `AGXGPURawCounter`) |
| `AGXSharedUserClient` external method `261` | Required by `AGXGPURawCounterImpl::init` (`IOConnectCallStructMethod(..., 261, ...)`); returns `kIOReturnNotPrivileged` / `"Fail to instantiate AGXGPURawCounterSourceGroup"` to processes without the entitlement |

Your app can't open external method `261` directly. Xcode's debugger and replayer (`gpudebug` and `GTShaderProfiler`) have the entitlement, so they read the counters while they replay a trace.

![Two ways to read an Apple GPU. Hardware counters pass through the driver and private frameworks to Xcode's tools, which have the entitlement. Clocks, power, temperature, and bandwidth reach metal-perf telemetry through IOReport and AppleSMC without root.](images/counter-path.svg)

## Understand counter names

Release builds of macOS hide most hardware counter names behind SHA-256 identifiers. The names pass through these stages:

1. `AGXGPURawCounterImpl::init` finds `AGXMetal*.bundle` through `MetalPluginName` from `IOAccelerator` (for example, `AGXMetalG17X`). It loads `AGXMetalPerfCountersExternal.plist` with `cfDictionaryCreateFromPlist`.
2. On M5 Max (`26B131`), that file declares **4,081** unique `_[0-9a-f]{64}` counter entries in **Partitions `0..43`** plus **`-1`**, alongside `DeviceCounters`.
3. Internal Apple builds map readable names to the hidden ones. They're selected by the `InternalBuild` `CFBoolean` check in `-[AGXGPURawCounterSourceGroup initWithAcceleratorPort:]` and by `RawCountersMapping.csv` in `_agxps_load_counter_obfuscation_map`. For example, `GBL_USC_PROFILE_DATA_00_USC_00` becomes `_423ccc54aeb6a01f9abb7b533d6542a7d502c505be6e14c69056cc6886c4d1b5`. The name is salted or prefixed before hashing, because the plain hash differs: `sha256("GBL_USC_PROFILE_DATA_00_USC_00") = 214676a8...`.
4. `AGXGPURawCounterImpl::SourceImpl::addCounter` requires the virtual `GRC_SHADER_PROFILER_DATA_00..` trace counters and accepts up to 16 metadata counters (`sAGXGRCMetaCounterList`), added before the hardware counters. `SourceAPSImpl::postProcessData` copies ring-buffer chunks aligned to 64 bits and checks bounds when the buffer wraps.
5. `GTShaderProfiler` contains **11,395** `_[0-9a-f]{64}` counter references, of which **4,080** match `AGXMetalPerfCountersExternal.plist`. It passes raw `agxps::timeseries` arrays to `_agxps_counter_compute_derived_counters` and `APSTraceDataHelper::ComputeAndMapDerivedCounters`.

The last step uses Xcode's `GPUCounterGraph.plist`, which defines **468** derived counters, **51** timeline groups, **13** groups, and **6** filter synonyms. It also uses metadata per Neural Accelerator instruction (`GTAPSNeuralAcceleratorInstructionMetadata`).

## Work around tool limitations

### Reload a profile to see every group

After `gpudebug profile run`, you see only 10 memory groups until you load the profile in a new session. `/usr/bin/gpudebug` tracks three states: `"Profile: not loaded"`, `"Profile: loaded (collected)"`, and `"Profile: loaded (session [%ld])"`.

`profile run --embed` leaves the session in the `collected` state. A `profile load` in that same session answers `"Profile data already loaded."` and still exposes only the raw memory groups. Close the session and open a new one. There, `profile load` reaches `loaded (session [N])` and runs the full `GTAGX2StreamDataShaderProfilerProcessor` expansion, with about 33 counter groups and the shader timelines.

Batched `list` and `info` queries, through `-c` or stdin, run 16–24× faster per call than starting `gpudebug` for each node. `fetch` completes reliably once per invocation. On dispatch nodes it exposes the `_top100.json` maps under `heatmap/compute/<type>`.

### Don't use xctrace for compute counters

The GPU Counters instrument in `xctrace` emits only `"RT Unit Active"`. The older Instruments plug-ins (`GPUCounters.instrdst`, with CLIPS rules in `binding-rules.clp` that bind `gpu-aps-stream` and `gpu-counter-value`) can't expand the raw AGX3/HAL300 counters into compute counters.

### Don't use metalperftrace for headless compute

`metalperftrace` reports presented frames. The 41 Objective-C methods in `MetalMetrics` all attach to `CAMetalLayer` drawable and frame presentation (`MTLMetricsService_Impl`, `MTLMetricsPerFrameMetrics_Impl`). A compute queue that presents nothing produces no metrics there.

## Know the occupancy limits

M1 gives each SIMD group a fixed share of the register file. M3, M4, A18 Pro, M5, and M6 allocate registers while a kernel runs, so the M1 limits don't apply to them.

The following table shows how many SIMD groups were resident per core, measured with one probe kernel at three sizes.

| Registers | M1 | M3 Max | M4 | A18 Pro | M5 Pro | M6 |
| --- | --- | --- | --- | --- | --- | --- |
| 56 on M1, 57 elsewhere | 28 | 38 | 36 | 31 | 58 | 43 |
| 64 on M1, 65 elsewhere | 26 | 32 | 32 | 28 | 48 | 45 |
| 120, or 96 with spills | 12 | 26 | 26 | 26 | 16 | 26 |

The following figure shows the middle row, for 64 or 65 registers:

![SIMD groups resident in one core for a kernel with 64 or 65 registers: M1 26, A18 Pro 28, M3 Max 32, M4 32, M6 45, and M5 Pro 48.](images/resident-groups.svg)

Read these numbers with the following in mind:

- **Threadgroup size.** Threadgroups had 128 threads.
- **Spills.** On M3 Max, M4, and A18 Pro, the compiler stops at 96 registers for the largest kernel and spills 272 bytes. Their last row isn't the same workload.
- **Variation.** The M6 counts vary more between sizes than the others.
- **Barriers.** A kernel with a threadgroup barrier keeps only whole threadgroups resident, so M1 rounds down to them.
- **Coverage.** M2 was not measured.

The following table shows the limits and where the compiler reports each statistic.

| Metric or field | Value or slot | Source |
| --- | --- | --- |
| Maximum resident SIMD groups per core | `96` on M1 | Residency measurement |
| Register file per core | `208 KiB` on M1 (`104` blocks of 8 registers for a pair of SIMD groups) | Residency measurement |
| Maximum threadgroup memory per threadgroup | `32,768 B` (`16 B` allocation granularity) | `maxThreadgroupMemoryLength` |
| Metal compiler statistics, in process | `MTLPipelineOption` `(1 << 18) \| 3` (`0x40003`) fills in 27 statistics in `15–95 ms` | `-[AGXG17XFamilyComputePipeline ...]` probe |
| Offline `__GPU_METADATA,__compute` FlatBuffer | Vtable slots `0` (temporary registers), `1` (uniform registers), `14` (spill bytes), `28` (threadgroup memory), `31` (invariant spill), `56`/`57` (NAX scratch), `26`, else `2` (constant temporary registers) | `xcrun metal-tt -arch <arch>` Mach-O probe |

## Read telemetry without root

`metal-perf telemetry` needs neither root nor special entitlements. It reads four sources.

### AppleSMC

`metal-perf` talks to `AppleSMC` directly (`IOServiceOpen` type 0, selector `2`, 80-byte `KeyData_t`). The following table shows the keys it reads.

| Key | Reading |
| --- | --- |
| `TVDG` | Highest GPU die temperature (°C); the sensor index varies, so `TVDG` is canonical |
| `TVMR`, `TVMX` | Highest DRAM temperature (°C) |
| `TRDX` | DRAM temperature (°C) on chips without those two |
| `TVDc` | CPU cluster temperature (°C) |
| `TVDA` | Neural Engine temperature (°C) |
| `TVD0` | Hottest die sensor (°C), also on A18 Pro and M1 |
| `F0Ac`, `F1Ac` | Fan speed (RPM) |
| `PHPS` | SoC package total (W); `PPSM` where it's absent or zero |
| `PSTR` | System total (W) |
| `PDTR` | DC input (W) |
| `PPSC` | P cores (W) |
| `PPMC` | M cores (W) |

> **Note:** `Tm*` keys report the `MCPU0` and `MCPU1` cores on M5 Max `T6050`, never DRAM.

### IOReport

`metal-perf` reads three groups from `/usr/lib/libIOReport.dylib` (`IOReportHub`):

- **`"PMP0"`**, in `Histogram` buckets:
  - `"DCS BW"` holds memory bandwidth (`AMCC RD/WR/RD+WR`, `'  32GB/s'..'1024GB/s'`). Bin 0 is the `[0..32]` idle bin. Other bins use the bucket midpoint, `upper - 16 GB/s`.
  - `"AFR BW"` holds fabric bandwidth.
  - `"AGX Mem Latency"` holds GPU memory latency (`'64Cyc'..'4096Cyc'`).
- **`"GPU Stats"`**, in State format with the error sentinel `0x8000000000000000`:
  - `GPUPH` holds the time in each P-state, in ticks of about 24 MHz, across `OFF` and `P1..P13`.
  - IOKit `pmgr` `"voltage-states9"` maps those states to clocks: `index 0 = 0 Hz` is OFF, and `P1..P13 = 338..1,620 MHz`. In `"voltage-states31"`, `index 0 = 338 MHz` instead.
  - `GPU_CLTM`, `PWRCTRL`, `PMU_RC`, and `GPU_PPM` hold throttling states.
- **`"Energy Model"`**, in Simple format with the error sentinel `i64::MIN`:
  - `"GPU Energy"` reports real `nJ` changes without privileges (`1.0–2.3 W`+ under GPU load).
  - The `MCPU*`, `PCPU*`, `DRAM0`, and `ANE0` counters return exactly `0` without privileges. `metal-perf` marks them `n/a` instead of reporting zero power.

### IOAccelerator and ProcessInfo

- **IOKit `IOAccelerator` `PerformanceStatistics`** provides `"Device Utilization %"`, `"In use system memory"`, and `"Alloc system memory"`.
- **`NSProcessInfo.processInfo.thermalState`** is `Nominal`, `Fair`, `Serious`, or `Critical`.

## See also

- [Profiling compute kernels](profiling.md): use the counters on a trace
- [GPU metric reference](gpu-metrics.md): what each counter measures
- [Controlling run conditions](telemetry.md): what each chip reports, and how to use it
