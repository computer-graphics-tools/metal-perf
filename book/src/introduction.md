# Apple GPU compute reference

Learn how Apple GPUs run compute kernels, and how to measure and speed up your own.

## Overview

This reference covers Metal compute execution, matrix operations, memory movement, compilation, native instructions, and performance measurement on Apple GPUs.

It keeps two kinds of information apart. Public language and API rules apply everywhere Metal does. Implementation details, such as native encodings, private interfaces, and driver layouts, apply only to the compiler and OS build that a page names. For versions and terms, see [Compatibility and implementation scope](evidence.md).

If you're new to GPU kernels, read [Threads, SIMD groups, and memory](gpu-execution.md) first. If you have a slow kernel, start with [Profiling compute kernels](profiling.md).

## Topics

The following table shows where to find each subject.

| Subject | Page |
| --- | --- |
| GPU resources, device limits, and memory hierarchy | [M5 hardware](m5-hardware.md) |
| Threads, SIMD groups, participation, and synchronization | [Threads, SIMD groups, and memory](gpu-execution.md) |
| Command submission, residency, and resource lifetime | [Submission and scheduling](scheduler.md) |
| Matrix layouts, execution scopes, tiling, and fusion | [Multiplying matrices efficiently](matmul.md) |
| Specialization, intermediate representations, and pipeline preparation | [Compiling and specializing kernels](compiler.md) |
| Register views and native arithmetic, memory, and matrix forms | [G17 instruction reference](instruction-set.md) |
| Copy interfaces, layouts, bounds, and staging storage | [Staging tiles in threadgroup memory](async-copy.md) |
| Command storage, private memory, firmware rings, recovery, and address translation | [Understanding command and private memory](command-memory.md) |
| Trace inspection and metric definitions | [Profiling compute kernels](profiling.md), [GPU metric reference](gpu-metrics.md) |
| NVIDIA GPUs and Android phones | [Counters on NVIDIA GPUs and Android phones](other-gpus.md) |
| Timing conditions and comparison methods | [Controlling run conditions](telemetry.md), [Comparing kernel performance](autotuning.md) |
| Version scope and primary documentation | [Compatibility and implementation scope](evidence.md), [Sources and version scope](sources.md) |

## Read the measurements correctly

- **Shapes and types are stated in full.** Tensor shapes name their logical axes. Data type, accumulation precision, strides, and address space appear separately wherever they affect behavior.
- **Source code doesn't reveal hardware shape.** A vector, matrix tile, or intrinsic in your source says nothing about the size of the physical execution units.
- **A limit isn't a capacity.** Device limits, compiled-pipeline limits, and physical capacities are three different quantities. Your kernel must satisfy the first two. You can't work out the third from a compiler register class or an API maximum.
- **Each metric answers its own question.** Instruction count, occupancy, utilization, and memory traffic describe different aspects of execution. Compare performance only for the same useful work, numerical requirements, and measurement unit.

## Know what isn't covered

This reference doesn't specify detailed cache capacities, instruction latency tables, physical matrix scheduling, or preemption. Its coverage of faults and recovery is limited to the paths named in [Faults and recovery](faults-recovery.md). Each page states any further limits of its own.
