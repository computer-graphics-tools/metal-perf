# Counter architecture internals

Hardware performance counters on Apple Silicon GPUs pass through a multi-layer stack spanning the Metal driver (`AGXMetalG17X`), IOKit user-client interfaces, the private `GPURawCounter` framework, Xcode's `GTShaderProfiler`, and unprivileged `libIOReport` energy/P-state reporting. All details below were verified on M5 Max (macOS `26B131`, Xcode `27.2`) via IDA Pro 9.4 disassembly/decompilation and live probes.

## Public Metal API vs private hardware counters

| Interface | Capability on M5 (`AGXMetalG17X`) | Verification |
| --- | --- | --- |
| `-[AGXG17XFamilyDevice supportsCounterSampling:]` | Returns `a3 == 0` (`MTLCounterSamplingPointAtStageBoundary` only; dispatch/draw/tile/blit boundaries unsupported) | IDA Pro `@ 0x252569e68` |
| `-[AGXG17XFamilyDevice newCounterHeapWithDescriptor:error:]` | Supports `type == 1` (`AGXTimestampCounterHeap`) only; other descriptor types fail with `"AGX: MTLCounterHeap: Only timestamp counter heaps are currently supported."` | IDA Pro `@ 0x25256c6cc` |
| `-[AGXG17XFamilyComputeContext sampleCountersInBuffer:atSampleIndex:withBarrier:]` | Writes GPU timestamp samples when counter index `< 0xA1000` | IDA Pro `@ 0x251f81708` |
| `GPURawCounter.framework` (`GRCCopyAllCounterSourceGroupWithError`) | Enumerates raw hardware counter sources and ring buffers (`AGXGPURawCounterSourceGroup` -> `AGXGPURawCounterBundle` -> `AGXGPURawCounter`) | IDA Pro (`0x246603d58`, `0x247c614a8`) |
| `AGXSharedUserClient` external method `261` | Required inside `AGXGPURawCounterImpl::init` (`IOConnectCallStructMethod(..., 261, ...)`); returns `kIOReturnNotPrivileged` / `"Fail to instantiate AGXGPURawCounterSourceGroup"` to unentitled user processes | IDA Pro `@ 0x25e7604f0` & live probe |

Because unentitled user binaries cannot open external method `261` directly, Xcode's entitled debugger/replayer stack (`gpudebug` + `GTShaderProfiler`) acts as the privileged bridge during trace replay.

## Counter obfuscation & external plist tables

Customer macOS builds hide proprietary hardware counter names behind SHA-256 identifiers:

1. `AGXGPURawCounterImpl::init` locates `AGXMetal*.bundle` (`MetalPluginName` from `IOAccelerator`, e.g. `AGXMetalG17X`) and loads `AGXMetalPerfCountersExternal.plist` via `cfDictionaryCreateFromPlist`.
2. On M5 Max (`26B131`), `AGXMetalPerfCountersExternal.plist` declares **4,081** unique `_[0-9a-f]{64}` hardware counter entries spanning **Partitions `0..43`** plus **`-1`**, alongside `DeviceCounters`.
3. In internal Apple builds (`CFBoolean` `InternalBuild` check in `-[AGXGPURawCounterSourceGroup initWithAcceleratorPort:]` and `RawCountersMapping.csv` in `_agxps_load_counter_obfuscation_map`), plaintext names like `GBL_USC_PROFILE_DATA_00_USC_00` map directly to obfuscated names like `_423ccc54aeb6a01f9abb7b533d6542a7d502c505be6e14c69056cc6886c4d1b5` (salted/prefixed prior to SHA-256, differing from unsalted `sha256("GBL_USC_PROFILE_DATA_00_USC_00") = 214676a8...`).
4. `AGXGPURawCounterImpl::SourceImpl::addCounter` (`0x25e75bd44`) enforces virtual `GRC_SHADER_PROFILER_DATA_00..` trace counters and up to 16 metadata counters (`sAGXGRCMetaCounterList`, added before hardware counters), and `SourceAPSImpl::postProcessData` (`0x25e768f44`) copies 64-bit aligned ring-buffer chunks with wraparound bounds checks.
5. `GTShaderProfiler` statically embeds **11,395** `_[0-9a-f]{64}` counter hash references (**4,080** matching `AGXMetalPerfCountersExternal.plist`) and feeds raw `agxps::timeseries` arrays into `_agxps_counter_compute_derived_counters` (`0x283b6c`) and `APSTraceDataHelper::ComputeAndMapDerivedCounters` (`0x43f64`) against Xcode's `GPUCounterGraph.plist` (**468** derived counters, **51** timeline groups, **13** groups, **6** filter synonyms) and per-instruction Neural Accelerator metadata (`GTAPSNeuralAcceleratorInstructionMetadata`).

## Why `gpudebug` needs two sessions and `xctrace` drops compute counters

- **Why `gpudebug profile run` exposes only 10 memory groups until reload**: `/usr/bin/gpudebug` tracks distinct profile session states (`"Profile: not loaded"`, `"Profile: loaded (collected)"`, `"Profile: loaded (session [%ld])"`). Running `profile run --embed` leaves the session in `collected` state, so calling `profile load` in the same session answers `"Profile data already loaded."` and exposes only raw memory groups. Closing that session and opening a fresh session triggers `profile load` -> `loaded (session [N])` -> full `GTAGX2StreamDataShaderProfilerProcessor` expansion (~33 counter groups and shader timelines). Batched `-c` / stdin `list` and `info` queries run 16–24× faster per call than spawning `gpudebug` per node, while `fetch` still completes reliably once per invocation and exposes `heatmap/compute/<type>` `_top100.json` maps on dispatch nodes.
- **Why `xctrace` GPU Counters emits only `"RT Unit Active"`**: Legacy Instruments plugins (`GPUCounters.instrdst` + CLIPS rules in `binding-rules.clp` binding `gpu-aps-stream` / `gpu-counter-value`) fail to expand the modern AGX3/HAL300 obfuscated raw counter graph into compute counters and surface only the `"RT Unit Active"` schema entry.
- **Why `metalperftrace` produces no headless compute counters**: `MetalMetrics` contains 41 ObjC methods exclusively attached to `CAMetalLayer` drawable/frame presentation (`MTLMetricsService_Impl`, `MTLMetricsPerFrameMetrics_Impl`), so headless compute command queues emit zero metrics there.

## Occupancy limits and static compiler reflection

M1 gives each SIMD group a fixed share of the register file. M3, M4, A18 Pro, M5 and M6 allocate registers while a kernel runs, so the M1 limits do not apply to them. Resident SIMD groups per core, measured with one probe kernel at three sizes:

| Registers | M1 | M3 Max | M4 | A18 Pro | M5 Pro | M6 |
| --- | --- | --- | --- | --- | --- | --- |
| 56 on M1, 57 elsewhere | 28 | 38 | 36 | 31 | 58 | 43 |
| 64 on M1, 65 elsewhere | 26 | 32 | 32 | 28 | 48 | 45 |
| 120, or 96 with spills | 12 | 26 | 26 | 26 | 16 | 26 |

Threadgroups had 128 threads. On M3 Max, M4 and A18 Pro the compiler stops at 96 registers for the largest kernel and spills 272 bytes, so their last row is not the same workload. The M6 counts vary more between sizes than the others. Kernels with a threadgroup barrier keep only whole threadgroups resident, so M1 rounds down to them. M2 was not measured.

| Metric / field | Value / slot | Source |
| --- | --- | --- |
| Max resident SIMD groups / core | `96` on M1 | Residency measurement |
| Register file / core | `208 KiB` on M1 (`104` blocks of 8 registers for a pair of SIMD groups) | Residency measurement |
| Max threadgroup memory per threadgroup | `32,768 B` (`16 B` allocation granularity) | `maxThreadgroupMemoryLength` |
| In-process Metal compiler statistics | `MTLPipelineOption` `(1 << 18) \| 3` (`0x40003`) populates 27 stats in `15–95 ms` | `-[AGXG17XFamilyComputePipeline ...]` probe |
| Offline `__GPU_METADATA,__compute` FlatBuffer | Vtable slots `0` (temp GPR), `1` (uGPR), `14` (spill bytes), `28` (TG mem), `31` (invariant spill), `56`/`57` (NAX scratch), `26`, else `2` (const temp GPR) | `xcrun metal-tt -arch <arch>` Mach-O probe |

## Sudoless `AppleSMC` & `libIOReport.dylib` telemetry

Without root or special entitlements, `metal-perf telemetry` reads:

- **Direct `AppleSMC` (`IOServiceOpen` type 0, selector `2`, 80-byte `KeyData_t`)**:
  - Temperatures (°C): `TVDG` (GPU die max; sensor index varies, so `TVDG` is canonical), `TVMR`/`TVMX` (DRAM thermal max — note `Tm*` keys report `MCPU0`/`MCPU1` cores on M5 Max `T6050`, never DRAM), `TRDX` (DRAM on chips without those two), `TVDc` (CPU cluster), `TVDA` (ANE), `TVD0` (hottest die sensor, also on A18 Pro and M1).
  - Fan RPM & board power (W): `F0Ac`/`F1Ac`, `PHPS` (SoC package total; `PPSM` where it is absent or zero), `PSTR` (system total), `PDTR` (DC-in), `PPSC` (P cores), `PPMC` (M cores).
- **`/usr/lib/libIOReport.dylib`** (`IOReportHub`):
  - `"PMP0"` (`Histogram` buckets): `"DCS BW"` (`AMCC RD/WR/RD+WR`, `'  32GB/s'..'1024GB/s'` where bin 0 is the `[0..32]` idle bin and non-idle bins use bucket midpoint `upper - 16 GB/s`), `"AFR BW"`, and `"AGX Mem Latency"` (`'64Cyc'..'4096Cyc'`).
  - `"GPU Stats"` (`GPUPH`, State format, error sentinel `0x8000000000000000`): P-state residencies in ~24 MHz ticks across `OFF`, `P1..P13`, mapped via IOKit `pmgr` `"voltage-states9"` (`index 0 = 0 Hz` OFF; `P1..P13 = 338..1,620 MHz`, distinct from `"voltage-states31"` where `index 0 = 338 MHz`). Also tracks `GPU_CLTM`, `PWRCTRL`, `PMU_RC`, and `GPU_PPM` throttling states.
  - `"Energy Model"` (Simple format, error sentinel `i64::MIN`): `"GPU Energy"` reports real unprivileged `nJ` deltas (`1.0–2.3 W`+ under GPU load), whereas per-cluster `MCPU*`, `PCPU*`, `DRAM0`, and `ANE0` counters return exact `0` unprivileged and are marked `n/a` rather than misreported as zero power.
- **IOKit `IOAccelerator` `PerformanceStatistics`**: `"Device Utilization %"`, `"In use system memory"`, and `"Alloc system memory"`.
- **`NSProcessInfo.processInfo.thermalState`**: `Nominal`, `Fair`, `Serious`, or `Critical`.
