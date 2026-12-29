# M5 hardware

Learn which parts of an M5 GPU your kernel uses, and which limits it must respect.

## Overview

An Apple GPU runs many SIMD groups at once. They share the arithmetic units, the memory system, and the storage on the chip. M5 adds a Neural Accelerator to each GPU core. It sits beside the core's other pipelines, such as the ALUs, and does only matrix multiplication. Compiler and driver symbols call it the *MXU*. It's separate from the CPU's matrix coprocessor and from the Neural Engine. For Apple's introduction, see [the M5 machine learning overview](https://developer.apple.com/videos/play/tech-talks/111432/).

![The GPU, CPU, and Neural Engine of an M5 chip share one unified memory. Each of the ten GPU cores has its own Neural Accelerator, and all cores share the GPU cache.](images/chip-overview.svg)

Check the device limits first, then plan how data moves through your kernel. Some properties of the hardware aren't public, and this page lists them so that you don't rely on a guess.

## Check the device limits

The following table shows the values that an M5 Max reports. They're limits and identities from the API. They don't tell you physical capacities or peak performance.

| Property | Observed value | What it means for your kernel |
| --- | --- | --- |
| GPU | Apple M5 Max, 40 cores | Tune again on a chip with a different core count |
| Unified memory | 128 GiB | CPU and GPU share memory; ownership and synchronization rules still apply |
| Metal families | Apple10 and Metal4 supported; Apple11 unsupported | Choose code paths with capability queries |
| Maximum threadgroup memory | 32,768 bytes | Static plus dynamic allocation must fit the device and pipeline limits |
| Device maximum threadgroup dimensions | 1024 × 1024 × 1024 | Limits per axis; the pipeline also limits total threads |
| Recommended working set | Approximately 107.5 GiB | Advice for managing resources, not a cache size |
| Public counter sets | Timestamp | Xcode's tools expose more counters; see [GPU counter architecture](counter-architecture.md) |
| Counter sampling | Stage boundary supported; dispatch, draw, tile, and blit boundaries unsupported | You can't sample counters for each dispatch |
| GPU P-states (`pmgr` / `GPUPH`) | 13 active performance states (`P1` 338 MHz to `P13` 1,620 MHz) | Read them through `voltage-states9` and `IOReport` `GPUPH`; heat and power limits change the time spent in each |
| GPU timestamp frequency | 24 MHz | About 41.7 ns per tick; fine resolution isn't the same as accuracy |

The device sets the maximum, and a compiled pipeline can set a lower one. Read `threadExecutionWidth`, `maxTotalThreadsPerThreadgroup`, and `staticThreadgroupMemoryLength` for each pipeline.

The device creates only one type of counter heap, `type == 1` (`AGXTimestampCounterHeap`), through `AGXG17XFamilyDevice`.

## Plan for shared execution resources

- **Ordinary arithmetic paths** do scalar and vector arithmetic, conversions, address calculations, and control flow. Preparing operands here can limit a kernel that's mostly matrix math.
- **The GPU Neural Accelerator** does matrix operations through supported TensorOps and MPP routes. A data type that the API accepts isn't always the precision the hardware multiplies in.
- **Registers and private storage** hold each thread's live values and temporary arrays. Values that stay live for long, and spills, can add storage pressure and memory traffic.
- **Threadgroup storage** holds data that a threadgroup shares. Staging data there adds stores, loads, and synchronization, so you need enough reuse to pay for them.
- **Caches and unified memory** serve accesses at different levels. The size of your tensors differs from the traffic measured at each level.
- **Occupancy management** adjusts how many SIMD groups are resident when resources run short. More resident groups don't guarantee more progress.

Since M3 and A17 Pro, the register file is a cache and no longer the permanent home of the registers. Registers, threadgroup and tile memory, stack, and buffer data share a few larger caches. What doesn't fit moves to the next cache level or to main memory. For the design, see [Explore GPU advancements in M3 and A17 Pro](https://developer.apple.com/videos/play/tech-talks/111375/).

M5's second-generation Dynamic Caching manages the on-chip storage that shaders use. Register pressure, L1 pressure, and stalled memory requests can all change its occupancy target. Absolute cache sizes and register-file capacity aren't known. [Measured residency](counter-architecture.md#know-the-occupancy-limits) shows that M5 doesn't follow the fixed register tiers of M1. For more, see [Apple's architecture and profiling overview](https://developer.apple.com/videos/play/tech-talks/111431/).

## Follow the data through memory

![Data flows from unified memory through the GPU caches to registers or threadgroup memory, then to the arithmetic and matrix units. Results return through the caches.](images/memory-paths.svg)

The figure shows how data moves logically. It doesn't show physical cache banks, port counts, or placement.

When you design a kernel, count the full cost of each choice:

| Design choice | What to count |
| --- | --- |
| Contiguous or vector loads | Alignment, valid lanes, useful bytes, and the actual access pattern |
| Cache reuse | Working-set size, repeated-buffer policy, and measured traffic at each interface |
| Threadgroup staging | Source reads, staging writes and reads, barriers, and storage pressure |
| Quantized storage | Packed codes, scales and zero points, unpacking and conversion, and activation preparation |
| CPU and GPU overlap | Resource synchronization, shared bandwidth, and interference |
| Private arrays | Whether indexing stays in registers or causes stack or private accesses |

## Choose a matrix path

The following table shows which native instructions appear in tested shaders for each programming interface.

| Programming interface | What tested shaders contain | What it doesn't tell you |
| --- | --- | --- |
| Public 8×8 SIMD-group matrix operations | Family-56 matrix instructions, in selected half-input, float-output shaders | The physical array or peak throughput |
| MPP/TensorOps 16×16×16 floating-point operation | Family-64 matrix instructions, in selected half and BF16 shaders | Physical array size; the source tile size isn't it |
| MPP/TensorOps integer operation | Family-77 matrix instructions, in selected signed and unsigned INT8 shaders | How packed low-bit storage behaves |
| Mixed half × INT8 | Integer operands converted before floating-point matrix operations | Whether the hardware multiplies mixed formats natively |

To choose a route, see [Matrix operations](matmul.md). For the instruction forms in each build, see [Native instruction reference](instruction-set.md).

## Don't confuse it with the Neural Engine

The Neural Engine is a separate processor that apps reach through Core ML. Metal shaders can't use it.

It multiplies in FP16. [Core ML Tools](https://apple.github.io/coremltools/docs-guides/source/typed-execution.html) doesn't use it for a model typed in FP32. Measurements on M1 and M5 in an [independent study](https://arxiv.org/abs/2606.22283) found no BF16 or FP32 arithmetic, only a wider sum. The Neural Accelerators also take BF16 and integer tensors, so a model can fit one and not the other.

## Know what's still unknown

| Unknown | What to do |
| --- | --- |
| Absolute matrix throughput for each data type | Compare measured routes; don't report a percentage of hardware saturation |
| Cache capacities, bank mapping, and replacement | Test layouts and working-set sizes; don't reuse M1 or M4 constants |
| Detailed instruction latency and issue width | Test scheduling ideas with dependent and independent work |
| Threadgroup placement and cross-die locality | Don't assume affinity from a dispatch index |
| Fault, preemption, and recovery scheduling | Don't infer them from a successful submission |
| Complete graphics and texture execution internals | Don't draw conclusions about graphics from compute results |

## See also

- [Threads, SIMD groups, and memory](gpu-execution.md): how a dispatch divides into threads.
- [Compatibility and implementation scope](evidence.md): the reference configuration.
- [Controlling run conditions](telemetry.md): what each chip's sensors report.
