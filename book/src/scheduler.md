# Submission and scheduling

Learn how work travels from your app to the GPU cores, and how to find out what slows it down.

## Overview

Submitting work and scheduling instructions are two separate layers. Your app makes work and resources available. Dependencies decide when that work may run. The GPU then schedules threadgroups and SIMD groups.

Because the layers are separate, reducing work on the CPU doesn't by itself improve how well shaders fill the GPU.

![Host encoding and a command allocator fill a command buffer. The queue combines it with a residency set. On the GPU, dispatches run as threadgroups and SIMD groups once their dependencies are met.](images/submission.svg)

## Manage commands and resources

Metal 4 gives you explicit control over command memory and resource residency. The following table shows what each object requires.

| Object or step | What you must do | Effect on performance |
| --- | --- | --- |
| Command allocator | Keep its command memory until submitted work finishes; reset it only when that's safe | Reuse avoids allocation, but reusing it too early corrupts work in flight |
| Command buffer | Encode the operations and finish encoding before you submit | Grouping work spreads the CPU cost |
| Residency set | Make every referenced resource available for execution | Access to resources is separate from shader occupancy |
| Buffer lifetime | Keep resources alive until their consumers finish | Reusing storage early is a correctness failure |
| Queue completion or commit feedback | Confirm completion before the CPU reads or reuses a resource | Waiting on the CPU can serialize an otherwise asynchronous pipeline |
| Pipeline creation or archive lookup | Finish compiling before you time steady-state work | Startup cost and dispatch cost are separate quantities |

For the full lifecycle, see [Understanding the Metal 4 core API](https://developer.apple.com/documentation/metal/understanding-the-metal-4-core-api).

## Encode every dependency

A Metal 4 compute encoder runs its commands concurrently. An earlier `MTLComputeCommandEncoder` runs them serially unless you create it with the concurrent dispatch type. In Metal 4, encoding two dispatches in order therefore doesn't express a resource dependency between them. Use the synchronization primitive whose scope covers both the producer and the consumer. See [Resource synchronization](https://developer.apple.com/documentation/metal/resource-synchronization).

![Dispatch A stores to a region of a buffer that dispatch B loads. Without synchronization the accesses overlap in time. A barrier makes dispatch B start after dispatch A finishes.](images/dispatch-dependency.svg)

| Dependency | What to use | Common mistake |
| --- | --- | --- |
| Lanes in one SIMD group | The matching SIMD operation or SIMD-group synchronization | Assuming that inactive lanes participate |
| Threads that share threadgroup storage | A threadgroup barrier with the required memory flags | Letting only some threads reach the barrier |
| Dependent dispatches within a pass | A dispatch or encoder-stage barrier that covers the resource access | Treating encoding order as a complete dependency |
| Dependent passes | A supported fence or barrier | Using a narrower barrier inside the shader |
| Work on separate queues | An event or shared event, as required | Assuming that a dependency on one queue covers another |
| GPU output that the CPU reads | Completion, plus the visibility rules of the storage mode | Reading after encoding but before completion |

An execution barrier and memory visibility answer different questions. A `mem_none` barrier can coordinate execution without a memory fence. It can't replace the visibility that a producer and consumer of shared memory need.

## Look below the public API

For build 26A434, four pages describe the driver below these interfaces: [Command and private memory](command-memory.md), [Firmware interface](firmware-interface.md), [Faults and recovery](faults-recovery.md), and [Memory translation](memory-translation.md). They don't tell you how many SIMD groups are resident or how the hardware schedules them.

## Use pipeline scheduling controls carefully

The macOS 27 SDK exposes the following controls. A control's name isn't a hardware guarantee.

| Control | Behavior | What it doesn't promise |
| --- | --- | --- |
| `forwardProgressUsage` | Automatic=0, Weak=1, SIMDGroupParallel=2 | The concurrency you actually get |
| `contentionRelief` | Automatic=0 or None=1; the descriptor defaults to Automatic | Any specific effect on performance |
| `optimizeForPersistentKernel` | Off by default in the descriptor | A density for the resident grid |
| Persistent-grid recommendation | A pipeline can return zero | A usable dispatch size, when the value is zero |

The compiled maximum workgroup bound and the actual dispatch size are independent, so test them separately. Both must respect the limits of the pipeline and the execution scope. These controls don't promise concurrency, and they don't guarantee forward progress for an algorithm that polls across groups.

## Diagnose scheduling cost

| What you see | What to measure | What to keep in mind |
| --- | --- | --- |
| A small kernel has high wall time | Host encoding, submission, GPU span, and completion wait, each on its own | Wall time alone can't locate the cost |
| Gaps between commits | GPU start and end times of consecutive commits, and a system trace if you need one | Gaps in an instrumented trace can include tracing overhead |
| A larger threadgroup is slower | Occupancy influences, registers, and memory traffic, for the same useful work | Pipeline limits don't measure residency |
| Many small dependent dispatches | The complete operator against a correct fused or batched version | Include added synchronization and temporary traffic |
| Low matrix utilization | Operand preparation, dependencies, and whether there are enough parallel tiles | A matrix counter alone can't identify the cause |

## See also

- [Threads, SIMD groups, and memory](gpu-execution.md): barriers and participation inside a kernel.
- [Profiling compute kernels](profiling.md): how to record and read a trace.
- [Controlling run conditions](telemetry.md): what else changes timing.
