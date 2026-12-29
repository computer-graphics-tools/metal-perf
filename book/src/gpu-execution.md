# Threads, SIMD groups, and memory

Learn how Metal divides a dispatch, how threads cooperate, and what limits the work a core can hold.

## Overview

A compute dispatch divides its grid into threadgroups. Threads in a threadgroup cooperate through SIMD operations and threadgroup memory.

Get correctness first: dispatch geometry, participation, and synchronization are rules your kernel must follow. Among the configurations that follow them, register use and memory allocation decide which run efficiently.

## Understand the execution levels

![One thread at four levels: position (11, 5) in a grid of 16 by 16 threads, position (3, 5) in a threadgroup of 8 by 8 threads, and lane 11 of SIMD group 1.](images/execution-levels.svg)

| Level | How it cooperates | What it means for your kernel |
| --- | --- | --- |
| Thread | Private values and control flow | Long-lived values and dynamically indexed private arrays can increase register use or private-memory traffic |
| SIMD group | Lane exchange, collectives, and SIMD-group matrices | Read `pipeline.threadExecutionWidth`; it's 32 on the tested M5 Max. A branch can deactivate some lanes |
| Threadgroup | Threadgroup memory and group barriers; runs on one GPU core, which can hold several threadgroups | Choose a tile with enough reuse to justify staging and synchronization |
| Dispatch | Independent threadgroups that access device memory | Don't rely on group order or on groups being resident at the same time |
| Command stream | Dependent dispatches, resource lifetime, and queue synchronization | Encode the dependencies explicitly in Metal 4 |

An *active mask* identifies the lanes that run an instruction. The result of a collective, such as a sum across the SIMD group, can depend on this mask as well as on the lane values.

*Occupancy* is the number of resident SIMD groups relative to the capacity that the profiler reports. It isn't the fraction of active lanes, and it isn't useful arithmetic throughput. As a rule of thumb, Apple calls 1,000 to 2,000 threads in each core, about 32 to 64 SIMD groups, a very good occupancy. See [Scale compute workloads across Apple GPUs](https://developer.apple.com/videos/play/wwdc2022/10159/).

### Translate CUDA terms

If you know CUDA, most terms have a close match. The following table shows the pairs:

| Metal | CUDA | Difference to remember |
| --- | --- | --- |
| GPU core, or shader core | Streaming multiprocessor (SM) | The size and the number of units differ |
| Threadgroup | Thread block | |
| SIMD group | Warp | Both have 32 threads on current GPUs |
| Threadgroup memory | Shared memory | Up to 32 KB in each threadgroup on Apple GPUs |
| `threadgroup_barrier` | `__syncthreads()` | Both wait only for the threads of one group |
| Neural Accelerator | Tensor core | M5 and later |
| Command queue with a serial compute encoder | Stream | Metal can also run the dispatches of one encoder concurrently |
| AIR | PTX | Both are compiled again for the exact GPU |

CUDA can also synchronize a whole grid inside a kernel, if you launch it as a [cooperative kernel](https://docs.nvidia.com/cuda/cuda-programming-guide/04-special-topics/cooperative-groups.html). Metal has no such barrier, so split the work into two dispatches.

## Check pipeline and dispatch limits

| Property | Where to set or read it | What to check |
| --- | --- | --- |
| Threadgroup thread limit | MSL `max_total_threads_per_threadgroup`, the pipeline descriptor, and `pipeline.maxTotalThreadsPerThreadgroup` | Launch no more threads than the compiled pipeline permits |
| SIMD width | `pipeline.threadExecutionWidth` | Use complete SIMD groups when the algorithm or collective requires them |
| Static threadgroup storage | MSL `threadgroup` allocations; `pipeline.staticThreadgroupMemoryLength` | Include it in the total shared allocation |
| Dynamic threadgroup storage | Encoder `setThreadgroupMemoryLength` | Static plus dynamic storage must fit `device.maxThreadgroupMemoryLength` |
| Tile, data type, and layout | Templates, source definitions, and function specialization | Cache and dispatch the pipeline that matches the actual tensors |
| MPP single-group scope | `execution_simdgroup` | Every thread in that SIMD group calls `run` uniformly; different SIMD groups may diverge |
| MPP multiple-group scope | `execution_simdgroups<N>` | Every thread in the configured scope calls `run` uniformly; MSL 4.1 TensorOps supports N=1 or all SIMD groups in the threadgroup |

The tested device allows 32,768 bytes of threadgroup memory and 1,024 threads along each threadgroup axis. The pipeline's limit on total threads is separate. These are API limits, not measurements of physical storage or of resident threadgroups. See [M5 hardware](m5-hardware.md).

Choose the dispatch call that fits your grid. `dispatchThreadgroups` takes a grid of complete threadgroups. `dispatchThreads` takes a grid of threads and can produce smaller groups at the edges. If you handle the tail separately, cooperative loads, barriers, and matrix operations must still see all the threads they need.

The following figure shows both calls for a grid of 14 × 10 threads:

![A grid of 14 by 10 threads with threadgroups of 4 by 4. dispatchThreads makes smaller threadgroups at the edges. dispatchThreadgroups launches full threadgroups that extend past the grid.](images/edge-threadgroups.svg)

You can guard a single-group matrix operation with a condition that's the same for the whole SIMD group. A condition that excludes only some lanes breaks the uniform-participation rule. Before you skip a group, account for any shared-memory writes that other groups need. Thread-private cooperative tensors don't need a threadgroup barrier by themselves. See [MSL 4.1, §7.2](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

## Count active lanes

For the integer input `1u`, `simd_prefix_exclusive_sum` returns a lane's rank among the active lanes with a lower index. `simd_sum` returns the number of active lanes. Neither is the lane index, the number of valid invocations launched, or the nominal SIMD width.

The following table shows the difference for 16 valid lanes with the odd lanes active, seen from lane 3.

| Quantity | Value |
| --- | ---: |
| Nominal pipeline SIMD width | 32 |
| Valid invocations from the launch | 16 |
| Active-lane rank | 1 |
| Active-lane count | 8 |

![Thirty-two lanes. Lanes 0 to 15 are valid and the odd ones are active. Lane 3 has rank 1 because one active lane comes before it. The active count is 8.](images/active-lanes.svg)

If no lanes are active, the collective doesn't run and no lane gets a result. An output slot that didn't change isn't a count of zero.

The reference compiler also has the private `i32()` intrinsics `llvm.agx2.previous.simd.valid.count` and `llvm.agx2.total.simd.valid.count`. In the masked control flow tested, reading them directly gives the active rank and the active count. Their behavior with read modifiers and arbitrary reconvergence is unknown. See [native forms](instruction-set.md#active-lane-count-implementations).

## Keep collectives correct

A SIMD reduction uses the lanes that are active when you call it. If only lane 17 participates, with the value 2, the sum is 2 even when inactive lanes hold 10. `simd_is_first()` identifies the first active lane, which might not be lane zero. Matrix operations also require uniform participation. The [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf) defines the rules for each operation.

### Avoid a compiler issue with masked collectives

Compiler `32023.921.6` can optimize some conditional half, SIMD, and quad forms incorrectly, so that the wrong lanes participate. The following code has one of the affected shapes:

```metal
uint4 v = input[i];
output[i] = uint4(0u);
if (v.y != 0u)
    output[i] = uint4(uint(simd_sum(half(v.x))), lane, sg, width);
```

- **What goes wrong.** Optimized conditional half collectives, and selected quad and first-active operations, can include inactive lanes or identify the wrong active lanes.
- **Why.** `gpu-flattencfg`, which flattens branches, can remove the condition around the operation.
- **What doesn't reliably help.** Reordering the source or using `-O0` can change the generated code, but neither is a general workaround.

> **Important:** A kernel that's correct for full SIMD groups can still be wrong for masked ones. Test with inactive lanes whenever you change source order, data type, or optimization settings.

For the transformation itself, see [Compilation and specialization](compiler.md#participation-sensitive-optimization).

## Synchronize threads and memory

A barrier makes participating threads wait for each other and orders the memory that its flags select. An atomic operation makes its own update indivisible. It doesn't automatically make other data visible. Visibility, execution order, and forward progress are separate requirements.

![Four SIMD groups write parts of a shared tile and finish at different times. Each waits at the threadgroup barrier. After the last one arrives, all of them read the tile.](images/threadgroup-barrier.svg)

| Dependency | What to use | What to watch for |
| --- | --- | --- |
| Threads produce and consume a shared tile | SIMD-group or threadgroup barrier with the right memory flags | All required threads must participate, and all writes that remaining consumers need must happen |
| Threads publish device data through an atomic flag | The memory order and scope that the API supports | A relaxed flag alone doesn't publish other accesses |
| Dispatch B consumes dispatch A's output | A Metal 4 barrier, fence, or event that fits the dependency | Metal 4 has no automatic driver hazard tracking |
| GPU work uses a resource | Resource lifetime and residency management | Residency doesn't order a producer and its consumer |
| One group waits for another group in the same dispatch | A dependency between dispatches instead | No general scheduling guarantee is known; a group can wait while the producer has no resources to run |

On Apple silicon, threads that have ended no longer block a threadgroup barrier, as [MSL 4.1, §6.10.1](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf) specifies. An early return still isn't safe if those threads owe writes to a shared tile. Thread termination, divergence at a barrier, and missing producers are separate conditions.

## Balance resources against reuse

| Change | What you can gain | What to check |
| --- | --- | --- |
| Larger threadgroup tile | More reuse and less repeated address work | More registers or threadgroup storage; fewer resident groups |
| More independent accumulators | Hidden latency of dependent arithmetic | Longer live ranges, register pressure, and possible spills |
| More SIMD groups in each threadgroup | More shared work and concurrent memory requests | Barriers, shared allocation, and less flexible placement |
| Two staging buffers | Time to prepare the next tile during current work | Twice the staging allocation, and more synchronization |
| Separate code for full tiles and tails | No checks in common tiles | More specialization; the tail path must stay correct |

Read the compiled registers, spills, and occupancy counters in a [profile](profiling.md) that attributes them to your kernel. High occupancy can help hide latency, but it doesn't prove high memory or matrix utilization. Tune against the unit that measurements show is the limit, and don't treat occupancy as a goal by itself.

## Run commands with Metal 4

`MTL4CommandAllocator` supplies the storage for command buffers. A compute encoder records dispatches and synchronization, and `MTL4CommandQueue` commits the work. Keep resources resident and alive until the GPU finishes with them. Build each pipeline once, and cache it by all function constants and compilation options that affect its behavior.

To time a commit, use `MTL4CommitFeedback.GPUEndTime - GPUStartTime`. This span includes gaps inside the commit, so it doesn't isolate one dispatch among several. `MTL4CounterHeap` timestamps can give finer intervals, but adding them can change scheduling. Keep [profiling](profiling.md) separate from [performance comparison](autotuning.md).

## See also

- [Submission and scheduling](scheduler.md): how work reaches the GPU.
- [Multiplying matrices efficiently](matmul.md): how to divide a matrix multiplication into tiles.
- [GPU metric reference](gpu-metrics.md): what occupancy and utilization counters mean.
